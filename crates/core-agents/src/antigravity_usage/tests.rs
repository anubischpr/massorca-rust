//! The usage read through a scripted agy, and through this test executable standing in for agy.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use massorca_protocol::methods::usage::WindowKind;
use tempfile::TempDir;

use super::command::{
    AgyProgram, RETRY_PAUSE, USAGE_ARGS, USAGE_TIMEOUT, VERSION_ARGS, VERSION_TIMEOUT,
};
use super::latch;
use super::run::{AgyRun, AgyRunner, SystemRunner};
use super::{FailureReason, UsageOutcome, read_usage, read_with};

/// A usage reply: one weekly pool, 60% used, reset at a fixed time.
const USAGE: &str = r#"{"conversation_id":"","status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.4,"reset_time":"2026-10-07T08:08:35Z"}]}]}}}"#;
/// What agy prints when `/usage` ran as a prompt: a conversation and one turn, with no reading.
const MODEL_TURN: &str = r#"{"conversation_id":"28a5ca91-301f-4050-8efc-9c82c4e64df3","status":"ERROR","response":"","error":"Individual quota reached.","num_turns":1}"#;
/// The structured line agy prints once the quota is used up.
const RATE_LIMITED: &str = r#"AGY_ERROR: {"status":"RESOURCE_EXHAUSTED","error_code":429}"#;

/// Answers each run from a script, in order, and records what each run was asked.
#[derive(Default)]
struct Scripted {
    replies: RefCell<VecDeque<io::Result<AgyRun>>>,
    runs: RefCell<Vec<(Vec<String>, Duration)>>,
    pauses: RefCell<Vec<Duration>>,
}

impl Scripted {
    fn answering(replies: impl IntoIterator<Item = io::Result<AgyRun>>) -> Self {
        Self {
            replies: RefCell::new(replies.into_iter().collect()),
            ..Self::default()
        }
    }

    fn argvs(&self) -> Vec<Vec<String>> {
        self.runs
            .borrow()
            .iter()
            .map(|(argv, _)| argv.clone())
            .collect()
    }

    fn timeouts(&self) -> Vec<Duration> {
        self.runs
            .borrow()
            .iter()
            .map(|(_, timeout)| *timeout)
            .collect()
    }
}

impl AgyRunner for Scripted {
    fn run(&self, _program: &Path, args: &[&str], timeout: Duration) -> io::Result<AgyRun> {
        self.runs.borrow_mut().push((own(args), timeout));
        self.replies
            .borrow_mut()
            .pop_front()
            .expect("a scripted reply for every run")
    }

    fn pause(&self, duration: Duration) {
        self.pauses.borrow_mut().push(duration);
    }
}

fn answered(exit: i32, stdout: &str, stderr: &str) -> io::Result<AgyRun> {
    Ok(AgyRun {
        exit: Some(exit),
        timed_out: false,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    })
}

fn timed_out() -> io::Result<AgyRun> {
    Ok(AgyRun {
        exit: None,
        timed_out: true,
        stdout: String::new(),
        stderr: String::new(),
    })
}

/// The reply to the version probe, printing agy `version`.
fn probe(version: &str) -> io::Result<AgyRun> {
    answered(0, &format!("agy version {version}\n"), "")
}

fn own(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|arg| (*arg).to_owned()).collect()
}

/// The test executable as the program: an existing absolute file, which the scripted runs never start.
fn program() -> AgyProgram {
    AgyProgram::new(&std::env::current_exe().expect("the test executable"))
        .expect("an absolute program file")
}

fn latch_in(dir: &TempDir) -> PathBuf {
    dir.path().join("billed.json")
}

#[test]
fn a_reading_is_the_quota_windows_agy_prints() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.2.11"), answered(0, USAGE, "")]);
    let outcome = read_with(&runner, &program(), &latch_in(&dir));
    let (windows, observed_at_ms) = match outcome {
        UsageOutcome::Reading {
            windows,
            observed_at_ms,
        } => (windows, observed_at_ms),
        other => panic!("expected a reading, got {other:?}"),
    };
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].window, WindowKind::Weekly);
    assert_eq!(windows[0].name.as_deref(), Some("Gemini Models"));
    assert_eq!(windows[0].used_percent, Some(60.0));
    assert!(observed_at_ms > 0);
}

#[test]
fn the_probe_and_the_read_run_with_their_arguments_and_time_limits() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.2.11"), answered(0, USAGE, "")]);
    read_with(&runner, &program(), &latch_in(&dir));
    assert_eq!(runner.argvs(), [own(VERSION_ARGS), own(USAGE_ARGS)]);
    assert_eq!(runner.timeouts(), [VERSION_TIMEOUT, USAGE_TIMEOUT]);
    assert!(
        !own(USAGE_ARGS)
            .iter()
            .any(|arg| arg == "--disable-slash-commands")
    );
}

