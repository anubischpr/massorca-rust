//! CLI integration tests for `massorca usage codex-reset-credit` (decision 0253, Q6).
//!
//! Covers help output (Codex only; no OpenCode or Devin commands), mandatory `--confirm`,
//! `--dry-run` preview without spending, loopback HTTP mock spend, cached usage updates, and
//! non-spending refusals.

mod harness;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use harness::{Sandbox, single_document, stdout_text, with_json};
use massorca_core_agents::paths::valid_account_home;
use massorca_core_agents::vendor_endpoint::test_hooks;
use massorca_core_store::{AgentAccountRow, Store};
use massorca_profile::Profile;
use massorca_protocol::codes;
use massorca_server::{RunningService, Service, ServiceConfig};
use serde_json::json;

const CODEX_ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000d1";
const CLAUDE_ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000c1";
const CODEX_TOKEN: &str = "fake-cli-codex-token-98a2";
const CODEX_ACCOUNT_ID: &str = "fake-cli-codex-acct-12f4";

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
struct MockReply {
    status: String,
    body: String,
}

struct MockVendor {
    origin: String,
    requests: Arc<Mutex<Vec<String>>>,
    usage_reply: Arc<Mutex<MockReply>>,
    consume_reply: Arc<Mutex<MockReply>>,
}

impl MockVendor {
    fn start(usage_body: String, consume_body: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback mock");
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let usage_reply = Arc::new(Mutex::new(MockReply {
            status: "200 OK".to_owned(),
            body: usage_body,
        }));
        let consume_reply = Arc::new(Mutex::new(MockReply {
            status: "200 OK".to_owned(),
            body: consume_body,
        }));
        let (seen, usage, consume) = (
            Arc::clone(&requests),
            Arc::clone(&usage_reply),
            Arc::clone(&consume_reply),
        );
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = Vec::new();
                let mut byte = [0_u8; 1];
                while !buf.ends_with(b"\r\n\r\n") && buf.len() < 65_536 {
                    match stream.read(&mut byte) {
                        Ok(1) => buf.push(byte[0]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let content_len = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0_u8; content_len.min(65_536)];
                if !body.is_empty() {
                    let _ = stream.read_exact(&mut body);
                }
                let captured = format!("{head}{}", String::from_utf8_lossy(&body));
                let first_line = head.lines().next().unwrap_or_default();
                let chosen = if first_line
                    .starts_with("POST /backend-api/wham/rate-limit-reset-credits/consume")
                {
                    consume
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                } else {
                    usage.lock().unwrap_or_else(PoisonError::into_inner).clone()
                };
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(captured);
                let response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    chosen.status,
                    chosen.body.len(),
                    chosen.body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            origin,
            requests,
            usage_reply,
            consume_reply,
        }
    }

    fn set_usage(&self, status: &str, body: &str) {
        *self
            .usage_reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = MockReply {
            status: status.to_owned(),
            body: body.to_owned(),
        };
    }

    fn set_consume(&self, status: &str, body: &str) {
        *self
            .consume_reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = MockReply {
            status: status.to_owned(),
            body: body.to_owned(),
        };
    }

    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn post_requests(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter(|req| req.starts_with("POST "))
            .collect()
    }
}

fn usage_payload(available_count: u32) -> String {
    json!({
        "plan_type": "plus",
        "rate_limit": {
            "primary_window": { "used_percent": 100.0, "limit_window_seconds": 18_000, "reset_at": 1_795_964_400 },
            "secondary_window": { "used_percent": 50.0, "limit_window_seconds": 604_800, "reset_at": 1_796_000_000 }
        },
        "rate_limit_reset_credits": { "available_count": available_count }
    })
    .to_string()
}

fn start_in_process_service(
    sandbox: &Sandbox,
    profile_name: &str,
) -> (tokio::runtime::Runtime, RunningService) {
    sandbox.prepare_profile(profile_name);
    sandbox.track(profile_name);
    let profile = Profile::resolve_with(
        Some(sandbox.home().to_path_buf()),
        Some(profile_name.to_owned()),
        |_| None,
    )
    .expect("resolve profile");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let running = runtime
        .block_on(Service::start(ServiceConfig {
            profile,
            server_name: "massorca-test".to_owned(),
            server_version: "0.0.0-test".to_owned(),
        }))
        .expect("start service");
    (runtime, running)
}

fn stop_in_process_service(runtime: tokio::runtime::Runtime, running: RunningService) {
    running.shutdown_handle().shutdown();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), running.wait())
            .await
            .expect("service stops in time")
            .expect("service stops cleanly");
    });
}

