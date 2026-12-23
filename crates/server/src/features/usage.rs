//! `usage.list` and `usage.refresh` (capability `usage/1`, decision 0154): each agent account's usage, read on this host
//! into one cache that a refresher fills. A signed-in account of a kind with an official usage endpoint is read there
//! first, with its own credential lent by `Agents::with_account_credential` (decision 0176, amendment of 2026-11-29);
//! when that read fails, the last good endpoint reading is kept within its limit, else the account's local logs are
//! read instead and the answer says `error`. No setting gates it (owner ruling of 2026-11-28); the cost stays bounded
//! instead: the cache, one read a minute per account, a doubling backoff after a failed read, and no read at all of an
//! account that is signed out. `usage.list` never fetches. A kind with no account reads on this host as one row under the
//! reserved id `host` (decision 0158), through the same cache.

pub(super) mod commands;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use massorca_core_agents::paths::valid_account_home;
use massorca_core_agents::usage;
use massorca_core_store::{AgentAccountRow, now_ms};
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_ACCOUNTS_CHANGED};
use massorca_protocol::methods::usage::{
    self as wire, AccountUsage, ExtraUsage, TOPIC_USAGE_CHANGED, UsageList, UsageParams,
    UsageSource, UsageState, UsageWindow,
};
use massorca_protocol::{ErrorBody, capabilities, codes};
use tokio::sync::{Notify, watch};
use tokio::time::MissedTickBehavior;

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;
use crate::shutdown::ShutdownSignal;
use crate::store_blocking;

mod claude_api;
mod codex_api;
#[cfg(test)]
mod fake_endpoint;
mod host;
mod nan_api;
mod official;
mod recovery;

use recovery::{AuthMarks, Recovery};

/// How often an account is read when its last read worked.
const INTERVAL_MS: i64 = 60_000;
/// The longest wait after failed reads; each failure doubles the wait from `INTERVAL_MS` up to it.
const MAX_BACKOFF_MS: i64 = 15 * 60_000;
/// A refresh this soon after a fetch answers the cache. A host-level row waits [`INTERVAL_MS`] instead (decision 0158).
const MIN_GAP_MS: i64 = 5_000;
/// The failure count that waits the longest: [`wait_ms`] reaches its cap at this count. A host row parked in
/// update-required or signed-out waits that long between reads, so it never loops.
const PARKED_FAILURES: u32 = 4;
/// How long an error keeps the windows of its last good read: 30 minutes (ACC-15).
pub(super) const KEPT_MS: i64 = 30 * 60_000;
/// How long an error keeps windows that show the limit reached: 24 hours (ACC-15).
pub(super) const KEPT_LIMITED_MS: i64 = 24 * 60 * 60_000;
/// How often the refresher looks for due accounts.
const TICK: Duration = Duration::from_secs(5);

type Key = (String, String);

/// The cached readings, by kind and account, and the per-account fetch gates.
#[derive(Debug, Default)]
pub(crate) struct UsageBook {
    entries: Mutex<BTreeMap<Key, Entry>>,
    gates: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
    /// Wakes the refresher early: an account was seen for the first time.
    wake: Notify,
}

#[derive(Debug)]
struct Entry {
    usage: AccountUsage,
    failures: u32,
    /// What is known of the account's sign-in from its reads (see [`recovery`]).
    auth: AuthMarks,
    /// A host-level row's read is running: holds its completion signal until its result is stored, so no other fetch
    /// starts a duplicate read and an explicit `usage.refresh` can await it (decision 0158).
    in_flight: Option<watch::Receiver<bool>>,
}

/// One read of an account: the windows a reader found, with the fields only a vendor endpoint reports.
#[derive(Debug, Clone, Default, PartialEq)]
struct Reading {
    source: UsageSource,
    windows: Vec<UsageWindow>,
    observed_at_ms: Option<i64>,
    plan: Option<String>,
    reset_credits_available: Option<u32>,
    extra_usage: Option<ExtraUsage>,
}

impl From<usage::UsageReading> for Reading {
    fn from(reading: usage::UsageReading) -> Self {
        Self {
            source: reading.source,
            windows: reading.windows,
            observed_at_ms: reading.observed_at_ms,
            ..Self::default()
        }
    }
}

/// What one fetch of an account found.
#[derive(Debug)]
enum Outcome {
    /// A read that worked: from the vendor endpoint, or from the logs of a kind with no endpoint. `None` is a read
    /// that found no records.
    Read(Option<Reading>),
    /// A read that failed, with a short reason that never holds a credential, a path or file contents.
    Failed(String),
    /// The vendor endpoint failed with `reason`; `logs` is the local-log read that stands in for it.
    EndpointFailed {
        reason: String,
        logs: Result<Option<Reading>, String>,
    },
    /// The sign-in expired or was refused while a live session of the account runs, which refreshes it; `logs` stands
    /// in as for [`Outcome::EndpointFailed`]. Not a failure: read again on the usual cadence.
    Refreshing {
        logs: Result<Option<Reading>, String>,
    },
    /// The endpoint still refuses the sign-in after the account's CLI ran to refresh it: read as signed out, while the
    /// account's own state stays the account check's.
    SignInRefused,
    /// A host-level row that its agent cannot fix by a retry: `state` is update-required or signed out. Kept without
    /// figures, and read again only after the longest wait.
    Parked(UsageState),
    /// A host-level row whose API key the vendor refused: kept without figures or an error, and read again on the usual
    /// cadence, where the same key is a file read only and is not sent again (decision 0158, amendment for Gentle Shell).
    KeyRefused,
}

impl From<Result<Option<Reading>, String>> for Outcome {
    fn from(result: Result<Option<Reading>, String>) -> Self {
        match result {
            Ok(reading) => Self::Read(reading),
            Err(error) => Self::Failed(error),
        }
    }
}

