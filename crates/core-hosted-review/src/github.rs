//! GitHub through the user's `gh` (decision 0186). A branch lookup is one `gh pr list` call; a create sends its body in a
//! private file, never on the command line.

use std::fs::DirBuilder;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBucket, HostedReviewChecks, HostedReviewState,
};
use serde::Deserialize;
use serde_json::Value;

use crate::account::GhAccountToken;
use crate::command::{Run, run};
use crate::error::ReviewError;
use crate::pacing::parse_rate_limit;
use crate::provider::{CreateRequest, ReviewProvider, Target};

/// `gh pr list --json` fields: one request covers the state, title, URL and every check of each pull request.
const LIST_FIELDS: &str = "number,title,state,isDraft,url,statusCheckRollup";
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);
const CREATE_TIMEOUT: Duration = Duration::from_secs(60);
static BODY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The GitHub provider, running the `gh` at `program`.
#[derive(Debug)]
pub(crate) struct GitHub {
    program: PathBuf,
    /// The project's own account (decision 0262); `None` runs as the host's active `gh` account.
    account: Option<GhAccountToken>,
}

impl GitHub {
    pub(crate) fn new(program: PathBuf) -> Self {
        Self {
            program,
            account: None,
        }
    }

    pub(crate) fn with_account(mut self, account: Option<GhAccountToken>) -> Self {
        self.account = account;
        self
    }

    /// The request budget of the host's `gh` identity: `gh api rate_limit`, which GitHub does not count against any
    /// budget. It runs in the neutral temporary folder, never a workspace.
    pub(crate) fn rate_limit(&self) -> Result<Vec<HostedReviewBucket>, ReviewError> {
        let run = run(
            &self.program,
            &std::env::temp_dir(),
            &["api", "rate_limit"],
            LOOKUP_TIMEOUT,
            None,
        )?;
        if !run.succeeded() {
            return Err(if is_unauthenticated(&run) {
                ReviewError::NotAuthenticated
            } else {
                ReviewError::Unavailable("the provider refused the budget request".to_owned())
            });
        }
        parse_rate_limit(&run.stdout).ok_or_else(unreadable)
    }
}

/// One entry of `gh pr list --json`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    number: u64,
    title: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    url: String,
    #[serde(default)]
    status_check_rollup: Vec<Value>,
}

impl ReviewProvider for GitHub {
    fn provider(&self) -> Provider {
        Provider::Github
    }

    fn for_branch(
        &self,
        target: Target<'_>,
        branch: &str,
    ) -> Result<Option<HostedReview>, ReviewError> {
        let repo = format!("--repo={}", target.repo);
        let head = format!("--head={branch}");
        let run = run(
            &self.program,
            target.dir,
            &[
                "pr",
                "list",
                repo.as_str(),
                head.as_str(),
                "--state",
                "all",
                "--limit",
                "20",
                "--json",
                LIST_FIELDS,
            ],
            LOOKUP_TIMEOUT,
            self.account.as_ref(),
        )?;
        if !run.succeeded() {
            return Err(refusal(&run));
        }
        let pulls: Vec<Pull> = serde_json::from_str(&run.stdout).map_err(|_| unreadable())?;
        Ok(choose(pulls).map(to_review))
    }

    fn create(
        &self,
        target: Target<'_>,
        request: &CreateRequest<'_>,
    ) -> Result<HostedReview, ReviewError> {
        let body = BodyFile::write(request.body)?;
        let body_path = body.path().to_str().ok_or(ReviewError::CreateFailed)?;
        let base = format!("--base={}", request.base);
        let title = format!("--title={}", request.title);
        let repo = format!("--repo={}", target.repo);
        let mut args = vec![
            "pr",
            "create",
            repo.as_str(),
            base.as_str(),
            title.as_str(),
            "--body-file",
            body_path,
        ];
        if request.draft {
            args.push("--draft");
        }
        let run = run(
            &self.program,
            target.dir,
            &args,
            CREATE_TIMEOUT,
            self.account.as_ref(),
        )?;
        if !run.succeeded() {
            return Err(create_refusal(&run));
        }
        let (number, url) = created_url(&run.stdout).ok_or(ReviewError::CreateFailed)?;
        Ok(HostedReview {
            number,
            title: request.title.to_owned(),
            state: if request.draft {
                HostedReviewState::Draft
            } else {
                HostedReviewState::Open
            },
            url,
            checks: HostedReviewChecks::None,
        })
    }
}

/// The pull request a branch's review is: the first open one, else the newest (`gh` lists the newest first).
fn choose(pulls: Vec<Pull>) -> Option<Pull> {
    let index = pulls
        .iter()
        .position(|pull| pull.state == "OPEN")
        .unwrap_or(0);
    pulls.into_iter().nth(index)
}

fn to_review(pull: Pull) -> HostedReview {
    HostedReview {
        number: pull.number,
        title: pull.title,
        state: state_of(&pull.state, pull.is_draft),
        url: pull.url,
        checks: checks_of(&pull.status_check_rollup),
    }
}

fn state_of(state: &str, draft: bool) -> HostedReviewState {
    match state {
        "OPEN" if draft => HostedReviewState::Draft,
        "OPEN" => HostedReviewState::Open,
        "MERGED" => HostedReviewState::Merged,
        "CLOSED" => HostedReviewState::Closed,
        _ => HostedReviewState::Unknown,
    }
}

