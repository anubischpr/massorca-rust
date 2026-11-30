//! The `hosted-review/1` capability (decision 0186): a branch's pull or merge request, creating one, and whether one can be
//! created. It runs on the host the service runs on, through that host's provider command-line tool.

pub(super) mod commands;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::LazyLock;

use massorca_core_hosted_review::{HostedReviews, ReviewError};
use massorca_protocol::methods::hosted_review::{
    self, HostedReviewCreateParams, HostedReviewCreated, HostedReviewCreationEligibility,
    HostedReviewForBranch, HostedReviewWorkspaceParams,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use super::git::{blocking, git_error, repository};
use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;

/// Names the provider's command-line program; unset, `gh` is found on the PATH.
const GH_ENV: &str = "MASSORCA_GH";

/// One service per process, so every caller shares the recent answers.
static REVIEWS: LazyLock<HostedReviews> = LazyLock::new(|| HostedReviews::new(gh_program()));

fn gh_program() -> PathBuf {
    gh_program_from(std::env::var_os(GH_ENV))
}

/// The configured program when it is an absolute path; anything else (unset, or relative, which would be read against
/// the service's working directory) falls back to `gh` on the PATH.
fn gh_program_from(configured: Option<OsString>) -> PathBuf {
    match configured.map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => PathBuf::from("gh"),
    }
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::HOSTED_REVIEW, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            hosted_review::FOR_BRANCH,
            capabilities::HOSTED_REVIEW,
            Permission::Read,
            for_branch,
        )?,
        registries.methods.register(
            Owner::Core,
            hosted_review::CREATE,
            capabilities::HOSTED_REVIEW,
            Permission::Workspace,
            create,
        )?,
        registries.methods.register(
            Owner::Core,
            hosted_review::CREATION_ELIGIBILITY,
            capabilities::HOSTED_REVIEW,
            Permission::Read,
            creation_eligibility,
        )?,
    ])
}

async fn for_branch(
    ctx: RequestCtx,
    params: HostedReviewWorkspaceParams,
) -> Result<HostedReviewForBranch, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    blocking(move || {
        REVIEWS
            .for_branch(&repository.git, &repository.dir)
            .map_err(review_error)
    })
    .await
}

async fn creation_eligibility(
    ctx: RequestCtx,
    params: HostedReviewWorkspaceParams,
) -> Result<HostedReviewCreationEligibility, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    blocking(move || {
        REVIEWS
            .creation_eligibility(&repository.git, &repository.dir)
            .map_err(review_error)
    })
    .await
}

async fn create(
    ctx: RequestCtx,
    params: HostedReviewCreateParams,
) -> Result<HostedReviewCreated, ErrorBody> {
    if params.base.trim().is_empty()
        || params.title.trim().is_empty()
        || params.title.contains(['\n', '\r'])
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "hosted_review.create needs a base branch and a one-line title",
        ));
    }
    let repository = repository(&ctx, params.workspace.clone()).await?;
    blocking(move || {
        REVIEWS
            .create(&repository.git, &repository.dir, &params)
            .map_err(review_error)
    })
    .await
}

/// The wire refusal of a provider error. Messages name the cause and never carry the provider's output.
fn review_error(error: ReviewError) -> ErrorBody {
    match error {
        ReviewError::CliMissing => ErrorBody::new(
            codes::HOSTED_REVIEW_PROVIDER_CLI_MISSING,
            "the provider's command-line tool is not installed on this host",
        ),
        ReviewError::NotAuthenticated => ErrorBody::new(
            codes::HOSTED_REVIEW_NOT_AUTHENTICATED,
            "the provider's command-line tool is not logged in on this host; log it in there, then retry",
        ),
        ReviewError::Unavailable(message) => {
            ErrorBody::new(codes::HOSTED_REVIEW_UNAVAILABLE, message)
        }
        ReviewError::CreateFailed | ReviewError::AlreadyExists => ErrorBody::new(
            codes::HOSTED_REVIEW_CREATE_FAILED,
            "the provider refused to create the review",
        ),
        ReviewError::Git(error) => git_error(error),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::gh_program_from;

    #[test]
    fn an_absolute_gh_program_is_used_and_a_relative_or_unset_one_falls_back_to_the_path() {
        let absolute = std::env::temp_dir().join("gh-under-test");
        assert_eq!(
            gh_program_from(Some(absolute.clone().into_os_string())),
            absolute
        );
        assert_eq!(
            gh_program_from(Some(OsString::from("relative/gh"))),
            PathBuf::from("gh")
        );
        assert_eq!(gh_program_from(None), PathBuf::from("gh"));
    }
}
