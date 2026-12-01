//! The provider contract behind the neutral review methods. A provider names its reviews in its own words; the service
//! turns them into the protocol's `HostedReview` and decides what a branch may do.

use std::path::Path;

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::HostedReview;

use crate::error::ReviewError;

/// Where a provider works: the repository's directory and its `owner/repo` on the provider.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target<'a> {
    pub(crate) dir: &'a Path,
    pub(crate) repo: &'a str,
}

/// A review to create from the branch checked out in the target's directory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CreateRequest<'a> {
    pub(crate) base: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) draft: bool,
}

/// One hosting provider. Implementations run the provider's own command-line tool and never see a token.
pub(crate) trait ReviewProvider: Send + Sync {
    fn provider(&self) -> Provider;

    /// The branch's review, an open one before a closed or merged one; `None` when the branch has none.
    fn for_branch(
        &self,
        target: Target<'_>,
        branch: &str,
    ) -> Result<Option<HostedReview>, ReviewError>;

    /// Creates the review; `AlreadyExists` when the provider says one is already open for the branch.
    fn create(
        &self,
        target: Target<'_>,
        request: &CreateRequest<'_>,
    ) -> Result<HostedReview, ReviewError>;
}
