//! The repositories one host `gh` account can reach (decision 0262): `gh api user/repos`, run as that account through
//! its per-invocation token, in the neutral folder with the status environment. The answer keeps only names, flags,
//! the description and the plain clone URLs.

use std::path::Path;
use std::time::Duration;

use massorca_protocol::methods::hosted_services::{GhRepo, GhRepoList, GhReposParams};
use serde::Deserialize;

use crate::account::GhAccountToken;
use crate::command::{self, StatusFailure};
use crate::error::ReviewError;

const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_LIMIT: u32 = 30;
/// GitHub's largest page.
const MAX_PER_PAGE: u32 = 100;
/// With a query, at most this many provider pages are read per call; `next_page` continues from there.
const MAX_SCANNED_PAGES: u32 = 5;
const MAX_QUERY_CHARS: usize = 200;

/// One entry of `GET /user/repos`.
#[derive(Debug, Deserialize)]
struct ApiRepo {
    full_name: String,
    name: String,
    owner: ApiOwner,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    fork: bool,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
    clone_url: String,
    #[serde(default)]
    ssh_url: Option<String>,
    #[serde(default)]
    pushed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiOwner {
    login: String,
}

/// The account's repositories, newest push first. Without a query it is one provider page of `limit`; with one, pages
/// of 100 are read until `limit` match or [`MAX_SCANNED_PAGES`] were read, and every match of the pages read is kept.
pub(crate) fn list(
    program: &Path,
    account: &GhAccountToken,
    params: &GhReposParams,
) -> Result<GhRepoList, ReviewError> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_PER_PAGE);
    let mut page = params.page.unwrap_or(1).max(1);
    let query = params
        .query
        .as_deref()
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(str::to_lowercase);
    if query
        .as_ref()
        .is_some_and(|query| query.chars().count() > MAX_QUERY_CHARS)
    {
        return Err(ReviewError::Unavailable(
            "the search text is too long".to_owned(),
        ));
    }
    let Some(query) = query else {
        let repos = fetch(program, account, page, limit)?;
        let next_page = (repos.len() == limit as usize)
            .then(|| page.checked_add(1))
            .flatten();
        return Ok(GhRepoList { repos, next_page });
    };
    let mut repos = Vec::new();
    for _ in 0..MAX_SCANNED_PAGES {
        let batch = fetch(program, account, page, MAX_PER_PAGE)?;
        let full = batch.len() == MAX_PER_PAGE as usize;
        repos.extend(batch.into_iter().filter(|repo| matches(repo, &query)));
        let Some(next) = page.checked_add(1) else {
            return Ok(GhRepoList {
                repos,
                next_page: None,
            });
        };
        page = next;
        if !full {
            return Ok(GhRepoList {
                repos,
                next_page: None,
            });
        }
        if repos.len() >= limit as usize {
            break;
        }
    }
    Ok(GhRepoList {
        repos,
        next_page: Some(page),
    })
}

fn matches(repo: &GhRepo, query: &str) -> bool {
    repo.full_name.to_lowercase().contains(query)
        || repo
            .description
            .as_deref()
            .is_some_and(|text| text.to_lowercase().contains(query))
}

/// The pre-built path, so no value of the request reaches the command line but two numbers.
fn api_path(page: u32, per_page: u32) -> String {
    format!(
        "user/repos?per_page={per_page}&page={page}&sort=pushed&affiliation=owner,collaborator,organization_member"
    )
}

fn fetch(
    program: &Path,
    account: &GhAccountToken,
    page: u32,
    per_page: u32,
) -> Result<Vec<GhRepo>, ReviewError> {
    let path = api_path(page, per_page);
    let mut command = command::status_command(
        program,
        &["api", path.as_str(), "--hostname", account.host()],
    );
    account.apply_to_gh(&mut command);
    let run =
        command::run_status_command(command, LIST_TIMEOUT).map_err(|failure| match failure {
            StatusFailure::Missing => ReviewError::CliMissing,
            StatusFailure::NotStarted => {
                ReviewError::Unavailable("gh could not be started on this host".to_owned())
            }
            StatusFailure::Unanswered => {
                ReviewError::Unavailable("the provider did not answer in time".to_owned())
            }
        })?;
    if !run.succeeded() {
        let stderr = run.stderr.to_ascii_lowercase();
        return Err(if stderr.contains("rate limit") {
            ReviewError::RateLimited
        } else if stderr.contains("401") || stderr.contains("bad credentials") {
            ReviewError::AccountUnavailable {
                host: account.host().to_owned(),
                login: account.login().to_owned(),
            }
        } else {
            ReviewError::Unavailable("the provider refused the repository list".to_owned())
        });
    }
    let repos: Vec<ApiRepo> = serde_json::from_str(&run.stdout).map_err(|_| {
        ReviewError::Unavailable("the provider's repository list could not be read".to_owned())
    })?;
    Ok(repos.into_iter().map(to_repo).collect())
}

fn to_repo(repo: ApiRepo) -> GhRepo {
    GhRepo {
        full_name: repo.full_name,
        owner: repo.owner.login,
        name: repo.name,
        private: repo.private,
        fork: repo.fork,
        archived: repo.archived,
        description: repo.description.filter(|text| !text.is_empty()),
        default_branch: repo.default_branch,
        clone_url: repo.clone_url,
        ssh_url: repo.ssh_url,
        pushed_at: repo.pushed_at,
    }
}

#[cfg(test)]
mod tests {
    use super::api_path;

    #[test]
    fn the_api_path_carries_only_numbers_from_the_request() {
        assert_eq!(
            api_path(2, 30),
            "user/repos?per_page=30&page=2&sort=pushed&affiliation=owner,collaborator,organization_member"
        );
    }
}
