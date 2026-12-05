//! Antigravity's usage, read from the `agy` CLI.
//!
//! Why the CLI: agy holds its Google credential in the OS keyring and mints its own access token, so the quota endpoint
//! cannot be called from outside agy. Print mode answers `/usage` as a command, with no conversation and no quota spent
//! (verified on agy 1.2.11). Older builds send `/usage` to the model as a prompt, which is a billed turn, so the read
//! checks a version floor first and latches a version that billed a turn.

mod command;
pub mod failure;
pub mod host_programs;
pub(crate) mod latch;
pub mod reading;
mod run;
pub mod version;

use std::io;
use std::path::Path;

use massorca_core_store::now_ms;
use massorca_protocol::methods::usage::UsageWindow;

use command::{RETRY_PAUSE, USAGE_ARGS, USAGE_TIMEOUT, VERSION_ARGS, VERSION_TIMEOUT};
use failure::Cause;
use reading::{shows_model_turn, windows_from_stdout};
use run::{AgyRun, AgyRunner, SystemRunner};
use version::AgyVersion;

pub use command::{AgyProgram, RefusedProgram};

/// What one read of the Antigravity usage found.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageOutcome {
    /// agy answered with the quota: its windows, read at `observed_at_ms`.
    Reading {
        windows: Vec<UsageWindow>,
        observed_at_ms: i64,
    },
    /// No agy program starts at the path.
    NotInstalled,
    /// agy printed a version below [`version::MIN_VERSION`], one the latch cannot store, or one that latched a billed
    /// turn before, so `/usage` was not run. `version` is the version agy printed, when the latch can store it.
    UpdateRequired { version: Option<String> },
    /// No account is signed in to agy.
    SignedOut,
    /// agy ran `/usage` as a model turn, which spent quota; this version is latched now.
    Billed { version: String },
    /// The read failed, for a reason with a fixed message.
    Failed(FailureReason),
}

/// Why a read failed. Each reason has one fixed message, which never carries agy's output or a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureReason {
    /// agy could not be started.
    CouldNotStart,
    /// The usage read was still running at its time limit, after its one retry.
    TimedOut,
    /// The account is signed in but has no Antigravity subscription.
    NoSubscription,
    /// The account's quota is used up for now.
    RateLimited,
    /// The Antigravity service failed.
    ServerError,
    /// agy answered, but with no quota reading and no known cause.
    NoReading,
    /// The version probe was still running at its time limit.
    VersionTimedOut,
    /// The version probe failed or printed no version.
    VersionUnreadable,
}

impl FailureReason {
    /// The fixed text for this reason.
    pub fn message(self) -> &'static str {
        match self {
            Self::CouldNotStart => "Antigravity usage is not available: the CLI could not start.",
            Self::TimedOut => "Antigravity usage is not available: the CLI timed out.",
            Self::NoSubscription => "No Antigravity subscription, so usage is not available.",
            Self::RateLimited => "Antigravity usage is rate limited for this account.",
            Self::ServerError => "Antigravity usage is not available: the service failed.",
            Self::NoReading => "Antigravity usage is not available: no quota was reported.",
            Self::VersionTimedOut => {
                "Antigravity usage is not available: the CLI did not report its version in time."
            }
            Self::VersionUnreadable => {
                "Antigravity usage is not available: the CLI's version could not be read."
            }
        }
    }
}

/// Reads the Antigravity usage through `program`, with `latch` the file that records the versions that billed a turn.
/// The read blocks for up to about 70 seconds, so call it off the async runtime.
pub fn read_usage(program: &AgyProgram, latch: &Path) -> UsageOutcome {
    run::gated(|| read_with(&SystemRunner, program, latch))
}

