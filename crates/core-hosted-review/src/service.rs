//! The hosted review methods: which provider answers for a workspace, the branch's review, and whether a review can be
//! created from the branch (decision 0186). Eligibility is one set of rules for every provider; the provider supplies
//! only the lookup and the create.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use massorca_core_git::{Git, GitError};
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBlockedReason, HostedReviewBudgetState, HostedReviewCreateParams,
    HostedReviewCreated, HostedReviewCreationEligibility, HostedReviewForBranch,
    HostedReviewLookup, HostedReviewProviderStatus, HostedReviewProviderStatusList,
    HostedReviewRateLimit, HostedReviewStale, HostedReviewStaleReason,
};
use massorca_protocol::methods::hosted_services::{GhAccountsStatus, GhRepoList, GhReposParams};

use crate::account::{self, GhAccountToken};
use crate::cache::{LookupCache, Slot};
use crate::error::ReviewError;
use crate::github::GitHub;
use crate::pacing::{KeptBudget, LastKnown, Pause, unix_now};
use crate::provider::{CreateRequest, ReviewProvider, Target};
use crate::repos;
use crate::sign_in::{self, Tool};

/// How long a branch's answer is reused: long enough that a panel asking on every repaint asks `gh` once.
const DEFAULT_TTL: Duration = Duration::from_secs(45);
/// How long the provider sign-in status is reused, so a settings screen does not spawn the tools repeatedly (0188).
const DEFAULT_STATUS_TTL: Duration = Duration::from_secs(60);
/// How long the request budget is reused; a failed read is reused too (0189).
const DEFAULT_BUDGET_TTL: Duration = Duration::from_secs(30);

/// The provider sign-in rows and when they were read, plus the parsed per-account protocols for `gh`.
type KeptStatus = (
    Instant,
    Vec<HostedReviewProviderStatus>,
    Vec<Option<String>>,
);

/// The hosted review service. It holds the `gh` and `glab` programs to run and the recent answers; it holds no token.
#[derive(Debug)]
pub struct HostedReviews {
    gh: PathBuf,
    glab: PathBuf,
    ttl: Duration,
    status_ttl: Duration,
    cache: Mutex<LookupCache>,
    status_cache: Mutex<Option<KeptStatus>>,
    budget_ttl: Duration,
    budget: Mutex<KeptBudget>,
    pause: Mutex<Pause>,
    last_known: Mutex<LastKnown>,
}

impl HostedReviews {
    /// A service that runs `gh` at `gh` (a bare name is looked up on the PATH) with the default answer lifetime.
    pub fn new(gh: impl Into<PathBuf>) -> Self {
        Self::with_ttl(gh, DEFAULT_TTL)
    }

    /// A service whose answers live for `ttl`; zero asks the provider every time.
    pub fn with_ttl(gh: impl Into<PathBuf>, ttl: Duration) -> Self {
        Self {
            gh: gh.into(),
            glab: PathBuf::from("glab"),
            ttl,
            status_ttl: DEFAULT_STATUS_TTL,
            cache: Mutex::new(LookupCache::default()),
            status_cache: Mutex::new(None),
            budget_ttl: DEFAULT_BUDGET_TTL,
            budget: Mutex::new(KeptBudget::default()),
            pause: Mutex::new(Pause::default()),
            last_known: Mutex::new(LastKnown::default()),
        }
    }

    /// Runs `glab` at `glab` instead of `glab` on the PATH.
    #[must_use]
    pub fn with_glab(mut self, glab: impl Into<PathBuf>) -> Self {
        self.glab = glab.into();
        self
    }

    /// Keeps the provider sign-in status for `ttl`; zero asks the tools every time.
    #[must_use]
    pub fn with_status_ttl(mut self, ttl: Duration) -> Self {
        self.status_ttl = ttl;
        self
    }

    /// Keeps the request budget for `ttl`; zero reads it every time.
    #[must_use]
    pub fn with_budget_ttl(mut self, ttl: Duration) -> Self {
        self.budget_ttl = ttl;
        self
    }