impl UsageBook {
    fn entries(&self) -> MutexGuard<'_, BTreeMap<Key, Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn gate(&self, key: &Key) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(gates.entry(key.clone()).or_default())
    }

    /// Returns a read-only snapshot of every cached reading at `now`, dropping expired error windows in the returned
    /// copies without mutating the cache or waking the refresher (decision 0247).
    pub(crate) fn cached_snapshots(&self, now: i64) -> Vec<AccountUsage> {
        self.entries()
            .values()
            .map(|entry| {
                let mut answer = entry.usage.clone();
                if expired(&answer, now) {
                    drop_reading(&mut answer);
                }
                answer
            })
            .collect()
    }

    /// The cached reading of `row`, or a pending one that the refresher is woken to read. A signed-out account answers
    /// `signed_out` and is never read. A kept reading past its limit is answered without its windows, even before the
    /// refresher drops it.
    fn snapshot(&self, row: &AgentAccountRow, now: i64) -> AccountUsage {
        let key = (row.kind.clone(), row.id.clone());
        if signed_out(row) {
            self.sign_out(row);
            return self.entries()[&key].usage.clone();
        }
        let mut entries = self.entries();
        if let Some(entry) = entries.get_mut(&key)
            && (entry.usage.state != UsageState::SignedOut
                || entry.auth.read_signed_out()
                || host::is_host_row(row))
        {
            entry.usage.label.clone_from(&row.label);
            let mut answer = entry.usage.clone();
            if expired(&answer, now) {
                drop_reading(&mut answer);
            }
            return answer;
        }
        let pending = AccountUsage::pending(&row.kind, &row.id, &row.label);
        entries.insert(
            key,
            Entry {
                usage: pending.clone(),
                failures: 0,
                auth: AuthMarks::default(),
                in_flight: None,
            },
        );
        drop(entries);
        self.wake.notify_one();
        pending
    }

    /// Marks `row` signed out: its figures are dropped and nothing is due. Returns whether a reader sees a change.
    fn sign_out(&self, row: &AgentAccountRow) -> bool {
        let key = (row.kind.clone(), row.id.clone());
        let mut entries = self.entries();
        let before = entries.get(&key).map(|entry| shown(&entry.usage));
        let usage = AccountUsage {
            state: UsageState::SignedOut,
            ..AccountUsage::pending(&row.kind, &row.id, &row.label)
        };
        let changed = before.as_ref() != Some(&shown(&usage));
        entries.insert(
            key,
            Entry {
                usage,
                failures: 0,
                auth: AuthMarks::default(),
                in_flight: None,
            },
        );
        changed
    }

    /// Drops every reading whose account is not in `keep`, returning the dropped event ids.
    fn retain(&self, keep: &HashSet<Key>) -> Vec<String> {
        let mut dropped = Vec::new();
        self.entries().retain(|key, entry| {
            let kept = keep.contains(key);
            if !kept {
                dropped.push(entry.usage.event_id());
            }
            kept
        });
        self.gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|key, _| keep.contains(key));
        dropped
    }

    /// Marks a host-level row's read as in flight, from its start until its result is stored: a fetch meanwhile is
    /// skipped, so no second agy run starts for the row (decision 0158). Returns the completion sender signalled once
    /// the read's result is stored.
    fn begin_fetch(&self, row: &AgentAccountRow) -> watch::Sender<bool> {
        let key = (row.kind.clone(), row.id.clone());
        let (tx, rx) = watch::channel(false);
        let mut entries = self.entries();
        let entry = entries.entry(key).or_insert_with(|| Entry {
            usage: AccountUsage::pending(&row.kind, &row.id, &row.label),
            failures: 0,
            auth: AuthMarks::default(),
            in_flight: None,
        });
        entry.in_flight = Some(rx);
        tx
    }

    /// Returns a clone of the completion receiver if a host-level read for `key` is currently in flight.
    fn in_flight_watch(&self, key: &Key) -> Option<watch::Receiver<bool>> {
        self.entries()
            .get(key)
            .and_then(|entry| entry.in_flight.clone())
    }

    /// Whether `key` is currently stored in `UsageState::Error`.
    fn is_in_error(&self, key: &Key) -> bool {
        self.entries()
            .get(key)
            .is_some_and(|entry| entry.usage.state == UsageState::Error)
    }

    /// Drops the kept readings past their limit at `now`, returning the ids of the accounts whose shown reading changed.
    fn expire(&self, now: i64) -> Vec<String> {
        let mut changed = Vec::new();
        for entry in self.entries().values_mut() {
            if expired(&entry.usage, now) {
                let before = shown(&entry.usage);
                drop_reading(&mut entry.usage);
                if shown(&entry.usage) != before {
                    changed.push(entry.usage.event_id());
                }
            }
        }
        changed
    }

    /// What is known of `key`'s sign-in from its reads.
    fn marks(&self, key: &Key) -> AuthMarks {
        self.entries()
            .get(key)
            .map(|entry| entry.auth)
            .unwrap_or_default()
    }

    /// Keeps `marks` for `key`, when it has an entry; [`UsageBook::record`] clears them on a good read.
    #[cfg(test)]
    fn set_marks(&self, key: &Key, marks: AuthMarks) {
        if let Some(entry) = self.entries().get_mut(key) {
            entry.auth = marks;
        }
    }

    /// Stores a fetch's outcome with the sign-in marks it leaves, in one hold of the entries, creating the account's entry
    /// when it has none yet (the refresher's first read of it); returns whether anything a reader shows changed.
    fn store_read(
        &self,
        row: &AgentAccountRow,
        outcome: Outcome,
        marks: AuthMarks,
        now: i64,
    ) -> bool {
        self.record_marked(row, outcome, Some(marks), now)
    }

    /// Whether `key` has no reading or its next fetch is due at `now`.
    fn due(&self, key: &Key, now: i64) -> bool {
        self.entries().get(key).is_none_or(|entry| {
            entry.usage.state == UsageState::Pending
                || entry.usage.next_fetch_at_ms.is_none_or(|next| next <= now)
        })
    }

    /// Whether a fetch of `key` at `now` is skipped: a host-level read of it is in flight, another ran within `gap`, or
    /// the last read failed and its backoff has not run out. A signed-in account whose entry still says `signed_out` is
    /// never skipped, unless its usage read it signed out (its sign-in refused, see [`recovery`]); a host-level row is
    /// skipped through its backoff instead, since it is parked signed out and waits its wait.
    #[cfg(test)]
    fn skips_fetch(&self, key: &Key, now: i64, gap: i64) -> bool {
        self.skips_fetch_for(key, now, gap, false)
    }

    /// [`UsageBook::skips_fetch`] for a fetch the person asked for when `asked`:
    /// - Any row (account or host) in [`UsageState::Error`] retries immediately on an explicit manual refresh
    ///   (unless a host read is already in flight), bypassing both exponential failure backoff and the recent-fetch
    ///   cooldown so clicking "Refresh usage" after a network outage recovers right away.
    /// - A host-level row parked in [`UsageState::UpdateRequired`] retries past its interval without waiting out its
    ///   backoff (decision 0158, amendment of 2026-12-01).
    /// - Background sweeps (`asked == false`) always honor both the gap and exponential backoff.
    fn skips_fetch_for(&self, key: &Key, now: i64, gap: i64, asked: bool) -> bool {
        self.entries().get(key).is_some_and(|entry| {
            if entry.in_flight.is_some() {
                return true;
            }
            let usage = &entry.usage;
            let host_row = host::is_host_row_key(key);
            if usage.state == UsageState::SignedOut && !entry.auth.read_signed_out() && !host_row {
                return false;
            }
            if asked && (usage.state == UsageState::Error || entry.auth.token_missing) {
                return false;
            }
            let recent = usage.fetched_at_ms.is_some_and(|at| now - at < gap);
            let retried = asked && host_row && usage.state == UsageState::UpdateRequired;
            let backing_off = !retried
                && entry.failures > 0
                && usage.next_fetch_at_ms.is_some_and(|next| now < next);
            recent || backing_off
        })
    }

    /// Stores a fetch's outcome; returns whether anything a reader shows changed.
    #[cfg(test)]
    fn record(&self, row: &AgentAccountRow, outcome: impl Into<Outcome>, now: i64) -> bool {
        self.record_marked(row, outcome.into(), None, now)
    }

    /// [`UsageBook::record`], also keeping `marks` when given; a good read clears them whatever is given.
    fn record_marked(
        &self,
        row: &AgentAccountRow,
        outcome: Outcome,
        marks: Option<AuthMarks>,
        now: i64,
    ) -> bool {
        let key = (row.kind.clone(), row.id.clone());
        let mut entries = self.entries();
        let entry = entries.entry(key).or_insert_with(|| Entry {
            usage: AccountUsage::pending(&row.kind, &row.id, &row.label),
            failures: 0,
            auth: AuthMarks::default(),
            in_flight: None,
        });
        if let Some(marks) = marks {
            entry.auth = marks;
        }
        // A stored result, good or failed, ends the read that was in flight.
        entry.in_flight = None;
        let before = shown(&entry.usage);
        let usage = &mut entry.usage;
        usage.label.clone_from(&row.label);
        usage.fetched_at_ms = Some(now);
        match outcome {
            Outcome::Read(reading) => {
                usage.state = if reading.is_some() {
                    UsageState::Ok
                } else {
                    UsageState::NoData
                };
                let reading = reading.unwrap_or(Reading {
                    source: usage.source,
                    ..Reading::default()
                });
                show(usage, reading);
                // Only an ok reading sets when its windows were read; a read with no records has no windows to date.
                usage.windows_read_at_ms = (usage.state == UsageState::Ok).then_some(now);
                usage.error = None;
                entry.failures = 0;
                entry.auth = AuthMarks::default();
            }
            Outcome::Failed(error) => {
                // The last good windows stay while they are within their ACC-15 limit, as of when they were read.
                usage.state = UsageState::Error;
                usage.error = Some(error);
                if expired(usage, now) {
                    drop_reading(usage);
                }
                entry.failures = entry.failures.saturating_add(1);
            }
            Outcome::EndpointFailed { reason, logs } => {
                usage.state = UsageState::Error;
                usage.error = Some(reason);
                stand_in(usage, logs, now);
                entry.failures = entry.failures.saturating_add(1);
            }
            Outcome::Refreshing { logs } => {
                // Not a failure: the live session refreshes the sign-in, and the next cycle reads again.
                usage.state = UsageState::Refreshing;
                usage.error = None;
                stand_in(usage, logs, now);
                entry.failures = 0;
            }
            Outcome::Parked(state) => {
                usage.state = state;
                usage.error = None;
                drop_reading(usage);
                entry.failures = PARKED_FAILURES;
            }
            Outcome::KeyRefused => {
                usage.state = UsageState::KeyRefused;
                usage.error = None;
                drop_reading(usage);
                entry.failures = 0;
            }
            Outcome::SignInRefused => {
                usage.state = UsageState::SignedOut;
                usage.error = None;
                drop_reading(usage);
                // Each later read is a file read only: the refused token is never sent again (see [`recovery`]).
                entry.failures = 0;
            }
        }
        entry.usage.next_fetch_at_ms = Some(now + wait_ms(entry.failures));
        before != shown(&entry.usage)
    }
}

