//! Gentle Shell's read against a fake loopback gateway, with a fake key source: no test reads the real home or the real
//! environment, and none reaches the real gateway. The override is one global for `gentle-shell`, so these tests take
//! a lock.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;

use massorca_core_agents::usual_key::KeySource;
use massorca_core_agents::vendor_endpoint::test_hooks;
use massorca_core_agents::{Agents, built_ins};
use massorca_protocol::methods::usage::{UsageSource, UsageState, WindowKind};
use serde_json::{Value, json};

use super::super::fake_endpoint::{Captured, Fake, reply};
use super::super::host::{self, Ctx, HostRead, gateway_lock};
use super::super::{Outcome, Reading};
use super::{BAD_COUNT, key_names, read};

const KEY: &str = "fake-nan-key-5d2a";

/// A fake gateway answering `body` as JSON.
fn fake_json(body: &Value) -> Fake {
    Fake::serve(reply("200 OK", "", body.to_string().as_bytes()))
}

/// A key source holding only `NAN_API_KEY`, or nothing.
fn keys(key: Option<&'static str>) -> KeySource {
    let vars: HashMap<&'static str, OsString> = key
        .map(|key| ("NAN_API_KEY", OsString::from(key)))
        .into_iter()
        .collect();
    KeySource::new(move |name| vars.get(name).cloned(), None)
}

/// A reader's context for Gentle Shell over `agents`, with the key source `keys` and no key refused yet.
fn ctx(agents: &Agents, profile: &Path, keys: KeySource) -> Ctx {
    Ctx {
        decl: built_ins()
            .into_iter()
            .find(|decl| decl.id == "gentle-shell")
            .expect("the gentle-shell declaration"),
        program: None,
        profile_dir: profile.to_path_buf(),
        agents: agents.clone(),
        refused: None,
        keys,
    }
}

/// Reads once from `fake` with `KEY`.
fn read_from(fake: &Fake) -> HostRead {
    let profile = tempfile::tempdir().expect("a temporary folder");
    let agents = host::test_agents(profile.path());
    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    let _gateway = test_hooks::override_origin("gentle-shell", &fake.origin);
    read(&ctx(&agents, profile.path(), keys(Some(KEY))))
}

fn reading(read: HostRead) -> Reading {
    match read {
        HostRead::Reading(reading) => reading,
        other => panic!("a reading, got {}", name(&other)),
    }
}

fn name(read: &HostRead) -> String {
    match read {
        HostRead::NotConfigured => "not configured".to_owned(),
        HostRead::Reading(_) => "a reading".to_owned(),
        HostRead::UpdateRequired => "update required".to_owned(),
        HostRead::Failed(reason) => format!("failed: {reason}"),
        HostRead::SignedOut => "signed out".to_owned(),
        HostRead::Absent => "absent".to_owned(),
        HostRead::Refused(_) => "refused".to_owned(),
    }
}

#[test]
fn metered_models_read_as_monthly_windows_most_used_first_and_unclamped() {
    let _lock = gateway_lock();
    let fake = fake_json(&json!({
        "periodEnd": "2026-12-01T00:00:00Z",
        "models": [
            { "model": "fake-small", "cap": 1000, "tokensUsed": 300 },
            { "model": "fake-large", "fullCap": 1000, "cap": 10, "tokensUsed": 1200,
              "periodEnd": 1_796_000_000 },
            { "model": "fake-unmetered", "tokensUsed": 5 },
        ],
    }));
    let reading = reading(read_from(&fake));
    assert_eq!(reading.source, UsageSource::OfficialApi);
    assert_eq!(reading.plan.as_deref(), Some("Nan"));
    let [large, small] = &reading.windows[..] else {
        panic!("two windows: {:?}", reading.windows);
    };
    assert_eq!(large.name.as_deref(), Some("fake-large"));
    assert_eq!(large.window, WindowKind::Monthly);
    assert_eq!(large.window_minutes, Some(43_200));
    assert_eq!(large.used_percent, Some(120.0), "fullCap wins over cap");
    assert!(large.limited);
    assert_eq!(large.resets_at_ms, Some(1_796_000_000_000));
    assert_eq!(small.name.as_deref(), Some("fake-small"));
    assert_eq!(
        small.used_percent,
        Some(30.0),
        "cap when there is no fullCap"
    );
    assert!(!small.limited);
    assert_eq!(
        small.resets_at_ms,
        Some(
            "2026-12-01T00:00:00Z"
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond()
        ),
        "the answer's period end"
    );
    let heads = fake.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(
        head.starts_with("get /api/usage/quota http/1.1\r\n"),
        "{head}"
    );
    assert!(
        head.contains(&format!("authorization: bearer {KEY}")),
        "{head}"
    );
    assert!(head.contains("accept: application/json"), "{head}");
}

