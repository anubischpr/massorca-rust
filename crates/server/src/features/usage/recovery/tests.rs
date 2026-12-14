//! The recovery of a refused sign-in with a fake endpoint, a fake live session and a fake delegated refresh: closures
//! that count their calls. The real refresh run, and that its CLI is always stopped, are tested in core-agents
//! (`usage_refresh::tests`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use massorca_protocol::methods::usage::{UsageSource, UsageWindow, WindowKind};

use super::*;

fn token(name: &str) -> Fingerprint {
    Fingerprint::of(name.as_bytes())
}

fn reading() -> Reading {
    Reading {
        source: UsageSource::OfficialApi,
        windows: vec![UsageWindow {
            used_percent: Some(12.0),
            ..UsageWindow::new(WindowKind::Session)
        }],
        ..Reading::default()
    }
}

fn refused(name: &str) -> Option<Result<Reading, Failure>> {
    Some(Err(Failure::SignIn {
        fingerprint: token(name),
    }))
}

/// A fake world: whether a live session runs, what the delegated refresh does, and what the endpoint answers next.
struct Fake {
    live: bool,
    /// How the delegated refresh ends: `Err` when it cannot start.
    run: Result<Ran, ()>,
    answers: RefCell<VecDeque<Option<Result<Reading, Failure>>>>,
    refreshes: Cell<u32>,
    /// The token each read again was told not to send.
    not_sent: RefCell<Vec<Option<Fingerprint>>>,
}

impl Fake {
    fn new(live: bool, answers: Vec<Option<Result<Reading, Failure>>>) -> Self {
        Self {
            live,
            run: Ok(Ran::Completed),
            answers: RefCell::new(answers.into()),
            refreshes: Cell::new(0),
            not_sent: RefCell::new(Vec::new()),
        }
    }

    fn settle(
        &self,
        first: Option<Result<Reading, Failure>>,
        marks: AuthMarks,
    ) -> (Outcome, AuthMarks) {
        let live = || self.live;
        let mut refresh = || {
            self.refreshes.set(self.refreshes.get() + 1);
            self.run
        };
        let mut read_again = |refused: Option<Fingerprint>| {
            self.not_sent.borrow_mut().push(refused);
            self.answers
                .borrow_mut()
                .pop_front()
                .expect("an answer for each read")
        };
        let mut logs = || Ok(None);
        settle(
            first,
            marks,
            Recovery {
                kind: "fake-kind",
                live: &live,
                refresh: &mut refresh,
                read_again: &mut read_again,
                logs: &mut logs,
            },
        )
    }
}

#[test]
fn expired_with_a_live_session_waits_and_reads_once_the_session_rotated_it() {
    let fake = Fake::new(true, Vec::new());
    let (outcome, marks) = fake.settle(refused("expired"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::Refreshing { .. }), "{outcome:?}");
    assert_eq!(
        fake.refreshes.get(),
        0,
        "the live session refreshes it, not a run"
    );
    assert_eq!(marks.refused, Some(token("expired")), "not sent again");
    // The next cycle: the live session rotated the token, so the endpoint answers.
    let (outcome, marks) = fake.settle(Some(Ok(reading())), marks);
    assert!(matches!(outcome, Outcome::Read(Some(_))), "{outcome:?}");
    assert_eq!(marks, AuthMarks::default(), "a good read clears the marks");
    assert_eq!(fake.refreshes.get(), 0);
}

#[test]
fn a_401_then_a_200_after_the_delegated_refresh_reads_once_more() {
    let fake = Fake::new(false, vec![Some(Ok(reading()))]);
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::Read(Some(_))), "{outcome:?}");
    assert_eq!(fake.refreshes.get(), 1);
    assert_eq!(
        *fake.not_sent.borrow(),
        [Some(token("old"))],
        "the refused token is not sent again"
    );
    assert_eq!(marks, AuthMarks::default());
}

#[test]
fn a_refresh_that_does_not_rotate_reads_signed_out_and_never_runs_again_for_that_token() {
    let fake = Fake::new(false, vec![refused("old")]);
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::SignInRefused), "{outcome:?}");
    assert_eq!(fake.refreshes.get(), 1);
    // Later cycles: the same token is short-circuited as refused, and no second run starts.
    for _ in 0..3 {
        let (outcome, _) = fake.settle(refused("old"), marks);
        assert!(matches!(outcome, Outcome::SignInRefused), "{outcome:?}");
    }
    assert_eq!(fake.refreshes.get(), 1, "at most one run per token");
    // A new token (a new sign-in) earns one run of its own.
    let fake_again = Fake::new(false, vec![Some(Ok(reading()))]);
    let (outcome, _) = fake_again.settle(refused("new"), marks);
    assert!(matches!(outcome, Outcome::Read(Some(_))), "{outcome:?}");
    assert_eq!(fake_again.refreshes.get(), 1);
}

#[test]
fn a_refresh_that_rotates_to_a_token_still_refused_reads_signed_out() {
    let fake = Fake::new(false, vec![refused("rotated")]);
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::SignInRefused), "{outcome:?}");
    assert_eq!(marks.refused, Some(token("rotated")));
    assert_eq!(marks.refreshed, Some((token("rotated"), RunEnd::Completed)));
}