/// Keeps the last good endpoint reading within its limit after a read that gave none; past it, or without one, the
/// logs stand in.
fn stand_in(usage: &mut AccountUsage, logs: Result<Option<Reading>, String>, now: i64) {
    let kept = usage.source == UsageSource::OfficialApi
        && !usage.windows.is_empty()
        && !expired(usage, now);
    if kept {
        return;
    }
    match logs {
        Ok(Some(reading)) => {
            show(usage, reading);
            usage.windows_read_at_ms = (!usage.windows.is_empty()).then_some(now);
        }
        Ok(None) => {
            drop_reading(usage);
            usage.source = UsageSource::LocalLogs;
        }
        Err(_) if expired(usage, now) => drop_reading(usage),
        Err(_) => {}
    }
}

/// Puts `reading` in `usage`: its source, windows and the fields that come with them.
fn show(usage: &mut AccountUsage, reading: Reading) {
    usage.source = reading.source;
    usage.windows = reading.windows;
    usage.observed_at_ms = reading.observed_at_ms;
    usage.plan = reading.plan;
    usage.reset_credits_available = reading.reset_credits_available;
    usage.extra_usage = reading.extra_usage;
}

/// Whether the account's vendor sign-in is missing, so its usage is never read: it needs a sign-in or was never set up.
fn signed_out(row: &AgentAccountRow) -> bool {
    matches!(row.state.as_str(), "needs_sign_in" | "not_set_up")
}

/// The wait before the next fetch after `failures` failures in a row.
fn wait_ms(failures: u32) -> i64 {
    let factor = 1_i64 << failures.min(10);
    INTERVAL_MS.saturating_mul(factor).min(MAX_BACKOFF_MS)
}

/// The gap a fetch of `row` must clear: a host-level read starts its agent, so the cadence spaces those reads whatever the
/// caller asks (decision 0158).
fn gap_of(row: &AgentAccountRow, gap: i64) -> i64 {
    if host::is_host_row(row) {
        INTERVAL_MS
    } else {
        gap
    }
}

/// What a reader shows: the reading without its fetch times, and without when its windows were read, which moves on each
/// successful read. A change to what a reader shows is a change to the windows or the figures.
fn shown(usage: &AccountUsage) -> AccountUsage {
    AccountUsage {
        fetched_at_ms: None,
        next_fetch_at_ms: None,
        windows_read_at_ms: None,
        ..usage.clone()
    }
}

/// Whether an error is past the limit of the windows it keeps (ACC-15): 30 minutes after their read, or 24 hours when they
/// show the limit reached. Only an error keeps windows past their read; an `ok` reading is read again on its cadence.
fn expired(usage: &AccountUsage, now: i64) -> bool {
    matches!(usage.state, UsageState::Error | UsageState::Refreshing)
        && usage.windows_read_at_ms.is_some_and(|read| {
            let limit = if usage.windows.iter().any(|window| window.limited) {
                KEPT_LIMITED_MS
            } else {
                KEPT_MS
            };
            now - read > limit
        })
}

/// Drops the reading an error kept: its windows, the fields that came with them, and when they were read.
fn drop_reading(usage: &mut AccountUsage) {
    usage.windows.clear();
    usage.windows_read_at_ms = None;
    usage.observed_at_ms = None;
    usage.plan = None;
    usage.reset_credits_available = None;
    usage.extra_usage = None;
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::USAGE, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            wire::LIST,
            capabilities::USAGE,
            Permission::Read,
            |ctx: RequestCtx, params: Option<UsageParams>| async move {
                list(&ctx.state, &params.unwrap_or_default()).await
            },
        )?,
        registries.methods.register(
            Owner::Core,
            wire::REFRESH,
            capabilities::USAGE,
            Permission::Read,
            |ctx: RequestCtx, params: Option<UsageParams>| async move {
                refresh(&ctx.state, &params.unwrap_or_default()).await
            },
        )?,
    ])
}

/// Every answer says `collection: "on"`: the field stays for old clients, but a host no longer turns usage off.
async fn list(state: &AppState, params: &UsageParams) -> Result<UsageList, ErrorBody> {
    let rows = selected(state, params).await?;
    let now = now_ms();
    Ok(UsageList::on(
        rows.iter()
            .map(|row| state.usage.snapshot(row, now))
            .collect(),
    ))
}

async fn refresh(state: &Arc<AppState>, params: &UsageParams) -> Result<UsageList, ErrorBody> {
    let rows = selected(state, params).await?;
    let mut tasks = tokio::task::JoinSet::new();
    for row in rows {
        let state = Arc::clone(state);
        tasks.spawn(async move {
            fetch_for(&state, &row, MIN_GAP_MS, true).await;
        });
    }
    while tasks.join_next().await.is_some() {}
    list(state, params).await
}

/// Runs `work` for each item concurrently in a `JoinSet`, bounding both each provider task and the
/// overall join by `timeout`.
async fn join_bounded<T, F, Fut>(items: Vec<T>, timeout: Duration, work: F)
where
    T: Send + 'static,
    F: Fn(T) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    if items.is_empty() || timeout.is_zero() {
        return;
    }
    let _ = tokio::time::timeout(timeout, async {
        let mut tasks = tokio::task::JoinSet::new();
        for item in items {
            let fut = work(item);
            tasks.spawn(async move {
                let _ = tokio::time::timeout(timeout, fut).await;
            });
        }
        while tasks.join_next().await.is_some() {}
    })
    .await;
}

/// Refreshes accounts whose usage snapshot is missing or due in parallel, bounded by `timeout` per
/// provider and overall so Swarm startup and Teamwork smart routing get fresh telemetry across
/// providers (`claude`, `codex`, `antigravity`, etc.) without sequential 3s stalls.
pub(crate) async fn refresh_missing_or_stale(state: &Arc<AppState>, timeout: Duration) {
    let started = Instant::now();
    let Ok(Ok(rows)) = tokio::time::timeout(timeout, accounts(state)).await else {
        return;
    };
    let now = now_ms();
    let due_rows: Vec<AgentAccountRow> = rows
        .into_iter()
        .filter(|row| {
            if signed_out(row) {
                return false;
            }
            let key = (row.kind.clone(), row.id.clone());
            state.usage.due(&key, now) || state.usage.in_flight_watch(&key).is_some()
        })
        .collect();
    let remaining = timeout.saturating_sub(started.elapsed());
    join_bounded(due_rows, remaining, |row| {
        let state = Arc::clone(state);
        async move {
            fetch_with(&state, &row, MIN_GAP_MS, false, true).await;
        }
    })
    .await;
}

/// The accounts of kinds with a usage reader, filtered by `params`; an account asked for by id must exist.
async fn selected(
    state: &AppState,
    params: &UsageParams,
) -> Result<Vec<AgentAccountRow>, ErrorBody> {
    select_rows(accounts(state).await?, params)
}

/// The rows of the kind and account `params` names; an account it names must be one of them. The reserved id `host`
/// names a host-level row (decision 0158).
fn select_rows(
    rows: Vec<AgentAccountRow>,
    params: &UsageParams,
) -> Result<Vec<AgentAccountRow>, ErrorBody> {
    let picked: Vec<AgentAccountRow> = rows
        .into_iter()
        .filter(|row| params.kind.as_ref().is_none_or(|kind| *kind == row.kind))
        .filter(|row| {
            params
                .account
                .as_ref()
                .is_none_or(|account| *account == row.id)
        })
        .collect();
    if let Some(account) = &params.account
        && picked.is_empty()
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("no account {account} of a kind with usage"),
        ));
    }
    Ok(picked)
}

