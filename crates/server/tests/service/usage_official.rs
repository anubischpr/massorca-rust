//! The vendors' official usage endpoints (decisions 0154 and 0176, amendments of 2026-11-29), on fake loopback origins
//! with fake tokens in throwaway account homes. No test here, or anywhere in this binary, reaches a real vendor host: a
//! test build connects only to an overridden origin.
//!
//! The override is one global per kind, so every test that points a kind at a fake origin, and every usage test that
//! reads `claude` or `codex` accounts, holds [`serial`]. Other tests of this binary may still have their accounts read
//! against a fake origin while one is set; each test here counts only the requests that carry its own token.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use massorca_core_agents::paths::valid_account_home;
use massorca_core_agents::vendor_endpoint::test_hooks;
use massorca_protocol::codes;
use massorca_protocol::methods::events::ChangeEvent;
use massorca_protocol::methods::usage::{
    self, AccountUsage, CodexResetCreditParams, ExtraUsage, TOPIC_USAGE_CHANGED, UsageParams,
    UsageSource, UsageState, WindowKind,
};
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};

use super::common::{connect, profile, start, stop, temp_home};
use super::usage::{CLAUDE, CODEX, call, insert_account_in, write_fixtures};

/// Held by every test that sets a vendor override or reads `claude` or `codex` usage.
static SERIAL: AsyncMutex<()> = AsyncMutex::const_new(());

pub(super) async fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().await
}

const CLAUDE_TOKEN: &str = "fake-token-claude-usage-5d2a";
const CODEX_TOKEN: &str = "fake-token-codex-usage-91b4";
const CODEX_ACCOUNT_ID: &str = "fake-account-id-codex";

/// A fake vendor on a loopback port: it answers each request with the current reply and keeps each request's head.
struct FakeVendor {
    origin: String,
    reply: Arc<Mutex<Vec<u8>>>,
    heads: Arc<Mutex<Vec<String>>>,
}

impl FakeVendor {
    fn start(reply: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let origin = format!("http://{}", listener.local_addr().expect("its address"));
        let reply = Arc::new(Mutex::new(reply));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let (answer, seen) = (Arc::clone(&reply), Arc::clone(&heads));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut head = Vec::new();
                let mut byte = [0_u8; 1];
                while !head.ends_with(b"\r\n\r\n") && head.len() < 65_536 {
                    match stream.read(&mut byte) {
                        Ok(1) => head.push(byte[0]),
                        _ => break,
                    }
                }
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(String::from_utf8_lossy(&head).into_owned());
                let reply = answer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let _ = stream.write_all(&reply);
            }
        });
        Self {
            origin,
            reply,
            heads,
        }
    }

    fn answer(&self, reply: Vec<u8>) {
        *self.reply.lock().unwrap_or_else(PoisonError::into_inner) = reply;
    }

    /// The heads of the requests that carried `token`, lowercased.
    fn requests_with(&self, token: &str) -> Vec<String> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|head| head.to_ascii_lowercase())
            .filter(|head| head.contains(&token.to_ascii_lowercase()))
            .collect()
    }
}