/// One mark over every check: a failure wins, then a pending check, then a pass.
fn checks_of(rollup: &[Value]) -> HostedReviewChecks {
    let marks: Vec<Mark> = rollup.iter().filter_map(mark_of).collect();
    if marks.is_empty() {
        HostedReviewChecks::None
    } else if marks.contains(&Mark::Failing) {
        HostedReviewChecks::Failing
    } else if marks.contains(&Mark::Pending) {
        HostedReviewChecks::Pending
    } else {
        HostedReviewChecks::Passing
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Failing,
    Pending,
    Passing,
}

/// A check run carries `status` and `conclusion`; a commit status carries `state`.
fn mark_of(check: &Value) -> Option<Mark> {
    if let Some(state) = check.get("state").and_then(Value::as_str) {
        return match state {
            "SUCCESS" => Some(Mark::Passing),
            "FAILURE" | "ERROR" => Some(Mark::Failing),
            "PENDING" | "EXPECTED" => Some(Mark::Pending),
            _ => None,
        };
    }
    let status = check.get("status").and_then(Value::as_str)?;
    if status != "COMPLETED" {
        return Some(Mark::Pending);
    }
    match check
        .get("conclusion")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" => Some(Mark::Passing),
        "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
            Some(Mark::Failing)
        }
        _ => None,
    }
}

/// `gh pr create` prints the new pull request's URL last; the number is the path segment after `/pull/`.
fn created_url(stdout: &str) -> Option<(u64, String)> {
    stdout.split_whitespace().rev().find_map(|token| {
        if !token.starts_with("http") {
            return None;
        }
        let (_, rest) = token.rsplit_once("/pull/")?;
        let number = rest
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()?;
        Some((number, token.to_owned()))
    })
}

/// A failed lookup: a rate-limit refusal pauses lookups, no sign in means the host must log in, and anything else is an
/// unavailable answer.
fn refusal(run: &Run) -> ReviewError {
    if is_rate_limited(run) {
        ReviewError::RateLimited
    } else if is_unauthenticated(run) {
        ReviewError::NotAuthenticated
    } else {
        ReviewError::Unavailable("the provider refused the lookup".to_owned())
    }
}

fn create_refusal(run: &Run) -> ReviewError {
    if run.stderr.to_lowercase().contains("already exists") {
        ReviewError::AlreadyExists
    } else if is_unauthenticated(run) {
        ReviewError::NotAuthenticated
    } else {
        ReviewError::CreateFailed
    }
}

/// GitHub's primary and secondary rate-limit refusals, as `gh` prints them (`API rate limit exceeded`, `secondary rate
/// limit`, an HTTP 429).
fn is_rate_limited(run: &Run) -> bool {
    let text = format!("{}\n{}", run.stderr, run.stdout).to_lowercase();
    text.contains("rate limit") || text.contains("http 429")
}

/// The phrases `gh` prints when no login exists, plus its authentication exit code.
fn is_unauthenticated(run: &Run) -> bool {
    if run.code == Some(4) {
        return true;
    }
    let text = format!("{}\n{}", run.stderr, run.stdout).to_lowercase();
    [
        "gh auth login",
        "not logged",
        "not authenticated",
        "authentication",
        "http 401",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn unreadable() -> ReviewError {
    ReviewError::Unavailable("the provider's answer could not be read".to_owned())
}

/// A body file in a folder only this user can read; both are removed when it drops.
struct BodyFile {
    dir: PathBuf,
    path: PathBuf,
}

impl BodyFile {
    fn write(body: &str) -> Result<Self, ReviewError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let counter = BODY_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "massorca-review-{}-{nanos}-{counter}",
            std::process::id()
        ));
        create_private_dir(&dir)?;
        let path = dir.join("body.md");
        let file = Self { dir, path };
        std::fs::write(&file.path, body).map_err(|_| ReviewError::CreateFailed)?;
        Ok(file)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for BodyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn create_private_dir(dir: &Path) -> Result<(), ReviewError> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|_| ReviewError::CreateFailed)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Mark, checks_of, created_url, mark_of, state_of};
    use massorca_protocol::methods::hosted_review::{HostedReviewChecks, HostedReviewState};

    #[test]
    fn a_created_url_yields_its_number_wherever_it_sits_in_the_output() {
        assert_eq!(
            created_url("Creating pull request\nhttps://github.com/acme/widgets/pull/12\n"),
            Some((12, "https://github.com/acme/widgets/pull/12".to_owned()))
        );
        assert_eq!(created_url("no url here"), None);
    }

    #[test]
    fn the_pull_request_state_follows_gh_and_the_draft_flag() {
        assert_eq!(state_of("OPEN", true), HostedReviewState::Draft);
        assert_eq!(state_of("OPEN", false), HostedReviewState::Open);
        assert_eq!(state_of("MERGED", false), HostedReviewState::Merged);
        assert_eq!(state_of("CLOSED", false), HostedReviewState::Closed);
        assert_eq!(state_of("SOMETHING", false), HostedReviewState::Unknown);
    }

    #[test]
    fn a_failure_outranks_a_pending_check_which_outranks_a_pass() {
        let failing = json!({ "status": "COMPLETED", "conclusion": "TIMED_OUT" });
        let pending = json!({ "status": "QUEUED", "conclusion": "" });
        let passing = json!({ "state": "SUCCESS" });
        assert_eq!(mark_of(&pending), Some(Mark::Pending));
        assert_eq!(mark_of(&passing), Some(Mark::Passing));
        assert_eq!(
            checks_of(&[pending.clone(), failing]),
            HostedReviewChecks::Failing
        );
        assert_eq!(
            checks_of(&[passing.clone(), pending]),
            HostedReviewChecks::Pending
        );
        assert_eq!(checks_of(&[passing]), HostedReviewChecks::Passing);
        assert_eq!(checks_of(&[]), HostedReviewChecks::None);
    }
}
