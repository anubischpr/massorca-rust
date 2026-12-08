//! Automatic quota-headroom routing (`auto-route/1`, decision 0247) for `agent.delegate` and opt-in `team.delegate`.
//!
//! Routes strictly by cached `usage/1` remaining quota headroom without triggering extra polling or bypassing rate
//! limits: worst of `5h` (`Session`) and `weekly` (`Weekly`) windows, falling back to `30d` (`Monthly`) when neither
//! exists; stale, absent, or unusable readings score 60% with `stale_fallback: true`; candidates at `>= 90%` utilized
//! are ineligible (`agent.no_eligible_agent` when none remain); ties break by parent kind, `agents.default_kind`, then
//! alphabetical kind id (and bot competence/name for `team.delegate`).

use std::cmp::Ordering;

use massorca_core_agents::Agents;
use massorca_core_store::{BotRow, Store};
use massorca_protocol::methods::agents::{
    AgentDelegateParams, AutoRouteCandidate, AutoRouteDecision,
};
use massorca_protocol::methods::usage::{
    AccountUsage, HOST_ACCOUNT, UsageState, UsageWindow, WindowKind,
};
use massorca_protocol::{ErrorBody, codes};

use super::usage::{KEPT_LIMITED_MS, KEPT_MS};

/// Candidates at or above this utilization percentage (<= 10% remaining headroom) are ineligible.
pub(super) const CUTOFF_UTILIZATION_PCT: f64 = 90.0;
/// Utilization percentage assigned to stale, absent, or unusable readings.
pub(super) const STALE_FALLBACK_UTILIZATION_PCT: f64 = 60.0;

const KIND_SETTING: &str = "agents.default_kind";
const LEGACY_KIND_SETTING: &str = "agents.default";
const DEFAULT_KIND: &str = "claude";

/// An eligible startable kind and the resolved account id `start_session` uses for it (`None` when host/no-account).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KindCandidate {
    pub(super) kind: String,
    pub(super) account: Option<String>,
}

/// A teammate bot candidate for opt-in `team.delegate --auto`.
#[derive(Debug, Clone)]
pub(super) struct BotCandidate {
    pub(super) bot: BotRow,
    pub(super) account: Option<String>,
    pub(super) competence_matches: usize,
}

#[derive(Debug, Clone)]
struct Score {
    utilization_pct: f64,
    window: Option<String>,
    stale_fallback: bool,
    detail: String,
}

#[derive(Debug, Clone)]
struct ScoredCandidate {
    kind: String,
    bot_name: Option<String>,
    bot_row: Option<BotRow>,
    competence_matches: usize,
    utilization_pct: f64,
    window: Option<String>,
    stale_fallback: bool,
    eligible: bool,
    reason: Option<String>,
    detail: String,
}

impl ScoredCandidate {
    fn into_wire(self) -> AutoRouteCandidate {
        AutoRouteCandidate {
            kind: self.kind,
            bot: self.bot_name,
            utilization_pct: self.utilization_pct,
            window: self.window,
            stale_fallback: self.stale_fallback,
            eligible: self.eligible,
            reason: self.reason,
        }
    }
}

/// Reads `agents.default_kind` (falling back to legacy `agents.default`, then `claude`).
pub(super) fn default_kind(store: &Store) -> Result<String, ErrorBody> {
    for key in [KIND_SETTING, LEGACY_KIND_SETTING] {
        let stored = store
            .get_setting("core", key)
            .map_err(|error| ErrorBody::new(codes::INTERNAL, error.to_string()))?;
        if let Some(kind) = stored
            .and_then(|json| serde_json::from_str::<String>(&json).ok())
            .map(|kind| kind.trim().to_owned())
            .filter(|kind| !kind.is_empty())
        {
            return Ok(kind);
        }
    }
    Ok(DEFAULT_KIND.to_owned())
}