fn seed_codex_account(sandbox: &Sandbox, profile_name: &str, state: &str, active: bool) {
    let profile_dir = sandbox.profile_dir(profile_name);
    let store = Store::open(profile_dir.join("store.sqlite3")).expect("open store");
    store
        .insert_agent_account(&AgentAccountRow {
            id: CODEX_ACCOUNT.to_owned(),
            kind: "codex".to_owned(),
            label: "work-codex".to_owned(),
            created_at: 1,
            identity: Some("work@example.invalid".to_owned()),
            state: state.to_owned(),
            origin: "import".to_owned(),
        })
        .expect("insert codex account");
    if active {
        store
            .set_active_agent_account("codex", CODEX_ACCOUNT)
            .expect("activate codex account");
    }
    let account_home =
        valid_account_home(&profile_dir, "codex", CODEX_ACCOUNT).expect("valid home");
    fs::create_dir_all(&account_home).expect("create account home");
    fs::write(
        account_home.join("auth.json"),
        json!({
            "tokens": {
                "access_token": CODEX_TOKEN,
                "refresh_token": "fake-refresh",
                "account_id": CODEX_ACCOUNT_ID
            }
        })
        .to_string(),
    )
    .expect("write auth.json");
}

fn seed_claude_account(sandbox: &Sandbox, profile_name: &str) {
    let profile_dir = sandbox.profile_dir(profile_name);
    let store = Store::open(profile_dir.join("store.sqlite3")).expect("open store");
    store
        .insert_agent_account(&AgentAccountRow {
            id: CLAUDE_ACCOUNT.to_owned(),
            kind: "claude".to_owned(),
            label: "work-claude".to_owned(),
            created_at: 2,
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .expect("insert claude account");
}

#[test]
fn help_lists_codex_reset_credit_and_excludes_opencode_and_devin() {
    let sandbox = Sandbox::new();
    let usage_help = stdout_text(&sandbox.run("p", &["usage", "--help"]).success());
    assert!(usage_help.contains("codex-reset-credit"), "{usage_help}");
    assert!(
        !usage_help.to_ascii_lowercase().contains("opencode")
            && !usage_help.to_ascii_lowercase().contains("devin"),
        "Q6 forbids opencode/devin commands: {usage_help}"
    );

    let spend_help = stdout_text(
        &sandbox
            .run("p", &["usage", "codex-reset-credit", "--help"])
            .success(),
    );
    assert!(spend_help.contains("--confirm"), "{spend_help}");
    assert!(spend_help.contains("--dry-run"), "{spend_help}");
    assert!(spend_help.contains("--account"), "{spend_help}");
}

#[test]
fn without_confirm_refuses_clearly_and_makes_no_http_requests() {
    let _serial = serial();
    let vendor = MockVendor::start(
        usage_payload(2),
        r#"{"rate_limit_reset_credits":{"available_count":1}}"#.to_owned(),
    );
    let _override = test_hooks::override_origin("codex", &vendor.origin);
    let sandbox = Sandbox::new();
    let (runtime, running) = start_in_process_service(&sandbox, "p");
    seed_codex_account(&sandbox, "p", "signed_in", true);

    let refused = sandbox
        .run(
            "p",
            &with_json(&["--no-autostart", "usage", "codex-reset-credit"]),
        )
        .code(1);
    let doc = single_document(&refused);
    assert_eq!(doc["ok"], false, "{doc}");
    assert_eq!(doc["error"]["code"], "usage.confirmation_required", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("--confirm"), "{message}");
    assert!(message.contains("nothing was spent"), "{message}");

    let text_refused = sandbox
        .run("p", &["--no-autostart", "usage", "codex-reset-credit"])
        .code(1);
    let stderr = String::from_utf8_lossy(&text_refused.get_output().stderr);
    assert!(stderr.contains("--confirm"), "{stderr}");
    assert!(stderr.contains("nothing was spent"), "{stderr}");
    assert!(
        vendor.post_requests().is_empty(),
        "zero POSTs without --confirm"
    );

    stop_in_process_service(runtime, running);
}

#[test]
fn dry_run_previews_without_spending_and_confirm_spends_via_loopback_mock() {
    let _serial = serial();
    let vendor = MockVendor::start(
        usage_payload(2),
        r#"{"rate_limit_reset_credits":{"available_count":1}}"#.to_owned(),
    );
    let _override = test_hooks::override_origin("codex", &vendor.origin);
    let sandbox = Sandbox::new();
    let (runtime, running) = start_in_process_service(&sandbox, "p");
    seed_codex_account(&sandbox, "p", "signed_in", true);

    // Populate UsageBook cache via `usage --refresh`.
    let refreshed = sandbox.json_ok("p", &["--no-autostart", "usage", "--refresh"]);
    assert_eq!(
        refreshed["accounts"][0]["reset_credits_available"], 2,
        "{refreshed}"
    );

    // Dry-run works both alone and even if combined with --confirm, never sending POST /consume.
    for args in [
        &["--no-autostart", "usage", "codex-reset-credit", "--dry-run"][..],
        &[
            "--no-autostart",
            "usage",
            "codex-reset-credit",
            "--confirm",
            "--dry-run",
        ][..],
    ] {
        let dry = sandbox.json_ok("p", args);
        assert_eq!(dry["spent"], false, "{dry}");
        assert_eq!(dry["dry_run"], true, "{dry}");
        assert_eq!(dry["account"], CODEX_ACCOUNT, "{dry}");
        assert_eq!(dry["reset_credits_available"], 2, "{dry}");
        assert!(vendor.post_requests().is_empty());
    }
    let dry_text = stdout_text(
        &sandbox
            .run(
                "p",
                &["--no-autostart", "usage", "codex-reset-credit", "--dry-run"],
            )
            .success(),
    );
    assert!(
        dry_text.contains("no Codex reset credit was spent"),
        "{dry_text}"
    );
    assert!(
        dry_text.contains("reset credits available: 2"),
        "{dry_text}"
    );

    // Confirm spends 1 credit against the loopback mock and updates cached usage.
    let spent = sandbox.json_ok(
        "p",
        &["--no-autostart", "usage", "codex-reset-credit", "--confirm"],
    );
    assert_eq!(spent["spent"], true, "{spent}");
    assert_eq!(spent["dry_run"], false, "{spent}");
    assert_eq!(spent["account"], CODEX_ACCOUNT, "{spent}");
    assert_eq!(spent["label"], "work-codex", "{spent}");
    assert_eq!(spent["reset_credits_available"], 1, "{spent}");

    let posts = vendor.post_requests();
    assert_eq!(posts.len(), 1, "expected 1 POST: {posts:?}");
    let req = &posts[0];
    let lower = req.to_ascii_lowercase();
    assert!(
        lower.starts_with("post /backend-api/wham/rate-limit-reset-credits/consume http/1.1\r\n"),
        "{req}"
    );
    assert!(
        lower.contains(&format!(
            "authorization: bearer {}",
            CODEX_TOKEN.to_ascii_lowercase()
        )),
        "{req}"
    );
    assert!(
        lower.contains(&format!(
            "chatgpt-account-id: {}",
            CODEX_ACCOUNT_ID.to_ascii_lowercase()
        )),
        "{req}"
    );
    assert!(lower.contains("user-agent: codex-cli\r\n"), "{req}");
    assert!(req.ends_with("{}"), "{req}");
    assert!(!spent.to_string().contains(CODEX_TOKEN));

    // Cached `usage` immediately reflects 1 remaining credit.
    let cached = sandbox.json_ok("p", &["--no-autostart", "usage", "--kind", "codex"]);
    assert_eq!(
        cached["accounts"][0]["reset_credits_available"], 1,
        "{cached}"
    );

    stop_in_process_service(runtime, running);
}

#[test]
fn refusals_for_non_codex_signed_out_zero_credits_and_vendor_errors_never_spend() {
    let _serial = serial();
    let vendor = MockVendor::start(
        usage_payload(0),
        r#"{"rate_limit_reset_credits":{"available_count":0}}"#.to_owned(),
    );
    let _override = test_hooks::override_origin("codex", &vendor.origin);
    let sandbox = Sandbox::new();
    let (runtime, running) = start_in_process_service(&sandbox, "p");

    // 1. No active codex account yet -> refused.
    let missing = sandbox
        .run(
            "p",
            &with_json(&["--no-autostart", "usage", "codex-reset-credit", "--confirm"]),
        )
        .code(1);
    assert_eq!(
        single_document(&missing)["error"]["code"],
        codes::AGENT_ACCOUNT_NOT_FOUND
    );

    // 2. Non-codex (claude) account -> refused without POST.
    seed_claude_account(&sandbox, "p");
    let non_codex = sandbox
        .run(
            "p",
            &with_json(&[
                "--no-autostart",
                "usage",
                "codex-reset-credit",
                "--account",
                CLAUDE_ACCOUNT,
                "--confirm",
            ]),
        )
        .code(1);
    let doc = single_document(&non_codex);
    assert_eq!(doc["error"]["code"], codes::REQUEST_INVALID_PARAMS, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("not codex")
    );

    // 3. Signed-out codex account -> refused without POST.
    seed_codex_account(&sandbox, "p", "needs_sign_in", true);
    let signed_out = sandbox
        .run(
            "p",
            &with_json(&["--no-autostart", "usage", "codex-reset-credit", "--confirm"]),
        )
        .code(1);
    assert_eq!(
        single_document(&signed_out)["error"]["code"],
        codes::AGENT_CREDENTIALS_INVALID
    );
    assert!(vendor.post_requests().is_empty());

    // 4. Signed-in codex account with cached 0 credits -> refused locally without POST.
    let store = Store::open(sandbox.profile_dir("p").join("store.sqlite3")).unwrap();
    store
        .set_agent_account_check(CODEX_ACCOUNT, "signed_in", None)
        .unwrap();
    let refreshed = sandbox.json_ok("p", &["--no-autostart", "usage", "--refresh"]);
    assert_eq!(
        refreshed["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "codex")
            .unwrap()["reset_credits_available"],
        0
    );
    let zero = sandbox
        .run(
            "p",
            &with_json(&["--no-autostart", "usage", "codex-reset-credit", "--confirm"]),
        )
        .code(1);
    let doc = single_document(&zero);
    assert_eq!(doc["error"]["code"], codes::REQUEST_INVALID_PARAMS, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("0 reset credits"),
        "{doc}"
    );
    assert!(
        vendor.post_requests().is_empty(),
        "zero POSTs when cached 0"
    );

    // 5. When vendor shows 1 credit after refresh, a 409/401 refusal from vendor never leaks token.
    vendor.set_usage("200 OK", &usage_payload(1));
    vendor.set_consume("401 Unauthorized", CODEX_TOKEN);
    std::thread::sleep(Duration::from_millis(5_500));
    sandbox.json_ok("p", &["--no-autostart", "usage", "--refresh"]);

    let rejected = sandbox
        .run(
            "p",
            &with_json(&["--no-autostart", "usage", "codex-reset-credit", "--confirm"]),
        )
        .code(1);
    let doc = single_document(&rejected);
    assert_eq!(
        doc["error"]["code"],
        codes::AGENT_CREDENTIALS_INVALID,
        "{doc}"
    );
    assert!(!doc.to_string().contains(CODEX_TOKEN), "{doc}");
    assert_eq!(vendor.post_requests().len(), 1);

    stop_in_process_service(runtime, running);
}