#[test]
fn a_refresh_that_cannot_start_is_an_error_and_is_not_retried_for_that_token() {
    let mut fake = Fake::new(false, Vec::new());
    fake.run = Err(());
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    let Outcome::EndpointFailed { reason, .. } = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(reason, NOT_REFRESHED);
    let (outcome, _) = fake.settle(refused("old"), marks);
    assert!(
        matches!(outcome, Outcome::EndpointFailed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fake.refreshes.get(),
        1,
        "a run that could not start is not tried again for that token"
    );
}

#[test]
fn a_5xx_is_an_endpoint_error_with_no_refresh() {
    let fake = Fake::new(false, Vec::new());
    let marks = AuthMarks {
        refused: Some(token("x")),
        ..AuthMarks::default()
    };
    let failure = Some(Err(Failure::Other(
        "the vendor's usage endpoint answered HTTP 503".to_owned(),
    )));
    let (outcome, kept) = fake.settle(failure, marks);
    assert!(
        matches!(outcome, Outcome::EndpointFailed { .. }),
        "{outcome:?}"
    );
    assert_eq!(kept, marks);
    assert_eq!(fake.refreshes.get(), 0);
}

#[test]
fn a_run_that_never_found_the_prompt_says_so_and_is_not_a_refusal() {
    let mut fake = Fake::new(false, Vec::new());
    fake.run = Ok(Ran::PromptNotFound);
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    let Outcome::EndpointFailed { reason, .. } = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(reason, PROMPT_NOT_FOUND);
    assert_ne!(PROMPT_NOT_FOUND, NOT_REFRESHED);
    assert!(
        fake.not_sent.borrow().is_empty(),
        "nothing was asked, so nothing is read again"
    );
    // The next cycle keeps the same text and starts no second run for the token.
    let (outcome, _) = fake.settle(refused("old"), marks);
    let Outcome::EndpointFailed { reason, .. } = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(reason, PROMPT_NOT_FOUND);
    assert_eq!(fake.refreshes.get(), 1);
    // A run that did send the usage command and did not rotate is the refusal: signed out.
    let refusing = Fake::new(false, vec![refused("old")]);
    let (outcome, _) = refusing.settle(refused("old"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::SignInRefused), "{outcome:?}");
}

#[test]
fn a_run_a_launch_stopped_keeps_the_refused_token_and_no_run_for_it() {
    let mut fake = Fake::new(false, Vec::new());
    fake.run = Ok(Ran::Stopped);
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::Refreshing { .. }), "{outcome:?}");
    assert_eq!(
        marks,
        AuthMarks {
            refused: Some(token("old")),
            ..AuthMarks::default()
        },
        "the refused token is not sent again, and no run is counted for it"
    );
    assert!(fake.not_sent.borrow().is_empty());
    // The next cycle may run again, as the launched session may not have rotated it yet.
    fake.run = Ok(Ran::Completed);
    let again = Fake::new(false, vec![Some(Ok(reading()))]);
    let (outcome, _) = again.settle(refused("old"), marks);
    assert!(matches!(outcome, Outcome::Read(Some(_))), "{outcome:?}");
    assert_eq!(again.refreshes.get(), 1);
}

/// Each read logs the path that resolved it, with its kind and the delegated run's outcome, and no token.
#[test]
fn each_read_logs_the_path_that_resolved_it_and_no_token() {
    let captured = crate::features::usage::fake_endpoint::Captured::default();
    let _log_lock = crate::features::usage::fake_endpoint::log_capture_lock();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        let token = || refused("zqxmarker-token");
        Fake::new(false, Vec::new()).settle(Some(Ok(reading())), AuthMarks::default());
        Fake::new(true, Vec::new()).settle(token(), AuthMarks::default());
        Fake::new(false, vec![Some(Ok(reading()))]).settle(token(), AuthMarks::default());
        Fake::new(false, vec![token()]).settle(token(), AuthMarks::default());
        Fake::new(false, Vec::new()).settle(
            Some(Err(Failure::Other("the endpoint failed".to_owned()))),
            AuthMarks::default(),
        );
    });
    let logs = captured.text();
    for path in [
        "valid",
        "live_session_wait",
        "delegated_refresh",
        "endpoint_refused",
        "other_failure",
    ] {
        assert!(logs.contains(&format!("path=\"{path}\"")), "{path}: {logs}");
    }
    assert!(logs.contains("run=\"completed\""), "{logs}");
    assert!(logs.contains("kind=\"fake-kind\""), "{logs}");
    assert!(!logs.contains("zqxmarker"), "{logs}");
}

#[test]
fn a_missing_access_token_reads_signed_out_without_refresh_and_recovers_after_sign_in() {
    let fake = Fake::new(true, Vec::new());
    let prior_marks = AuthMarks {
        refused: Some(token("old")),
        refreshed: Some((token("old"), RunEnd::Completed)),
        ..AuthMarks::default()
    };
    let (outcome, marks) = fake.settle(Some(Err(Failure::SignedOut)), prior_marks);
    assert!(matches!(outcome, Outcome::SignInRefused), "{outcome:?}");
    assert_eq!(fake.refreshes.get(), 0, "no refresh without a token");
    assert_eq!(
        marks,
        AuthMarks {
            token_missing: true,
            ..AuthMarks::default()
        },
        "marks token missing while clearing stale refused/refreshed state"
    );

    let (outcome, marks) = fake.settle(Some(Ok(reading())), marks);
    assert!(matches!(outcome, Outcome::Read(Some(_))), "{outcome:?}");
    assert_eq!(marks, AuthMarks::default());
}

#[test]
fn a_refresh_that_clears_the_access_token_reads_signed_out() {
    let fake = Fake::new(false, vec![Some(Err(Failure::SignedOut))]);
    let (outcome, marks) = fake.settle(refused("old"), AuthMarks::default());
    assert!(matches!(outcome, Outcome::SignInRefused), "{outcome:?}");
    assert_eq!(fake.refreshes.get(), 1);
    assert_eq!(
        marks,
        AuthMarks {
            token_missing: true,
            ..AuthMarks::default()
        }
    );
}