/// Computes the automatic routing decision for `agent.delegate --auto` from cached `UsageBook` snapshots.
pub(super) fn route_agent_delegate(
    agents: &Agents,
    store: &Store,
    params: &AgentDelegateParams,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<AutoRouteDecision, ErrorBody> {
    let pool = agents.delegable_kinds(params).map_err(ErrorBody::from)?;
    let default = default_kind(store)?;
    let candidates: Vec<KindCandidate> = pool
        .candidates
        .into_iter()
        .map(|entry| KindCandidate {
            kind: entry.kind,
            account: entry.account,
        })
        .collect();
    decide_for_kinds(&candidates, &pool.parent_kind, &default, snapshots, now_ms)
}

/// Computes the automatic routing decision for `team.delegate --auto` among startable teammate bots.
pub(super) fn route_team_delegate(
    candidates: &[BotCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<(BotRow, AutoRouteDecision), ErrorBody> {
    decide_for_bots(candidates, parent_kind, default_kind, snapshots, now_ms)
}

/// Formats a single-line run note recording the routing decision.
pub(super) fn decision_note(decision: &AutoRouteDecision) -> String {
    format!(
        "Auto-routed to {} ({})",
        decision.chosen_kind, decision.reason
    )
}

/// Pure routing decision over candidate agent kinds.
pub(super) fn decide_for_kinds(
    candidates: &[KindCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<AutoRouteDecision, ErrorBody> {
    let scored: Vec<ScoredCandidate> = candidates
        .iter()
        .map(|candidate| {
            let usage =
                lookup_account_usage(snapshots, &candidate.kind, candidate.account.as_deref());
            build_scored(
                candidate.kind.clone(),
                None,
                None,
                0,
                score_usage(usage, now_ms),
            )
        })
        .collect();
    let (winner, decision) = select_winner(scored, parent_kind, default_kind, false)?;
    let _ = winner;
    Ok(decision)
}

/// Pure routing decision over candidate teammate bots.
pub(super) fn decide_for_bots(
    candidates: &[BotCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<(BotRow, AutoRouteDecision), ErrorBody> {
    let scored: Vec<ScoredCandidate> = candidates
        .iter()
        .map(|candidate| {
            let usage =
                lookup_account_usage(snapshots, &candidate.bot.kind, candidate.account.as_deref());
            build_scored(
                candidate.bot.kind.clone(),
                Some(candidate.bot.name.clone()),
                Some(candidate.bot.clone()),
                candidate.competence_matches,
                score_usage(usage, now_ms),
            )
        })
        .collect();
    let (winner, decision) = select_winner(scored, parent_kind, default_kind, true)?;
    let bot = winner.bot_row.expect("bot candidate always carries BotRow");
    Ok((bot, decision))
}

fn build_scored(
    kind: String,
    bot_name: Option<String>,
    bot_row: Option<BotRow>,
    competence_matches: usize,
    score: Score,
) -> ScoredCandidate {
    let eligible = score.utilization_pct < CUTOFF_UTILIZATION_PCT;
    let reason = if eligible {
        score.stale_fallback.then(|| score.detail.clone())
    } else {
        Some(format!(
            "{} ({:.1}% meets or exceeds {:.1}% cutoff)",
            score.detail, score.utilization_pct, CUTOFF_UTILIZATION_PCT
        ))
    };
    ScoredCandidate {
        kind,
        bot_name,
        bot_row,
        competence_matches,
        utilization_pct: score.utilization_pct,
        window: score.window,
        stale_fallback: score.stale_fallback,
        eligible,
        reason,
        detail: score.detail,
    }
}

fn select_winner(
    scored: Vec<ScoredCandidate>,
    parent_kind: &str,
    default_kind: &str,
    with_bots: bool,
) -> Result<(ScoredCandidate, AutoRouteDecision), ErrorBody> {
    let mut eligible: Vec<ScoredCandidate> = Vec::new();
    let mut ineligible: Vec<ScoredCandidate> = Vec::new();
    for item in scored {
        if item.eligible {
            eligible.push(item);
        } else {
            ineligible.push(item);
        }
    }
    eligible.sort_by(|a, b| cmp_candidates(a, b, parent_kind, default_kind));
    ineligible.sort_by(|a, b| cmp_candidates(a, b, parent_kind, default_kind));

    if eligible.is_empty() {
        return Err(no_eligible_agent_error(ineligible));
    }

    let winner = eligible[0].clone();
    let tie_break_used = detect_tie_break(&eligible, &winner, parent_kind, default_kind, with_bots);
    let reason = build_reason(&winner, tie_break_used.as_deref());

    let mut all_candidates = eligible;
    all_candidates.extend(ineligible);
    let candidates = all_candidates
        .into_iter()
        .map(ScoredCandidate::into_wire)
        .collect();

    let decision = AutoRouteDecision {
        chosen_kind: winner.kind.clone(),
        utilization_pct: winner.utilization_pct,
        window: winner.window.clone(),
        stale_fallback: winner.stale_fallback,
        tie_break_used,
        reason,
        candidates,
    };
    Ok((winner, decision))
}

fn cmp_candidates(
    a: &ScoredCandidate,
    b: &ScoredCandidate,
    parent_kind: &str,
    default_kind: &str,
) -> Ordering {
    a.utilization_pct
        .total_cmp(&b.utilization_pct)
        .then_with(|| (a.kind != parent_kind).cmp(&(b.kind != parent_kind)))
        .then_with(|| (a.kind != default_kind).cmp(&(b.kind != default_kind)))
        .then_with(|| a.kind.cmp(&b.kind))
        .then_with(|| b.competence_matches.cmp(&a.competence_matches))
        .then_with(|| a.bot_name.cmp(&b.bot_name))
}

fn detect_tie_break(
    sorted_eligible: &[ScoredCandidate],
    winner: &ScoredCandidate,
    parent_kind: &str,
    default_kind: &str,
    with_bots: bool,
) -> Option<String> {
    let tied: Vec<&ScoredCandidate> = sorted_eligible
        .iter()
        .skip(1)
        .filter(|other| other.utilization_pct.total_cmp(&winner.utilization_pct) == Ordering::Equal)
        .collect();
    if tied.is_empty() {
        return None;
    }
    if with_bots && tied.iter().all(|other| other.kind == winner.kind) {
        if tied
            .iter()
            .any(|other| other.competence_matches < winner.competence_matches)
        {
            return Some("competence".to_owned());
        }
        return Some("bot_name".to_owned());
    }
    if winner.kind == parent_kind && tied.iter().any(|other| other.kind != parent_kind) {
        return Some("parent_kind".to_owned());
    }
    if winner.kind == default_kind && tied.iter().any(|other| other.kind != default_kind) {
        return Some("default_kind".to_owned());
    }
    Some("alphabetical".to_owned())
}

fn build_reason(winner: &ScoredCandidate, tie_break: Option<&str>) -> String {
    let base = if let Some(bot) = &winner.bot_name {
        format!("bot {bot} ({}) scored {}", winner.kind, winner.detail)
    } else {
        winner.detail.clone()
    };
    match tie_break {
        Some(rule) => format!("{base}; tie broken by {rule}"),
        None => base,
    }
}

fn no_eligible_agent_error(ineligible: Vec<ScoredCandidate>) -> ErrorBody {
    let message = if ineligible.is_empty() {
        "no eligible agent kind is available for automatic routing".to_owned()
    } else {
        format!(
            "every eligible agent kind is at or above {:.0}% quota utilization; automatic routing refused rather than exceeding the guard",
            CUTOFF_UTILIZATION_PCT
        )
    };
    let wire: Vec<AutoRouteCandidate> = ineligible
        .into_iter()
        .map(ScoredCandidate::into_wire)
        .collect();
    let mut error = ErrorBody::new(codes::AGENT_NO_ELIGIBLE_AGENT, message);
    error.data = Some(serde_json::json!({
        "cutoff_pct": CUTOFF_UTILIZATION_PCT,
        "candidates": wire,
    }));
    error
}

/// Finds the cached `AccountUsage` for `(kind, account)`, falling back to `HOST_ACCOUNT` when `account` is `None`.
pub(super) fn lookup_account_usage<'a>(
    snapshots: &'a [AccountUsage],
    kind: &str,
    account: Option<&str>,
) -> Option<&'a AccountUsage> {
    let target = account.unwrap_or(HOST_ACCOUNT);
    snapshots
        .iter()
        .find(|usage| usage.kind == kind && usage.account == target)
}

/// Scores a single cached `AccountUsage` according to Q5 rules.
fn score_usage(usage: Option<&AccountUsage>, now_ms: i64) -> Score {
    let Some(usage) = usage else {
        return fallback_score("no cached usage reading; using 60.0% absent fallback");
    };
    match usage.state {
        UsageState::Ok => {
            if is_stale(usage, now_ms) {
                return fallback_score("cached usage reading is stale; using 60.0% fallback");
            }
            match extract_window_pct(&usage.windows) {
                Some((pct, window)) => Score {
                    utilization_pct: pct,
                    window: Some(window.to_owned()),
                    stale_fallback: false,
                    detail: format!("{pct:.1}% {window} utilized"),
                },
                None => fallback_score(
                    "cached usage reading has no 5h, weekly, or 30d window; using 60.0% fallback",
                ),
            }
        }
        UsageState::Error | UsageState::Refreshing => {
            let recent = usage
                .windows_read_at_ms
                .is_some_and(|read| now_ms - read <= kept_limit_ms(usage));
            if recent && let Some((pct, window)) = extract_window_pct(&usage.windows) {
                return Score {
                    utilization_pct: pct,
                    window: Some(window.to_owned()),
                    stale_fallback: false,
                    detail: format!("{pct:.1}% {window} utilized (recent kept reading)"),
                };
            }
            fallback_score(
                "usage reading is in error without a usable recent reading; using 60.0% fallback",
            )
        }
        UsageState::Pending
        | UsageState::NoData
        | UsageState::SignedOut
        | UsageState::UpdateRequired
        | UsageState::KeyRefused
        | UsageState::Unknown => fallback_score(format!(
            "usage reading is {}; using 60.0% fallback",
            state_label(usage.state)
        )),
    }
}

fn fallback_score(detail: impl Into<String>) -> Score {
    Score {
        utilization_pct: STALE_FALLBACK_UTILIZATION_PCT,
        window: None,
        stale_fallback: true,
        detail: detail.into(),
    }
}

fn kept_limit_ms(usage: &AccountUsage) -> i64 {
    if usage.windows.iter().any(|window| window.limited) {
        KEPT_LIMITED_MS
    } else {
        KEPT_MS
    }
}

fn is_stale(usage: &AccountUsage, now_ms: i64) -> bool {
    let Some(read_at) = usage.windows_read_at_ms.or(usage.fetched_at_ms) else {
        return false;
    };
    now_ms - read_at > kept_limit_ms(usage)
}

fn state_label(state: UsageState) -> &'static str {
    match state {
        UsageState::Pending => "pending",
        UsageState::Ok => "ok",
        UsageState::NoData => "no_data",
        UsageState::Error => "error",
        UsageState::SignedOut => "signed_out",
        UsageState::Refreshing => "refreshing",
        UsageState::UpdateRequired => "update_required",
        UsageState::KeyRefused => "key_refused",
        UsageState::Unknown => "unknown",
    }
}

/// Extracts worst utilization from `5h` (`Session`) and `weekly` (`Weekly`); if neither exists, falls back to `30d`
/// (`Monthly`).
fn extract_window_pct(windows: &[UsageWindow]) -> Option<(f64, &'static str)> {
    let short_or_weekly = windows
        .iter()
        .filter_map(|window| {
            let label = match window.window {
                WindowKind::Session => "5h",
                WindowKind::Weekly => "weekly",
                WindowKind::Monthly | WindowKind::Unknown => return None,
            };
            window_pct(window).map(|pct| (pct, label))
        })
        .max_by(|(a, _), (b, _)| a.total_cmp(b));
    if short_or_weekly.is_some() {
        return short_or_weekly;
    }
    windows
        .iter()
        .filter_map(|window| {
            if window.window != WindowKind::Monthly {
                return None;
            }
            window_pct(window).map(|pct| (pct, "30d"))
        })
        .max_by(|(a, _), (b, _)| a.total_cmp(b))
}

fn window_pct(window: &UsageWindow) -> Option<f64> {
    let finite = window
        .used_percent
        .filter(|pct| pct.is_finite())
        .map(|pct| pct.max(0.0));
    if window.limited {
        Some(finite.unwrap_or(100.0).max(100.0))
    } else {
        finite
    }
}

#[cfg(test)]
mod tests;
