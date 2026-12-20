//! The `hosted-review/1` capability (decision 0186): a branch's pull or merge request, creating one, and whether one can be
//! created. It runs on the host the service runs on, through that host's provider command-line tool. `hosted-review-pacing/1`
//! (decision 0189) adds the request budget of the host's `gh`; `hosted-review-refresh/1` (decision 0200) adds the paced
//! background refresh and the `hosted_review.changed` topic.

pub(super) mod commands;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use massorca_core_hosted_review::refresh_queue::BACKGROUND_GAP;
use massorca_core_hosted_review::{GhAccountToken, HostedReviews, RefreshQueue, ReviewError};
use massorca_core_store::Store;
use massorca_core_workspace::Workspaces;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_HOSTED_REVIEW_CHANGED};
use massorca_protocol::methods::hosted_review::{
    self, HostedReviewCreateParams, HostedReviewCreated, HostedReviewCreationEligibility,
    HostedReviewForBranch, HostedReviewProviderStatusList, HostedReviewProviderStatusParams,
    HostedReviewRateLimit, HostedReviewRateLimitParams, HostedReviewRefreshParams,
    HostedReviewRefreshQueued, HostedReviewWorkspaceParams,
};
use massorca_protocol::methods::hosted_services::{GhAccountsStatus, GhRepoList, GhReposParams};
use massorca_protocol::methods::workspaces::WorkspaceState;
use massorca_protocol::{ErrorBody, capabilities, codes};

use super::git::{Repository, blocking, git_error, repository};
use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;
use crate::shutdown::ShutdownSignal;

/// Names the provider's command-line program; unset, `gh` is found on the PATH.
const GH_ENV: &str = "MASSORCA_GH";
/// Names the GitLab command-line program for the sign-in status (decision 0188); unset, `glab` is found on the PATH.
const GLAB_ENV: &str = "MASSORCA_GLAB";

/// One service per process, so every caller shares the recent answers.
static REVIEWS: LazyLock<HostedReviews> = LazyLock::new(|| {
    HostedReviews::new(gh_program()).with_glab(program_from(std::env::var_os(GLAB_ENV), "glab"))
});

/// Workspaces waiting for a background refresh, each with the repository its refresh reads (decision 0200).
static QUEUE: LazyLock<Mutex<RefreshQueue<Repository>>> =
    LazyLock::new(|| Mutex::new(RefreshQueue::default()));
/// The last answer announced per workspace, so `hosted_review.changed` goes out only when the answer changed.
static ANNOUNCED: LazyLock<Mutex<HashMap<String, HostedReviewForBranch>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// The most workspaces whose announced answer is kept; past it the record starts again.
const MAX_ANNOUNCED: usize = 256;

fn gh_program() -> PathBuf {
    gh_program_from(std::env::var_os(GH_ENV))
}

/// The configured program when it is an absolute path; anything else (unset, or relative, which would be read against
/// the service's working directory) falls back to `gh` on the PATH.
fn gh_program_from(configured: Option<OsString>) -> PathBuf {
    program_from(configured, "gh")
}

/// The configured program when it is an absolute path, otherwise `name` on the PATH.
fn program_from(configured: Option<OsString>, name: &str) -> PathBuf {
    match configured.map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => PathBuf::from(name),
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
        registries
            .capabilities
            .register(capabilities::HOSTED_REVIEW_STATUS, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            hosted_review::PROVIDER_STATUS,
            capabilities::HOSTED_REVIEW_STATUS,
            Permission::Read,
            provider_status,
        )?,
        registries
            .capabilities
            .register(capabilities::HOSTED_REVIEW_PACING, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            hosted_review::RATE_LIMIT,
            capabilities::HOSTED_REVIEW_PACING,
            Permission::Read,
            rate_limit,
        )?,
        registries
            .capabilities
            .register(capabilities::HOSTED_REVIEW_REFRESH, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            hosted_review::ENQUEUE_REFRESH,
            capabilities::HOSTED_REVIEW_REFRESH,
            Permission::Read,
            enqueue_refresh,
        )?,
        registries.methods.register(
            Owner::Core,
            hosted_review::REFRESH_NOW,
            capabilities::HOSTED_REVIEW_REFRESH,
            Permission::Read,
            refresh_now,
        )?,
    ])
}

