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
//!
//! Each read logs at debug the path that resolved it (`path`), with the delegated run's outcome (`run`) and the kind, never
//! a token.

use massorca_core_agents::account_credential::Fingerprint;

use super::official::Failure;
use super::{Outcome, Reading};

/// What the service remembers of an account's sign-in between reads, without its token. Cleared by a good read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AuthMarks {
    /// A token the endpoint refused, or that had expired: never sent again.
    pub(super) refused: Option<Fingerprint>,
    /// The token a delegated refresh ran for, and how its run ended: one run per token at most.
    pub(super) refreshed: Option<(Fingerprint, RunEnd)>,
    /// The credential file on disk held no usable access token during the last read.
    pub(super) token_missing: bool,
}

impl AuthMarks {
    /// Whether the last usage read itself proved the account is signed out (either a refused token or a
    /// missing/empty access token on disk), distinguishing it from an entry parked only because the
    /// account row in the store was `needs_sign_in`.
    pub(super) fn read_signed_out(self) -> bool {
        self.refused.is_some() || self.token_missing
    }
}

/// How a delegated refresh's run ended, as the marks keep it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunEnd {
    /// The CLI was handed its usage command: a token still refused after it is refused by the vendor.
    Completed,
    /// The CLI could not be started.
    NotStarted,
    /// The CLI never showed its input prompt, so it was handed nothing.
    PromptNotFound,
}

/// How a delegated refresh that ran ended, as the caller reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ran {
    /// The CLI was handed its usage command (rotated or not).
    Completed,
    /// The CLI never showed its input prompt.
    PromptNotFound,
    /// A session launch on the account stopped it: that session refreshes the credential.
    Stopped,
}

/// The error of an account whose sign-in expired when its CLI could not be started to refresh it.
pub(super) const NOT_REFRESHED: &str =
    "the account's sign-in expired, and its agent could not be started to refresh it";

/// The error of an account whose sign-in expired when its CLI ran but never showed its input prompt, so it could not be
/// asked to refresh it. Distinct from a refusal (state `signed_out`): nothing was asked. It names no screen text.
pub(super) const PROMPT_NOT_FOUND: &str = "the account's sign-in expired, and its agent ran to refresh it but never showed its input prompt";

/// How a read recovers: the kind (for the debug line only), whether a live session uses the account, the delegated
/// refresh (`Ok` once its run ended), the endpoint read again with the token it must not send, and the local logs.
pub(super) struct Recovery<'a> {
    pub(super) kind: &'a str,
    pub(super) live: &'a dyn Fn() -> bool,
    pub(super) refresh: &'a mut dyn FnMut() -> Result<Ran, ()>,
    pub(super) read_again:
        &'a mut dyn FnMut(Option<Fingerprint>) -> Option<Result<Reading, Failure>>,
    pub(super) logs: &'a mut dyn FnMut() -> Result<Option<Reading>, String>,
}

/// The path that resolved a read, for its debug line: the path, and how the delegated run for the token ended (`none`
/// on a path with no run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Path {
    /// No endpoint for the kind: the logs were read.
    NoEndpoint,
    /// The endpoint answered with a reading.
    Valid,
    /// The endpoint failed for another reason.
    OtherFailure,
    /// A live session of the account rotates its credential: the read waits for it.
    LiveSessionWait,
    /// The delegated refresh ran, now or earlier for the same token, and this is how its run ended.
    DelegatedRefresh(&'static str),
    /// The endpoint refused the sign-in again after a run that completed, now or earlier for the same token.
    EndpointRefused(&'static str),
    /// The credential file had no usable access token, so the account is signed out.
    SignedOut,
}

impl Path {
    fn name(self) -> &'static str {
        match self {
            Self::NoEndpoint => "no_endpoint",
            Self::Valid => "valid",
            Self::OtherFailure => "other_failure",
            Self::LiveSessionWait => "live_session_wait",
            Self::DelegatedRefresh(_) => "delegated_refresh",
            Self::EndpointRefused(_) => "endpoint_refused",
            Self::SignedOut => "signed_out",
        }
    }

    fn run(self) -> &'static str {
        match self {
            Self::DelegatedRefresh(run) | Self::EndpointRefused(run) => run,
            Self::NoEndpoint
            | Self::Valid
            | Self::OtherFailure
            | Self::LiveSessionWait
            | Self::SignedOut => "none",
        }
    }
}

/// The outcome of a read whose first answer from the endpoint was `first`, and the marks to keep. Logs at debug which
/// path resolved the read.
pub(super) fn settle(
    first: Option<Result<Reading, Failure>>,
    marks: AuthMarks,
    with: Recovery<'_>,
) -> (Outcome, AuthMarks) {
    let kind = with.kind;
    let (outcome, marks, path) = resolve(first, marks, with);
    tracing::debug!(
        kind,
        path = path.name(),
        run = path.run(),
        "a usage read was resolved"
    );
    (outcome, marks)
}