fn reply(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Writes a fake credential file named `file` holding `text` in the home of `account` of `kind`.
fn write_credential(home: &Path, kind: &str, account: &str, file: &str, text: &str) {
    let profile_dir = profile(home, "default").dir().to_path_buf();
    let account_home = valid_account_home(&profile_dir, kind, account).unwrap();
    fs::create_dir_all(&account_home).unwrap();
    fs::write(account_home.join(file), text).unwrap();
}

fn write_claude_credential(home: &Path) {
    let text =
        json!({ "claudeAiOauth": { "accessToken": CLAUDE_TOKEN, "refreshToken": "fake-refresh" } });
    write_credential(
        home,
        "claude",
        CLAUDE,
        ".credentials.json",
        &text.to_string(),
    );
}

fn claude_answer() -> String {
    json!({
        "five_hour": { "utilization": 42.0, "resets_at": "2026-11-29T15:00:00+00:00" },
        "seven_day": { "utilization": 101.5, "resets_at": 1_795_964_400 },
        "seven_day_fable": { "utilization": 3.0 },
        "spend": { "used": { "amount_minor": 1240, "currency": "USD" },
                   "limit": { "amount_minor": 5000, "currency": "USD" } }
    })
    .to_string()
}

async fn refresh_one(client: &massorca_client::Client) -> AccountUsage {
    let answer = call(client, usage::REFRESH, &UsageParams::default()).await;
    assert_eq!(answer.accounts.len(), 1, "{answer:?}");
    answer.accounts.into_iter().next().unwrap()
}

// In every test the credential and logs are written before the account row exists: the refresher sweeps on its first
// tick and on a newly seen account, and a sweep that lands between the two caches a reading for a full interval.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_account_is_read_from_its_official_endpoint() {
    let _serial = serial().await;
    let vendor = FakeVendor::start(reply("200 OK", &claude_answer()));
    let _fake = test_hooks::override_origin("claude", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_claude_credential(home.path());
    insert_account_in(home.path(), "claude", CLAUDE, 1, "signed_in");

    let claude = refresh_one(&client).await;
    assert_eq!(claude.state, UsageState::Ok, "{claude:?}");
    assert_eq!(claude.source, UsageSource::OfficialApi);
    assert_eq!(claude.error, None);
    let windows: Vec<_> = claude
        .windows
        .iter()
        .map(|window| (window.window, window.name.as_deref(), window.used_percent))
        .collect();
    assert_eq!(
        windows,
        [
            (WindowKind::Session, None, Some(42.0)),
            (WindowKind::Weekly, None, Some(101.5)),
            (WindowKind::Weekly, Some("Fable"), Some(3.0)),
        ]
    );
    assert!(claude.windows[1].limited, "over 100 is kept and limited");
    assert_eq!(claude.windows[1].resets_at_ms, Some(1_795_964_400_000));
    assert_eq!(
        claude.extra_usage,
        Some(ExtraUsage {
            currency: "USD".to_owned(),
            exponent: 2,
            spent_minor: Some(1240),
            limit_minor: Some(5000),
            balance_minor: None,
        })
    );
    assert_eq!(claude.windows_read_at_ms, claude.fetched_at_ms);

    let requests = vendor.requests_with(CLAUDE_TOKEN);
    assert_eq!(requests.len(), 1, "one request: {requests:?}");
    let head = &requests[0];
    assert!(
        head.starts_with("get /api/oauth/usage http/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains(&format!(
        "authorization: bearer {}",
        CLAUDE_TOKEN.to_ascii_lowercase()
    )));
    assert!(
        head.contains("anthropic-beta: oauth-2025-04-20\r\n"),
        "{head}"
    );
    assert!(head.contains("user-agent: claude-code/"), "{head}");
    assert!(
        !head.contains("fake-refresh"),
        "only the access token is sent"
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_failure_falls_back_to_the_logs_with_the_error_set() {
    let _serial = serial().await;
    // The body repeats the token: the error must not.
    let vendor = FakeVendor::start(reply("500 Internal Server Error", CLAUDE_TOKEN));
    let _fake = test_hooks::override_origin("claude", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_claude_credential(home.path());
    write_fixtures(home.path());
    insert_account_in(home.path(), "claude", CLAUDE, 1, "signed_in");

    let claude = refresh_one(&client).await;
    assert_eq!(claude.state, UsageState::Error, "{claude:?}");
    assert_eq!(claude.source, UsageSource::LocalLogs);
    assert_eq!(claude.windows[0].tokens, Some(150), "the logs' reading");
    let error = claude.error.as_deref().expect("an error");
    assert!(error.contains("HTTP 500"), "{error}");
    assert!(!error.contains(CLAUDE_TOKEN), "{error}");
    let fetched = claude.fetched_at_ms.unwrap();
    assert_eq!(
        claude.next_fetch_at_ms,
        Some(fetched + 2 * 60_000),
        "the failure backs off"
    );
    assert_eq!(vendor.requests_with(CLAUDE_TOKEN).len(), 1);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_credential_falls_back_to_the_logs() {
    let _serial = serial().await;
    let vendor = FakeVendor::start(reply("200 OK", &claude_answer()));
    let _fake = test_hooks::override_origin("claude", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_fixtures(home.path());
    insert_account_in(home.path(), "claude", CLAUDE, 1, "signed_in");

    let claude = refresh_one(&client).await;
    assert_eq!(claude.state, UsageState::Error, "{claude:?}");
    assert_eq!(claude.source, UsageSource::LocalLogs);
    assert_eq!(claude.windows[0].tokens, Some(150));
    assert_eq!(
        claude.error.as_deref(),
        Some("the account's credential could not be read")
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_failure_keeps_the_last_endpoint_reading() {
    let _serial = serial().await;
    let vendor = FakeVendor::start(reply("200 OK", &claude_answer()));
    let _fake = test_hooks::override_origin("claude", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_claude_credential(home.path());
    write_fixtures(home.path());
    insert_account_in(home.path(), "claude", CLAUDE, 1, "signed_in");

    let good = refresh_one(&client).await;
    assert_eq!(good.state, UsageState::Ok, "{good:?}");
    vendor.answer(reply("429 Too Many Requests", "{}"));
    // Past the 5 s refresh gap; the last read worked, so nothing else holds the refresh back.
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let kept = refresh_one(&client).await;
    assert_eq!(kept.state, UsageState::Error, "{kept:?}");
    assert!(
        kept.error
            .as_deref()
            .is_some_and(|error| error.contains("HTTP 429"))
    );
    assert_eq!(
        kept.source,
        UsageSource::OfficialApi,
        "the endpoint's reading is kept"
    );
    assert_eq!(kept.windows, good.windows);
    assert_eq!(kept.extra_usage, good.extra_usage);
    assert_eq!(kept.windows_read_at_ms, good.windows_read_at_ms);
    assert_eq!(vendor.requests_with(CLAUDE_TOKEN).len(), 2);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_out_account_sends_no_request() {
    let _serial = serial().await;
    let vendor = FakeVendor::start(reply("200 OK", &claude_answer()));
    let _fake = test_hooks::override_origin("claude", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_claude_credential(home.path());
    insert_account_in(home.path(), "claude", CLAUDE, 1, "needs_sign_in");

    for method in [usage::REFRESH, usage::LIST, usage::REFRESH] {
        let answer = call(&client, method, &UsageParams::default()).await;
        assert_eq!(answer.accounts[0].state, UsageState::SignedOut, "{method}");
    }
    assert!(vendor.requests_with(CLAUDE_TOKEN).is_empty());
    stop(running).await;
}

/// With test hooks built in and no fake origin, a signed-in account with a credential is read from its logs as before:
/// nothing is sent, so no service test reaches a real vendor host.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_fake_origin_a_test_build_reads_the_logs_and_sends_nothing() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_claude_credential(home.path());
    write_fixtures(home.path());
    insert_account_in(home.path(), "claude", CLAUDE, 1, "signed_in");

    let claude = refresh_one(&client).await;
    assert_eq!(claude.state, UsageState::Ok, "{claude:?}");
    assert_eq!(claude.source, UsageSource::LocalLogs);
    assert_eq!(claude.error, None);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_account_is_read_from_its_official_endpoint_with_its_account_id() {
    let _serial = serial().await;
    let answer = json!({
        "plan_type": "plus",
        "rate_limit": {
            "primary_window": { "used_percent": 104.0, "limit_window_seconds": 604_800, "reset_at": 1_796_000_000 },
            "secondary_window": { "used_percent": 12.5, "limit_window_seconds": 18_000, "reset_at": 1_795_964_400 }
        },
        "rate_limit_reset_credits": { "available_count": 0 }
    });
    let vendor = FakeVendor::start(reply("200 OK", &answer.to_string()));
    let _fake = test_hooks::override_origin("codex", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let file = json!({ "tokens": {
        "access_token": CODEX_TOKEN, "refresh_token": "fake-refresh", "account_id": CODEX_ACCOUNT_ID
    } });
    write_credential(home.path(), "codex", CODEX, "auth.json", &file.to_string());
    insert_account_in(home.path(), "codex", CODEX, 1, "signed_in");

    let codex = refresh_one(&client).await;
    assert_eq!(codex.state, UsageState::Ok, "{codex:?}");
    assert_eq!(codex.source, UsageSource::OfficialApi);
    assert_eq!(codex.plan.as_deref(), Some("plus"));
    assert_eq!(codex.reset_credits_available, Some(0), "zero is an answer");
    let windows: Vec<_> = codex
        .windows
        .iter()
        .map(|window| (window.window, window.window_minutes, window.used_percent))
        .collect();
    assert_eq!(
        windows,
        [
            (WindowKind::Session, Some(300), Some(12.5)),
            (WindowKind::Weekly, Some(10_080), Some(104.0)),
        ],
        "classed by length, not by position"
    );
    assert_eq!(codex.windows[0].resets_at_ms, Some(1_795_964_400_000));

    let requests = vendor.requests_with(CODEX_TOKEN);
    assert_eq!(requests.len(), 1, "one request: {requests:?}");
    let head = &requests[0];
    assert!(
        head.starts_with("get /backend-api/wham/usage http/1.1\r\n"),
        "{head}"
    );
    assert!(
        head.contains(&format!("chatgpt-account-id: {CODEX_ACCOUNT_ID}\r\n")),
        "{head}"
    );
    assert!(head.contains("user-agent: codex-cli\r\n"), "{head}");
    assert!(
        !head.contains("fake-refresh"),
        "only the access token is sent"
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_answer_without_a_plan_type_falls_back_to_the_logs() {
    let _serial = serial().await;
    let vendor = FakeVendor::start(reply("200 OK", r#"{"rate_limit":{}}"#));
    let _fake = test_hooks::override_origin("codex", &vendor.origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    write_fixtures(home.path());
    insert_account_in(home.path(), "codex", CODEX, 1, "signed_in");
    let file = json!({ "tokens": { "access_token": CODEX_TOKEN } });
    write_credential(home.path(), "codex", CODEX, "auth.json", &file.to_string());

    let codex = refresh_one(&client).await;
    assert_eq!(codex.state, UsageState::Error, "{codex:?}");
    assert_eq!(codex.source, UsageSource::LocalLogs);
    assert_eq!(
        codex.windows[0].used_percent,
        Some(40.0),
        "the logs' reading"
    );
    assert_eq!(codex.plan, None);
    let error = codex.error.as_deref().expect("an error");
    assert!(!error.contains(CODEX_TOKEN), "{error}");
    let requests = vendor.requests_with(CODEX_TOKEN);
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0].contains("chatgpt-account-id"),
        "no account id, no header"
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_reset_credit_spend_requires_confirm_checks_cache_and_updates_usage() {
    let _serial = serial().await;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let consume_reply = Arc::new(Mutex::new(reply(
        "200 OK",
        r#"{"rate_limit_reset_credits":{"available_count":1}}"#,
    )));
    let usage_body = json!({
        "plan_type": "plus",
        "rate_limit": {
            "primary_window": { "used_percent": 100.0, "limit_window_seconds": 18_000, "reset_at": 1_795_964_400 }
        },
        "rate_limit_reset_credits": { "available_count": 2 }
    })
    .to_string();
    let seen = Arc::clone(&requests);
    let consume = Arc::clone(&consume_reply);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") && head.len() < 65_536 {
                match stream.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => break,
                }
            }
            let head_str = String::from_utf8_lossy(&head).into_owned();
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(head_str.clone());
            let first = head_str.lines().next().unwrap_or_default();
            let resp =
                if first.starts_with("POST /backend-api/wham/rate-limit-reset-credits/consume") {
                    consume
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                } else {
                    reply("200 OK", &usage_body)
                };
            let _ = stream.write_all(&resp);
        }
    });

    let _fake = test_hooks::override_origin("codex", &origin);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let mut events = client.subscribe_events().await.unwrap();

    let file = json!({ "tokens": {
        "access_token": CODEX_TOKEN, "refresh_token": "fake-refresh", "account_id": CODEX_ACCOUNT_ID
    } });
    write_credential(home.path(), "codex", CODEX, "auth.json", &file.to_string());
    insert_account_in(home.path(), "codex", CODEX, 1, "signed_in");
    insert_account_in(home.path(), "claude", CLAUDE, 2, "signed_in");
    massorca_core_store::Store::open(profile(home.path(), "default").store_path())
        .unwrap()
        .set_active_agent_account("codex", CODEX)
        .unwrap();

    // Refresh usage first so UsageBook caches reset_credits_available = 2.
    let listed = call(
        &client,
        usage::REFRESH,
        &UsageParams {
            kind: Some("codex".to_owned()),
            account: Some(CODEX.to_owned()),
        },
    )
    .await;
    assert_eq!(listed.accounts[0].reset_credits_available, Some(2));

    // Confirm=false without dry_run is refused with 0 POSTs.
    let err = client
        .usage_codex_reset_credit(&CodexResetCreditParams {
            account: None,
            confirm: false,
            dry_run: false,
        })
        .await
        .unwrap_err();
    assert_eq!(
        super::common::remote_code(&err),
        codes::REQUEST_INVALID_PARAMS
    );

    // Non-codex account is refused with 0 POSTs.
    let err = client
        .usage_codex_reset_credit(&CodexResetCreditParams {
            account: Some(CLAUDE.to_owned()),
            confirm: true,
            dry_run: false,
        })
        .await
        .unwrap_err();
    assert_eq!(
        super::common::remote_code(&err),
        codes::REQUEST_INVALID_PARAMS
    );

    // Dry run succeeds without spending and sends 0 POSTs.
    let preview = client
        .usage_codex_reset_credit(&CodexResetCreditParams {
            account: None,
            confirm: true,
            dry_run: true,
        })
        .await
        .expect("dry-run succeeds");
    assert!(preview.dry_run);
    assert!(!preview.spent);
    assert_eq!(preview.account, CODEX);
    assert_eq!(preview.reset_credits_available, Some(2));

    let post_count = || {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|h| h.starts_with("POST "))
            .count()
    };
    assert_eq!(post_count(), 0);

    // Real spend with confirm=true sends 1 POST and updates cached count + publishes event.
    let spent = client
        .usage_codex_reset_credit(&CodexResetCreditParams {
            account: None,
            confirm: true,
            dry_run: false,
        })
        .await
        .expect("spend succeeds");
    assert!(spent.spent);
    assert!(!spent.dry_run);
    assert_eq!(spent.account, CODEX);
    assert_eq!(spent.reset_credits_available, Some(1));
    assert_eq!(post_count(), 1);

    let after = call(
        &client,
        usage::LIST,
        &UsageParams {
            kind: Some("codex".to_owned()),
            account: Some(CODEX.to_owned()),
        },
    )
    .await;
    assert_eq!(after.accounts[0].reset_credits_available, Some(1));

    // Verify usage.changed event was published for codex/<CODEX>.
    let mut saw_event = false;
    for _ in 0..10 {
        let ev: ChangeEvent = tokio::time::timeout(Duration::from_secs(2), events.next_as())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if ev.topic == TOPIC_USAGE_CHANGED && ev.id == format!("codex/{CODEX}") {
            saw_event = true;
            break;
        }
    }
    assert!(saw_event, "expected usage.changed event");

    // Next spend hits 0 on vendor -> 409 Conflict, never leaks token.
    *consume_reply.lock().unwrap() = reply("409 Conflict", CODEX_TOKEN);
    let err = client
        .usage_codex_reset_credit(&CodexResetCreditParams {
            account: Some(CODEX.to_owned()),
            confirm: true,
            dry_run: false,
        })
        .await
        .unwrap_err();
    assert!(!err.to_string().contains(CODEX_TOKEN));
    assert_eq!(post_count(), 2);

    stop(running).await;
}
