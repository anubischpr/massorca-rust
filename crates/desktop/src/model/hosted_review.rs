//! The review glyph of a session row (SCM-07, A100): which review of the session's branch the row shows, its shape,
//! its tint and its tooltip. Plain functions over the service's answer, so tests call them without GPUI.

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewChecks, HostedReviewForBranch, HostedReviewStale, HostedReviewState,
};

use crate::model::usage::ago_text;

/// The shape of the glyph, which tells the review's state. The same shapes serve every provider (A100).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewShape {
    /// `git-pull-request`
    Open,
    /// `git-pull-request-draft`
    Draft,
    /// `git-merge`
    Merged,
    /// `git-pull-request-closed`
    Closed,
}

/// The glyph's tint, by token. While the review is open it tells the checks; draft, merged and closed keep their
/// state tint whatever the checks say (A100).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewTint {
    /// `status.danger.fg`: open, checks failing.
    Failing,
    /// `status.warning.fg`: open, checks running.
    Running,
    /// `status.success.fg`: open, checks passing or none.
    Passing,
    /// `text.tertiary`: draft or closed, or a checks value this build does not know.
    Muted,
    /// `review.merged.fg`: merged.
    Merged,
}

/// One review glyph of a session row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewGlyph {
    pub shape: ReviewShape,
    pub tint: ReviewTint,
    /// The review in words, such as "Pull request #128: open, checks failing".
    pub summary: String,
    /// When the provider last answered, in Unix seconds, when the glyph keeps a last known state.
    pub last_known_at: Option<u64>,
}

impl ReviewGlyph {
    /// The tooltip and accessible words: the summary, then the age of a last known state (SidebarRow.md).
    pub fn tooltip(&self, now_ms: i64) -> String {
        match self.last_known_at {
            Some(answered_at) => format!(
                "{}. Last known state, {}",
                self.summary,
                ago_text(now_ms - seconds_in_ms(answered_at))
            ),
            None => self.summary.clone(),
        }
    }
}

/// The glyph of a branch's answer, or `None` when nothing is drawn: no review, a provider this build does not
/// offer reviews for, or a review in a state this build does not know.
pub fn review_glyph(answer: &HostedReviewForBranch) -> Option<ReviewGlyph> {
    match answer {
        HostedReviewForBranch::Review {
            provider,
            review,
            stale,
        } => glyph_of(*provider, review, stale.as_ref()),
        HostedReviewForBranch::NoReview { .. } | HostedReviewForBranch::Unsupported { .. } => None,
    }
}

fn glyph_of(
    provider: Provider,
    review: &HostedReview,
    stale: Option<&HostedReviewStale>,
) -> Option<ReviewGlyph> {
    let (shape, tint, state) = match review.state {
        HostedReviewState::Open => {
            let (tint, checks) = checks_of(review.checks);
            (ReviewShape::Open, tint, format!("open{checks}"))
        }
        HostedReviewState::Draft => (ReviewShape::Draft, ReviewTint::Muted, "draft".to_owned()),
        HostedReviewState::Merged => (ReviewShape::Merged, ReviewTint::Merged, "merged".to_owned()),
        HostedReviewState::Closed => (ReviewShape::Closed, ReviewTint::Muted, "closed".to_owned()),
        HostedReviewState::Unknown => return None,
    };
    Some(ReviewGlyph {
        shape,
        tint,
        summary: format!("{}: {state}", reference(provider, review.number)),
        last_known_at: stale.map(|stale| stale.answered_at),
    })
}

/// The tint of an open review and the words its checks add: a checks value this build does not know names none.
fn checks_of(checks: HostedReviewChecks) -> (ReviewTint, &'static str) {
    match checks {
        HostedReviewChecks::Failing => (ReviewTint::Failing, ", checks failing"),
        HostedReviewChecks::Pending => (ReviewTint::Running, ", checks running"),
        HostedReviewChecks::Passing => (ReviewTint::Passing, ", checks passing"),
        HostedReviewChecks::None => (ReviewTint::Passing, ""),
        HostedReviewChecks::Unknown => (ReviewTint::Muted, ""),
    }
}

/// The provider's name for the review and its number: "Merge request !42" on GitLab, "Pull request #128" otherwise.
fn reference(provider: Provider, number: u64) -> String {
    match provider {
        Provider::Gitlab => format!("Merge request !{number}"),
        _ => format!("Pull request #{number}"),
    }
}