#[test]
fn entries_without_a_model_or_an_allowance_are_skipped() {
    let _lock = gateway_lock();
    let fake = fake_json(&json!({ "models": [
        { "model": "", "fullCap": 100, "tokensUsed": 50 },
        { "model": 7, "fullCap": 100, "tokensUsed": 50 },
        { "fullCap": 100, "tokensUsed": 50 },
        { "model": "fake-zero", "fullCap": 0, "cap": -5, "tokensUsed": 50 },
        { "model": "fake-text", "fullCap": "100", "tokensUsed": 50 },
        "not an entry",
        { "model": "fake-kept", "cap": 200, "tokensUsed": 50 },
    ] }));
    let reading = reading(read_from(&fake));
    assert_eq!(reading.windows.len(), 1);
    assert_eq!(reading.windows[0].name.as_deref(), Some("fake-kept"));
    assert_eq!(reading.windows[0].used_percent, Some(25.0));
}

#[test]
fn an_answer_with_no_metered_entry_is_not_reported_and_no_error() {
    let _lock = gateway_lock();
    let fake = fake_json(&json!({ "models": [
        { "model": "fake-free", "tokensUsed": 50 },
        { "model": "fake-unlimited", "cap": null, "tokensUsed": 50 },
    ] }));
    let read = read_from(&fake);
    assert!(matches!(read, HostRead::NotConfigured), "{}", name(&read));
    assert!(matches!(host::outcome(read), Outcome::Read(None)));
    let empty = fake_json(&json!({ "models": [] }));
    assert!(matches!(read_from(&empty), HostRead::NotConfigured));
}

/// A tiny allowance can make the percent overflow to infinity, which the wire would carry as null with the limit
/// reached: the whole read fails instead.
#[test]
fn a_percent_that_overflows_fails_the_whole_read() {
    let _lock = gateway_lock();
    let fake = fake_json(&json!({ "models": [
        { "model": "fake-good", "fullCap": 100, "tokensUsed": 10 },
        { "model": "fake-tiny", "fullCap": 1e-300, "tokensUsed": 1e10 },
    ] }));
    let read = read_from(&fake);
    assert!(
        matches!(read, HostRead::Failed(reason) if reason == BAD_COUNT),
        "{}",
        name(&read)
    );
}

/// A model name is shown as a window's name: control characters (an escape's ESC or CSI, a bell, a C1 line break) are
/// dropped, and it is cut to 64 characters; a name with nothing left is no model.
#[test]
fn model_names_are_cleaned_and_cut() {
    let _lock = gateway_lock();
    let long = "m".repeat(80);
    let fake = fake_json(&json!({ "models": [
        { "model": "fake\u{1b}[31mred\u{9b}txt\u{7}", "fullCap": 100, "tokensUsed": 50 },
        { "model": long, "fullCap": 100, "tokensUsed": 40 },
        { "model": "\u{1b}\u{7}\u{85}", "fullCap": 100, "tokensUsed": 90 },
    ] }));
    let reading = reading(read_from(&fake));
    let names: Vec<_> = reading
        .windows
        .iter()
        .map(|window| window.name.clone().unwrap_or_default())
        .collect();
    assert_eq!(names, ["fake[31mredtxt".to_owned(), "m".repeat(64)]);
}

/// Bidirectional overrides and isolates, zero-width characters and the byte order mark would hide or reorder a name.
#[test]
fn invisible_format_characters_are_dropped_from_model_names() {
    let _lock = gateway_lock();
    let fake = fake_json(&json!({ "models": [
        { "model": "fake\u{202e}lmth\u{2066}.exe\u{2069}\u{200b}\u{feff}", "fullCap": 100, "tokensUsed": 5 },
        { "model": "\u{202e}\u{2066}\u{200f}", "fullCap": 100, "tokensUsed": 9 },
    ] }));
    let reading = reading(read_from(&fake));
    let names: Vec<_> = reading
        .windows
        .iter()
        .map(|window| window.name.clone().unwrap_or_default())
        .collect();
    assert_eq!(names, ["fakelmth.exe"]);
}