/// The outcome of the read, the marks to keep, and the path that resolved it.
fn resolve(
    first: Option<Result<Reading, Failure>>,
    marks: AuthMarks,
    with: Recovery<'_>,
) -> (Outcome, AuthMarks, Path) {
    let fingerprint = match first {
        None => {
            return (
                Outcome::from((with.logs)()),
                AuthMarks::default(),
                Path::NoEndpoint,
            );
        }
        Some(Ok(reading)) => {
            return (
                Outcome::Read(Some(reading)),
                AuthMarks::default(),
                Path::Valid,
            );
        }
        Some(Err(Failure::Other(reason))) => {
            let logs = (with.logs)();
            return (
                Outcome::EndpointFailed { reason, logs },
                marks,
                Path::OtherFailure,
            );
        }
        Some(Err(Failure::SignedOut)) => {
            return (
                Outcome::SignInRefused,
                AuthMarks {
                    token_missing: true,
                    ..AuthMarks::default()
                },
                Path::SignedOut,
            );
        }
        Some(Err(Failure::SignIn { fingerprint })) => fingerprint,
    };
    let mut kept = AuthMarks {
        refused: Some(fingerprint),
        token_missing: false,
        ..marks
    };
    if (with.live)() {
        return (
            Outcome::Refreshing {
                logs: (with.logs)(),
            },
            kept,
            Path::LiveSessionWait,
        );
    }
    let failed = |reason: &str, with: Recovery<'_>| {
        let logs = (with.logs)();
        Outcome::EndpointFailed {
            reason: reason.to_owned(),
            logs,
        }
    };
    match marks.refreshed {
        Some((ran_for, end)) if ran_for == fingerprint => {
            let path = match end {
                RunEnd::Completed => Path::EndpointRefused("completed"),
                RunEnd::NotStarted => Path::DelegatedRefresh("not_started"),
                RunEnd::PromptNotFound => Path::DelegatedRefresh("prompt_not_found"),
            };
            let outcome = match end {
                RunEnd::Completed => Outcome::SignInRefused,
                RunEnd::NotStarted => failed(NOT_REFRESHED, with),
                RunEnd::PromptNotFound => failed(PROMPT_NOT_FOUND, with),
            };
            return (outcome, kept, path);
        }
        _ => {}
    }
    match (with.refresh)() {
        Err(()) => {
            kept.refreshed = Some((fingerprint, RunEnd::NotStarted));
            return (
                failed(NOT_REFRESHED, with),
                kept,
                Path::DelegatedRefresh("not_started"),
            );
        }
        Ok(Ran::PromptNotFound) => {
            kept.refreshed = Some((fingerprint, RunEnd::PromptNotFound));
            return (
                failed(PROMPT_NOT_FOUND, with),
                kept,
                Path::DelegatedRefresh("prompt_not_found"),
            );
        }
        // A launch won: its session refreshes the credential, as with a live session. Not signed out and no run counted:
        // the token the endpoint refused is still not sent again, and the next cycle reads again.
        Ok(Ran::Stopped) => {
            let logs = (with.logs)();
            return (
                Outcome::Refreshing { logs },
                kept,
                Path::DelegatedRefresh("stopped"),
            );
        }
        Ok(Ran::Completed) => {}
    }
    kept.refreshed = Some((fingerprint, RunEnd::Completed));
    match (with.read_again)(Some(fingerprint)) {
        Some(Ok(reading)) => (
            Outcome::Read(Some(reading)),
            AuthMarks::default(),
            Path::DelegatedRefresh("completed"),
        ),
        // Refused after a run that completed, rotated or not: signed out, until the credential changes.
        Some(Err(Failure::SignIn { fingerprint })) => (
            Outcome::SignInRefused,
            AuthMarks {
                refused: Some(fingerprint),
                refreshed: Some((fingerprint, RunEnd::Completed)),
                token_missing: false,
            },
            Path::EndpointRefused("completed"),
        ),
        // The refresh run cleared the access token instead of rotating it: signed out with missing token marked.
        Some(Err(Failure::SignedOut)) => (
            Outcome::SignInRefused,
            AuthMarks {
                token_missing: true,
                ..AuthMarks::default()
            },
            Path::EndpointRefused("completed"),
        ),
        Some(Err(Failure::Other(reason))) => {
            let logs = (with.logs)();
            (
                Outcome::EndpointFailed { reason, logs },
                kept,
                Path::DelegatedRefresh("completed"),
            )
        }
        None => (
            Outcome::from((with.logs)()),
            kept,
            Path::DelegatedRefresh("completed"),
        ),
    }
}

#[cfg(test)]
mod tests;
