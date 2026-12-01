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

/// Params: [`HostedReviewProviderStatusParams`]. Result: [`HostedReviewProviderStatusList`]. Capability
/// `hosted-review-status/1` (decision 0188).
pub const PROVIDER_STATUS: &str = "hosted_review.provider_status";

/// Params: [`HostedReviewRateLimitParams`]. Result: [`HostedReviewRateLimit`]. Capability `hosted-review-pacing/1`
/// (decision 0189).
pub const RATE_LIMIT: &str = "hosted_review.rate_limit";

/// Params: [`HostedReviewRefreshParams`]. Result: [`HostedReviewRefreshQueued`]. Capability `hosted-review-refresh/1`
/// (decision 0200).
pub const ENQUEUE_REFRESH: &str = "hosted_review.enqueue_refresh";
/// Params: [`HostedReviewWorkspaceParams`]. Result: [`HostedReviewForBranch`]. Capability `hosted-review-refresh/1`.
pub const REFRESH_NOW: &str = "hosted_review.refresh_now";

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
        /// Present when the provider could not be asked and this is its last answer (decision 0189).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale: Option<HostedReviewStale>,
    },
    NoReview {
        provider: Provider,
        /// Present when the provider could not be asked and this is its last answer (decision 0189).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale: Option<HostedReviewStale>,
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

/// Params of `hosted_review.provider_status`. With `workspace`, the provider of its primary remote is listed first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewProviderStatusParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// The sign-in status of each provider's command-line tool on the service's host: `github` (`gh`), then `gitlab`
/// (`glab`), unless the workspace's provider goes first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewProviderStatusList {
    pub providers: Vec<HostedReviewProviderStatus>,
}

/// Whether the provider's tool is installed on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewProgram {
    Found,
    Missing,
    /// The tool did not answer, or a value from a newer peer that this build does not know.
    #[serde(other)]
    Unknown,
}

/// Whether the provider's tool holds a sign-in. `unknown` when its output could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewSignedIn {
    Yes,
    No,
    #[serde(other)]
    Unknown,
}

/// One sign-in the tool reports. It never carries a token or a token fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewAccount {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub signed_in: HostedReviewSignedIn,
    /// Whether this is the host's active account, when the tool says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    /// The token's scopes, when the tool prints them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

/// One provider's tool on the service's host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewProviderStatus {
    pub provider: Provider,
    pub program: HostedReviewProgram,
    /// The tool's version number, such as `2.40.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub signed_in: HostedReviewSignedIn,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<HostedReviewAccount>,
    /// A short sentence for a person, such as what to run to sign in. Never the tool's own output.
    pub diagnostic: String,
    /// How many lines of the tool's status output were not understood; the lines themselves are never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unparsed_lines: Option<u32>,
}

/// Why a branch's answer is the last known one rather than a fresh one (decision 0189).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewStaleReason {
    /// The provider's rate limit is reached; the service waits for its reset before asking again.
    RateLimited,
    /// The provider could not answer: a timeout, a network failure or an unreadable answer.
    Unavailable,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// The mark on a last known answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewStale {
    pub reason: HostedReviewStaleReason,
    /// When the provider last answered, in Unix seconds.
    pub answered_at: u64,
    /// When the service asks the provider again at the earliest, in Unix seconds, when it knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
}

/// Params of `hosted_review.rate_limit`. `force` reads the budget again instead of the kept snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewRateLimitParams {
    #[serde(default)]
    pub force: bool,
}

/// Whether the budget could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewBudgetState {
    Available,
    /// The tool is missing, not signed in, or did not answer; `diagnostic` says which.
    Unavailable,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// One of the provider's request budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReviewBucketName {
    Core,
    Search,
    Graphql,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// One budget: how many requests it allows, how many are left, and when it fills again (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewBucket {
    pub name: HostedReviewBucketName,
    pub limit: u64,
    pub remaining: u64,
    pub reset_at: u64,
}

/// The request budget of the host's `gh` identity (decision 0189). It never carries a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewRateLimit {
    pub provider: Provider,
    pub state: HostedReviewBudgetState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buckets: Vec<HostedReviewBucket>,
    /// When the budget was read, in Unix seconds.
    pub read_at: u64,
    /// When the service stops asking for branch reviews until, in Unix seconds, after the provider refused one for its
    /// rate limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_until: Option<u64>,
    /// A short sentence for a person. Never the tool's own output.
    pub diagnostic: String,
}

/// Params of `hosted_review.enqueue_refresh`. `active` marks a workspace a person is looking at; it is refreshed first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewRefreshParams {
    pub workspace: String,
    #[serde(default)]
    pub active: bool,
}

/// Result of `hosted_review.enqueue_refresh`. `queued` is false when the queue is full of active workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedReviewRefreshQueued {
    pub queued: bool,
    /// How many workspaces wait, this one included when queued.
    pub waiting: u32,
}