async fn accounts(state: &AppState) -> Result<Vec<AgentAccountRow>, ErrorBody> {
    let rows = store_blocking::run(state, |store| store.list_all_agent_accounts()).await?;
    let mut rows: Vec<AgentAccountRow> = rows
        .into_iter()
        .filter(|row| usage::supports(&row.kind))
        .collect();
    // The host rows, listed where their agent is found on this host (decision 0158).
    let profile_dir = state.profile.dir().to_path_buf();
    let agents = state.agents.clone();
    let hosted = tokio::task::spawn_blocking(move || host::rows(&agents, &profile_dir))
        .await
        .unwrap_or_default();
    rows.extend(hosted);
    rows.sort_by(|a, b| (&a.kind, a.created_at, &a.id).cmp(&(&b.kind, b.created_at, &b.id)));
    Ok(rows)
}

/// Reads `row`'s usage unless it is signed out, another fetch of it ran within its gap or a failed read's backoff has not
/// run out, and announces a change. One fetch per account at a time: a caller that waited for another's fetch finds it
/// within the gap and answers the cache. A host-level row's read runs on its own task instead (decision 0158).
async fn fetch(state: &Arc<AppState>, row: &AgentAccountRow, gap: i64) {
    fetch_for(state, row, gap, false).await;
}

/// [`fetch`], for a fetch the person asked for when `asked` (see [`UsageBook::skips_fetch_for`]).
async fn fetch_for(state: &Arc<AppState>, row: &AgentAccountRow, gap: i64, asked: bool) {
    fetch_with(state, row, gap, asked, asked).await;
}

/// [`fetch_for`] allowing background callers (such as [`refresh_missing_or_stale`]) to wait for a
/// host-level row's completion signal (`wait_host = true`) while still honoring backoff and cooldowns
/// (`asked = false`).
async fn fetch_with(
    state: &Arc<AppState>,
    row: &AgentAccountRow,
    gap: i64,
    asked: bool,
    wait_host: bool,
) {
    if signed_out(row) {
        if state.usage.sign_out(row) {
            publish(state, format!("{}/{}", row.kind, row.id));
        }
        return;
    }
    let key = (row.kind.clone(), row.id.clone());
    let gate = state.usage.gate(&key);
    let held = gate.lock().await;
    if state
        .usage
        .skips_fetch_for(&key, now_ms(), gap_of(row, gap), asked)
    {
        let pending = if wait_host {
            state.usage.in_flight_watch(&key)
        } else {
            None
        };
        drop(held);
        if let Some(mut rx) = pending {
            let _ = rx.wait_for(|&done| done).await;
        }
        return;
    }
    if let Some(reader) = host::reader_of(row) {
        let mut rx = start_host_fetch(state, row, reader);
        drop(held);
        if wait_host {
            let _ = rx.wait_for(|&done| done).await;
        }
        return;
    }
    let home = valid_account_home(state.profile.dir(), &row.kind, &row.id);
    let kind = row.kind.clone();
    let account = row.id.clone();
    let agents = state.agents.clone();
    let work = state.activity.enter();
    let mut marks = state.usage.marks(&key);
    if asked && state.usage.is_in_error(&key) {
        // Allow an explicit manual refresh after an error to retry a previously failed delegated CLI refresh,
        // while still keeping `refused` so an already-rejected token is never sent again.
        marks.refreshed = None;
    }
    let (outcome, marks) = tokio::task::spawn_blocking(move || {
        let _work = work;
        let Some(home) = home else {
            return (
                Outcome::Failed("the account id is not valid".to_owned()),
                marks,
            );
        };
        // The error names its kind only: never a path or file contents.
        let mut logs = || {
            usage::read(&kind, &home, now_ms())
                .map(|reading| reading.map(Reading::from))
                .map_err(|error| format!("the account's logs could not be read: {}", error.kind()))
        };
        // The vendor endpoint first, for a kind that has one; its failure falls back to the logs, and a sign-in it
        // will not take is recovered as the account's own CLI would (decision 0056, amendment of 2026-11-30).
        let first = official::read(&agents, &kind, &account, marks.refused, now_ms());
        recovery::settle(
            first,
            marks,
            Recovery {
                kind: &kind,
                live: &|| agents.account_in_live_session(&account),
                refresh: &mut || refresh_sign_in(&agents, &kind, &account),
                read_again: &mut |refused| {
                    official::read(&agents, &kind, &account, refused, now_ms())
                },
                logs: &mut logs,
            },
        )
    })
    .await
    .unwrap_or_else(|_| {
        (
            Outcome::Failed("the usage read did not finish".to_owned()),
            marks,
        )
    });
    if state.usage.store_read(row, outcome, marks, now_ms()) {
        publish(state, format!("{}/{}", row.kind, row.id));
    }
}

/// Starts the read of a host-level row on its own task, marked in flight until its result is stored: a background sweep
/// does not wait for the agent, an explicit `usage.refresh` awaits the returned completion signal so the caller gets
/// the updated reading, and no duplicate read starts meanwhile. A host row has no credential to refresh, so it never
/// waits for a sign-in (decision 0158).
fn start_host_fetch(
    state: &Arc<AppState>,
    row: &AgentAccountRow,
    reader: &'static host::HostReader,
) -> watch::Receiver<bool> {
    let done_tx = state.usage.begin_fetch(row);
    let done_rx = done_tx.subscribe();
    let profile_dir = state.profile.dir().to_path_buf();
    let agents = state.agents.clone();
    // A key the vendor refused is remembered by its fingerprint only, and not sent again until it changes.
    let previous = state.usage.marks(&(row.kind.clone(), row.id.clone()));
    let work = state.activity.enter();
    let state = Arc::clone(state);
    let row = row.clone();
    tokio::spawn(async move {
        let read = tokio::task::spawn_blocking(move || {
            let _work = work;
            host::read(reader, &agents, &profile_dir, previous.refused)
        })
        .await
        .unwrap_or(host::HostRead::Failed("the usage read did not finish"));
        let marks = host::marks(&read, previous);
        if state
            .usage
            .store_read(&row, host::outcome(read), marks, now_ms())
        {
            publish(&state, format!("{}/{}", row.kind, row.id));
        }
        let _ = done_tx.send(true);
    });
    done_rx
}

/// Runs the delegated refresh of `account` (decision 0056, amendment of 2026-11-30); `Ok` with how its run ended. Only
/// the kind and how it ended are logged, at debug.
fn refresh_sign_in(
    agents: &massorca_core_agents::Agents,
    kind: &str,
    account: &str,
) -> Result<recovery::Ran, ()> {
    use massorca_core_agents::usage_refresh::Refreshed;
    match agents.refresh_usage_credential(kind, account) {
        Ok(refreshed) => {
            tracing::debug!(
                kind,
                ?refreshed,
                "a delegated sign-in refresh ran for usage"
            );
            Ok(match refreshed {
                Refreshed::Rotated | Refreshed::Unchanged => recovery::Ran::Completed,
                Refreshed::PromptNotFound => recovery::Ran::PromptNotFound,
                Refreshed::Stopped => recovery::Ran::Stopped,
            })
        }
        Err(error) => {
            tracing::debug!(kind, %error, "no delegated sign-in refresh ran for usage");
            Err(())
        }
    }
}

fn publish(state: &AppState, id: String) {
    state.events.publish(ChangeEvent {
        topic: TOPIC_USAGE_CHANGED.to_owned(),
        id,
    });
}

/// The refresher: fetches each account when it is due, one at a time, and keeps nothing of an account that is gone.
/// Wakes on its tick, on a newly seen account and on a change of the accounts, which drops a removed account's reading
/// at once.
pub(crate) async fn follow_usage(state: Arc<AppState>, mut signal: ShutdownSignal) {
    let mut events = state.events.subscribe();
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = signal.wait() => return,
            _ = ticks.tick() => {}
            () = state.usage.wake.notified() => {}
            event = events.next() => match event {
                Some(event) if event.topic == TOPIC_ACCOUNTS_CHANGED => {}
                Some(_) => continue,
                None => return,
            },
        }
        sweep(&state).await;
    }
}