/// Queues a background refresh of the workspace's branch review; an active workspace is refreshed first (decision 0200).
async fn enqueue_refresh(
    ctx: RequestCtx,
    params: HostedReviewRefreshParams,
) -> Result<HostedReviewRefreshQueued, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    let workspace = repository.workspace_id.clone();
    let mut queue = queue();
    let queued = queue.enqueue(&workspace, params.active, repository);
    Ok(HostedReviewRefreshQueued {
        queued,
        waiting: u32::try_from(queue.len()).unwrap_or(u32::MAX),
    })
}

/// The workspace's branch review asked of the provider now, within a burst of three in 30 seconds; past the burst it
/// is the kept answer, as `hosted_review.for_branch` gives it.
async fn refresh_now(
    ctx: RequestCtx,
    params: HostedReviewWorkspaceParams,
) -> Result<HostedReviewForBranch, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    let fresh = queue().try_burst(Instant::now());
    let workspace = repository.workspace_id.clone();
    let store = ctx.state.store.clone();
    let answer = blocking(move || {
        let account = project_account(&store, &repository.project_id)?;
        let answer = if fresh {
            REVIEWS.refresh_as(&repository.git, &repository.dir, account.as_ref())
        } else {
            REVIEWS.for_branch_as(&repository.git, &repository.dir, account.as_ref())
        };
        answer.map_err(review_error)
    })
    .await?;
    announce(&ctx.state, &workspace, &answer);
    Ok(answer)
}

/// Refreshes the queued workspaces in the background, at most one per tick and only as the pacing allows, until
/// shutdown (decision 0200). A refresh that fails is dropped; the workspace is refreshed again when it is queued again.
pub(crate) async fn follow_review_refresh(state: Arc<AppState>, mut signal: ShutdownSignal) {
    let mut ticks = tokio::time::interval(BACKGROUND_GAP);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = signal.wait() => return,
            _ = ticks.tick() => {}
        }
        let Some((workspace, repository)) = queue().next_due(Instant::now()) else {
            continue;
        };
        let workspaces = Arc::clone(&state.workspaces);
        let store = state.store.clone();
        let id = workspace.clone();
        let refreshed = tokio::task::spawn_blocking(move || {
            // A project whose own account cannot be used now is skipped, never refreshed as another account.
            let account = project_account(&store, &repository.project_id).ok()?;
            still_there(&workspaces, &id, &repository)
                .then(|| REVIEWS.refresh_as(&repository.git, &repository.dir, account.as_ref()))
        })
        .await;
        if let Ok(Some(Ok(answer))) = refreshed {
            announce(&state, &workspace, &answer);
        }
    }
}

/// Whether the queued workspace is still the one at the queued folder: not removed, not being removed, not missing.
fn still_there(workspaces: &Workspaces, id: &str, repository: &Repository) -> bool {
    workspaces.show_workspace(id).is_ok_and(|workspace| {
        workspace.state != WorkspaceState::Removing
            && !workspace.missing
            && repository.dir.as_path() == Path::new(&workspace.path)
    })
}

/// Publishes `hosted_review.changed` for `workspace` when `answer` differs from the last one announced for it.
fn announce(state: &AppState, workspace: &str, answer: &HostedReviewForBranch) {
    let mut announced = announced();
    if announced.get(workspace) == Some(answer) {
        return;
    }
    if announced.len() >= MAX_ANNOUNCED && !announced.contains_key(workspace) {
        announced.clear();
    }
    announced.insert(workspace.to_owned(), answer.clone());
    drop(announced);
    state.events.publish(ChangeEvent {
        topic: TOPIC_HOSTED_REVIEW_CHANGED.to_owned(),
        id: workspace.to_owned(),
    });
}