#[test]
fn at_most_twenty_four_windows_are_kept_the_most_used() {
    let _lock = gateway_lock();
    let models: Vec<Value> = (0..30)
        .map(|index| json!({ "model": format!("fake-{index:02}"), "fullCap": 100, "tokensUsed": index }))
        .collect();
    let fake = fake_json(&json!({ "models": models }));
    let reading = reading(read_from(&fake));
    assert_eq!(reading.windows.len(), 24);
    assert_eq!(reading.windows[0].name.as_deref(), Some("fake-29"));
    assert_eq!(reading.windows[23].name.as_deref(), Some("fake-06"));
}

#[test]
fn one_unusable_token_count_fails_the_whole_read() {
    let _lock = gateway_lock();
    for bad in [json!(-1), json!("12"), json!(null), json!({})] {
        let fake = fake_json(&json!({ "models": [
            { "model": "fake-good", "fullCap": 100, "tokensUsed": 10 },
            { "model": "fake-bad", "fullCap": 100, "tokensUsed": bad },
        ] }));
        let read = read_from(&fake);
        assert!(
            matches!(read, HostRead::Failed(reason) if reason == BAD_COUNT),
            "{bad}: {}",
            name(&read)
        );
    }
    let missing = fake_json(&json!({ "models": [{ "model": "fake-bad", "cap": 100 }] }));
    assert!(matches!(read_from(&missing), HostRead::Failed(reason) if reason == BAD_COUNT));
}

#[test]
fn an_answer_without_models_fails() {
    let _lock = gateway_lock();
    for body in [json!({}), json!({ "models": {} }), json!([1, 2])] {
        let fake = fake_json(&body);
        assert!(matches!(read_from(&fake), HostRead::Failed(_)), "{body}");
    }
}

#[test]
fn a_refused_key_is_sent_once_and_not_again_until_it_changes() {
    let _lock = gateway_lock();
    for status in ["401 Unauthorized", "403 Forbidden"] {
        let fake = Fake::serve(reply(status, "", KEY.as_bytes()));
        let profile = tempfile::tempdir().unwrap();
        let agents = host::test_agents(profile.path());
        let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
        let _gateway = test_hooks::override_origin("gentle-shell", &fake.origin);
        let mut ctx = ctx(&agents, profile.path(), keys(Some(KEY)));
        let HostRead::Refused(fingerprint) = read(&ctx) else {
            panic!("{status}: the key is refused");
        };
        assert!(matches!(
            host::outcome(HostRead::Refused(fingerprint)),
            Outcome::KeyRefused
        ));
        assert_eq!(fake.heads().len(), 1, "{status}");
        ctx.refused = Some(fingerprint);
        assert!(matches!(read(&ctx), HostRead::Refused(again) if again == fingerprint));
        assert_eq!(
            fake.heads().len(),
            1,
            "{status}: the same key is not sent again"
        );
        ctx.keys = keys(Some("fake-nan-key-rotated"));
        assert!(matches!(read(&ctx), HostRead::Refused(_)));
        assert_eq!(fake.heads().len(), 2, "{status}: a changed key is sent");
    }
}

#[test]
fn a_refused_key_reads_key_refused_and_is_kept_without_an_error() {
    let _lock = gateway_lock();
    let fake = Fake::serve(reply("401 Unauthorized", "", b""));
    let read = read_from(&fake);
    let HostRead::Refused(fingerprint) = read else {
        panic!("refused");
    };
    let marks = host::marks(&HostRead::Refused(fingerprint), Default::default());
    assert_eq!(marks.refused, Some(fingerprint));
    let book = super::super::UsageBook::default();
    let row = host::test_row("gentle-shell");
    book.store_read(
        &row,
        host::outcome(HostRead::Refused(fingerprint)),
        marks,
        1_000,
    );
    let shown = book.snapshot(&row, 1_001);
    assert_eq!(shown.state, UsageState::KeyRefused);
    assert_eq!(shown.error, None);
    assert!(shown.windows.is_empty());
}

