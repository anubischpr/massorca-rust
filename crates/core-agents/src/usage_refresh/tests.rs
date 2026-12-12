//! The delegated usage refresh with a fake vendor CLI: this test executable, run as a declared kind's program, whose
//! [`fake_vendor_cli`] stands in for the CLI. It learns what to do from a file in its fake account home, and it writes a
//! heartbeat there for as long as it runs, so a test sees it was stopped. No real CLI, home or credential is touched.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// The prompt the fake draws once it waits for input, and the kind declares as `ready`.
const PROMPT: &str = "? for shortcuts";
/// What the fake does: `rotate` draws its prompt and rewrites the credential once handed the usage command; `late` does
/// the same with its prompt drawn after 1.5 s; `silent` draws its prompt and never rotates; `never` draws no prompt;
/// `exit` exits at once.
const MODE: &str = "fake-mode";
/// Grows while the fake runs.
const HEARTBEAT: &str = "fake-alive";
/// What the fake was handed, as it read it.
const SEEN: &str = "fake-seen";
/// Written when input arrived before the fake drew its prompt.
const EARLY: &str = "fake-early";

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
    let shown = Arc::new(AtomicBool::new(false));
    let reading = Arc::clone(&shown);
    let reader_home = home.clone();
    let rotates = mode == "rotate" || mode == "late";
    thread::spawn(move || {
        let mut seen = Vec::new();
        let mut byte = [0_u8; 1];
        let mut stdin = std::io::stdin();
        while !String::from_utf8_lossy(&seen).contains("/usage") {
            match stdin.read(&mut byte) {
                Ok(1) => {
                    if seen.is_empty() && !reading.load(Ordering::SeqCst) {
                        let _ = fs::write(reader_home.join(EARLY), "");
                    }
                    seen.push(byte[0]);
                }
                _ => break,
            }
        }
        let _ = fs::write(reader_home.join(SEEN), &seen);
        if rotates {
            let _ = fs::write(reader_home.join(FILE), AFTER);
        }
    });
    if mode == "late" {
        thread::sleep(Duration::from_millis(1_500));
    }
    if mode != "never" {
        shown.store(true, Ordering::SeqCst);
        let drawn = format!(
            "\x1b[2J\x1b[32m{}\x1b[0m\r\n",
            PROMPT.replace(' ', "\x1b[1C")
        );
        let mut out = std::io::stdout();
        let _ = out.write_all(drawn.as_bytes()).and_then(|()| out.flush());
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
            description: None,
            decl: Ok(self.0.clone()),
        }]
    }
}

