//! The delegated usage refresh with a fake vendor CLI: this test executable, run as a declared kind's program, whose
//! [`fake_vendor_cli`] stands in for the CLI. It learns what to do from a file in its fake account home, and it writes a
//! heartbeat there for as long as it runs, so a test sees it was stopped. No real CLI, home or credential is touched.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use massorca_core_store::{AgentAccountRow, now_ms};
use serde_json::json;

use super::*;
use crate::packages::{KindPackages, PackageKind, PackageState};
use crate::paths;

const ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000b1";
const HOME_ENV: &str = "MASSORCA_FAKE_USAGE_HOME";
const FILE: &str = "token.json";
const BEFORE: &str = r#"{"token":"fake-expired"}"#;
const AFTER: &str = r#"{"token":"fake-rotated"}"#;
/// What the fake does: `rotate` rewrites the credential once it is handed the usage command; `silent` reads its input
/// and never rotates; `exit` exits at once.
const MODE: &str = "fake-mode";
/// Grows while the fake runs.
const HEARTBEAT: &str = "fake-alive";
/// What the fake was handed, as it read it.
const SEEN: &str = "fake-seen";

/// Not a test: the stand-in for a vendor CLI, run by the tests below through a declared kind. It does nothing unless
/// its fake home variable is set.
#[test]
#[ignore = "a stand-in for a vendor CLI"]
fn fake_vendor_cli() {
    let Some(home) = std::env::var_os(HOME_ENV).map(PathBuf::from) else {
        return;
    };
    let mode = fs::read_to_string(home.join(MODE)).unwrap_or_default();
    if mode == "exit" {
        return;
    }
    let beat = home.join(HEARTBEAT);
    thread::spawn(move || {
        loop {
            let mut beats = fs::read(&beat).unwrap_or_default();
            beats.push(b'.');
            let _ = fs::write(&beat, beats);
            thread::sleep(Duration::from_millis(50));
        }
    });
    let mut seen = Vec::new();
    let mut byte = [0_u8; 1];
    let mut stdin = std::io::stdin();
    while !String::from_utf8_lossy(&seen).contains("/usage") {
        match stdin.read(&mut byte) {
            Ok(1) => seen.push(byte[0]),
            _ => break,
        }
    }
    let _ = fs::write(home.join(SEEN), &seen);
    if mode == "rotate" {
        let _ = fs::write(home.join(FILE), AFTER);
    }
    thread::sleep(Duration::from_secs(120));
}

/// Hands one kind, declared at this test executable with `usage_refresh`, to a service.
struct FakeKind(String);

impl KindPackages for FakeKind {
    fn kinds(&self) -> Vec<PackageKind> {
        vec![PackageKind {
            kind_id: "fake".to_owned(),
            package_id: "massorca.fake".to_owned(),
            version: "0.1.0".to_owned(),
            state: PackageState::Enabled,
            decl: Ok(self.0.clone()),
        }]
    }
}

fn fake_kind(terminal: bool, timeout_ms: u64) -> String {
    let program = std::env::current_exe().expect("the test executable");
    json!({
        "id": "fake", "name": "Fake", "program": [program.to_string_lossy()],
        "credentials": { "home_env": HOME_ENV, "files": [FILE] },
        "usage_refresh": {
            "args": ["--exact", "usage_refresh::tests::fake_vendor_cli", "--ignored", "--nocapture", "--test-threads", "1"],
            "input": ["/usage\r"],
            "start_delay_ms": 300,
            "timeout_ms": timeout_ms,
            "terminal": terminal
        }
    })
    .to_string()
}