#[test]
fn a_redirect_is_never_followed() {
    let _lock = gateway_lock();
    let elsewhere = Fake::serve(reply("200 OK", "", br#"{"models":[]}"#));
    let fake = Fake::serve(reply(
        "302 Found",
        &format!("Location: {}/stolen\r\n", elsewhere.origin),
        b"",
    ));
    let read = read_from(&fake);
    assert!(
        matches!(read, HostRead::Failed(reason) if reason.contains("redirect")),
        "{}",
        name(&read)
    );
    assert!(
        elsewhere.heads().is_empty(),
        "the redirect was not followed"
    );
}

#[test]
fn with_no_key_nothing_is_sent_and_the_row_is_not_reported() {
    let _lock = gateway_lock();
    let fake = fake_json(&json!({ "models": [] }));
    let profile = tempfile::tempdir().unwrap();
    let agents = host::test_agents(profile.path());
    let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
    let _gateway = test_hooks::override_origin("gentle-shell", &fake.origin);
    let read = read(&ctx(&agents, profile.path(), keys(None)));
    assert!(matches!(read, HostRead::NotConfigured), "{}", name(&read));
    assert!(fake.heads().is_empty(), "no request without a key");
}

/// With no fake origin a test build has nowhere to send the key: nothing is read, not even the key source.
#[test]
fn without_a_fake_origin_nothing_is_read_or_sent() {
    let _lock = gateway_lock();
    let profile = tempfile::tempdir().unwrap();
    let agents = host::test_agents(profile.path());
    let untouched = KeySource::new(|_| panic!("the key source is not read"), None);
    let read = read(&ctx(&agents, profile.path(), untouched));
    assert!(matches!(read, HostRead::NotConfigured), "{}", name(&read));
}

#[test]
fn the_key_is_in_no_failure_text() {
    let _lock = gateway_lock();
    for status in [
        "500 Internal Server Error",
        "429 Too Many Requests",
        "418 I'm a teapot",
    ] {
        let fake = Fake::serve(reply(status, "", KEY.as_bytes()));
        let read = read_from(&fake);
        let HostRead::Failed(reason) = read else {
            panic!("{status}: {}", name(&read));
        };
        assert!(!reason.contains(KEY), "{reason}");
    }
}

/// The debug line holds the shape of the answer only: counts and plain key names, never a value, a model name, an odd
/// key name or the key.
#[test]
fn the_debug_line_holds_counts_and_plain_key_names_only() {
    let _lock = gateway_lock();
    const MARKER: &str = "zqxmarker";
    let fake = fake_json(&json!({
        "accountEmail": format!("{MARKER}-value@example.invalid"),
        format!("odd-{MARKER} key"): 1,
        "models": [
            { "model": format!("{MARKER}-model"), "fullCap": 100, "tokensUsed": 10,
              "planTier": format!("{MARKER}-tier"), "x".repeat(41): MARKER },
            { "model": "fake-free", "requests": 3 },
        ],
    }));
    let captured = Captured::default();
    let _log_lock = crate::features::usage::fake_endpoint::log_capture_lock();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let read = tracing::subscriber::with_default(subscriber, || read_from(&fake));
    assert!(matches!(read, HostRead::Reading(_)), "{}", name(&read));
    let logs = captured.text();
    assert!(logs.contains("read the gateway's usage"), "{logs}");
    assert!(
        logs.contains("status=\"2xx\"") || logs.contains("status=2xx"),
        "{logs}"
    );
    assert!(logs.contains("models=2"), "{logs}");
    assert!(logs.contains("metered=1"), "{logs}");
    assert!(logs.contains("accountEmail"), "{logs}");
    assert!(logs.contains("planTier"), "{logs}");
    assert!(logs.contains("requests"), "{logs}");
    assert!(logs.contains("and 1 other keys"), "{logs}");
    assert!(!logs.contains(MARKER), "{logs}");
    assert!(!logs.contains("fake-free"), "no model name: {logs}");
    assert!(!logs.contains(KEY), "{logs}");
}

#[test]
fn at_most_twenty_key_names_are_named_and_the_rest_counted() {
    let mut keys: std::collections::BTreeSet<String> =
        (0..25).map(|index| format!("key_{index:02}")).collect();
    keys.insert("odd key".to_owned());
    keys.insert(String::new());
    let text = key_names(&keys);
    assert_eq!(text.matches("key_").count(), 20, "{text}");
    assert!(text.ends_with(" and 7 other keys"), "{text}");
    assert!(!text.contains("odd key"), "{text}");
    assert_eq!(key_names(&Default::default()), "none");
}
