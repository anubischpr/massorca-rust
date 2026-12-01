//! What a usage read does when the vendor's endpoint will not take an account's sign-in (decision 0056, amendment of
//! 2026-11-30): its token expired, so it was not sent, or the endpoint answered HTTP 401.
//!
//! In order: while a live session of the account runs, its CLI rotates the credential, so the read waits for it
//! ([`Outcome::Refreshing`]) and reads again on the next cycle. With no live session, the account's own CLI is run once,
//! hidden, to refresh it (`Agents::refresh_usage_credential`), and the endpoint is asked once more. Only when that run
//! completed and the sign-in is still refused does the account read as signed out ([`Outcome::SignInRefused`]). A run that
//! could not start is an error, with the usual backoff. MassOrca never refreshes a token itself (decision 0176).
//!
//! Nothing here writes the account's own state: that stays the account check's (decision 0059). At most one run per token
//! ([`AuthMarks::refreshed`]), and a token the endpoint refused, or that expired, is never sent again
//! ([`AuthMarks::refused`]), so a broken account costs a file read per cycle, not a request or a CLI start.

use massorca_core_agents::account_credential::Fingerprint;

use super::official::Failure;
use super::{Outcome, Reading};

/// What the service remembers of an account's sign-in between reads, without its token. Cleared by a good read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AuthMarks {
    /// A token the endpoint refused, or that had expired: never sent again.
    pub(super) refused: Option<Fingerprint>,
    /// The token a delegated refresh ran for, and whether the run completed: one run per token at most.
    pub(super) refreshed: Option<(Fingerprint, bool)>,
}

/// The error of an account whose sign-in expired when its CLI could not be started to refresh it.
pub(super) const NOT_REFRESHED: &str =
    "the account's sign-in expired, and its agent could not be started to refresh it";

/// How a read recovers: whether a live session uses the account, the delegated refresh (`Ok` once its run completed),
/// the endpoint read again with the token it must not send, and the local logs.
pub(super) struct Recovery<'a> {
    pub(super) live: &'a dyn Fn() -> bool,
    pub(super) refresh: &'a mut dyn FnMut() -> Result<(), ()>,
    pub(super) read_again:
        &'a mut dyn FnMut(Option<Fingerprint>) -> Option<Result<Reading, Failure>>,
    pub(super) logs: &'a mut dyn FnMut() -> Result<Option<Reading>, String>,
}

/// The outcome of a read whose first answer from the endpoint was `first`, and the marks to keep.
pub(super) fn settle(
    first: Option<Result<Reading, Failure>>,
    marks: AuthMarks,
    with: Recovery<'_>,
) -> (Outcome, AuthMarks) {
    let fingerprint = match first {
        None => return (Outcome::from((with.logs)()), AuthMarks::default()),
        Some(Ok(reading)) => return (Outcome::Read(Some(reading)), AuthMarks::default()),
        Some(Err(Failure::Other(reason))) => {
            let logs = (with.logs)();
            return (Outcome::EndpointFailed { reason, logs }, marks);
        }
        Some(Err(Failure::SignIn { fingerprint })) => fingerprint,
    };
    let mut kept = AuthMarks {
        refused: Some(fingerprint),
        ..marks
    };
    if (with.live)() {
        return (
            Outcome::Refreshing {
                logs: (with.logs)(),
            },
            kept,
        );
    }
    match marks.refreshed {
        Some((ran_for, true)) if ran_for == fingerprint => return (Outcome::SignInRefused, kept),
        Some((ran_for, false)) if ran_for == fingerprint => {
            let logs = (with.logs)();
            let reason = NOT_REFRESHED.to_owned();
            return (Outcome::EndpointFailed { reason, logs }, kept);
        }
        _ => {}
    }
    if (with.refresh)().is_err() {
        kept.refreshed = Some((fingerprint, false));
        let logs = (with.logs)();
        let reason = NOT_REFRESHED.to_owned();
        return (Outcome::EndpointFailed { reason, logs }, kept);
    }
    kept.refreshed = Some((fingerprint, true));
    match (with.read_again)(Some(fingerprint)) {
        Some(Ok(reading)) => (Outcome::Read(Some(reading)), AuthMarks::default()),
        // Refused after a run that completed, rotated or not: signed out, until the credential changes.
        Some(Err(Failure::SignIn { fingerprint })) => (
            Outcome::SignInRefused,
            AuthMarks {
                refused: Some(fingerprint),
                refreshed: Some((fingerprint, true)),
            },
        ),
        Some(Err(Failure::Other(reason))) => {
            let logs = (with.logs)();
            (Outcome::EndpointFailed { reason, logs }, kept)
        }
        None => (Outcome::from((with.logs)()), kept),
    }
}

#[cfg(test)]
mod tests;
