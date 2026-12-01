//! The wire shape of the `hosted_review.*` results, which desktop and CLI clients parse by these names.

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBlockedReason, HostedReviewChecks, HostedReviewCreated,
    HostedReviewCreationEligibility, HostedReviewForBranch, HostedReviewLookup, HostedReviewState,
};
use serde_json::{Value, json};

fn review() -> HostedReview {
    HostedReview {
        number: 42,
        title: "Add the thing".to_owned(),
        state: HostedReviewState::Draft,
        url: "https://github.com/acme/widgets/pull/42".to_owned(),
        checks: HostedReviewChecks::Failing,
    }
}

#[test]
fn for_branch_is_tagged_by_outcome_and_names_the_provider() {
    let found = HostedReviewForBranch::Review {
        provider: Provider::Github,
        review: review(),
        stale: None,
    };
    assert_eq!(
        serde_json::to_value(&found).expect("serialize"),
        json!({
            "outcome": "review",
            "provider": "github",
            "review": {
                "number": 42,
                "title": "Add the thing",
                "state": "draft",
                "url": "https://github.com/acme/widgets/pull/42",
                "checks": "failing"
            }
        })
    );
    let unsupported = json!({ "outcome": "unsupported", "provider": "gitlab" });
    let parsed: HostedReviewForBranch = serde_json::from_value(unsupported).expect("parse");
    assert_eq!(
        parsed,
        HostedReviewForBranch::Unsupported {
            provider: Provider::Gitlab
        }
    );
    let none: HostedReviewForBranch =
        serde_json::from_value(json!({ "outcome": "no_review", "provider": "github" }))
            .expect("parse");
    assert_eq!(
        none,
        HostedReviewForBranch::NoReview {
            provider: Provider::Github,
            stale: None,
        }
    );
}

#[test]
fn an_unknown_state_or_reason_from_a_newer_peer_is_read_as_unknown() {
    let state: HostedReviewState = serde_json::from_value(json!("queued")).expect("parse");
    assert_eq!(state, HostedReviewState::Unknown);
    let checks: HostedReviewChecks = serde_json::from_value(json!("running")).expect("parse");
    assert_eq!(checks, HostedReviewChecks::Unknown);
    let reason: HostedReviewBlockedReason =
        serde_json::from_value(json!("future_reason")).expect("parse");
    assert_eq!(reason, HostedReviewBlockedReason::Unknown);
}

#[test]
fn a_refusal_carries_its_reason_and_an_existing_review_only_when_there_is_one() {
    let refused = HostedReviewCreated::Refused {
        reason: HostedReviewBlockedReason::ExistingReview,
        review: Some(review()),
    };
    let value = serde_json::to_value(&refused).expect("serialize");
    assert_eq!(value["outcome"], "refused");
    assert_eq!(value["reason"], "existing_review");
    assert_eq!(value["review"]["number"], 42);

    let no_review = HostedReviewCreated::Refused {
        reason: HostedReviewBlockedReason::Dirty,
        review: None,
    };
    let value = serde_json::to_value(&no_review).expect("serialize");
    assert!(value.get("review").is_none(), "{value}");
    let parsed: HostedReviewCreated = serde_json::from_value(json!({
        "outcome": "refused",
        "reason": "dirty"
    }))
    .expect("parse without review");
    assert_eq!(parsed, no_review);
}

#[test]
fn eligibility_omits_absent_fields_and_names_the_lookup() {
    let eligibility = HostedReviewCreationEligibility {
        provider: Provider::Github,
        can_create: false,
        blocked_reason: Some(HostedReviewBlockedReason::NoUpstream),
        lookup: HostedReviewLookup::NotFound,
        review: None,
        default_base: Some("origin/main".to_owned()),
        head: Some("feature".to_owned()),
    };
    let value: Value = serde_json::to_value(&eligibility).expect("serialize");
    assert_eq!(
        value,
        json!({
            "provider": "github",
            "can_create": false,
            "blocked_reason": "no_upstream",
            "lookup": "not_found",
            "default_base": "origin/main",
            "head": "feature"
        })
    );
}
