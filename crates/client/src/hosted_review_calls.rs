//! Typed helpers over the `hosted-review/1` methods (decision 0186).

use massorca_protocol::capabilities;
use massorca_protocol::methods::hosted_review::{
    self, HostedReviewCreateParams, HostedReviewCreated, HostedReviewCreationEligibility,
    HostedReviewForBranch, HostedReviewProviderStatusList, HostedReviewProviderStatusParams,
    HostedReviewRateLimit, HostedReviewRateLimitParams, HostedReviewWorkspaceParams,
};

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// `hosted_review.for_branch`: the pull or merge request of the workspace's branch, or that the provider is unsupported.
    pub async fn hosted_review_for_branch(
        &self,
        params: &HostedReviewWorkspaceParams,
    ) -> Result<HostedReviewForBranch, ClientError> {
        self.call(hosted_review::FOR_BRANCH, params).await
    }

    /// `hosted_review.create`: opens a pull or merge request of the workspace's branch, or names why it cannot.
    pub async fn hosted_review_create(
        &self,
        params: &HostedReviewCreateParams,
    ) -> Result<HostedReviewCreated, ClientError> {
        self.call(hosted_review::CREATE, params).await
    }

    /// `hosted_review.creation_eligibility`: whether a review can be created from the workspace's branch now.
    pub async fn hosted_review_creation_eligibility(
        &self,
        params: &HostedReviewWorkspaceParams,
    ) -> Result<HostedReviewCreationEligibility, ClientError> {
        self.call(hosted_review::CREATION_ELIGIBILITY, params).await
    }

    /// `hosted_review.provider_status`: whether the host's `gh` and `glab` are installed and signed in (decision 0188). A
    /// host without `hosted-review-status/1` is refused here with `CapabilityMissing`, before any request is sent.
    pub async fn hosted_review_provider_status(
        &self,
        params: &HostedReviewProviderStatusParams,
    ) -> Result<HostedReviewProviderStatusList, ClientError> {
        if !self.has_capability(capabilities::HOSTED_REVIEW_STATUS) {
            return Err(ClientError::CapabilityMissing {
                what: "the provider sign-in status".to_owned(),
                capability: capabilities::HOSTED_REVIEW_STATUS.to_owned(),
            });
        }
        self.call(hosted_review::PROVIDER_STATUS, params).await
    }

    /// `hosted_review.rate_limit`: the request budget of the host's `gh` and the pause after a rate-limit refusal
    /// (decision 0189). A host without `hosted-review-pacing/1` is refused here with `CapabilityMissing`, before any
    /// request is sent.
    pub async fn hosted_review_rate_limit(
        &self,
        params: &HostedReviewRateLimitParams,
    ) -> Result<HostedReviewRateLimit, ClientError> {
        if !self.has_capability(capabilities::HOSTED_REVIEW_PACING) {
            return Err(ClientError::CapabilityMissing {
                what: "the provider request budget".to_owned(),
                capability: capabilities::HOSTED_REVIEW_PACING.to_owned(),
            });
        }
        self.call(hosted_review::RATE_LIMIT, params).await
    }
}
