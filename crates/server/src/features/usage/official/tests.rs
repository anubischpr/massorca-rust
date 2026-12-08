//! The request to a fake loopback vendor endpoint: each test points its own fake kind at its own port, so tests never
//! share an override and never reach a real vendor host.

use std::fs;
use std::net::TcpListener;

use massorca_core_agents::paths::valid_account_home;
use massorca_core_agents::vendor_endpoint::{check_url, test_hooks};
use massorca_core_store::{AgentAccountRow, now_ms};
use zeroize::Zeroizing;

use super::super::Reading;
use super::super::fake_endpoint::{Captured, Fake, reply};
use super::super::host;
use super::{
    ConsumeFailure, Header, UNAUTHORIZED, consume_codex_reset_credit, epoch_ms, get, read,
};

const TOKEN: &str = "fake-token-official-7c1e";

fn headers() -> Vec<Header> {
    vec![
        ("Authorization", Zeroizing::new(format!("Bearer {TOKEN}"))),
        (
            "anthropic-beta",
            Zeroizing::new("oauth-2025-04-20".to_owned()),
        ),
    ]
}

/// GETs `/usage` on `fake` as the fake kind `kind`.
fn get_from(kind: &str, fake: &Fake) -> Result<Vec<u8>, String> {
    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    let _override = test_hooks::override_origin(kind, &fake.origin);
    let url = check_url(kind, &format!("{}/usage", fake.origin)).expect("the fake origin passes");
    get(&url, &headers())
}

#[test]
fn a_2xx_answer_gives_its_body_and_the_request_carries_the_headers() {
    let fake = Fake::serve(reply("200 OK", "", br#"{"five_hour":{}}"#));
    let body = get_from("fake-usage-ok", &fake).expect("an answer");
    assert_eq!(body, br#"{"five_hour":{}}"#);
    let heads = fake.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(head.starts_with("get /usage http/1.1\r\n"), "{head}");
    assert!(
        head.contains(&format!("authorization: bearer {TOKEN}")),
        "{head}"
    );
    assert!(head.contains("anthropic-beta: oauth-2025-04-20"), "{head}");
}

#[test]
fn a_redirect_is_a_failure_and_is_never_followed() {
    let elsewhere = Fake::serve(reply("200 OK", "", b"{}"));
    let fake = Fake::serve(reply(
        "302 Found",
        &format!("Location: {}/stolen\r\n", elsewhere.origin),
        b"",
    ));
    let error = get_from("fake-usage-redirect", &fake).unwrap_err();
    assert!(error.contains("redirect (HTTP 302)"), "{error}");
    assert!(
        elsewhere.heads().is_empty(),
        "the redirect was not followed"
    );
}

#[test]
fn a_429_and_other_statuses_are_failures_that_never_repeat_the_body() {
    let limited = Fake::serve(reply(
        "429 Too Many Requests",
        "Retry-After: 60\r\n",
        b"slow down",
    ));
    let error = get_from("fake-usage-429", &limited).unwrap_err();
    assert!(error.contains("HTTP 429"), "{error}");
    let broken = Fake::serve(reply("500 Internal Server Error", "", TOKEN.as_bytes()));
    let error = get_from("fake-usage-500", &broken).unwrap_err();
    assert!(error.contains("HTTP 500"), "{error}");
    assert!(!error.contains(TOKEN), "{error}");
}

#[test]
fn a_401_is_the_refused_sign_in_and_never_repeats_the_body() {
    let refused = Fake::serve(reply("401 Unauthorized", "", TOKEN.as_bytes()));
    let error = get_from("fake-usage-401", &refused).unwrap_err();
    assert_eq!(error, UNAUTHORIZED);
    let forbidden = Fake::serve(reply("403 Forbidden", "", b"user:profile"));
    let error = get_from("fake-usage-403", &forbidden).unwrap_err();
    assert!(
        error.contains("HTTP 403"),
        "a 403 is another failure: {error}"
    );
}

#[test]
fn an_answer_over_one_mebibyte_is_a_failure() {
    let fake = Fake::serve(reply("200 OK", "", &vec![b' '; 1024 * 1024 + 1]));
    let error = get_from("fake-usage-big", &fake).unwrap_err();
    assert!(error.contains("over 1 MiB"), "{error}");
}

#[test]
fn an_endpoint_that_does_not_answer_is_a_failure_without_the_client_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let kind = "fake-usage-closed";
    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    let _override = test_hooks::override_origin(kind, &origin);
    let url = check_url(kind, &format!("{origin}/usage")).unwrap();
    let error = get(&url, &headers()).unwrap_err();
    assert_eq!(error, "the vendor's usage endpoint could not be reached");
}

/// A test build has nowhere to send a kind's credential without a fake origin: the official URL passes the check, but
/// the request refuses before any network.
#[test]
fn a_kind_without_a_fake_origin_refuses_before_any_network() {
    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    for (kind, url) in [
        ("claude", "https://api.anthropic.com/api/oauth/usage"),
        ("codex", "https://chatgpt.com/backend-api/wham/usage"),
    ] {
        let checked = check_url(kind, url).expect("the official URL passes the check");
        let error = get(&checked, &headers()).unwrap_err();
        assert_eq!(
            error, "the vendor's usage endpoint is not reachable from this build",
            "{kind}"
        );
    }
}

#[test]
fn the_token_is_in_no_error_and_no_log_line() {
    let captured = Captured::default();
    let _log_lock = crate::features::usage::fake_endpoint::log_capture_lock();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let errors = tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        tracing::info!("log-capture-is-wired");
        let mut errors = Vec::new();
        for (index, status) in ["302 Found", "429 Too Many Requests", "401 Unauthorized"]
            .into_iter()
            .enumerate()
        {
            let fake = Fake::serve(reply(status, "", TOKEN.as_bytes()));
            errors.push(get_from(&format!("fake-usage-log-{index}"), &fake).unwrap_err());
        }
        errors
    });
    let logs = captured.text();
    assert!(
        logs.contains("log-capture-is-wired"),
        "the capture is wired"
    );
    assert!(!logs.contains(TOKEN), "{logs}");
    for error in errors {
        assert!(!error.contains(TOKEN), "{error}");
    }
}