    /// The request budget of the host's `gh` identity (decision 0189), read with `gh api rate_limit`, which no budget
    /// counts. The budget is kept for its lifetime, a failed read too; `force` reads it again. A budget whose reset has
    /// passed is read again. `paused_until` names the end of the pause after a rate-limit refusal.
    pub fn rate_limit(&self, force: bool) -> HostedReviewRateLimit {
        let mut kept = self.budget();
        let fresh = kept
            .fresh(self.budget_ttl, Instant::now(), unix_now())
            .filter(|_| !force);
        let budget = match fresh {
            Some(budget) => budget,
            None => {
                let budget = self.read_budget();
                kept.keep(Instant::now(), budget.clone());
                budget
            }
        };
        drop(kept);
        HostedReviewRateLimit {
            paused_until: self.pause().active(Instant::now()),
            ..budget
        }
    }

    fn read_budget(&self) -> HostedReviewRateLimit {
        let read_at = unix_now();
        let (state, buckets, diagnostic) = match GitHub::new(self.gh.clone()).rate_limit() {
            Ok(buckets) => (
                HostedReviewBudgetState::Available,
                buckets,
                "gh reported the request budget of its signed-in account",
            ),
            Err(ReviewError::CliMissing) => (
                HostedReviewBudgetState::Unavailable,
                Vec::new(),
                "gh is not installed on this host",
            ),
            Err(ReviewError::NotAuthenticated) => (
                HostedReviewBudgetState::Unavailable,
                Vec::new(),
                "gh is not signed in on this host; run gh auth login there",
            ),
            Err(_) => (
                HostedReviewBudgetState::Unavailable,
                Vec::new(),
                "gh could not report the request budget",
            ),
        };
        HostedReviewRateLimit {
            provider: Provider::Github,
            state,
            buckets,
            read_at,
            paused_until: None,
            diagnostic: diagnostic.to_owned(),
        }
    }

    /// Whether the host's `gh` and `glab` are installed and signed in (decision 0188). Read-only: it never signs in,
    /// never reads a token, and keeps no token text. The tools run side by side in the neutral temporary folder, never a
    /// workspace. `first` puts that provider's row first. The rows are kept for the status lifetime, for every caller on
    /// this host; one refresh runs at a time, and callers that arrive during it wait for its rows.
    pub fn provider_status(&self, first: Option<Provider>) -> HostedReviewProviderStatusList {
        let (mut providers, _) = self.cached_status(false);
        if let Some(first) = first {
            providers.sort_by_key(|row| row.provider != first);
        }
        HostedReviewProviderStatusList { providers }
    }

    /// Multi-account GitHub CLI status (`gh auth status`), with optional cache bypass (`refresh`).
    pub fn gh_accounts(&self, refresh: bool) -> GhAccountsStatus {
        let (providers, gh_protocols) = self.cached_status(refresh);
        let github = providers
            .iter()
            .find(|row| row.provider == Provider::Github)
            .expect("read_status always returns GitHub first");
        sign_in::to_gh_accounts_status(github, &gh_protocols)
    }

    /// Switches the active `gh` CLI account via `gh auth switch --hostname <host> --user <login>`,
    /// clears cached review/status state, and returns the freshly read account status.
    pub fn switch_gh_account(
        &self,
        host: &str,
        login: &str,
    ) -> Result<GhAccountsStatus, ReviewError> {
        sign_in::switch_gh_account(&self.gh, host, login)?;
        self.invalidate_caches();
        Ok(self.gh_accounts(true))
    }

    /// Clears cached branch lookups, last-known fallback answers, sign-in status, and rate-limit
    /// budget after an account change so subsequent lookups ask the provider under the new account.
    pub fn invalidate_caches(&self) {
        *self.status_cache() = None;
        self.cache().clear();
        self.budget().clear();
        self.last_known().clear();
    }

    /// The token of the host `gh` account `login` on `host`, asked of `gh` now and kept nowhere (decision 0262). The
    /// caller passes it to one child process's environment and drops it.
    ///
    /// # Errors
    /// An invalid host or login, a missing `gh`, or no usable sign-in for that account on this host.
    pub fn account_token(&self, host: &str, login: &str) -> Result<GhAccountToken, ReviewError> {
        account::account_token(&self.gh, host, login)
    }

    /// The repositories the account in `params` can reach, asked as that account without switching the host's active
    /// `gh` account (decision 0262).
    ///
    /// # Errors
    /// The same as [`Self::account_token`], or the provider refusing or failing to answer.
    pub fn gh_repos(&self, params: &GhReposParams) -> Result<GhRepoList, ReviewError> {
        let account = self.account_token(&params.host, &params.login)?;
        repos::list(&self.gh, &account, params)
    }