#[test]
fn a_version_below_the_floor_never_runs_the_usage_read() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.1.10")]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::UpdateRequired {
            version: Some("1.1.10".to_owned())
        }
    );
    assert_eq!(runner.argvs(), [own(VERSION_ARGS)]);
}

#[test]
fn a_prerelease_of_the_floor_is_held_below_it() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.1.11-rc.1")]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::UpdateRequired {
            version: Some("1.1.11-rc.1".to_owned())
        }
    );
    assert_eq!(runner.argvs().len(), 1);
}

#[test]
fn the_floor_itself_is_read() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.1.11"), answered(0, USAGE, "")]);
    assert!(matches!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Reading { .. }
    ));
}

#[test]
fn an_unreadable_or_failed_version_probe_is_a_failure_and_never_runs_the_usage_read() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let unreadable = Scripted::answering([answered(0, "agy version unknown\n", "")]);
    let failed = Scripted::answering([answered(1, "", "boom")]);
    for runner in [&unreadable, &failed] {
        assert_eq!(
            read_with(runner, &program(), &latch_in(&dir)),
            UsageOutcome::Failed(FailureReason::VersionUnreadable)
        );
        assert_eq!(runner.argvs().len(), 1);
    }
}

#[test]
fn a_version_probe_past_its_time_limit_is_a_failure_not_an_update() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([timed_out()]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Failed(FailureReason::VersionTimedOut)
    );
    assert_eq!(runner.argvs().len(), 1);
}

#[test]
fn a_bare_version_line_above_the_floor_is_read() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([answered(0, "1.5.20\n", ""), answered(0, USAGE, "")]);
    assert!(matches!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Reading { .. }
    ));
    assert_eq!(runner.argvs().len(), 2);
}

#[test]
fn a_latched_version_never_runs_the_usage_read() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    fs::write(latch_in(&dir), r#"{"billed_versions":["1.2.11"]}"#).expect("write the latch");
    let runner = Scripted::answering([probe("1.2.11")]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::UpdateRequired {
            version: Some("1.2.11".to_owned())
        }
    );
    assert_eq!(runner.argvs(), [own(VERSION_ARGS)]);
}

#[test]
fn a_corrupt_latch_blocks_nothing() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    fs::write(latch_in(&dir), "{ not json").expect("write the latch");
    let runner = Scripted::answering([probe("1.2.11"), answered(0, USAGE, "")]);
    assert!(matches!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Reading { .. }
    ));
}

#[test]
fn a_billed_turn_is_latched_and_the_latch_outlives_the_process_state() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let latch = latch_in(&dir);
    let first = Scripted::answering([probe("1.2.11"), answered(0, MODEL_TURN, "")]);
    assert_eq!(
        read_with(&first, &program(), &latch),
        UsageOutcome::Billed {
            version: "1.2.11".to_owned()
        }
    );
    assert_eq!(
        fs::read_to_string(&latch).expect("the latch was written"),
        r#"{"billed_versions":["1.2.11"]}"#
    );

    let second = Scripted::answering([probe("1.2.11")]);
    assert_eq!(
        read_with(&second, &program(), &latch),
        UsageOutcome::UpdateRequired {
            version: Some("1.2.11".to_owned())
        }
    );
    assert_eq!(second.argvs(), [own(VERSION_ARGS)]);
}

#[test]
fn a_reading_wins_over_a_model_turn_in_the_same_output() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let stdout = format!("{USAGE}\n{MODEL_TURN}");
    let runner = Scripted::answering([probe("1.2.11"), answered(0, &stdout, "")]);
    assert!(matches!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Reading { .. }
    ));
    assert!(!latch_in(&dir).exists());
}

#[test]
fn a_timed_out_read_is_retried_once_after_a_pause() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.2.11"), timed_out(), answered(0, USAGE, "")]);
    assert!(matches!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Reading { .. }
    ));
    assert_eq!(runner.argvs().len(), 3);
    assert_eq!(runner.pauses.borrow().as_slice(), [RETRY_PAUSE]);
}

#[test]
fn a_read_that_times_out_twice_fails_without_a_third_attempt() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.2.11"), timed_out(), timed_out()]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Failed(FailureReason::TimedOut)
    );
    assert_eq!(runner.argvs().len(), 3);
    assert_eq!(runner.pauses.borrow().len(), 1);
}

#[test]
fn a_signed_out_answer_is_not_retried() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([
        probe("1.2.11"),
        answered(1, "", "You are not logged into Antigravity."),
    ]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::SignedOut
    );
    assert_eq!(runner.argvs().len(), 2);
}