#[test]
fn an_epoch_number_above_1e10_is_milliseconds_and_below_is_seconds() {
    assert_eq!(epoch_ms(1_795_964_400.0), Some(1_795_964_400_000));
    assert_eq!(epoch_ms(1_795_964_400_500.0), Some(1_795_964_400_500));
    assert_eq!(epoch_ms(f64::NAN), None);
    assert_eq!(epoch_ms(-1.0), None);
}

const CLAUDE_ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000b1";
const PLAN_MARKER: &str = "zqxplan-marker-7f3a";
const CLAUDE_TOKEN: &str = "fake-claude-token-plan";
const CLAUDE_ANSWER: &[u8] = br#"{"five_hour":{"utilization":3.0}}"#;

/// The credential file of a claude account whose subscription type is `subscription` (a JSON value), and no other
/// subscription key.
fn claude_file(subscription: Option<&str>) -> String {
    let plan = subscription.map_or_else(String::new, |value| {
        format!(r#","subscriptionType":{value}"#)
    });
    format!(
        r#"{{"claudeAiOauth":{{"accessToken":"{CLAUDE_TOKEN}","refreshToken":"fake-refresh","scopes":["user:inference"]{plan}}}}}"#
    )
}

/// Reads the one claude account of a fresh profile whose credential file is `file`, through the fake endpoint `fake`.
fn read_claude(file: &str, fake: &Fake) -> Option<Result<Reading, super::Failure>> {
    let profile = tempfile::tempdir().expect("a temporary folder");
    let store = massorca_core_store::Store::open_in_memory().expect("an in-memory store");
    store
        .insert_agent_account(&AgentAccountRow {
            id: CLAUDE_ACCOUNT.to_owned(),
            kind: "claude".to_owned(),
            label: "account".to_owned(),
            created_at: now_ms(),
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .expect("the account is stored");
    let home = valid_account_home(profile.path(), "claude", CLAUDE_ACCOUNT).expect("a valid home");
    fs::create_dir_all(&home).expect("the account home");
    fs::write(home.join(".credentials.json"), file).expect("the credential file");
    let agents = host::test_agents_with_store(profile.path(), store);
    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    let _override = test_hooks::override_origin("claude", &fake.origin);
    read(&agents, "claude", CLAUDE_ACCOUNT, None, 0)
}

#[test]
fn the_subscription_type_of_the_claude_file_is_the_plan_shown() {
    let fake = Fake::serve(reply("200 OK", "", CLAUDE_ANSWER));
    let reading = read_claude(&claude_file(Some(r#""max""#)), &fake)
        .expect("a claude read")
        .expect("a reading");
    assert_eq!(reading.plan.as_deref(), Some("max"));
}

#[test]
fn a_claude_file_with_no_or_empty_subscription_type_shows_no_plan() {
    for subscription in [None, Some(r#""""#), Some("null")] {
        let fake = Fake::serve(reply("200 OK", "", CLAUDE_ANSWER));
        let reading = read_claude(&claude_file(subscription), &fake)
            .expect("a claude read")
            .expect("a reading");
        assert_eq!(reading.plan, None, "{subscription:?}");
    }
}

#[test]
fn the_subscription_type_is_in_no_log_line() {
    let captured = Captured::default();
    let _log_lock = crate::features::usage::fake_endpoint::log_capture_lock();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let fake = Fake::serve(reply("200 OK", "", CLAUDE_ANSWER));
    let file = claude_file(Some(&format!(r#""{PLAN_MARKER}""#)));
    let reading = tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        tracing::info!("log-capture-is-wired");
        read_claude(&file, &fake)
    });
    let logs = captured.text();
    assert!(
        logs.contains("log-capture-is-wired"),
        "the capture is wired"
    );
    let reading = reading.expect("a claude read").expect("a reading");
    assert_eq!(
        reading.plan.as_deref(),
        Some(PLAN_MARKER),
        "the value reached the reading"
    );
    assert!(!logs.contains(PLAN_MARKER), "{logs}");
    assert!(!logs.contains(CLAUDE_TOKEN), "{logs}");
}

#[test]
fn consume_codex_reset_credit_posts_with_headers_and_never_leaks_token() {
    const CODEX_ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000b2";
    const CODEX_TOKEN: &str = "fake-codex-consume-token";
    const CODEX_ACCOUNT_ID: &str = "fake-codex-acct-id";

    let profile = tempfile::tempdir().expect("a temporary folder");
    let store = massorca_core_store::Store::open_in_memory().expect("an in-memory store");
    store
        .insert_agent_account(&AgentAccountRow {
            id: CODEX_ACCOUNT.to_owned(),
            kind: "codex".to_owned(),
            label: "work".to_owned(),
            created_at: now_ms(),
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .expect("the account is stored");
    let home = valid_account_home(profile.path(), "codex", CODEX_ACCOUNT).expect("a valid home");
    fs::create_dir_all(&home).expect("the account home");
    fs::write(
        home.join("auth.json"),
        serde_json::json!({
            "tokens": { "access_token": CODEX_TOKEN, "account_id": CODEX_ACCOUNT_ID }
        })
        .to_string(),
    )
    .expect("auth.json");
    let agents = host::test_agents_with_store(profile.path(), store);

    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    // Without override, refuses before any network.
    assert!(matches!(
        consume_codex_reset_credit(&agents, CODEX_ACCOUNT, 0),
        Err(ConsumeFailure::Other(ref msg)) if msg.contains("not reachable")
    ));

    let fake = Fake::serve(reply(
        "200 OK",
        "",
        br#"{"rate_limit_reset_credits":{"available_count":1}}"#,
    ));
    let _override = test_hooks::override_origin("codex", &fake.origin);
    let remaining = consume_codex_reset_credit(&agents, CODEX_ACCOUNT, 0).expect("consumed");
    assert_eq!(remaining, Some(1));
    let heads = fake.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(
        head.starts_with("post /backend-api/wham/rate-limit-reset-credits/consume http/1.1\r\n"),
        "{head}"
    );
    assert!(
        head.contains(&format!("authorization: bearer {CODEX_TOKEN}")),
        "{head}"
    );
    assert!(
        head.contains(&format!("chatgpt-account-id: {CODEX_ACCOUNT_ID}\r\n")),
        "{head}"
    );
    assert!(head.contains("user-agent: codex-cli\r\n"), "{head}");
    assert!(
        head.contains("content-type: application/json\r\n"),
        "{head}"
    );

    let conflict = Fake::serve(reply("409 Conflict", "", CODEX_TOKEN.as_bytes()));
    drop(_override);
    let _override = test_hooks::override_origin("codex", &conflict.origin);
    let err = consume_codex_reset_credit(&agents, CODEX_ACCOUNT, 0).unwrap_err();
    assert!(
        matches!(err, ConsumeFailure::Refused(ref msg) if msg.contains("HTTP 409") && !msg.contains(CODEX_TOKEN)),
        "{err:?}"
    );
}