    fn cached_status(
        &self,
        refresh: bool,
    ) -> (Vec<HostedReviewProviderStatus>, Vec<Option<String>>) {
        let mut kept = self.status_cache();
        if refresh {
            *kept = None;
        }
        let fresh = kept
            .as_ref()
            .filter(|(stored, _, _)| stored.elapsed() < self.status_ttl)
            .map(|(_, rows, protocols)| (rows.clone(), protocols.clone()));
        match fresh {
            Some(cached) => cached,
            None => {
                let (rows, protocols) = self.read_status();
                *kept = Some((Instant::now(), rows.clone(), protocols.clone()));
                (rows, protocols)
            }
        }
    }

    /// Runs `gh` and `glab` at the same time and returns their rows, GitHub first.
    fn read_status(&self) -> (Vec<HostedReviewProviderStatus>, Vec<Option<String>>) {
        let gh = Tool {
            provider: Provider::Github,
            name: "gh",
            program: &self.gh,
        };
        let glab = Tool {
            provider: Provider::Gitlab,
            name: "glab",
            program: &self.glab,
        };
        std::thread::scope(|scope| {
            let gitlab = scope.spawn(move || sign_in::status(glab));
            let (github, gh_protocols) = sign_in::status_with_report(gh);
            let gitlab = gitlab.join().unwrap_or_else(|_| sign_in::panicked(glab));
            (vec![github, gitlab], gh_protocols)
        })
    }

    /// The provider of the primary remote of the repository at `dir`.
    ///
    /// # Errors
    /// Git could not read the repository's remotes.
    pub fn workspace_provider(&self, git: &Git, dir: &Path) -> Result<Provider, ReviewError> {
        Ok(Remote::resolve(git, dir)?.provider)
    }

    fn status_cache(&self) -> MutexGuard<'_, Option<KeptStatus>> {
        self.status_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The review of the branch checked out in `dir`. An unsupported provider is an answer, not an error.
    ///
    /// # Errors
    /// The provider's command is missing, not logged in, or could not answer; or git could not read the repository.
    pub fn for_branch(&self, git: &Git, dir: &Path) -> Result<HostedReviewForBranch, ReviewError> {
        self.for_branch_as(git, dir, None)
    }

    /// [`Self::for_branch`] asked as `account` (decision 0262); `None` asks as the host's active `gh` account.
    ///
    /// # Errors
    /// The same as [`Self::for_branch`].
    pub fn for_branch_as(
        &self,
        git: &Git,
        dir: &Path,
        account: Option<&GhAccountToken>,
    ) -> Result<HostedReviewForBranch, ReviewError> {
        let remote = Remote::resolve(git, dir)?;
        match self.route(&remote, account) {
            Route::Unsupported(provider) => Ok(HostedReviewForBranch::Unsupported { provider }),
            Route::Supported { provider, repo } => {
                let kind = provider.provider();
                let Some(current) = git.branches(dir)?.into_iter().find(|branch| branch.current)
                else {
                    return Ok(HostedReviewForBranch::NoReview {
                        provider: kind,
                        stale: None,
                    });
                };
                let answer = self.lookup(&*provider, dir, &repo, &current.name, &current.commit)?;
                Ok(match answer.review {
                    Some(review) => HostedReviewForBranch::Review {
                        provider: kind,
                        review,
                        stale: answer.stale,
                    },
                    None => HostedReviewForBranch::NoReview {
                        provider: kind,
                        stale: answer.stale,
                    },
                })
            }
        }
    }

    /// The review of the branch checked out in `dir`, asked of the provider again instead of the kept answer (decision
    /// 0200). During the pause after a rate-limit refusal it gives what `for_branch` gives, keeping the kept answer.
    ///
    /// # Errors
    /// The same as [`Self::for_branch`].
    pub fn refresh(&self, git: &Git, dir: &Path) -> Result<HostedReviewForBranch, ReviewError> {
        self.refresh_as(git, dir, None)
    }

    /// [`Self::refresh`] asked as `account` (decision 0262).
    ///
    /// # Errors
    /// The same as [`Self::for_branch`].
    pub fn refresh_as(
        &self,
        git: &Git,
        dir: &Path,
        account: Option<&GhAccountToken>,
    ) -> Result<HostedReviewForBranch, ReviewError> {
        if self.pause().active(Instant::now()).is_none() {
            self.cache().forget(dir);
        }
        self.for_branch_as(git, dir, account)
    }

