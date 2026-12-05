//! The seam between the usage read and a running agy, and the gate that keeps one agy run at a time in the process.

use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use super::command::OUTPUT_LIMIT;
use crate::model_catalog::run_capped;

/// One agy run that started: how it ended, and what it printed on each stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgyRun {
    pub(crate) exit: Option<i32>,
    pub(crate) timed_out: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl AgyRun {
    /// Whether the run exited with status 0 before its time limit.
    pub(crate) fn succeeded(&self) -> bool {
        self.exit == Some(0) && !self.timed_out
    }
}

/// Starts agy programs. An error is a program that did not start, which carries the reason as its kind.
pub(crate) trait AgyRunner {
    fn run(&self, program: &Path, args: &[&str], timeout: Duration) -> io::Result<AgyRun>;

    /// Waits before the retry of a usage read that timed out.
    fn pause(&self, duration: Duration) {
        thread::sleep(duration);
    }
}

/// Runs agy as a hidden child of this process.
pub(crate) struct SystemRunner;

impl AgyRunner for SystemRunner {
    fn run(&self, program: &Path, args: &[&str], timeout: Duration) -> io::Result<AgyRun> {
        let mut command = massorca_process::command(program);
        command.args(args);
        let run = run_capped(&mut command, None, timeout, OUTPUT_LIMIT)?;
        Ok(AgyRun {
            exit: run.exit,
            timed_out: run.timed_out,
            stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
        })
    }
}

/// One agy run at a time in this process: overlapping runs share one credential store.
static GATE: Mutex<()> = Mutex::new(());

/// Runs `body` while no other gated body runs.
pub(crate) fn gated<T>(body: impl FnOnce() -> T) -> T {
    let _held = GATE.lock().unwrap_or_else(PoisonError::into_inner);
    body()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    #[cfg(windows)]
    use crate::console_window;

    #[test]
    fn gated_bodies_never_overlap() {
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    gated(|| {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(20));
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                });
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_run_succeeds_only_on_exit_zero_before_its_time_limit() {
        let run = |exit, timed_out| AgyRun {
            exit,
            timed_out,
            stdout: String::new(),
            stderr: String::new(),
        };
        assert!(run(Some(0), false).succeeded());
        assert!(!run(Some(1), false).succeeded());
        assert!(!run(None, true).succeeded());
        assert!(!run(None, false).succeeded());
    }

    /// The usage runner starts agy with no console window of its own. This test binary stands in for agy, and its child
    /// reports no window.
    #[cfg(windows)]
    #[test]
    fn the_usage_runner_starts_agy_without_a_console_window() {
        let run = SystemRunner
            .run(
                &console_window::test_binary(),
                &console_window::CHILD_ARGS,
                Duration::from_secs(60),
            )
            .expect("the test binary starts");
        assert!(run.succeeded(), "the child did not pass: {run:?}");
        assert!(
            console_window::reports_no_window(&run.stdout),
            "the usage runner's child has a console window: {run:?}"
        );
    }
}