#[test]
fn a_failed_read_names_its_cause_with_a_fixed_reason() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let cases = [
        (RATE_LIMITED, FailureReason::RateLimited),
        (
            r#"AGY_ERROR: {"error_code":403}"#,
            FailureReason::NoSubscription,
        ),
        (
            r#"AGY_ERROR: {"error_code":503}"#,
            FailureReason::ServerError,
        ),
    ];
    for (stderr, reason) in cases {
        let runner = Scripted::answering([probe("1.2.11"), answered(1, "", stderr)]);
        assert_eq!(
            read_with(&runner, &program(), &latch_in(&dir)),
            UsageOutcome::Failed(reason),
            "{stderr}"
        );
    }
}

#[test]
fn a_read_with_no_reading_and_no_cause_is_a_failure_with_no_reading() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([probe("1.2.11"), answered(2, "unknown flag", "")]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Failed(FailureReason::NoReading)
    );
}

#[test]
fn a_not_found_start_of_a_program_still_there_is_a_failure_that_backs_off() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    // The program file is still there, so a not-found start (a missing interpreter, say) is no uninstall: the reader
    // reports a failure, and its backoff keeps the program from starting on every tick.
    let runner = Scripted::answering([Err(io::Error::from(io::ErrorKind::NotFound))]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Failed(FailureReason::CouldNotStart)
    );
    assert_eq!(runner.argvs().len(), 1);
}

#[test]
fn a_version_whose_label_the_latch_cannot_store_is_never_read() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    // `1.2.11-` reads as 1.2.11, but its label is not one the latch stores, so a billed turn could not be recorded.
    let runner = Scripted::answering([probe("1.2.11-")]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::UpdateRequired { version: None }
    );
    assert_eq!(runner.argvs(), [own(VERSION_ARGS)]);
}

#[test]
fn a_timed_out_read_that_ran_a_model_turn_is_latched_and_not_retried() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let turn = AgyRun {
        exit: None,
        timed_out: true,
        stdout: MODEL_TURN.to_owned(),
        stderr: String::new(),
    };
    let runner = Scripted::answering([probe("1.2.11"), Ok(turn)]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Billed {
            version: "1.2.11".to_owned()
        }
    );
    assert_eq!(runner.argvs().len(), 2, "the turn is not run again");
    assert!(runner.pauses.borrow().is_empty());
    assert_eq!(latch::load(&latch_in(&dir)), ["1.2.11"]);
}

#[test]
fn a_program_that_cannot_start_is_a_failure_that_says_so() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let runner = Scripted::answering([Err(io::Error::from(io::ErrorKind::PermissionDenied))]);
    assert_eq!(
        read_with(&runner, &program(), &latch_in(&dir)),
        UsageOutcome::Failed(FailureReason::CouldNotStart)
    );
}

/// Not a test: stands in for agy when a test runs this executable through [`SystemRunner`]. Plain `cargo test` skips it.
#[test]
#[ignore = "a stand-in for agy, run by the real-spawn tests"]
fn fake_agy_answers_on_both_streams() {
    let _ = io::stdout().write_all(format!("{USAGE}\n").as_bytes());
    let _ = io::stderr().write_all(b"a diagnostic on stderr\n");
}

/// Not a test: a stand-in for agy that never answers.
#[test]
#[ignore = "a stand-in for agy, run by the real-spawn tests"]
fn fake_agy_never_answers() {
    thread::sleep(Duration::from_secs(120));
}

/// Runs the stand-in `name` of this executable through the system runner, for at most `timeout`.
fn run_stand_in(name: &str, timeout: Duration) -> io::Result<AgyRun> {
    let exe = std::env::current_exe().expect("the test executable");
    let test = format!("antigravity_usage::tests::{name}");
    let argv = ["--exact", test.as_str(), "--ignored", "--nocapture"];
    SystemRunner.run(&exe, &argv, timeout)
}

#[test]
fn a_hidden_child_has_its_two_streams_read_apart() {
    let run = run_stand_in("fake_agy_answers_on_both_streams", Duration::from_secs(60))
        .expect("the test executable starts");
    assert_eq!(run.exit, Some(0));
    assert!(!run.timed_out);
    assert!(
        run.stdout.lines().any(|line| line == USAGE),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr.contains("a diagnostic on stderr"),
        "{}",
        run.stderr
    );
    assert!(!run.stdout.contains("a diagnostic on stderr"));
    assert!(!run.stderr.contains(USAGE));
}

#[test]
fn a_child_past_its_time_limit_is_stopped_there() {
    let started = Instant::now();
    let run = run_stand_in("fake_agy_never_answers", Duration::from_millis(300))
        .expect("the test executable starts");
    assert!(run.timed_out);
    assert_eq!(run.exit, None);
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the child ran past its time limit"
    );
}

#[test]
fn a_program_removed_after_it_was_resolved_is_not_installed() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("agy");
    fs::write(&file, b"").expect("write the program");
    let program = AgyProgram::new(&file).expect("an existing file");
    fs::remove_file(&file).expect("remove the program");
    assert_eq!(
        read_usage(&program, &latch_in(&dir)),
        UsageOutcome::NotInstalled
    );
}
