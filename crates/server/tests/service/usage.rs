//! `usage.list` and `usage.refresh` (decision 0154, owner ruling of 2026-11-28) on a throwaway profile, from fake logs in
//! the accounts' folders. No setting gates them; a signed-out account is never read, and a failed read backs off. Every
//! test here holds [`serial`]: the official endpoint tests point `claude` and `codex` at fake origins, which would send
//! these accounts to them.

use std::fs;
use std::path::Path;

use massorca_client::{Client, Subscription};
use massorca_core_agents::paths::valid_account_home;
use massorca_core_store::{AgentAccountRow, Store};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{self, AccountsRemoveParams};
use massorca_protocol::methods::config;
use massorca_protocol::methods::events::ChangeEvent;
use massorca_protocol::methods::usage::{
    self, Collection, TOPIC_USAGE_CHANGED, UsageList, UsageParams, UsageState, WindowKind,
};
use serde_json::json;
use tokio::time::timeout;

use super::common::{REPLY_WAIT, connect, profile, remote_code, start, stop, temp_home};

pub(super) use super::usage_official::serial;

pub(super) const CLAUDE: &str = "0195c0de-0000-7000-8000-0000000000c1";
pub(super) const CODEX: &str = "0195c0de-0000-7000-8000-0000000000c2";
const OTHER: &str = "0195c0de-0000-7000-8000-0000000000c3";
const MINUTE_MS: i64 = 60_000;

fn insert_account(home: &Path, kind: &str, id: &str, created_at: i64) {
    insert_account_in(home, kind, id, created_at, "signed_in");
}

pub(super) fn insert_account_in(home: &Path, kind: &str, id: &str, created_at: i64, state: &str) {
    let store = Store::open(profile(home, "default").store_path()).unwrap();
    store
        .insert_agent_account(&AgentAccountRow {
            id: id.to_owned(),
            kind: kind.to_owned(),
            label: format!("{kind} work"),
            created_at,
            identity: None,
            state: state.to_owned(),
            origin: "import".to_owned(),
        })
        .unwrap();
}

fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).unwrap().to_string()
}

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn write_log(path: &Path, lines: &[serde_json::Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

/// Fake logs: one Claude reply of 150 tokens ten minutes ago, and one Codex record at 40% of its 5-hour limit.
pub(super) fn write_fixtures(home: &Path) {
    let profile_dir = profile(home, "default").dir().to_path_buf();
    let claude = valid_account_home(&profile_dir, "claude", CLAUDE).unwrap();
    write_log(
        &claude.join("projects").join("-fake").join("s.jsonl"),
        &[json!({
            "type": "assistant", "timestamp": iso(now() - 10 * MINUTE_MS), "requestId": "req_1",
            "message": { "id": "msg_1", "content": [],
                         "usage": { "input_tokens": 100, "output_tokens": 50 } }
        })],
    );
    let codex = valid_account_home(&profile_dir, "codex", CODEX).unwrap();
    write_log(
        &codex
            .join("sessions")
            .join("2026")
            .join("11")
            .join("26")
            .join("rollout-a.jsonl"),
        &[json!({
            "timestamp": iso(now() - MINUTE_MS), "type": "event_msg",
            "payload": { "type": "token_count", "rate_limits": {
                "primary": { "used_percent": 40.0, "window_minutes": 300, "resets_in_seconds": 3600 }
            } }
        })],
    );
}

pub(super) async fn call(client: &Client, method: &str, params: &UsageParams) -> UsageList {
    client.call(method, params).await.unwrap()
}

/// Waits for a `usage.changed` event with `id`, skipping every other event.
async fn changed(events: &mut Subscription, id: &str) {
    timeout(REPLY_WAIT, async {
        loop {
            let event: ChangeEvent = events.next_as().await.unwrap().unwrap();
            if event.topic == TOPIC_USAGE_CHANGED && event.id == id {
                return;
            }
        }
    })
    .await
    .expect("the usage change is announced");
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_is_on_with_no_setting_and_an_account_without_logs_has_no_data() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    for method in [usage::LIST, usage::REFRESH] {
        let answer = call(&client, method, &UsageParams::default()).await;
        assert_eq!(answer, UsageList::on(Vec::new()), "{method}");
    }
    // The old switch is gone: setting it is refused as an unknown key.
    let set = client
        .call::<_, serde_json::Value>(
            config::SET,
            &json!({ "owner": "core", "key": "usage.enabled", "value": true }),
        )
        .await;
    let refused = set.expect_err("usage.enabled is no longer a setting");
    assert_eq!(remote_code(&refused), codes::CONFIG_UNKNOWN_KEY);
    insert_account(home.path(), "claude", CLAUDE, 1);
    let answer = call(&client, usage::REFRESH, &UsageParams::default()).await;
    assert_eq!(answer.accounts[0].state, UsageState::NoData);
    assert!(answer.accounts[0].windows.is_empty());
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn readings_come_from_the_logs_are_cached_and_announced() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let mut events = client.subscribe_events().await.unwrap();
    // The logs come first: the refresher's first sweep can land at any moment, and an account it sees before its log is
    // there is cached as no data until the next fetch is due.
    write_fixtures(home.path());
    insert_account(home.path(), "claude", CLAUDE, 1);
    insert_account(home.path(), "codex", CODEX, 2);
    insert_account(home.path(), "gentle-shell", OTHER, 3);

    let refreshed = call(&client, usage::REFRESH, &UsageParams::default()).await;
    changed(&mut events, &format!("claude/{CLAUDE}")).await;
    assert_eq!(refreshed.collection, Collection::On);
    let kinds: Vec<_> = refreshed.accounts.iter().map(|row| &row.kind).collect();
    assert_eq!(kinds, ["claude", "codex"], "only kinds with a reader");

    let claude = &refreshed.accounts[0];
    assert_eq!(claude.state, UsageState::Ok, "{claude:?}");
    assert_eq!(claude.label, "claude work");
    assert_eq!(claude.windows[0].window, WindowKind::Session);
    assert_eq!(claude.windows[0].tokens, Some(150));
    let codex = &refreshed.accounts[1];
    assert_eq!(codex.state, UsageState::Ok, "{codex:?}");
    assert_eq!(codex.windows[0].used_percent, Some(40.0));
    let fetched = claude.fetched_at_ms.expect("a fetch time");
    assert!(claude.next_fetch_at_ms.is_some_and(|next| next > fetched));

    // A read answers the cache, and a refresh right after the last fetch does not read again.
    let only_claude = UsageParams {
        account: Some(CLAUDE.to_owned()),
        ..UsageParams::default()
    };
    let listed = call(&client, usage::LIST, &only_claude).await;
    assert_eq!(listed.accounts.len(), 1);
    assert_eq!(listed.accounts[0].fetched_at_ms, Some(fetched));
    let again = call(&client, usage::REFRESH, &only_claude).await;
    assert_eq!(again.accounts[0].fetched_at_ms, Some(fetched), "no refetch");

    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_the_host_does_not_know_is_refused() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    insert_account(home.path(), "claude", CLAUDE, 1);
    let unknown = "0195c0de-0000-7000-8000-0000000000ff";
    for params in [
        json!({ "account": unknown }),
        json!({ "kind": "claude", "account": unknown }),
        json!({ "kind": "codex", "account": CLAUDE }),
    ] {
        for method in [usage::LIST, usage::REFRESH] {
            let error = client
                .call::<_, UsageList>(method, &params)
                .await
                .expect_err("an unknown account is refused");
            assert_eq!(
                remote_code(&error),
                codes::REQUEST_INVALID_PARAMS,
                "{method} {params}"
            );
        }
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_out_account_is_never_read() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    insert_account_in(home.path(), "claude", CLAUDE, 1, "needs_sign_in");
    insert_account_in(home.path(), "codex", CODEX, 2, "not_set_up");
    // Its logs are there, so a read would find figures.
    write_fixtures(home.path());

    for method in [usage::REFRESH, usage::LIST, usage::REFRESH] {
        let answer = call(&client, method, &UsageParams::default()).await;
        assert_eq!(answer.collection, Collection::On);
        assert_eq!(answer.accounts.len(), 2, "{method}");
        for account in &answer.accounts {
            assert_eq!(account.state, UsageState::SignedOut, "{method} {account:?}");
            assert!(account.windows.is_empty(), "{account:?}");
            assert_eq!(account.fetched_at_ms, None, "never read: {account:?}");
            assert_eq!(account.next_fetch_at_ms, None, "nothing due: {account:?}");
        }
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_read_backs_off_but_a_manual_refresh_retries_immediately() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    // An id that is not an account id makes the read fail without touching any folder.
    insert_account(home.path(), "claude", "not-an-account-id", 1);

    let failed = call(&client, usage::REFRESH, &UsageParams::default()).await;
    let account = &failed.accounts[0];
    assert_eq!(account.state, UsageState::Error, "{account:?}");
    assert!(account.error.is_some());
    let fetched = account.fetched_at_ms.expect("a fetch time");
    let next = account.next_fetch_at_ms.expect("a next fetch");
    assert_eq!(
        next - fetched,
        2 * MINUTE_MS,
        "one failure doubles the minute for background sweeps"
    );
    // Sleep briefly so the retry timestamp advances strictly past `fetched`, still well inside the 2-min backoff.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let again = call(&client, usage::REFRESH, &UsageParams::default()).await;
    let retried_at = again.accounts[0]
        .fetched_at_ms
        .expect("a refreshed fetch time");
    assert!(
        retried_at > fetched,
        "an explicit manual refresh retries a failed account without waiting out the backoff: {retried_at} vs {fetched}"
    );
    assert_eq!(
        again.accounts[0]
            .next_fetch_at_ms
            .expect("a backed-off next fetch")
            - retried_at,
        4 * MINUTE_MS,
        "the second failure doubles the background backoff again"
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ok_reading_says_when_its_windows_were_read() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_fixtures(home.path());
    insert_account(home.path(), "claude", CLAUDE, 1);

    let refreshed = call(&client, usage::REFRESH, &UsageParams::default()).await;
    let claude = &refreshed.accounts[0];
    assert_eq!(claude.state, UsageState::Ok, "{claude:?}");
    assert!(claude.windows_read_at_ms.is_some(), "{claude:?}");
    assert_eq!(claude.windows_read_at_ms, claude.fetched_at_ms);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_an_account_drops_its_reading_and_the_service_says_so() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let mut events = client.subscribe_events().await.unwrap();
    write_fixtures(home.path());
    insert_account(home.path(), "claude", CLAUDE, 1);
    call(&client, usage::REFRESH, &UsageParams::default()).await;
    changed(&mut events, &format!("claude/{CLAUDE}")).await;

    let removal = AccountsRemoveParams {
        kind: "claude".to_owned(),
        account: CLAUDE.to_owned(),
    };
    let _: serde_json::Value = client
        .call(agents::ACCOUNTS_REMOVE, &removal)
        .await
        .unwrap();
    // The removal wakes the refresher, which drops the account's reading and announces the drop.
    changed(&mut events, &format!("claude/{CLAUDE}")).await;
    let claude_only = UsageParams {
        kind: Some("claude".to_owned()),
        ..UsageParams::default()
    };
    assert!(
        call(&client, usage::LIST, &claude_only)
            .await
            .accounts
            .is_empty()
    );
    stop(running).await;
}