/// Unix seconds as milliseconds, saturating so a far-future value never overflows.
fn seconds_in_ms(seconds: u64) -> i64 {
    i64::try_from(seconds)
        .unwrap_or(i64::MAX)
        .saturating_mul(1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::hosted_review::{HostedReviewStaleReason, HostedReviewState};

    fn review(state: HostedReviewState, checks: HostedReviewChecks) -> HostedReview {
        HostedReview {
            number: 128,
            title: "Fix login redirect".to_owned(),
            state,
            url: "https://example.invalid/acme/app/pull/128".to_owned(),
            checks,
        }
    }

    fn answer(provider: Provider, review: HostedReview) -> HostedReviewForBranch {
        HostedReviewForBranch::Review {
            provider,
            review,
            stale: None,
        }
    }

    fn glyph(state: HostedReviewState, checks: HostedReviewChecks) -> ReviewGlyph {
        review_glyph(&answer(Provider::Github, review(state, checks)))
            .expect("a review draws a glyph")
    }

    #[test]
    fn an_open_review_takes_its_shape_and_tint_from_its_checks() {
        let failing = glyph(HostedReviewState::Open, HostedReviewChecks::Failing);
        assert_eq!(failing.shape, ReviewShape::Open);
        assert_eq!(failing.tint, ReviewTint::Failing);
        assert_eq!(failing.summary, "Pull request #128: open, checks failing");

        let running = glyph(HostedReviewState::Open, HostedReviewChecks::Pending);
        assert_eq!(running.tint, ReviewTint::Running);
        assert_eq!(running.summary, "Pull request #128: open, checks running");

        let passing = glyph(HostedReviewState::Open, HostedReviewChecks::Passing);
        assert_eq!(passing.tint, ReviewTint::Passing);
        assert_eq!(passing.summary, "Pull request #128: open, checks passing");
    }

    #[test]
    fn an_open_review_without_checks_is_green_and_names_no_checks() {
        let none = glyph(HostedReviewState::Open, HostedReviewChecks::None);
        assert_eq!(none.shape, ReviewShape::Open);
        assert_eq!(none.tint, ReviewTint::Passing);
        assert_eq!(none.summary, "Pull request #128: open");
    }

    #[test]
    fn a_checks_value_this_build_does_not_know_is_muted_and_names_no_checks() {
        let unknown = glyph(HostedReviewState::Open, HostedReviewChecks::Unknown);
        assert_eq!(unknown.tint, ReviewTint::Muted);
        assert_eq!(unknown.summary, "Pull request #128: open");
    }

    #[test]
    fn a_draft_keeps_its_state_tint_whatever_its_checks_say() {
        let draft = glyph(HostedReviewState::Draft, HostedReviewChecks::Failing);
        assert_eq!(draft.shape, ReviewShape::Draft);
        assert_eq!(draft.tint, ReviewTint::Muted);
        assert_eq!(draft.summary, "Pull request #128: draft");
    }

    #[test]
    fn a_merged_review_uses_the_merged_token_and_a_closed_one_is_muted() {
        let merged = glyph(HostedReviewState::Merged, HostedReviewChecks::Failing);
        assert_eq!(merged.shape, ReviewShape::Merged);
        assert_eq!(merged.tint, ReviewTint::Merged);
        assert_eq!(merged.summary, "Pull request #128: merged");

        let closed = glyph(HostedReviewState::Closed, HostedReviewChecks::Passing);
        assert_eq!(closed.shape, ReviewShape::Closed);
        assert_eq!(closed.tint, ReviewTint::Muted);
        assert_eq!(closed.summary, "Pull request #128: closed");
    }

    #[test]
    fn a_review_state_this_build_does_not_know_draws_no_glyph() {
        let unknown = review_glyph(&answer(
            Provider::Github,
            review(HostedReviewState::Unknown, HostedReviewChecks::Passing),
        ));
        assert_eq!(unknown, None);
    }

    #[test]
    fn gitlab_reviews_are_merge_requests_with_a_bang_number() {
        let open = review_glyph(&answer(
            Provider::Gitlab,
            HostedReview {
                number: 42,
                ..review(HostedReviewState::Open, HostedReviewChecks::Passing)
            },
        ))
        .expect("a merge request draws a glyph");
        assert_eq!(open.summary, "Merge request !42: open, checks passing");

        let draft = review_glyph(&answer(
            Provider::Gitlab,
            HostedReview {
                number: 42,
                ..review(HostedReviewState::Draft, HostedReviewChecks::None)
            },
        ))
        .expect("a merge request draws a glyph");
        assert_eq!(draft.summary, "Merge request !42: draft");
    }

    #[test]
    fn no_review_and_an_unsupported_provider_draw_nothing() {
        let none = HostedReviewForBranch::NoReview {
            provider: Provider::Github,
            stale: None,
        };
        assert_eq!(review_glyph(&none), None);

        let unsupported = HostedReviewForBranch::Unsupported {
            provider: Provider::Unknown,
        };
        assert_eq!(review_glyph(&unsupported), None);
    }

    #[test]
    fn a_last_known_state_says_how_old_it_is_in_the_tooltip() {
        let answered_at = 1_700_000_000_u64;
        let stale = HostedReviewForBranch::Review {
            provider: Provider::Github,
            review: review(HostedReviewState::Open, HostedReviewChecks::Failing),
            stale: Some(HostedReviewStale {
                reason: HostedReviewStaleReason::RateLimited,
                answered_at,
                retry_at: None,
            }),
        };
        let glyph = review_glyph(&stale).expect("a stale review still draws its glyph");
        assert_eq!(glyph.last_known_at, Some(answered_at));
        let five_minutes_later =
            i64::try_from(answered_at).expect("a Unix time") * 1000 + 5 * 60_000;
        assert_eq!(
            glyph.tooltip(five_minutes_later),
            "Pull request #128: open, checks failing. Last known state, 5 min ago"
        );
    }

    #[test]
    fn a_fresh_review_tooltip_is_only_its_summary() {
        let fresh = glyph(HostedReviewState::Open, HostedReviewChecks::Failing);
        assert_eq!(fresh.tooltip(0), "Pull request #128: open, checks failing");
    }
}