fn queue() -> MutexGuard<'static, RefreshQueue<Repository>> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn announced() -> MutexGuard<'static, HashMap<String, HostedReviewForBranch>> {
    ANNOUNCED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The request budget of this host's `gh` and the pause after a rate-limit refusal (decision 0189). `gh` runs in the
/// neutral temporary folder; the answer never carries a token or the tool's output.
async fn rate_limit(
    _ctx: RequestCtx,
    params: HostedReviewRateLimitParams,
) -> Result<HostedReviewRateLimit, ErrorBody> {
    blocking(move || Ok(REVIEWS.rate_limit(params.force))).await
}

/// The sign-in status of this host's `gh` and `glab` (decision 0188). The tools always run in the neutral temporary
/// folder. With a git workspace, its primary remote's provider comes first; an unknown workspace is refused, and a
/// folder workspace, a missing directory or a git failure only leaves the default order.
async fn provider_status(
    ctx: RequestCtx,
    params: HostedReviewProviderStatusParams,
) -> Result<HostedReviewProviderStatusList, ErrorBody> {
    let repository = match params.workspace {
        Some(workspace) => match repository(&ctx, workspace).await {
            Ok(repository) => Some(repository),
            Err(error) if error.code == codes::WORKSPACE_NOT_FOUND => return Err(error),
            Err(_) => None,
        },
        None => None,
    };
    blocking(move || {
        let first = repository.and_then(|repository| {
            REVIEWS
                .workspace_provider(&repository.git, &repository.dir)
                .ok()
        });
        Ok(REVIEWS.provider_status(first))
    })
    .await
}

/// Multi-account `gh` CLI status (`gh auth status`), sharing the process-wide `HostedReviews` cache.
pub(crate) async fn gh_accounts(refresh: bool) -> Result<GhAccountsStatus, ErrorBody> {
    blocking(move || Ok(REVIEWS.gh_accounts(refresh))).await
}

/// Switches the active `gh` CLI account via `gh auth switch --hostname <host> --user <login>`.
pub(crate) async fn switch_gh_account(
    host: String,
    login: String,
) -> Result<GhAccountsStatus, ErrorBody> {
    let status = blocking(move || {
        REVIEWS
            .switch_gh_account(&host, &login)
            .map_err(review_error)
    })
    .await?;
    announced().clear();
    Ok(status)
}

/// Clears the process-wide hosted-review caches after a project's GitHub account changes (decision
/// 0262), matching `switch_gh_account`.
pub(crate) fn invalidate_caches() {
    REVIEWS.invalidate_caches();
    announced().clear();
}

/// The repositories of one host `gh` account, asked as that account without switching the host's active one (decision
/// 0262). An account that could be read as an option is refused before `gh` runs.
pub(crate) async fn gh_repos(params: GhReposParams) -> Result<GhRepoList, ErrorBody> {
    checked_account(&params.host, &params.login)?;
    blocking(move || REVIEWS.gh_repos(&params).map_err(review_error)).await
}

/// The token of the host `gh` account `login` on `host` for one invocation (decision 0262); the caller drops it after.
pub(crate) async fn account_token(
    host: String,
    login: String,
) -> Result<GhAccountToken, ErrorBody> {
    checked_account(&host, &login)?;
    blocking(move || REVIEWS.account_token(&host, &login).map_err(review_error)).await
}

/// `host` and `login` trimmed, or `request.invalid_params` when either is not a plain name (decision 0262).
pub(crate) fn checked_account(host: &str, login: &str) -> Result<(String, String), ErrorBody> {
    massorca_core_hosted_review::checked_account(host, login).map_err(|error| {
        ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            match error {
                ReviewError::Unavailable(reason) => reason,
                other => other.to_string(),
            },
        )
    })
}

/// The project's own `gh` account for this invocation (decision 0262), `None` when it chose none. A chosen account
/// without a usable sign-in is refused, never replaced by the host's active account. Runs on the blocking pool.
fn project_account(store: &Store, project_id: &str) -> Result<Option<GhAccountToken>, ErrorBody> {
    let chosen = store
        .get_project_github_account(project_id)
        .map_err(|error| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("the project's GitHub account could not be read: {error}"),
            )
        })?;
    chosen
        .map(|(host, login)| REVIEWS.account_token(&host, &login).map_err(review_error))
        .transpose()
}

/// The project's own `gh` account for one git network operation when its host matches the target
/// remote (decision 0262). Returns `Ok(None)` when the project has no stored account or the remote
/// is on another host; refuses clearly when a matching stored account has no usable sign-in, never
/// silently falling back to another credential. Runs on the blocking pool.
pub(crate) fn project_git_account<F>(
    store: &Store,
    project_id: &str,
    matches_host: F,
) -> Result<Option<GhAccountToken>, ErrorBody>
where
    F: FnOnce(&str) -> Result<bool, massorca_core_git::GitError>,
{
    let chosen = store
        .get_project_github_account(project_id)
        .map_err(|error| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("the project's GitHub account could not be read: {error}"),
            )
        })?;
    let Some((host, login)) = chosen else {
        return Ok(None);
    };
    if !matches_host(&host).map_err(git_error)? {
        return Ok(None);
    }
    REVIEWS
        .account_token(&host, &login)
        .map(Some)
        .map_err(review_error)
}

