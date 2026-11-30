//! Typed helpers over the `hosted-review/1` methods (decision 0186).

use massorca_protocol::methods::hosted_review::{
    self, HostedReviewCreateParams, HostedReviewCreated, HostedReviewCreationEligibility,
    HostedReviewForBranch, HostedReviewWorkspaceParams,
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
}