    /// Whether a review can be created from the branch checked out in `dir`, into the repository's default base.
    ///
    /// # Errors
    /// Only git failing to read the repository; a missing or logged-out provider is a blocked reason instead.
    pub fn creation_eligibility(
        &self,
        git: &Git,
        dir: &Path,
    ) -> Result<HostedReviewCreationEligibility, ReviewError> {
        self.creation_eligibility_as(git, dir, None)
    }

    /// [`Self::creation_eligibility`] asked as `account` (decision 0262).
    ///
    /// # Errors
    /// The same as [`Self::creation_eligibility`].
    pub fn creation_eligibility_as(
        &self,
        git: &Git,
        dir: &Path,
        account: Option<&GhAccountToken>,
    ) -> Result<HostedReviewCreationEligibility, ReviewError> {
        Ok(self.eligibility(git, dir, None, account)?.eligibility)
    }

    /// Creates a review of the branch checked out in `dir` into `params.base`, after the same checks
    /// `creation_eligibility` makes. A refusal names its reason; an existing review rides along with it.
    ///
    /// # Errors
    /// The provider's command is missing, not logged in, or could not answer, or it refused for an unnamed reason.
    pub fn create(
        &self,
        git: &Git,
        dir: &Path,
        params: &HostedReviewCreateParams,
    ) -> Result<HostedReviewCreated, ReviewError> {
        self.create_as(git, dir, params, None)
    }

    /// [`Self::create`] as `account` (decision 0262): the review is opened by that account.
    ///
    /// # Errors
    /// The same as [`Self::create`].
    pub fn create_as(
        &self,
        git: &Git,
        dir: &Path,
        params: &HostedReviewCreateParams,
        account: Option<&GhAccountToken>,
    ) -> Result<HostedReviewCreated, ReviewError> {
        let checked = self.eligibility(git, dir, Some(params.base.trim()), account)?;
        let eligibility = checked.eligibility;
        let Some(supported) = checked.supported.filter(|_| eligibility.can_create) else {
            return match eligibility.blocked_reason {
                Some(reason) => Ok(HostedReviewCreated::Refused {
                    reason,
                    review: eligibility.review,
                }),
                None => Err(ReviewError::Unavailable(
                    "it could not confirm that no review exists yet".to_owned(),
                )),
            };
        };
        let Some(head) = eligibility.head.clone() else {
            return Err(ReviewError::Unavailable("the branch is unknown".to_owned()));
        };
        let target = Target {
            dir,
            repo: &supported.repo,
        };
        let request = CreateRequest {
            base: &supported.base,
            title: params.title.trim(),
            body: &params.body,
            draft: params.draft,
        };
        let created = supported.provider.create(target, &request);
        self.cache().forget(dir);
        self.last_known().forget(dir);
        match created {
            Ok(review) => Ok(HostedReviewCreated::Created { review }),
            Err(ReviewError::AlreadyExists) => {
                let existing = supported.provider.for_branch(target, &head)?;
                Ok(HostedReviewCreated::Refused {
                    reason: HostedReviewBlockedReason::ExistingReview,
                    review: existing,
                })
            }
            Err(error) => Err(error),
        }
    }

    fn route(&self, remote: &Remote, account: Option<&GhAccountToken>) -> Route {
        match (remote.provider, &remote.repo) {
            (Provider::Github, Some(repo)) => Route::Supported {
                provider: Box::new(GitHub::new(self.gh.clone()).with_account(account.cloned())),
                repo: repo.clone(),
            },
            (provider, _) => Route::Unsupported(provider),
        }
    }

    fn lookup(
        &self,
        provider: &dyn ReviewProvider,
        dir: &Path,
        repo: &str,
        branch: &str,
        head: &str,
    ) -> Result<Answer, ReviewError> {
        let now = Instant::now();
        let slot = Slot {
            dir,
            repo,
            branch,
            head,
        };
        if let Some(review) = self.cache().get(slot, self.ttl, now) {
            return Ok(Answer::fresh(review));
        }
        let last = |reason, retry_at| self.last_answer(dir, repo, branch, reason, retry_at);
        if let Some(retry_at) = self.pause().active(now) {
            return last(HostedReviewStaleReason::RateLimited, Some(retry_at))
                .ok_or(ReviewError::RateLimited);
        }
        match provider.for_branch(Target { dir, repo }, branch) {
            Ok(review) => {
                self.cache().put(slot, review.clone(), self.ttl, now);
                self.last_known()
                    .put(dir, repo, branch, unix_now(), review.clone());
                Ok(Answer::fresh(review))
            }
            Err(ReviewError::RateLimited) => {
                let retry_at = self.pause_for_rate_limit();
                last(HostedReviewStaleReason::RateLimited, Some(retry_at))
                    .ok_or(ReviewError::RateLimited)
            }
            Err(ReviewError::Unavailable(message)) => {
                last(HostedReviewStaleReason::Unavailable, None)
                    .ok_or(ReviewError::Unavailable(message))
            }
            Err(error) => Err(error),
        }
    }