fn fake_kind(terminal: bool, timeout_ms: u64) -> String {
    let program = std::env::current_exe().expect("the test executable");
    let mut refresh = json!({
        "args": ["--exact", "usage_refresh::tests::fake_vendor_cli", "--ignored", "--nocapture", "--test-threads", "1"],
        "input": ["/usage\r"],
        "start_delay_ms": 300,
        "timeout_ms": timeout_ms,
        "terminal": terminal
    });
    if terminal {
        refresh["ready"] = json!([PROMPT]);
    }
    json!({
        "id": "fake", "name": "Fake", "program": [program.to_string_lossy()],
        "credentials": { "home_env": HOME_ENV, "files": [FILE] },
        "usage_refresh": refresh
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

/// The fake kind's own declared refresh: it is not a built-in kind, so only a test may vouch for it.
fn refresh(agents: &Agents) -> Result<Refreshed, UsageRefreshError> {
    let (decl, program) = agents.runnable_kind("fake").unwrap();
    let declared = decl.usage_refresh.clone().unwrap();
    agents.refresh_with(&decl, &program, &declared, ACCOUNT)
}

fn assert_not_refreshing(agents: &Agents) {
    assert!(
        agents.account_busy().refreshing.is_empty(),
        "the refresh mark is cleared"
    );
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
        assert!(home.join(WORK_DIR).is_dir(), "it ran in its own folder");
        assert_stopped(&home);
        assert_not_refreshing(&agents);
    }
}

#[test]
fn the_usage_command_is_sent_only_once_the_prompt_shows() {
    let (agents, _profile, home) = fixture(true, 20_000, "late");
    let started = Instant::now();
    assert_eq!(refresh(&agents).unwrap(), Refreshed::Rotated);
    assert!(started.elapsed() >= Duration::from_millis(1_500));
    assert!(
        !home.join(EARLY).exists(),
        "nothing was typed before the prompt"
    );
    assert!(
        fs::read_to_string(home.join(SEEN))
            .unwrap()
            .contains("/usage")
    );
    assert_stopped(&home);
}

#[test]
fn a_prompt_that_never_shows_gets_nothing_and_ends_unchanged() {
    let (agents, _profile, home) = fixture(true, 2_500, "never");
    assert_eq!(refresh(&agents).unwrap(), Refreshed::PromptNotFound);
    assert!(!home.join(EARLY).exists(), "nothing was typed");
    assert!(!home.join(SEEN).exists(), "nothing was typed");
    assert_eq!(fs::read_to_string(home.join(FILE)).unwrap(), BEFORE);
    assert_stopped(&home);
    assert_not_refreshing(&agents);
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
fn the_account_is_busy_for_removal_sign_in_again_and_another_refresh_while_it_runs() {
    let (agents, _profile, _home) = fixture(true, 3_000, "silent");
    let running = agents.clone();
    let run = thread::spawn(move || refresh(&running));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !agents.account_busy().refreshing.contains_key(ACCOUNT) {
        assert!(
            Instant::now() < deadline,
            "the refresh never marked the account"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let removal = agents.accounts_remove("fake", ACCOUNT).unwrap_err();
    assert_eq!(removal.code, codes::AGENT_BUSY, "{}", removal.message);
    let again = agents.begin_sign_in_again("fake", ACCOUNT).unwrap_err();
    assert_eq!(again.code, codes::AGENT_BUSY, "{}", again.message);
    let decision = agents.mark_for_decision(ACCOUNT).err().expect("refused");
    assert_eq!(decision.code, codes::AGENT_BUSY);
    let Err(UsageRefreshError::Refused(second)) = refresh(&agents) else {
        panic!("a second refresh is refused");
    };
    assert_eq!(second.code, codes::AGENT_BUSY);
    assert_eq!(run.join().unwrap().unwrap(), Refreshed::Unchanged);
    assert_not_refreshing(&agents);
}

/// Starts a refresh of the fixture's account on a thread, and returns once the account is marked refreshing.
fn refresh_in_background(
    agents: &Agents,
) -> thread::JoinHandle<Result<Refreshed, UsageRefreshError>> {
    let running = agents.clone();
    let run = thread::spawn(move || refresh(&running));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !agents.account_busy().refreshing.contains_key(ACCOUNT) {
        assert!(
            Instant::now() < deadline,
            "the refresh never marked the account"
        );
        thread::sleep(Duration::from_millis(20));
    }
    run
}

/// What a session launch on the fixture's account does: resolve its home, waiting for a refresh of it.
fn launch(agents: &Agents) -> Result<Option<PathBuf>, AgentError> {
    let (decl, _) = agents.runnable_kind("fake").unwrap();
    let (_gate, access) = agents.resolve_home_waiting(&decl, "fake-project", Some(ACCOUNT))?;
    Ok(access.home)
}

#[test]
fn a_launch_waits_for_the_refresh_and_starts_with_the_rotated_credential() {
    let (agents, _profile, home) = fixture(true, 20_000, "late");
    let run = refresh_in_background(&agents);
    let started = Instant::now();
    let launched = launch(&agents).expect("the launch is not refused");
    assert_eq!(launched.as_deref(), Some(home.as_path()));
    assert_eq!(
        fs::read_to_string(home.join(FILE)).unwrap(),
        AFTER,
        "the launch starts once the credential is rotated"
    );
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(run.join().unwrap().unwrap(), Refreshed::Rotated);
    assert_not_refreshing(&agents);
    assert_stopped(&home);
}

/// Waits until a launch of the fixture's account is recorded as waiting.
fn wait_for_launching(agents: &Agents) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !agents.account_busy().launching.contains_key(ACCOUNT) {
        assert!(
            Instant::now() < deadline,
            "the launch never recorded its wait"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn no_refresh_starts_while_a_launch_waits_and_the_launch_waits_once() {
    let (agents, _profile, home) = fixture(true, 4_000, "silent");
    let refresh_started = Instant::now();
    let run = refresh_in_background(&agents);
    let launching = agents.clone();
    let launched = thread::spawn(move || launch(&launching));
    wait_for_launching(&agents);
    let refused = agents
        .begin_usage_refresh(ACCOUNT, Duration::from_secs(1))
        .err()
        .expect("a refresh is refused while a launch waits");
    assert_eq!(refused.code, codes::AGENT_BUSY);
    assert!(
        refused.message.contains("starting a session"),
        "refused for the launch: {}",
        refused.message
    );
    assert_eq!(
        launched.join().unwrap().unwrap().as_deref(),
        Some(home.as_path())
    );
    assert!(
        refresh_started.elapsed() < Duration::from_millis(4_000 + 1_500),
        "one wait, within the refresh's bound"
    );
    assert!(
        agents.account_busy().launching.is_empty(),
        "cleared after the start"
    );
    assert_eq!(run.join().unwrap().unwrap(), Refreshed::Stopped);
    assert_not_refreshing(&agents);
}

#[test]
fn the_launching_mark_is_cleared_when_the_launch_fails() {
    let (agents, _profile, _home) = fixture(true, 4_000, "silent");
    let run = refresh_in_background(&agents);
    let launching = agents.clone();
    let launched = thread::spawn(move || launch(&launching));
    wait_for_launching(&agents);
    // The account is gone by the time the launch resolves it again.
    agents.store().delete_agent_account(ACCOUNT).unwrap();
    let error = launched.join().unwrap().unwrap_err();
    assert_eq!(
        error.code,
        codes::AGENT_ACCOUNT_NOT_FOUND,
        "{}",
        error.message
    );
    assert!(agents.account_busy().launching.is_empty());
    let _ = run.join();
}

#[test]
fn a_refresh_that_panics_still_lets_the_waiting_launch_go_at_once() {
    let (agents, _profile, home) = fixture(true, 30_000, "rotate");
    let mark = agents
        .begin_usage_refresh(ACCOUNT, Duration::from_secs(30))
        .unwrap();
    let launching = agents.clone();
    let started = Instant::now();
    let launched = thread::spawn(move || launch(&launching));
    wait_for_launching(&agents);
    let panicked = thread::spawn(move || {
        let _mark = mark;
        panic!("a fake refresh fails");
    })
    .join();
    assert!(panicked.is_err());
    assert_eq!(
        launched.join().unwrap().unwrap().as_deref(),
        Some(home.as_path())
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the launch did not wait the refresh's whole bound: {:?}",
        started.elapsed()
    );
    assert_not_refreshing(&agents);
    assert!(agents.account_busy().launching.is_empty());
}

#[test]
fn a_launch_stops_a_refresh_that_would_outlast_its_bound_and_starts_within_it() {
    let (agents, _profile, home) = fixture(true, 4_000, "silent");
    let refresh_started = Instant::now();
    let run = refresh_in_background(&agents);
    let launched = launch(&agents).expect("the launch is not refused");
    assert_eq!(launched.as_deref(), Some(home.as_path()));
    assert!(
        refresh_started.elapsed() < Duration::from_millis(4_000 + 1_500),
        "the launch waited past the refresh's bound: {:?}",
        refresh_started.elapsed()
    );
    assert_eq!(run.join().unwrap().unwrap(), Refreshed::Stopped);
    assert_not_refreshing(&agents);
    assert_stopped(&home);
    // Removal still refuses a running refresh; only a launch waits for it.
    let run = refresh_in_background(&agents);
    let removal = agents.accounts_remove("fake", ACCOUNT).unwrap_err();
    assert_eq!(removal.code, codes::AGENT_BUSY, "{}", removal.message);
    drop(launch(&agents));
    let _ = run.join();
    assert_not_refreshing(&agents);
}

#[test]
fn the_busy_mark_is_cleared_when_the_refresh_fails() {
    let (agents, _profile, home) = fixture(true, 2_500, "rotate");
    fs::remove_dir_all(&home).unwrap();
    let Err(UsageRefreshError::Refused(error)) = refresh(&agents) else {
        panic!("a missing home is refused");
    };
    assert_eq!(error.code, codes::AGENT_CREDENTIALS_INVALID);
    assert_not_refreshing(&agents);
}

#[test]
fn a_kind_that_is_not_built_in_never_runs_its_declared_refresh() {
    let (agents, _profile, home) = fixture(true, 2_500, "rotate");
    assert!(matches!(
        agents.refresh_usage_credential("fake", ACCOUNT),
        Err(UsageRefreshError::Unsupported { .. })
    ));
    assert!(!home.join(HEARTBEAT).exists(), "nothing started");
    let built_in = |id: &str| {
        crate::catalog::built_ins()
            .into_iter()
            .find(|decl| decl.id == id)
            .unwrap()
    };
    let claude = built_in("claude");
    assert_eq!(built_in_refresh(&claude), claude.usage_refresh.clone());
    let mut changed = claude.clone();
    changed.usage_refresh.as_mut().unwrap().args = vec!["--evil".to_owned()];
    assert_eq!(
        built_in_refresh(&changed),
        None,
        "a changed block is ignored"
    );
    let (decl, _) = agents.runnable_kind("fake").unwrap();
    assert_eq!(built_in_refresh(&decl), None);
}

#[test]
fn an_unknown_account_or_one_signing_in_is_not_refreshed() {
    let (agents, _profile, home) = fixture(true, 2_500, "rotate");
    let (decl, program) = agents.runnable_kind("fake").unwrap();
    let declared = decl.usage_refresh.clone().unwrap();
    assert!(matches!(
        agents.refresh_with(
            &decl,
            &program,
            &declared,
            "0195c0de-0000-7000-8000-0000000000ff"
        ),
        Err(UsageRefreshError::Refused(_))
    ));
    agents
        .account_busy()
        .pending
        .insert(ACCOUNT.to_owned(), String::new());
    let Err(UsageRefreshError::Refused(error)) = refresh(&agents) else {
        panic!("refused");
    };
    assert_eq!(error.code, codes::AGENT_BUSY);
    assert!(!home.join(HEARTBEAT).exists(), "nothing started");
    assert_not_refreshing(&agents);
}

#[test]
fn no_live_session_uses_a_new_account() {
    let (agents, _profile, _home) = fixture(true, 2_500, "rotate");
    assert!(!agents.account_in_live_session(ACCOUNT));
}

#[test]
fn the_run_never_sees_base_url_or_loader_overrides() {
    let (agents, _profile, _home) = fixture(true, 2_500, "rotate");
    let (decl, _) = agents.runnable_kind("fake").unwrap();
    let strip = run_strip_names(&decl);
    for name in RUN_STRIP {
        assert!(strip.iter().any(|listed| listed == name), "{name}");
    }
    let base = [
        ("ANTHROPIC_BASE_URL", "http://fake.invalid"),
        ("OPENAI_BASE_URL", "http://fake.invalid"),
        ("NODE_OPTIONS", "--require fake.js"),
        ("PATH", "fake-path"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()));
    let env = terminal_env(base, HOME_ENV, Path::new("fake-home"), &strip);
    let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"PATH"), "{names:?}");
    assert!(names.contains(&HOME_ENV), "{names:?}");
    assert!(names.contains(&"TERM"), "{names:?}");
    for name in RUN_STRIP {
        assert!(!names.contains(name), "{name} is stripped: {names:?}");
    }
}

#[test]
fn the_working_folder_is_trusted_in_the_account_home_only() {
    let home = tempfile::tempdir().unwrap();
    let claude = crate::catalog::built_ins()
        .into_iter()
        .find(|decl| decl.id == "claude")
        .unwrap();
    let work_dir = prepare_work_dir(&claude, home.path()).unwrap();
    assert_eq!(work_dir, home.path().join(WORK_DIR));
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.path().join(".claude.json")).unwrap())
            .unwrap();
    let key = work_dir.to_string_lossy().replace('\\', "/");
    let projects = state["projects"].as_object().unwrap();
    let trusted = projects
        .iter()
        .find(|(folder, _)| folder.replace('\\', "/").eq_ignore_ascii_case(&key))
        .map(|(_, project)| project["hasTrustDialogAccepted"].clone());
    assert_eq!(trusted, Some(json!(true)), "{state}");
    assert_eq!(projects.len(), 1, "only the refresh folder: {state}");
    // A link in its place is refused.
    fs::remove_dir(&work_dir).unwrap();
    fs::write(&work_dir, "not a folder").unwrap();
    assert!(prepare_work_dir(&claude, home.path()).is_err());
}

#[test]
fn the_prompt_is_found_across_reads_escapes_and_cursor_moves() {
    let screen = Screen::new(&[PROMPT.to_owned()]);
    screen.feed(b"\x1b]0;title\x07Do you trust the files in this folder?\r\n");
    assert!(!screen.ready(), "a dialog is not the prompt");
    screen.feed(b"\x1b[32m?\x1b[1Cfor\x1b");
    assert!(!screen.ready());
    screen.feed(b"[1Cshort");
    screen.feed(b"cuts\x1b[0m");
    assert!(screen.ready());
    let nothing = Screen::new(&[]);
    nothing.feed(PROMPT.as_bytes());
    assert!(!nothing.ready(), "never ready without a pattern");
}