/// Resolves one host `gh` account token on the blocking pool for `core-workspace` base-refresh
/// fetches (decision 0262), returning `(protocol_code, message)` on refusal.
pub(crate) fn resolve_account_token_for_workspace(
    host: &str,
    login: &str,
) -> Result<String, (&'static str, String)> {
    REVIEWS
        .account_token(host, login)
        .map(|token| token.secret().to_owned())
        .map_err(|error| match error {
            ReviewError::CliMissing => (
                codes::HOSTED_REVIEW_PROVIDER_CLI_MISSING,
                "the provider's command-line tool is not installed on this host".to_owned(),
            ),
            ReviewError::NotAuthenticated => (
                codes::HOSTED_REVIEW_NOT_AUTHENTICATED,
                "the provider's command-line tool is not logged in on this host; log it in there, then retry"
                    .to_owned(),
            ),
            ReviewError::RateLimited => (
                codes::HOSTED_REVIEW_UNAVAILABLE,
                "the provider's rate limit is reached; try again after it resets".to_owned(),
            ),
            ReviewError::AccountUnavailable { host, login } => (
                codes::HOSTED_REVIEW_NOT_AUTHENTICATED,
                format!(
                    "gh on this host has no usable sign-in for {login} on {host}; sign it in there with `gh auth login`, then retry"
                ),
            ),
            ReviewError::Unavailable(message) => (codes::HOSTED_REVIEW_UNAVAILABLE, message),
            ReviewError::CreateFailed | ReviewError::AlreadyExists => (
                codes::HOSTED_REVIEW_CREATE_FAILED,
                "the provider refused to create the review".to_owned(),
            ),
            ReviewError::Git(error) => (codes::GIT_FAILED, error.to_string()),
        })
}

async fn for_branch(
    ctx: RequestCtx,
    params: HostedReviewWorkspaceParams,
) -> Result<HostedReviewForBranch, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    let store = ctx.state.store.clone();
    blocking(move || {
        let account = project_account(&store, &repository.project_id)?;
        REVIEWS
            .for_branch_as(&repository.git, &repository.dir, account.as_ref())
            .map_err(review_error)
    })
    .await
}

async fn creation_eligibility(
    ctx: RequestCtx,
    params: HostedReviewWorkspaceParams,
) -> Result<HostedReviewCreationEligibility, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    let store = ctx.state.store.clone();
    blocking(move || {
        let account = project_account(&store, &repository.project_id)?;
        REVIEWS
            .creation_eligibility_as(&repository.git, &repository.dir, account.as_ref())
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
    let store = ctx.state.store.clone();
    blocking(move || {
        let account = project_account(&store, &repository.project_id)?;
        REVIEWS
            .create_as(&repository.git, &repository.dir, &params, account.as_ref())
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
        ReviewError::RateLimited => ErrorBody::new(
            codes::HOSTED_REVIEW_UNAVAILABLE,
            "the provider's rate limit is reached; try again after it resets",
        ),
        ReviewError::AccountUnavailable { host, login } => ErrorBody::new(
            codes::HOSTED_REVIEW_NOT_AUTHENTICATED,
            format!(
                "gh on this host has no usable sign-in for {login} on {host}; sign it in there with `gh auth login`, then retry"
            ),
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

    use super::{gh_program_from, program_from};

    #[test]
    fn an_absolute_glab_program_is_used_and_a_relative_or_unset_one_falls_back_to_the_path() {
        let absolute = std::env::temp_dir().join("glab-under-test");
        assert_eq!(
            program_from(Some(absolute.clone().into_os_string()), "glab"),
            absolute
        );
        assert_eq!(
            program_from(Some(OsString::from("relative/glab")), "glab"),
            PathBuf::from("glab")
        );
        assert_eq!(program_from(None, "glab"), PathBuf::from("glab"));
    }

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
