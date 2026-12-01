//! The wire shape of `hosted_review.rate_limit` and of the last known mark on `hosted_review.for_branch` (decision 0189).

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBucket, HostedReviewBucketName, HostedReviewBudgetState,
    HostedReviewChecks, HostedReviewForBranch, HostedReviewRateLimit, HostedReviewRateLimitParams,
    HostedReviewRefreshParams, HostedReviewRefreshQueued, HostedReviewStale,
    HostedReviewStaleReason, HostedReviewState,
};
use serde_json::json;

fn review() -> HostedReview {
    HostedReview {
        number: 7,
        title: "Add it".to_owned(),
        state: HostedReviewState::Open,
        url: "https://github.com/acme/widgets/pull/7".to_owned(),
        checks: HostedReviewChecks::Passing,
    }
}

#[test]
fn a_last_known_review_carries_its_stale_mark_and_a_fresh_one_sends_none() {
    let stale = HostedReviewForBranch::Review {
        provider: Provider::Github,
        review: review(),
        stale: Some(HostedReviewStale {
            reason: HostedReviewStaleReason::RateLimited,
            answered_at: 100,
            retry_at: Some(160),
        }),
    };
    let value = serde_json::to_value(&stale).expect("serialize");
    assert_eq!(
        value["stale"],
        json!({ "reason": "rate_limited", "answered_at": 100, "retry_at": 160 })
    );
    let fresh = HostedReviewForBranch::NoReview {
        provider: Provider::Github,
        stale: None,
    };
    assert_eq!(
        serde_json::to_value(&fresh).expect("serialize"),
        json!({ "outcome": "no_review", "provider": "github" })
    );
}

#[test]
fn an_answer_from_an_older_host_has_no_stale_mark_and_an_unknown_reason_is_read_as_unknown() {
    let old: HostedReviewForBranch =
        serde_json::from_value(json!({ "outcome": "no_review", "provider": "github" }))
            .expect("parse");
    assert_eq!(
        old,
        HostedReviewForBranch::NoReview {
            provider: Provider::Github,
            stale: None,
        }
    );
    let newer: HostedReviewStale =
        serde_json::from_value(json!({ "reason": "paused_by_owner", "answered_at": 5 }))
            .expect("parse");
    assert_eq!(newer.reason, HostedReviewStaleReason::Unknown);
    assert_eq!(newer.retry_at, None);
}

#[test]
fn the_rate_limit_lists_its_buckets_and_force_defaults_to_false() {
    let params: HostedReviewRateLimitParams = serde_json::from_value(json!({})).expect("parse");
    assert!(!params.force);
    let budget = HostedReviewRateLimit {
        provider: Provider::Github,
        state: HostedReviewBudgetState::Available,
        buckets: vec![HostedReviewBucket {
            name: HostedReviewBucketName::Graphql,
            limit: 5000,
            remaining: 4999,
            reset_at: 200,
        }],
        read_at: 100,
        paused_until: None,
        diagnostic: "gh answered".to_owned(),
    };
    assert_eq!(
        serde_json::to_value(&budget).expect("serialize"),
        json!({
            "provider": "github",
            "state": "available",
            "buckets": [{ "name": "graphql", "limit": 5000, "remaining": 4999, "reset_at": 200 }],
            "read_at": 100,
            "diagnostic": "gh answered"
        })
    );
    let unknown: HostedReviewBucketName =
        serde_json::from_value(json!("code_search")).expect("parse");
    assert_eq!(unknown, HostedReviewBucketName::Unknown);
    let state: HostedReviewBudgetState = serde_json::from_value(json!("partial")).expect("parse");
    assert_eq!(state, HostedReviewBudgetState::Unknown);
}

#[test]
fn a_refresh_request_defaults_to_inactive_and_its_answer_counts_the_waiting_workspaces() {
    let params: HostedReviewRefreshParams =
        serde_json::from_value(json!({ "workspace": "ws-1" })).expect("parse");
    assert!(!params.active);
    assert_eq!(
        serde_json::to_value(HostedReviewRefreshQueued {
            queued: true,
            waiting: 2
        })
        .expect("serialize"),
        json!({ "queued": true, "waiting": 2 })
    );
    assert_eq!(
        massorca_protocol::methods::events::TOPIC_HOSTED_REVIEW_CHANGED,
        "hosted_review.changed"
    );
}