/// The read with `runner` standing in for agy. The caller holds the gate.
fn read_with(runner: &dyn AgyRunner, program: &AgyProgram, latch: &Path) -> UsageOutcome {
    let probe = match runner.run(program.path(), VERSION_ARGS, VERSION_TIMEOUT) {
        Ok(run) => run,
        Err(error) => return start_failure(program, &error),
    };
    // The probe's shape only, never its output: enough to tell a slow, failed or silent probe apart on a real host.
    tracing::debug!(
        exit = ?probe.exit,
        timed_out = probe.timed_out,
        stdout_bytes = probe.stdout.len(),
        stderr_bytes = probe.stderr.len(),
        "agy version probe ended"
    );
    // A probe that did not answer says nothing about the version: it is a failure that backs off, never a request to
    // update. Only a version agy printed can be below the floor.
    if probe.timed_out {
        return UsageOutcome::Failed(FailureReason::VersionTimedOut);
    }
    let Some(version) = probe
        .succeeded()
        .then(|| AgyVersion::read(&probe.stdout, &probe.stderr))
        .flatten()
    else {
        return UsageOutcome::Failed(FailureReason::VersionUnreadable);
    };
    let label = version.label().to_owned();
    // A label the latch cannot store could not record a billed turn, so this version is never read.
    if !latch::is_label(&label) {
        return UsageOutcome::UpdateRequired { version: None };
    }
    if !version.reaches_floor() || latch::load(latch).contains(&label) {
        return UsageOutcome::UpdateRequired {
            version: Some(label),
        };
    }
    let usage = match usage_run(runner, program) {
        Ok(run) => run,
        Err(error) => return start_failure(program, &error),
    };
    // A timed-out run that ran a model turn spent quota: it is latched, not reported as a timeout.
    if usage.timed_out {
        return if shows_model_turn(&usage.stdout) {
            billed(latch, label)
        } else {
            UsageOutcome::Failed(FailureReason::TimedOut)
        };
    }
    if let Some(windows) = windows_from_stdout(&usage.stdout) {
        return UsageOutcome::Reading {
            windows,
            observed_at_ms: now_ms(),
        };
    }
    if shows_model_turn(&usage.stdout) {
        return billed(latch, label);
    }
    match failure::classify(&usage.stdout, &usage.stderr) {
        Some(Cause::SignedOut) => UsageOutcome::SignedOut,
        Some(Cause::NoSubscription) => UsageOutcome::Failed(FailureReason::NoSubscription),
        Some(Cause::RateLimited) => UsageOutcome::Failed(FailureReason::RateLimited),
        Some(Cause::ServerError) => UsageOutcome::Failed(FailureReason::ServerError),
        None => UsageOutcome::Failed(FailureReason::NoReading),
    }
}

/// The outcome of a program that did not start. Not installed only when its file is gone: a file that is there but does
/// not start, a missing interpreter say, is a failure that backs off instead.
fn start_failure(program: &AgyProgram, error: &io::Error) -> UsageOutcome {
    if error.kind() == io::ErrorKind::NotFound && !program.path().is_file() {
        UsageOutcome::NotInstalled
    } else {
        UsageOutcome::Failed(FailureReason::CouldNotStart)
    }
}

/// The outcome of a model turn that spent quota: its version is latched, so it is not run as a prompt again.
fn billed(latch: &Path, label: String) -> UsageOutcome {
    if let Err(error) = latch::record(latch, &label) {
        tracing::warn!(%error, "could not record a billed agy version");
    }
    UsageOutcome::Billed { version: label }
}

/// One usage read, retried once after a pause when the first one timed out. A run that timed out after a model turn is
/// not retried: the turn spent its quota, and the caller latches its version.
fn usage_run(runner: &dyn AgyRunner, program: &AgyProgram) -> io::Result<AgyRun> {
    let run = runner.run(program.path(), USAGE_ARGS, USAGE_TIMEOUT)?;
    if !run.timed_out || shows_model_turn(&run.stdout) {
        return Ok(run);
    }
    runner.pause(RETRY_PAUSE);
    runner.run(program.path(), USAGE_ARGS, USAGE_TIMEOUT)
}

#[cfg(test)]
mod tests;