    /// Pauses lookups after a rate-limit refusal, until the spent core or GraphQL budget resets as one fresh budget read
    /// says, else for the fallback pause. A pause already running is kept without another read. Returns the Unix second
    /// the pause ends at.
    fn pause_for_rate_limit(&self) -> u64 {
        if let Some(until) = self.pause().active(Instant::now()) {
            return until;
        }
        let _ = self.rate_limit(true);
        let reset = self.budget().spent_reset();
        let mut pause = self.pause();
        let now = Instant::now();
        pause.start(now, unix_now(), reset);
        pause.active(now).unwrap_or_else(unix_now)
    }

    /// The last answer the provider gave for the branch, marked with why it was not asked now.
    fn last_answer(
        &self,
        dir: &Path,
        repo: &str,
        branch: &str,
        reason: HostedReviewStaleReason,
        retry_at: Option<u64>,
    ) -> Option<Answer> {
        let (answered_at, review) = self.last_known().get(dir, repo, branch)?;
        Some(Answer {
            review,
            stale: Some(HostedReviewStale {
                reason,
                answered_at,
                retry_at,
            }),
        })
    }

    fn eligibility(
        &self,
        git: &Git,
        dir: &Path,
        submitted_base: Option<&str>,
        account: Option<&GhAccountToken>,
    ) -> Result<Checked, ReviewError> {
        let remote = Remote::resolve(git, dir)?;
        let current = git.branches(dir)?.into_iter().find(|branch| branch.current);
        let default_base = git.default_base(dir)?.map(|base| base.name);
        let mut eligibility = HostedReviewCreationEligibility {
            provider: remote.provider,
            can_create: false,
            blocked_reason: None,
            lookup: HostedReviewLookup::NotFound,
            review: None,
            default_base: default_base.clone(),
            head: current.as_ref().map(|branch| branch.name.clone()),
        };
        let Some(current) = current else {
            eligibility.blocked_reason = Some(HostedReviewBlockedReason::DetachedHead);
            return Ok(Checked::without_provider(eligibility));
        };
        let (provider, repo) = match self.route(&remote, account) {
            Route::Supported { provider, repo } => (provider, repo),
            Route::Unsupported(_) => {
                eligibility.blocked_reason = Some(HostedReviewBlockedReason::UnsupportedProvider);
                return Ok(Checked::without_provider(eligibility));
            }
        };
        let mut login_block = None;
        match self.lookup(&*provider, dir, &repo, &current.name, &current.commit) {
            Ok(Answer {
                review: Some(review),
                ..
            }) => {
                eligibility.lookup = HostedReviewLookup::Found;
                eligibility.blocked_reason = Some(HostedReviewBlockedReason::ExistingReview);
                eligibility.review = Some(review);
                return Ok(Checked::with_provider(eligibility, provider, repo, None));
            }
            Ok(Answer {
                review: None,
                stale: None,
            }) => {}
            // A last known "no review" cannot rule out one created since.
            Ok(Answer { review: None, .. }) => eligibility.lookup = HostedReviewLookup::Unavailable,
            Err(error) => {
                eligibility.lookup = HostedReviewLookup::Unavailable;
                login_block = match error {
                    ReviewError::CliMissing => Some(HostedReviewBlockedReason::ProviderCliMissing),
                    ReviewError::NotAuthenticated | ReviewError::AccountUnavailable { .. } => {
                        Some(HostedReviewBlockedReason::AuthRequired)
                    }
                    _ => None,
                };
            }
        }
        let submitted = submitted_base.map(|base| short_branch(base, &remote.names));
        let base = submitted.clone().or_else(|| {
            default_base
                .as_deref()
                .map(|base| short_branch(base, &remote.names))
        });
        let upstream_missing = current.upstream.is_none() || current.upstream_gone;
        let base_missing_on_remote = match &submitted {
            Some(base) => !git.remote_branch_exists(dir, base)?,
            None => false,
        };
        let blocked = if base
            .as_deref()
            .is_some_and(|base| base.eq_ignore_ascii_case(&current.name))
        {
            Some(HostedReviewBlockedReason::DefaultBranch)
        } else if git.status_dirty(dir)? {
            Some(HostedReviewBlockedReason::Dirty)
        } else if upstream_missing {
            Some(HostedReviewBlockedReason::NoUpstream)
        } else if current.behind.unwrap_or(0) > 0 {
            Some(HostedReviewBlockedReason::NeedsSync)
        } else if login_block.is_some() {
            login_block
        } else if current.ahead.unwrap_or(0) > 0 {
            Some(HostedReviewBlockedReason::NeedsPush)
        } else if base_missing_on_remote {
            Some(HostedReviewBlockedReason::BaseNotOnRemote)
        } else {
            None
        };
        eligibility.blocked_reason = blocked;
        eligibility.can_create = blocked.is_none()
            && eligibility.lookup != HostedReviewLookup::Unavailable
            && base.is_some();
        Ok(Checked::with_provider(eligibility, provider, repo, base))
    }