/// One pass of the refresher. A list that cannot be read is tried again on the next tick.
async fn sweep(state: &Arc<AppState>) {
    let rows = match accounts(state).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(code = %error.code, "the accounts could not be listed for usage: {}", error.message);
            return;
        }
    };
    let keep: HashSet<Key> = rows
        .iter()
        .map(|row| (row.kind.clone(), row.id.clone()))
        .collect();
    for id in state.usage.retain(&keep) {
        publish(state, id);
    }
    for id in state.usage.expire(now_ms()) {
        publish(state, id);
    }
    for row in &rows {
        let key = (row.kind.clone(), row.id.clone());
        if signed_out(row) || state.usage.due(&key, now_ms()) {
            fetch(state, row, 0).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use massorca_core_store::AgentAccountRow;
    use massorca_protocol::methods::usage::{
        HOST_ACCOUNT, UsageParams, UsageSource, UsageState, UsageWindow, WindowKind,
    };

    use super::host::{self, HostRead};
    use super::{
        AuthMarks, INTERVAL_MS, KEPT_LIMITED_MS, KEPT_MS, MAX_BACKOFF_MS, MIN_GAP_MS, Outcome,
        Reading, UsageBook, gap_of, select_rows, wait_ms,
    };

    const MINUTE: i64 = 60_000;
    /// The refresher's tick: how soon after a read the refresher looks again.
    const TICK_MS: i64 = 5_000;
    const HOUR: i64 = 60 * MINUTE;
    const READ_AT: i64 = 1_000_000_000;
    const LOGS_FAILED: &str = "the account's logs could not be read: permission denied";
    const ENDPOINT_FAILED: &str = "the vendor's usage endpoint answered HTTP 500";
    const ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000d1";

    fn account() -> AgentAccountRow {
        AgentAccountRow {
            id: "a-1".to_owned(),
            ..row("signed_in")
        }
    }

    fn row(state: &str) -> AgentAccountRow {
        AgentAccountRow {
            id: ACCOUNT.to_owned(),
            kind: "claude".to_owned(),
            label: "work".to_owned(),
            created_at: 1,
            identity: None,
            state: state.to_owned(),
            origin: "import".to_owned(),
        }
    }

    /// A successful read of one 5-hour window at `used` percent, marked as limit reached when `limited`.
    fn read(used: f64, limited: bool) -> Result<Option<Reading>, String> {
        Ok(Some(reading(UsageSource::LocalLogs, used, limited)))
    }

    fn reading(source: UsageSource, used: f64, limited: bool) -> Reading {
        Reading {
            source,
            windows: vec![UsageWindow {
                used_percent: Some(used),
                limited,
                ..UsageWindow::new(WindowKind::Session)
            }],
            observed_at_ms: Some(READ_AT),
            ..Reading::default()
        }
    }

    fn failure() -> Result<Option<Reading>, String> {
        Err(LOGS_FAILED.to_owned())
    }

    /// The vendor endpoint failed; the logs read `logs` instead.
    fn endpoint_failed(logs: Result<Option<Reading>, String>) -> Outcome {
        Outcome::EndpointFailed {
            reason: ENDPOINT_FAILED.to_owned(),
            logs,
        }
    }

    /// A good endpoint reading of one window at `used` percent, with a plan.
    fn official(used: f64) -> Outcome {
        Outcome::Read(Some(Reading {
            plan: Some("plus".to_owned()),
            ..reading(UsageSource::OfficialApi, used, false)
        }))
    }

    fn key() -> (String, String) {
        ("claude".to_owned(), ACCOUNT.to_owned())
    }

    #[test]
    fn a_failed_read_is_not_retried_before_its_backoff_runs_out() {
        let book = UsageBook::default();
        let now = 1_000_000;
        book.record(&row("signed_in"), Err("fake failure".to_owned()), now);
        let wait = wait_ms(1);
        assert_eq!(wait, 2 * INTERVAL_MS);
        // Past the refresh gap, but inside the backoff: neither the refresher nor a refresh reads again.
        let inside = now + wait - 1;
        assert!(inside - now > MIN_GAP_MS);
        assert!(!book.due(&key(), inside));
        assert!(book.skips_fetch(&key(), inside, MIN_GAP_MS));
        assert!(book.due(&key(), now + wait));
        assert!(!book.skips_fetch(&key(), now + wait, MIN_GAP_MS));
        // A second failure doubles the wait.
        book.record(
            &row("signed_in"),
            Err("fake failure".to_owned()),
            now + wait,
        );
        assert!(!book.due(&key(), now + wait + 2 * INTERVAL_MS));
        assert!(book.due(&key(), now + wait + wait_ms(2)));
    }

    #[test]
    fn a_working_read_is_skipped_only_within_the_gap() {
        let book = UsageBook::default();
        book.record(&row("signed_in"), Ok(None), 1_000);
        assert!(book.skips_fetch(&key(), 1_000 + MIN_GAP_MS - 1, MIN_GAP_MS));
        assert!(!book.skips_fetch(&key(), 1_000 + MIN_GAP_MS, MIN_GAP_MS));
        assert!(!book.due(&key(), 1_000 + INTERVAL_MS - 1));
    }

    #[test]
    fn a_signed_out_account_answers_signed_out_and_comes_back_pending_once_signed_in() {
        let book = UsageBook::default();
        book.record(&row("signed_in"), Err("fake failure".to_owned()), 1_000);
        for state in ["needs_sign_in", "not_set_up"] {
            let shown = book.snapshot(&row(state), 1_001);
            assert_eq!(shown.state, UsageState::SignedOut, "{state}");
            assert!(shown.windows.is_empty() && shown.error.is_none());
            assert_eq!(shown.fetched_at_ms, None);
            assert_eq!(shown.next_fetch_at_ms, None);
        }
        assert!(
            !book.sign_out(&row("needs_sign_in")),
            "no change the second time"
        );
        let back = book.snapshot(&row("signed_in"), 1_001);
        assert_eq!(back.state, UsageState::Pending);
        assert!(!book.skips_fetch(&key(), 1_001, MIN_GAP_MS));
    }

    #[test]
    fn failures_back_off_up_to_the_cap() {
        assert_eq!(wait_ms(0), INTERVAL_MS);
        assert_eq!(wait_ms(1), 2 * INTERVAL_MS);
        assert_eq!(wait_ms(3), 8 * INTERVAL_MS);
        assert_eq!(wait_ms(4), MAX_BACKOFF_MS);
        assert_eq!(wait_ms(u32::MAX), MAX_BACKOFF_MS);
    }

    #[test]
    fn an_ok_reading_says_when_its_windows_were_read() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        let shown = book.snapshot(&account(), READ_AT + MINUTE);
        assert_eq!(shown.state, UsageState::Ok);
        assert_eq!(shown.windows_read_at_ms, Some(READ_AT));
    }

    #[test]
    fn an_error_keeps_the_last_good_windows_and_their_read_time_for_thirty_minutes() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), failure(), READ_AT + KEPT_MS);
        let shown = book.snapshot(&account(), READ_AT + KEPT_MS);
        assert_eq!(shown.state, UsageState::Error);
        assert_eq!(shown.error.as_deref(), Some(LOGS_FAILED));
        assert_eq!(shown.windows.len(), 1);
        assert_eq!(shown.windows[0].used_percent, Some(40.0));
        assert_eq!(shown.windows_read_at_ms, Some(READ_AT));
    }

    #[test]
    fn an_error_past_thirty_minutes_drops_the_windows() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), failure(), READ_AT + KEPT_MS + 1);
        let shown = book.snapshot(&account(), READ_AT + KEPT_MS + 1);
        assert_eq!(shown.state, UsageState::Error);
        assert!(shown.windows.is_empty());
        assert_eq!(shown.windows_read_at_ms, None);
    }

    #[test]
    fn windows_showing_the_limit_reached_are_kept_for_a_day_on_error() {
        let book = UsageBook::default();
        book.record(&account(), read(100.0, true), READ_AT);
        book.record(&account(), failure(), READ_AT + 2 * HOUR);
        let shown = book.snapshot(&account(), READ_AT + 2 * HOUR);
        assert_eq!(shown.windows.len(), 1);
        assert_eq!(shown.windows_read_at_ms, Some(READ_AT));

        book.record(&account(), failure(), READ_AT + KEPT_LIMITED_MS + 1);
        let shown = book.snapshot(&account(), READ_AT + KEPT_LIMITED_MS + 1);
        assert!(shown.windows.is_empty());
        assert_eq!(shown.windows_read_at_ms, None);
    }

    #[test]
    fn a_kept_reading_is_not_served_past_its_limit_before_the_next_read() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), failure(), READ_AT + 10 * MINUTE);
        let shown = book.snapshot(&account(), READ_AT + KEPT_MS + 1);
        assert_eq!(shown.state, UsageState::Error);
        assert!(shown.windows.is_empty());
        assert_eq!(shown.windows_read_at_ms, None);
    }

    #[test]
    fn expiry_drops_a_kept_reading_once_and_reports_its_account() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), failure(), READ_AT + 10 * MINUTE);
        assert!(
            book.expire(READ_AT + KEPT_MS).is_empty(),
            "still within its limit"
        );
        assert_eq!(
            book.expire(READ_AT + KEPT_MS + 1),
            ["claude/a-1".to_owned()]
        );
        assert!(
            book.expire(READ_AT + 2 * KEPT_MS).is_empty(),
            "nothing is left to drop"
        );
    }

    #[test]
    fn a_removed_account_loses_its_kept_reading_at_the_next_sweep() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), failure(), READ_AT + MINUTE);
        assert_eq!(book.retain(&HashSet::new()), ["claude/a-1".to_owned()]);
        let shown = book.snapshot(&account(), READ_AT + 2 * MINUTE);
        assert_eq!(shown.state, UsageState::Pending);
        assert!(shown.windows.is_empty());
    }

    #[test]
    fn a_good_read_after_an_error_replaces_the_kept_windows() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), failure(), READ_AT + MINUTE);
        book.record(&account(), read(55.0, false), READ_AT + 2 * MINUTE);
        let shown = book.snapshot(&account(), READ_AT + 2 * MINUTE);
        assert_eq!(shown.state, UsageState::Ok);
        assert_eq!(shown.error, None);
        assert_eq!(shown.windows[0].used_percent, Some(55.0));
        assert_eq!(shown.windows_read_at_ms, Some(READ_AT + 2 * MINUTE));
    }

    #[test]
    fn a_read_with_no_records_keeps_nothing_on_error() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), Ok(None), READ_AT + MINUTE);
        book.record(&account(), failure(), READ_AT + 2 * MINUTE);
        let shown = book.snapshot(&account(), READ_AT + 2 * MINUTE);
        assert!(shown.windows.is_empty());
        assert_eq!(shown.windows_read_at_ms, None);
    }

    #[test]
    fn the_fields_that_came_with_kept_windows_go_with_them() {
        let book = UsageBook::default();
        let key = ("claude".to_owned(), "a-1".to_owned());
        book.record(&account(), read(40.0, false), READ_AT);
        book.entries().get_mut(&key).expect("a reading").usage.plan = Some("plus".to_owned());
        book.record(&account(), failure(), READ_AT + KEPT_MS);
        assert_eq!(
            book.snapshot(&account(), READ_AT + KEPT_MS).plan.as_deref(),
            Some("plus")
        );
        book.record(&account(), failure(), READ_AT + KEPT_MS + 1);
        assert_eq!(book.snapshot(&account(), READ_AT + KEPT_MS + 1).plan, None);
    }

    #[test]
    fn the_first_read_of_an_expired_token_starts_the_cli_once_and_the_next_does_not() {
        use std::cell::Cell;

        use massorca_core_agents::account_credential::Fingerprint;

        use super::official::Failure;
        use super::recovery::{Recovery, settle};

        // The background refresher reads an account it has no entry for yet.
        let book = UsageBook::default();
        let signed_in = row("signed_in");
        let refreshes = Cell::new(0);
        let expired = || {
            Some(Err(Failure::SignIn {
                fingerprint: Fingerprint::of(b"fake-expired"),
            }))
        };
        for cycle in 0..3 {
            let marks = book.marks(&key());
            let (outcome, marks) = settle(
                expired(),
                marks,
                Recovery {
                    kind: "fake-kind",
                    live: &|| false,
                    refresh: &mut || {
                        refreshes.set(refreshes.get() + 1);
                        Ok(super::recovery::Ran::Completed)
                    },
                    read_again: &mut |_| expired(),
                    logs: &mut || Ok(None),
                },
            );
            book.store_read(&signed_in, outcome, marks, READ_AT + cycle);
            assert_eq!(
                book.snapshot(&signed_in, READ_AT + cycle).state,
                UsageState::SignedOut
            );
        }
        assert_eq!(refreshes.get(), 1, "one CLI start for the token");
    }

    #[test]
    fn refreshing_keeps_the_last_good_windows_without_an_error_or_a_backoff() {
        let book = UsageBook::default();
        book.record(&account(), official(40.0), READ_AT);
        let later = READ_AT + 1_000;
        book.record(
            &account(),
            Outcome::Refreshing {
                logs: read(70.0, false),
            },
            later,
        );
        let shown = book.snapshot(&account(), later);
        assert_eq!(shown.state, UsageState::Refreshing);
        assert_eq!(shown.error, None);
        assert_eq!(shown.windows[0].used_percent, Some(40.0), "kept per A103");
        assert_eq!(shown.windows_read_at_ms, Some(READ_AT));
        assert_eq!(
            shown.next_fetch_at_ms,
            Some(later + INTERVAL_MS),
            "the next cycle, no backoff"
        );
        // Past the limit of the kept windows, they go, as an error's do.
        let past = READ_AT + KEPT_MS + 1;
        assert!(book.snapshot(&account(), past).windows.is_empty());
    }

    #[test]
    fn a_refused_sign_in_reads_signed_out_and_stays_so_without_touching_the_account() {
        let book = UsageBook::default();
        let signed_in = row("signed_in");
        book.record(&signed_in, official(40.0), READ_AT);
        book.set_marks(
            &key(),
            AuthMarks {
                refused: Some(massorca_core_agents::account_credential::Fingerprint::of(
                    b"fake",
                )),
                ..AuthMarks::default()
            },
        );
        book.record(&signed_in, Outcome::SignInRefused, READ_AT + 1);
        let shown = book.snapshot(&signed_in, READ_AT + 2);
        assert_eq!(shown.state, UsageState::SignedOut, "not reset to pending");
        assert!(shown.windows.is_empty());
        assert_eq!(shown.error, None);
        assert_eq!(shown.next_fetch_at_ms, Some(READ_AT + 1 + INTERVAL_MS));
        assert!(
            book.skips_fetch(&key(), READ_AT + 2, MIN_GAP_MS),
            "within the gap"
        );
        assert!(!book.skips_fetch(&key(), READ_AT + 1 + MIN_GAP_MS, MIN_GAP_MS));
        // A good read, once the credential changed, clears it all.
        book.record(&signed_in, official(10.0), READ_AT + 3);
        assert_eq!(book.marks(&key()), AuthMarks::default());
        assert_eq!(book.snapshot(&signed_in, READ_AT + 3).state, UsageState::Ok);
    }

    #[test]
    fn an_endpoint_failure_keeps_the_last_endpoint_reading_within_its_limit() {
        let book = UsageBook::default();
        book.record(&account(), official(40.0), READ_AT);
        book.record(
            &account(),
            endpoint_failed(read(70.0, false)),
            READ_AT + KEPT_MS,
        );
        let shown = book.snapshot(&account(), READ_AT + KEPT_MS);
        assert_eq!(shown.state, UsageState::Error);
        assert_eq!(shown.error.as_deref(), Some(ENDPOINT_FAILED));
        assert_eq!(shown.source, UsageSource::OfficialApi);
        assert_eq!(shown.windows[0].used_percent, Some(40.0), "the endpoint's");
        assert_eq!(shown.plan.as_deref(), Some("plus"));
        assert_eq!(shown.windows_read_at_ms, Some(READ_AT));
        assert_eq!(shown.next_fetch_at_ms, Some(READ_AT + KEPT_MS + wait_ms(1)));
    }

    #[test]
    fn an_endpoint_failure_past_the_limit_falls_back_to_the_logs_with_the_error() {
        let book = UsageBook::default();
        book.record(&account(), official(40.0), READ_AT);
        let now = READ_AT + KEPT_MS + 1;
        book.record(&account(), endpoint_failed(read(70.0, false)), now);
        let shown = book.snapshot(&account(), now);
        assert_eq!(shown.state, UsageState::Error);
        assert_eq!(shown.error.as_deref(), Some(ENDPOINT_FAILED));
        assert_eq!(shown.source, UsageSource::LocalLogs);
        assert_eq!(shown.windows[0].used_percent, Some(70.0), "the logs'");
        assert_eq!(
            shown.plan, None,
            "the endpoint's plan went with its windows"
        );
        assert_eq!(shown.windows_read_at_ms, Some(now));
    }

    #[test]
    fn an_endpoint_failure_with_nothing_kept_falls_back_to_the_logs_and_backs_off() {
        let book = UsageBook::default();
        book.record(&account(), endpoint_failed(read(70.0, false)), READ_AT);
        let shown = book.snapshot(&account(), READ_AT);
        assert_eq!(shown.state, UsageState::Error);
        assert_eq!(shown.source, UsageSource::LocalLogs);
        assert_eq!(shown.windows[0].used_percent, Some(70.0));
        // The fallback is a failure: the next fetch backs off, and the logs are read again then.
        let later = READ_AT + wait_ms(1);
        book.record(&account(), endpoint_failed(read(75.0, false)), later);
        let shown = book.snapshot(&account(), later);
        assert_eq!(
            shown.windows[0].used_percent,
            Some(75.0),
            "local windows are not kept"
        );
        assert_eq!(shown.next_fetch_at_ms, Some(later + wait_ms(2)));
    }

    #[test]
    fn an_endpoint_failure_whose_logs_have_no_records_shows_the_error_alone() {
        let book = UsageBook::default();
        book.record(&account(), endpoint_failed(Ok(None)), READ_AT);
        let shown = book.snapshot(&account(), READ_AT);
        assert_eq!(shown.state, UsageState::Error);
        assert_eq!(shown.error.as_deref(), Some(ENDPOINT_FAILED));
        assert_eq!(shown.source, UsageSource::LocalLogs);
        assert!(shown.windows.is_empty());
        assert_eq!(shown.windows_read_at_ms, None);
    }

    #[test]
    fn an_endpoint_failure_whose_logs_fail_too_keeps_to_the_usual_limit() {
        let book = UsageBook::default();
        book.record(&account(), read(40.0, false), READ_AT);
        book.record(&account(), endpoint_failed(failure()), READ_AT + MINUTE);
        let shown = book.snapshot(&account(), READ_AT + MINUTE);
        assert_eq!(shown.error.as_deref(), Some(ENDPOINT_FAILED));
        assert_eq!(shown.windows[0].used_percent, Some(40.0));
        book.record(
            &account(),
            endpoint_failed(failure()),
            READ_AT + KEPT_MS + 1,
        );
        let shown = book.snapshot(&account(), READ_AT + KEPT_MS + 1);
        assert!(shown.windows.is_empty());
    }

    #[test]
    fn a_good_endpoint_read_replaces_a_fallback_and_clears_the_error() {
        let book = UsageBook::default();
        book.record(&account(), endpoint_failed(read(70.0, false)), READ_AT);
        book.record(&account(), official(30.0), READ_AT + wait_ms(1));
        let shown = book.snapshot(&account(), READ_AT + wait_ms(1));
        assert_eq!(shown.state, UsageState::Ok);
        assert_eq!(shown.error, None);
        assert_eq!(shown.source, UsageSource::OfficialApi);
        assert_eq!(shown.windows[0].used_percent, Some(30.0));
        assert_eq!(shown.plan.as_deref(), Some("plus"));
    }

    /// The row a host-level reader lists as: the reserved id under the agent's kind.
    fn host_row(state: &str) -> AgentAccountRow {
        AgentAccountRow {
            id: HOST_ACCOUNT.to_owned(),
            kind: "antigravity".to_owned(),
            label: "Antigravity".to_owned(),
            ..row(state)
        }
    }

    fn host_key() -> (String, String) {
        ("antigravity".to_owned(), HOST_ACCOUNT.to_owned())
    }

    #[test]
    fn the_host_id_selects_a_host_row_and_names_no_account_when_there_is_none() {
        let by_host = UsageParams {
            kind: None,
            account: Some(HOST_ACCOUNT.to_owned()),
        };
        let found = select_rows(vec![host_row("signed_in"), row("signed_in")], &by_host)
            .expect("the host row is selected");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, HOST_ACCOUNT);
        let refused =
            select_rows(vec![row("signed_in")], &by_host).expect_err("no row has the host id");
        assert_eq!(
            refused.code,
            massorca_protocol::codes::REQUEST_INVALID_PARAMS
        );
    }

    #[test]
    fn an_agent_too_old_to_report_usage_is_kept_and_read_only_after_the_longest_wait() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, Outcome::Parked(UsageState::UpdateRequired), READ_AT);
        let shown = book.snapshot(&host, READ_AT + MINUTE);
        assert_eq!(shown.state, UsageState::UpdateRequired);
        assert_eq!(shown.error, None);
        assert!(!book.due(&host_key(), READ_AT + INTERVAL_MS));
        assert!(!book.due(&host_key(), READ_AT + MAX_BACKOFF_MS - 1));
        assert!(book.due(&host_key(), READ_AT + MAX_BACKOFF_MS));
    }

    #[test]
    fn a_host_row_with_no_declaration_reads_no_data_and_no_error() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, Outcome::Read(None), READ_AT);
        let shown = book.snapshot(&host, READ_AT);
        assert_eq!(shown.state, UsageState::NoData);
        assert_eq!(shown.error, None);
        assert!(shown.windows.is_empty());
    }

    #[test]
    fn a_signed_out_host_row_is_answered_as_signed_out_and_not_read_again_at_once() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, Outcome::Parked(UsageState::SignedOut), READ_AT);
        assert_eq!(
            book.snapshot(&host, READ_AT + MINUTE).state,
            UsageState::SignedOut
        );
        assert!(!book.due(&host_key(), READ_AT + INTERVAL_MS));
    }

    #[test]
    fn a_failed_host_read_backs_off_like_an_account_read() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(
            &host,
            Outcome::Failed("the read failed".to_owned()),
            READ_AT,
        );
        assert!(!book.due(&host_key(), READ_AT + wait_ms(1) - 1));
        assert!(book.due(&host_key(), READ_AT + wait_ms(1)));
    }

    #[test]
    fn a_parked_host_row_is_not_fetched_again_before_its_wait_runs_out() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, Outcome::Parked(UsageState::SignedOut), READ_AT);
        // A refresh a minute later, whatever gap it asks for, does not start the agent again.
        assert!(book.skips_fetch(&host_key(), READ_AT + MINUTE, MIN_GAP_MS));
        assert!(!book.skips_fetch(&host_key(), READ_AT + MAX_BACKOFF_MS, MIN_GAP_MS));
    }

    #[test]
    fn a_host_row_whose_agent_is_not_on_the_host_keeps_its_backoff() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, host::outcome(HostRead::Absent), READ_AT);
        // Still listed while detection says so: the next tick does not start the agent, and the backoff holds the row.
        assert!(book.skips_fetch(&host_key(), READ_AT + TICK_MS, INTERVAL_MS));
        assert!(!book.due(&host_key(), READ_AT + TICK_MS));
        assert!(book.due(&host_key(), READ_AT + wait_ms(1)));
    }

    #[test]
    fn a_host_row_whose_program_fails_to_start_is_not_started_again_on_the_next_tick() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        let failed = host::outcome(HostRead::Failed("the CLI could not start"));
        book.record(&host, failed, READ_AT);
        assert!(!book.due(&host_key(), READ_AT + TICK_MS));
        assert!(book.skips_fetch(&host_key(), READ_AT + TICK_MS, INTERVAL_MS));
    }

    #[test]
    fn a_refresh_reads_a_parked_update_required_host_row_past_its_interval_without_its_backoff() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, Outcome::Parked(UsageState::UpdateRequired), READ_AT);
        let later = READ_AT + INTERVAL_MS;
        // The background refresher waits out the backoff; a refresh the person asks for reads again past the interval.
        assert!(book.skips_fetch(&host_key(), later, INTERVAL_MS));
        assert!(!book.skips_fetch_for(&host_key(), later, INTERVAL_MS, true));
        // Within the interval even a refresh is answered from the cache: the agent is not started again.
        assert!(book.skips_fetch_for(&host_key(), READ_AT + TICK_MS, INTERVAL_MS, true));
    }

    #[test]
    fn a_manual_refresh_retries_any_failed_row_immediately_while_background_sweeps_back_off() {
        let book = UsageBook::default();
        let account_row = row("signed_in");
        let host = host_row("signed_in");
        book.record(
            &account_row,
            endpoint_failed(Err(LOGS_FAILED.to_owned())),
            READ_AT,
        );
        book.record(
            &host,
            host::outcome(HostRead::Failed("the CLI's version could not be read")),
            READ_AT,
        );

        // Immediately after failure (inside both MIN_GAP_MS / INTERVAL_MS and backoff):
        // background sweeps stay backed off, while explicit manual refreshes retry immediately.
        let right_after = READ_AT + 1_000;
        assert!(book.skips_fetch(&key(), right_after, MIN_GAP_MS));
        assert!(book.skips_fetch(&host_key(), right_after, INTERVAL_MS));
        assert!(!book.skips_fetch_for(&key(), right_after, MIN_GAP_MS, true));
        assert!(!book.skips_fetch_for(&host_key(), right_after, INTERVAL_MS, true));

        // Still inside multi-minute backoff, background sweeps wait while manual refreshes retry.
        let inside_backoff = READ_AT + INTERVAL_MS;
        assert!(book.skips_fetch(&key(), inside_backoff, MIN_GAP_MS));
        assert!(book.skips_fetch(&host_key(), inside_backoff, INTERVAL_MS));
        assert!(!book.skips_fetch_for(&key(), inside_backoff, MIN_GAP_MS, true));
        assert!(!book.skips_fetch_for(&host_key(), inside_backoff, INTERVAL_MS, true));

        // Even for a failed host row, an already in-flight read still prevents a duplicate spawn.
        let _done = book.begin_fetch(&host);
        assert!(book.skips_fetch_for(&host_key(), inside_backoff, INTERVAL_MS, true));
    }

    #[test]
    fn background_recovery_after_backoff_clears_error_and_resets_cadence() {
        let book = UsageBook::default();
        let account_row = row("signed_in");
        book.record(&account_row, official(20.0), READ_AT);
        // Simulate consecutive offline failures pushing backoff to its cap.
        let mut t = READ_AT + INTERVAL_MS;
        for step in 1..=4 {
            book.record(&account_row, endpoint_failed(Ok(None)), t);
            let shown = book.snapshot(&account_row, t);
            assert_eq!(shown.state, UsageState::Error);
            assert!(shown.error.is_some());
            assert_eq!(shown.next_fetch_at_ms, Some(t + wait_ms(step)));
            t += wait_ms(step);
        }
        // Once the capped backoff elapses, the background sweep considers it due and recovers cleanly.
        assert!(book.due(&key(), t));
        assert!(!book.skips_fetch(&key(), t, 0));
        book.record(&account_row, official(25.0), t);
        let recovered = book.snapshot(&account_row, t);
        assert_eq!(recovered.state, UsageState::Ok);
        assert_eq!(recovered.error, None);
        assert_eq!(recovered.windows[0].used_percent, Some(25.0));
        assert_eq!(recovered.windows_read_at_ms, Some(t));
        assert_eq!(recovered.next_fetch_at_ms, Some(t + INTERVAL_MS));
    }

    #[test]
    fn a_refresh_still_waits_out_the_backoff_of_a_signed_out_host_row() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        book.record(&host, Outcome::Parked(UsageState::SignedOut), READ_AT);
        assert!(book.skips_fetch_for(&host_key(), READ_AT + INTERVAL_MS, INTERVAL_MS, true));
    }

    #[test]
    fn a_host_read_in_flight_skips_every_other_fetch_until_its_result_is_stored() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        let _done = book.begin_fetch(&host);
        // Concurrent refreshes during one read all find it in flight: none starts another agy run.
        for _ in 0..3 {
            assert!(book.skips_fetch(&host_key(), READ_AT, gap_of(&host, MIN_GAP_MS)));
        }
        book.record(&host, Outcome::Read(None), READ_AT + TICK_MS);
        assert!(!book.skips_fetch(&host_key(), READ_AT + TICK_MS + INTERVAL_MS, INTERVAL_MS));
    }

    #[test]
    fn a_host_row_is_read_no_more_than_once_per_interval_whatever_the_caller_asks() {
        let book = UsageBook::default();
        let host = host_row("signed_in");
        assert_eq!(gap_of(&host, MIN_GAP_MS), INTERVAL_MS);
        assert_eq!(gap_of(&host, 0), INTERVAL_MS);
        assert_eq!(gap_of(&row("signed_in"), MIN_GAP_MS), MIN_GAP_MS);
        book.record(&host, Outcome::Read(None), READ_AT);
        // A refresh five seconds later is answered from the cache: the agent is not started again.
        assert!(book.skips_fetch(&host_key(), READ_AT + TICK_MS, gap_of(&host, MIN_GAP_MS)));
        assert!(!book.skips_fetch(
            &host_key(),
            READ_AT + INTERVAL_MS,
            gap_of(&host, MIN_GAP_MS)
        ));
    }

    #[test]
    fn cached_snapshots_reads_without_mutating_or_dropping_live_entries() {
        let book = UsageBook::default();
        assert!(book.cached_snapshots(READ_AT).is_empty());
        let r = row("signed_in");
        book.record(&r, read(22.0, false), READ_AT);
        book.record(&r, failure(), READ_AT + MINUTE);
        let kept = book.cached_snapshots(READ_AT + MINUTE * 10);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].windows.len(), 1);

        let expired_copy = book.cached_snapshots(READ_AT + KEPT_MS + 1);
        assert_eq!(expired_copy.len(), 1);
        assert!(expired_copy[0].windows.is_empty());
        // Original entry stays untouched until refresher sweeps/expires it.
        assert_eq!(book.entries().len(), 1);
    }

    #[tokio::test]
    async fn join_bounded_runs_provider_refreshes_in_parallel_and_bounds_stalled_providers() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        // 3 providers taking 90ms each must complete together in parallel well under a 220ms budget
        // (sequential execution would require >= 270ms and drop the 3rd provider).
        let completed = Arc::new(AtomicUsize::new(0));
        let start = Instant::now();
        super::join_bounded(
            vec!["claude", "codex", "antigravity"],
            Duration::from_millis(220),
            |_provider| {
                let completed = Arc::clone(&completed);
                async move {
                    tokio::time::sleep(Duration::from_millis(90)).await;
                    completed.fetch_add(1, Ordering::SeqCst);
                }
            },
        )
        .await;
        assert_eq!(completed.load(Ordering::SeqCst), 3);
        assert!(
            start.elapsed() < Duration::from_millis(220),
            "expected parallel completion under 220ms, took {:?}",
            start.elapsed()
        );

        // One stalled provider must not block fast providers or exceed the bounded timeout.
        let fast_done = Arc::new(AtomicUsize::new(0));
        let start_stalled = Instant::now();
        super::join_bounded(
            vec![
                ("claude", 25u64),
                ("codex", 25u64),
                ("antigravity", 5_000u64),
            ],
            Duration::from_millis(160),
            |(_provider, delay_ms)| {
                let fast_done = Arc::clone(&fast_done);
                async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    fast_done.fetch_add(1, Ordering::SeqCst);
                }
            },
        )
        .await;
        assert_eq!(fast_done.load(Ordering::SeqCst), 2);
        assert!(
            start_stalled.elapsed() < Duration::from_millis(450),
            "stalled provider should be bounded by timeout, took {:?}",
            start_stalled.elapsed()
        );
    }
}
