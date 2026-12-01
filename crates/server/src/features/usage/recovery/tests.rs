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
    refresh_starts: bool,
    answers: RefCell<VecDeque<Option<Result<Reading, Failure>>>>,
    refreshes: Cell<u32>,
    /// The token each read again was told not to send.
    not_sent: RefCell<Vec<Option<Fingerprint>>>,
}

impl Fake {
    fn new(live: bool, answers: Vec<Option<Result<Reading, Failure>>>) -> Self {
        Self {
            live,
            refresh_starts: true,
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
            if self.refresh_starts { Ok(()) } else { Err(()) }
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
    assert_eq!(marks.refreshed, Some((token("rotated"), true)));
}

#[test]
fn a_refresh_that_cannot_start_is_an_error_and_is_not_retried_for_that_token() {
    let mut fake = Fake::new(false, Vec::new());
    fake.refresh_starts = false;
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
        refreshed: None,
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
