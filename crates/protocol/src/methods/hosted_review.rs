//! `hosted_review.for_branch`, `hosted_review.create` and `hosted_review.creation_eligibility` (capability
//! `hosted-review/1`, decision 0186). Provider-neutral: a review is a pull request or a merge request, and the provider
//! decides what it is called on the provider's own side.

use serde::{Deserialize, Serialize};

use super::git::remotes::Provider;

/// Params: [`HostedReviewWorkspaceParams`]. Result: [`HostedReviewForBranch`].
pub const FOR_BRANCH: &str = "hosted_review.for_branch";
/// Params: [`HostedReviewCreateParams`]. Result: [`HostedReviewCreated`].
pub const CREATE: &str = "hosted_review.create";
/// Params: [`HostedReviewWorkspaceParams`]. Result: [`HostedReviewCreationEligibility`].
pub const CREATION_ELIGIBILITY: &str = "hosted_review.creation_eligibility";

/// Params of the methods that only name a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewWorkspaceParams {
    pub workspace: String,
}

/// Where a review stands. `merged` and `closed` reviews are history; a branch lookup prefers an open one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewState {
    Open,
    Draft,
    Merged,
    Closed,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// One mark over every check of a review. `failing` wins over `pending`, which wins over `passing`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewChecks {
    Failing,
    Pending,
    Passing,
    /// The review has no checks.
    None,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// One review of a branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReview {
    pub number: u64,
    pub title: String,
    pub state: HostedReviewState,
    pub url: String,
    pub checks: HostedReviewChecks,
}

/// The review of a workspace's branch. `unsupported` is a normal answer, not an error: the remote's provider has no
/// support in this build yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum HostedReviewForBranch {
    Review {
        provider: Provider,
        review: HostedReview,
    },
    NoReview {
        provider: Provider,
    },
    Unsupported {
        provider: Provider,
    },
}

/// Params of `hosted_review.create`. `body` is Markdown; an empty body creates an empty review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewCreateParams {
    pub workspace: String,
    /// The branch the review merges into, such as `main`.
    pub base: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
}

/// Why a review cannot be created now. Each value names the one thing to do first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewBlockedReason {
    DetachedHead,
    /// The branch is the base branch itself.
    DefaultBranch,
    /// Local changes are not committed.
    Dirty,
    /// The branch has no upstream; publish it first.
    NoUpstream,
    /// The upstream has commits this branch lacks; sync first.
    NeedsSync,
    /// This branch has commits the upstream lacks; push first.
    NeedsPush,
    /// The base branch is not on any remote.
    BaseNotOnRemote,
    /// A review for this branch already exists; `review` names it.
    ExistingReview,
    /// The remote's provider has no creation support in this build.
    UnsupportedProvider,
    /// The provider's command-line tool is not logged in on this host.
    AuthRequired,
    /// The provider's command-line tool is not installed on this host.
    ProviderCliMissing,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Result of `hosted_review.create`. A refusal names its reason; an existing review rides along with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum HostedReviewCreated {
    Created {
        review: HostedReview,
    },
    Refused {
        reason: HostedReviewBlockedReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review: Option<HostedReview>,
    },
}

/// Whether the branch's review lookup answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewLookup {
    Found,
    NotFound,
    /// The provider could not be asked, so a review may exist unseen. Creating is refused for this reason.
    Unavailable,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Whether a review can be created from the workspace's branch now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewCreationEligibility {
    pub provider: Provider,
    pub can_create: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<HostedReviewBlockedReason>,
    pub lookup: HostedReviewLookup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<HostedReview>,
    /// The base the review would target: the default branch of the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base: Option<String>,
    /// The branch the review would come from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}