/// A service with one account of the fake kind, its home holding the credential file and `mode`.
fn fixture(terminal: bool, timeout_ms: u64, mode: &str) -> (Agents, tempfile::TempDir, PathBuf) {
    let (agents, _workspace, profile) =
        crate::sessions::tests::service_with(Arc::new(FakeKind(fake_kind(terminal, timeout_ms))));
    agents
        .store()
        .insert_agent_account(&AgentAccountRow {
            id: ACCOUNT.to_owned(),
            kind: "fake".to_owned(),
            label: "account".to_owned(),
            created_at: now_ms(),
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .unwrap();
    let home = paths::account_home(profile.path(), "fake", ACCOUNT);
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join(FILE), BEFORE).unwrap();
    fs::write(home.join(MODE), mode).unwrap();
    (agents, profile, home)
}

/// Asserts that nothing writes the heartbeat any more: the fake and its tree were stopped.
fn assert_stopped(home: &Path) {
    let beats = |home: &Path| fs::read(home.join(HEARTBEAT)).map_or(0, |beats| beats.len());
    let before = beats(home);
    thread::sleep(Duration::from_millis(600));
    assert_eq!(beats(home), before, "the fake CLI still runs");
}

fn refresh(agents: &Agents) -> Result<Refreshed, UsageRefreshError> {
    agents.refresh_usage_credential("fake", ACCOUNT)
}

#[test]
fn a_cli_that_rotates_the_credential_is_stopped_as_soon_as_it_did() {
    for terminal in [true, false] {
        let (agents, _profile, home) = fixture(terminal, 20_000, "rotate");
        let started = Instant::now();
        assert_eq!(
            refresh(&agents).unwrap(),
            Refreshed::Rotated,
            "terminal {terminal}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "terminal {terminal}: stopped on the change, not at the time limit"
        );
        assert_eq!(fs::read_to_string(home.join(FILE)).unwrap(), AFTER);
        let seen = fs::read_to_string(home.join(SEEN)).unwrap();
        assert!(
            seen.contains("/usage"),
            "handed the usage command: {seen:?}"
        );
        assert_stopped(&home);
    }
}

#[test]
fn a_cli_that_does_not_rotate_is_stopped_at_its_time_limit() {
    for terminal in [true, false] {
        let (agents, _profile, home) = fixture(terminal, 2_500, "silent");
        let started = Instant::now();
        assert_eq!(
            refresh(&agents).unwrap(),
            Refreshed::Unchanged,
            "terminal {terminal}"
        );
        assert!(started.elapsed() >= Duration::from_millis(2_500));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(fs::read_to_string(home.join(FILE)).unwrap(), BEFORE);
        assert_stopped(&home);
    }
}

#[test]
fn a_cli_that_exits_at_once_ends_the_refresh_unchanged() {
    let (agents, _profile, home) = fixture(false, 20_000, "exit");
    let started = Instant::now();
    assert_eq!(refresh(&agents).unwrap(), Refreshed::Unchanged);
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(fs::read_to_string(home.join(FILE)).unwrap(), BEFORE);
}

#[test]
fn a_kind_without_a_usage_refresh_or_an_unknown_account_starts_nothing() {
    let (agents, _workspace, _profile) =
        crate::sessions::tests::service_with(Arc::new(crate::BuiltInPackages));
    assert!(matches!(
        agents.refresh_usage_credential("gentle-shell", ACCOUNT),
        Err(UsageRefreshError::Refused(_) | UsageRefreshError::Unsupported { .. })
    ));
    let (agents, _profile, _home) = fixture(true, 2_500, "rotate");
    assert!(matches!(
        agents.refresh_usage_credential("fake", "0195c0de-0000-7000-8000-0000000000ff"),
        Err(UsageRefreshError::Refused(_))
    ));
}

#[test]
fn an_account_signing_in_is_not_refreshed() {
    let (agents, _profile, home) = fixture(true, 2_500, "rotate");
    agents
        .account_busy()
        .pending
        .insert(ACCOUNT.to_owned(), String::new());
    let Err(UsageRefreshError::Refused(error)) = refresh(&agents) else {
        panic!("refused");
    };
    assert_eq!(error.code, codes::AGENT_BUSY);
    assert!(!home.join(HEARTBEAT).exists(), "nothing started");
}

#[test]
fn no_live_session_uses_a_new_account() {
    let (agents, _profile, _home) = fixture(true, 2_500, "rotate");
    assert!(!agents.account_in_live_session(ACCOUNT));
}

#[test]
fn the_terminal_env_sets_the_home_and_strips_the_listed_names() {
    let home = Path::new("fake-home");
    let env = terminal_env(HOME_ENV, home, &["PATH".to_owned()]);
    let value = |name: &str| {
        env.iter()
            .find(|(listed, _)| listed == name)
            .map(|(_, value)| value.as_str().to_owned())
    };
    assert_eq!(value(HOME_ENV).as_deref(), Some("fake-home"));
    assert_eq!(value("TERM").as_deref(), Some("xterm-256color"));
    assert!(
        !env.iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("PATH")),
        "a stripped name is gone"
    );
}