    fn cache(&self) -> MutexGuard<'_, LookupCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn budget(&self) -> MutexGuard<'_, KeptBudget> {
        self.budget.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pause(&self) -> MutexGuard<'_, Pause> {
        self.pause.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn last_known(&self) -> MutexGuard<'_, LastKnown> {
        self.last_known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// A branch's review as the provider gave it, or its last known answer with the reason it was not asked now.
struct Answer {
    review: Option<HostedReview>,
    stale: Option<HostedReviewStale>,
}

impl Answer {
    fn fresh(review: Option<HostedReview>) -> Self {
        Self {
            review,
            stale: None,
        }
    }
}

/// The provider a workspace's branches are reviewed on, decided from its primary remote.
enum Route {
    Supported {
        provider: Box<dyn ReviewProvider>,
        repo: String,
    },
    Unsupported(Provider),
}

/// The remotes of a repository: the primary one's provider and `owner/repo`, and every remote's name.
struct Remote {
    provider: Provider,
    repo: Option<String>,
    names: Vec<String>,
}

impl Remote {
    fn resolve(git: &Git, dir: &Path) -> Result<Self, GitError> {
        let identities = git.remote_identities(dir)?;
        let names = identities
            .iter()
            .map(|remote| remote.remote.clone())
            .collect();
        Ok(match identities.iter().find(|remote| remote.primary) {
            Some(primary) => Self {
                provider: primary.provider,
                repo: plain_repo(&primary.host, &primary.owner, &primary.repo),
                names,
            },
            None => Self {
                provider: Provider::Unknown,
                repo: None,
                names,
            },
        })
    }
}

/// The `HOST/OWNER/REPO` gh is given, when the owner and the repo are each one plain segment on github.com. A path with
/// more segments, a segment gh would read as an option, a dot path, or any other character would let gh read part of the
/// path as a host, so such a remote answers unsupported.
fn plain_repo(host: &str, owner: &str, repo: &str) -> Option<String> {
    let plain = |segment: &str| {
        !segment.is_empty()
            && !segment.starts_with('-')
            && segment != "."
            && segment != ".."
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    (host == "github.com" && plain(owner) && plain(repo)).then(|| format!("{host}/{owner}/{repo}"))
}

/// An eligibility answer with the provider and repository that produced it, when there is one.
struct Checked {
    eligibility: HostedReviewCreationEligibility,
    supported: Option<Supported>,
}

struct Supported {
    provider: Box<dyn ReviewProvider>,
    repo: String,
    base: String,
}

impl Checked {
    fn without_provider(eligibility: HostedReviewCreationEligibility) -> Self {
        Self {
            eligibility,
            supported: None,
        }
    }

    fn with_provider(
        eligibility: HostedReviewCreationEligibility,
        provider: Box<dyn ReviewProvider>,
        repo: String,
        base: Option<String>,
    ) -> Self {
        let base = base.unwrap_or_default();
        Self {
            eligibility,
            supported: Some(Supported {
                provider,
                repo,
                base,
            }),
        }
    }
}

/// A base named the way git or the user writes it, as the bare branch name a provider takes: `origin/main` is `main`.
fn short_branch(name: &str, remotes: &[String]) -> String {
    let name = name.trim().trim_start_matches("refs/heads/");
    let name = name.strip_prefix("refs/remotes/").unwrap_or(name);
    remotes
        .iter()
        .find_map(|remote| name.strip_prefix(&format!("{remote}/")))
        .unwrap_or(name)
        .to_owned()
}
