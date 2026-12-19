//! `git.fetch`, `git.pull`, `git.push` and `git.abort` (decisions 0013 and 0014). Nothing here prompts: the runner
//! empties every askpass, and SSH runs in batch mode unless the user configured their own command.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use massorca_protocol::codes;
use massorca_protocol::methods::git::remote::{
    GitAborted, GitFetched, GitPulled, GitPushed, PullMode, PushOutcome, RefChange,
};
use massorca_protocol::methods::git::status::GitOperation;

use crate::error::GitError;
use crate::git::{Git, check_account_host};

const BATCH_SSH: &str = "ssh -o BatchMode=yes";

/// `fetch` of every remote when no stored account applies.
const FETCH_ALL_ARGS: [&str; 4] = ["fetch", "--prune", "--no-recurse-submodules", "--all"];

/// `fetch` of the remote `name`.
fn fetch_args(name: &str) -> [&str; 5] {
    ["fetch", "--prune", "--no-recurse-submodules", "--", name]
}

/// A refusal before any network or repository change, or a git failure.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("{message}")]
    Refused { code: &'static str, message: String },
    #[error(transparent)]
    Git(#[from] GitError),
}

#[derive(Debug, Clone, Copy)]
pub enum FetchTarget<'a> {
    /// The current branch's remote, else `origin`.
    Default,
    Remote(&'a str),
    All,
}

impl Git {
    /// Fetches with prune and reports the remote-tracking refs that changed.
    pub fn fetch(
        &self,
        dir: &Path,
        target: FetchTarget<'_>,
        timeout: Duration,
    ) -> Result<GitFetched, RemoteError> {
        self.fetch_as(dir, target, timeout, None)
    }

    /// [`Self::fetch`] using `account` (`(host, token)`) through the ephemeral credential helper
    /// when the target remote's `https://` host matches `host` (decision 0262). For
    /// [`FetchTarget::All`] with a matching remote, each remote is fetched on its own so remotes on
    /// other hosts keep their configured credential helpers.
    pub fn fetch_as(
        &self,
        dir: &Path,
        target: FetchTarget<'_>,
        timeout: Duration,
        account: Option<(&str, &str)>,
    ) -> Result<GitFetched, RemoteError> {
        let remote = match target {
            FetchTarget::Remote(name) => Some(self.known_remote(dir, name)?),
            FetchTarget::Default => Some(self.default_remote(dir)?),
            FetchTarget::All => None,
        };
        let credential = self.matched_account(dir, remote.as_deref(), false, account)?;
        let before = self.remote_refs(dir)?;
        match (remote.as_deref(), credential) {
            (Some(name), _) => self
                .network_as(dir, &fetch_args(name), timeout, credential)?
                .require_success()?,
            (None, Some(account)) => self.fetch_each_remote_as(dir, timeout, account)?,
            (None, None) => self
                .network_as(dir, &FETCH_ALL_ARGS, timeout, None)?
                .require_success()?,
        }
        let after = self.remote_refs(dir)?;
        Ok(GitFetched {
            updated: changes(&before, &after),
        })
    }

    /// Fetches the branch a remote-tracking base names (`refs/remotes/<remote>/<branch>`) and reports the ref it moved.
    /// `None`, with no network run, when `base` is not one. Nothing is pruned.
    pub fn fetch_tracking_base(
        &self,
        dir: &Path,
        base: &str,
        timeout: Duration,
    ) -> Result<Option<GitFetched>, RemoteError> {
        self.fetch_tracking_base_as(dir, base, timeout, None)
    }

    /// [`Self::fetch_tracking_base`] using `account` (`(host, token)`) through the ephemeral
    /// credential helper when the tracking base's remote uses `https://<host>` (decision 0262).
    pub fn fetch_tracking_base_as(
        &self,
        dir: &Path,
        base: &str,
        timeout: Duration,
        account: Option<(&str, &str)>,
    ) -> Result<Option<GitFetched>, RemoteError> {
        let Some((remote, branch)) = self.tracking_branch_of(dir, base)? else {
            return Ok(None);
        };
        let credential = self.matched_account(dir, Some(remote.as_str()), false, account)?;
        let before = self.remote_refs(dir)?;
        let refspec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        let args = [
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--",
            remote.as_str(),
            refspec.as_str(),
        ];
        let result = self
            .network_as(dir, &args, timeout, credential)
            .and_then(|captured| captured.require_success());
        if let Err(error) = &result {
            tracing::warn!(%base, %error, "could not refresh the base from its remote");
        }
        result?;
        let after = self.remote_refs(dir)?;
        Ok(Some(GitFetched {
            updated: changes(&before, &after),
        }))
    }

    /// Brings the current branch up to date with its upstream under `mode`; `ff_only` never merges.
    pub fn pull(
        &self,
        dir: &Path,
        mode: PullMode,
        timeout: Duration,
    ) -> Result<GitPulled, RemoteError> {
        self.pull_as(dir, mode, timeout, None)
    }

    /// [`Self::pull`] using `account` (`(host, token)`) through the ephemeral credential helper
    /// when the upstream remote uses `https://<host>` (decision 0262).
    pub fn pull_as(
        &self,
        dir: &Path,
        mode: PullMode,
        timeout: Duration,
        account: Option<(&str, &str)>,
    ) -> Result<GitPulled, RemoteError> {
        let branch = self.branch_name(dir)?;
        let Some((remote, upstream)) = self.upstream_of(dir, &branch)? else {
            return refuse(
                codes::GIT_NO_UPSTREAM,
                format!("`{branch}` has no upstream to pull from"),
            );
        };
        let credential = self.matched_account(dir, Some(remote.as_str()), false, account)?;
        self.network_as(
            dir,
            &["fetch", "--no-recurse-submodules", "--", &remote],
            timeout,
            credential,
        )?
        .require_success()?;
        let head = self.rev(dir, "HEAD")?;
        let theirs = self.rev(dir, &upstream)?;
        let (ahead, behind) = self.ahead_behind(dir, &head, &theirs)?;
        if behind == 0 {
            return Ok(GitPulled::UpToDate);
        }
        if ahead == 0 {
            self.run_mutation(Some(dir), ["merge", "--ff-only", "-q", theirs.as_str()])?
                .require_success()?;
            return Ok(GitPulled::FastForwarded {
                from: head,
                to: theirs,
            });
        }
        let outcome = match mode {
            PullMode::Merge => {
                self.run_mutation(Some(dir), ["merge", "--no-edit", "-q", theirs.as_str()])?
            }
            PullMode::Rebase => self.run_mutation(Some(dir), ["rebase", "-q", theirs.as_str()])?,
            PullMode::FfOnly | PullMode::Unknown => {
                return Ok(GitPulled::Diverged { ahead, behind });
            }
        };
        if !outcome.succeeded() {
            let status = self.status(dir, usize::MAX)?;
            if status.operation.is_some() {
                let paths = status
                    .entries
                    .into_iter()
                    .filter(|e| e.conflict.is_some())
                    .map(|e| e.path)
                    .collect();
                return Ok(GitPulled::Conflicts { paths });
            }
            return Err(outcome.failure().into());
        }
        let now = self.rev(dir, "HEAD")?;
        Ok(match mode {
            PullMode::Rebase => GitPulled::Rebased { head: now },
            _ => GitPulled::Merged { commit: now },
        })
    }

    /// Pushes the current branch to its upstream, or creates one on `remote` (default `origin`). Never forces;
    /// `force_with_lease` overwrites only a remote branch that still points at that commit.
    pub fn push(
        &self,
        dir: &Path,
        remote: Option<&str>,
        force_with_lease: Option<&str>,
        timeout: Duration,
    ) -> Result<GitPushed, RemoteError> {
        self.push_as(dir, remote, force_with_lease, timeout, None)
    }

    /// [`Self::push`] using `account` (`(host, token)`) through the ephemeral credential helper
    /// when the target remote's push URL uses `https://<host>` (decision 0262).
    pub fn push_as(
        &self,
        dir: &Path,
        remote: Option<&str>,
        force_with_lease: Option<&str>,
        timeout: Duration,
        account: Option<(&str, &str)>,
    ) -> Result<GitPushed, RemoteError> {
        let branch = self.branch_name(dir)?;
        let (remote, remote_branch, set_upstream) = match self.upstream_of(dir, &branch)? {
            Some((remote, upstream)) => {
                let name = upstream
                    .strip_prefix(&format!("{remote}/"))
                    .unwrap_or(&branch)
                    .to_owned();
                (remote, name, false)
            }
            None => (
                self.known_remote(dir, remote.unwrap_or("origin"))?,
                branch.clone(),
                true,
            ),
        };
        let credential = self.matched_account(dir, Some(remote.as_str()), true, account)?;
        let refspec = format!("refs/heads/{branch}:refs/heads/{remote_branch}");
        let mut args = vec!["push".to_owned(), "--porcelain".to_owned()];
        if let Some(expected) = force_with_lease {
            if expected.starts_with('-') || expected.is_empty() {
                return refuse(
                    codes::GIT_REVISION_NOT_FOUND,
                    "the lease must name a commit",
                );
            }
            args.push(format!(
                "--force-with-lease=refs/heads/{remote_branch}:{expected}"
            ));
        }
        if set_upstream {
            args.push("--set-upstream".to_owned());
        }
        args.extend(["--".to_owned(), remote.clone(), refspec]);
        let captured = self.network_as(dir, &args, timeout, credential)?;
        let outcome = parse_push(captured.text()?);
        match outcome {
            Some(outcome) => Ok(GitPushed {
                remote_branch: format!("{remote}/{remote_branch}"),
                upstream_set: set_upstream && captured.succeeded(),
                outcome,
            }),
            None => Err(captured.failure().into()),
        }
    }

    /// Whether `fetch` for `target` in `dir` contacts an `https://` remote on `host`.
    pub fn fetch_matches_host(
        &self,
        dir: &Path,
        target: FetchTarget<'_>,
        host: &str,
    ) -> Result<bool, GitError> {
        match target {
            FetchTarget::Remote(name) => self.remote_matches_host(dir, name, false, host),
            FetchTarget::Default => {
                let name = match self.default_remote_name(dir)? {
                    Some(name) => name,
                    None => return Ok(false),
                };
                self.remote_matches_host(dir, &name, false, host)
            }
            FetchTarget::All => self.any_remote_matches_host(dir, host),
        }
    }

    /// Whether `pull` in `dir` contacts an `https://` remote on `host`.
    pub fn pull_matches_host(&self, dir: &Path, host: &str) -> Result<bool, GitError> {
        let Some(branch) = self.current_branch_name(dir)? else {
            return Ok(false);
        };
        let Some((remote, _)) = self.upstream_of(dir, &branch)? else {
            return Ok(false);
        };
        self.remote_matches_host(dir, &remote, false, host)
    }

    /// Whether `push` in `dir` (for the branch's upstream or `remote`, defaulting to `origin`)
    /// contacts an `https://` remote on `host`.
    pub fn push_matches_host(
        &self,
        dir: &Path,
        remote: Option<&str>,
        host: &str,
    ) -> Result<bool, GitError> {
        let Some(branch) = self.current_branch_name(dir)? else {
            return Ok(false);
        };
        let name = match self.upstream_of(dir, &branch)? {
            Some((remote, _)) => remote,
            None => remote.unwrap_or("origin").to_owned(),
        };
        self.remote_matches_host(dir, &name, true, host)
    }

    /// Whether `fetch_tracking_base` for `base` in `dir` contacts an `https://` remote on `host`.
    pub fn tracking_base_matches_host(
        &self,
        dir: &Path,
        base: &str,
        host: &str,
    ) -> Result<bool, GitError> {
        let Some((remote, _)) = self.tracking_branch_of(dir, base)? else {
            return Ok(false);
        };
        self.remote_matches_host(dir, &remote, false, host)
    }

    /// Aborts the merge, rebase, cherry-pick or revert in progress.
    pub fn abort(&self, dir: &Path) -> Result<GitAborted, RemoteError> {
        let status = self.status(dir, 0)?;
        let (command, operation) = match status.operation {
            Some(GitOperation::Merge) => ("merge", GitOperation::Merge),
            Some(GitOperation::Rebase) => ("rebase", GitOperation::Rebase),
            Some(GitOperation::CherryPick) => ("cherry-pick", GitOperation::CherryPick),
            Some(GitOperation::Revert) => ("revert", GitOperation::Revert),
            Some(GitOperation::ApplyMailbox) => ("am", GitOperation::ApplyMailbox),
            _ => return refuse(codes::GIT_NO_OPERATION, "nothing is in progress"),
        };
        self.run_mutation(Some(dir), [command, "--abort"])?
            .require_success()?;
        Ok(GitAborted { operation })
    }

    /// Runs a network command with SSH in batch mode, unless the user set an SSH command of their own.
    fn network_as<S: AsRef<str>>(
        &self,
        dir: &Path,
        args: &[S],
        timeout: Duration,
        account: Option<(&str, &str)>,
    ) -> Result<crate::git::Captured, GitError> {
        let user_ssh = std::env::var_os("GIT_SSH_COMMAND").is_some()
            || std::env::var_os("GIT_SSH").is_some()
            || self.config_value(dir, "core.sshCommand")?.is_some();
        self.run_network_as(
            Some(dir),
            args.iter().map(AsRef::as_ref),
            timeout,
            ssh_env(user_ssh),
            account,
        )
    }

    fn matched_account<'a>(
        &self,
        dir: &Path,
        remote: Option<&str>,
        push: bool,
        account: Option<(&'a str, &'a str)>,
    ) -> Result<Option<(&'a str, &'a str)>, RemoteError> {
        let Some((host, token)) = account else {
            return Ok(None);
        };
        check_account_host(host)?;
        let matches = match remote {
            Some(name) => self.remote_matches_host(dir, name, push, host)?,
            None => self.any_remote_matches_host(dir, host)?,
        };
        Ok(matches.then_some((host, token)))
    }

    fn remote_url(&self, dir: &Path, remote: &str, push: bool) -> Result<Option<String>, GitError> {
        if push
            && let Some(push_url) = self.config_value(dir, &format!("remote.{remote}.pushurl"))?
        {
            return Ok(Some(push_url));
        }
        self.config_value(dir, &format!("remote.{remote}.url"))
    }

    fn remote_matches_host(
        &self,
        dir: &Path,
        remote: &str,
        push: bool,
        host: &str,
    ) -> Result<bool, GitError> {
        let url = self.remote_url(dir, remote, push)?;
        Ok(url.is_some_and(|url| account_host_matches(&url, host)))
    }

    fn any_remote_matches_host(&self, dir: &Path, host: &str) -> Result<bool, GitError> {
        for name in self.remote_names(dir)? {
            if self.remote_matches_host(dir, &name, false, host)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn remote_names(&self, dir: &Path) -> Result<Vec<String>, GitError> {
        let captured = self.run(Some(dir), ["remote"])?;
        captured.require_success()?;
        Ok(captured
            .text()?
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// `fetch --all` run one remote at a time, so only remotes whose `https://` host is the
    /// account's get the ephemeral helper (which clears every configured helper) and every other
    /// remote is fetched exactly as without an account. Like `--all`, remotes with
    /// `remote.<name>.skipDefaultUpdate` are skipped, a failed remote does not stop the others,
    /// the whole run shares one `timeout`, and any failure fails the fetch with every failed
    /// remote's message followed by `error: could not fetch <name>`.
    fn fetch_each_remote_as(
        &self,
        dir: &Path,
        timeout: Duration,
        account: (&str, &str),
    ) -> Result<(), GitError> {
        let deadline = Instant::now() + timeout;
        let mut failure: Option<(Vec<String>, Option<i32>)> = None;
        let mut messages = Vec::new();
        for name in self.remote_names(dir)? {
            if self.skips_default_update(dir, &name)? {
                continue;
            }
            let credential = self
                .remote_matches_host(dir, &name, false, account.0)?
                .then_some(account);
            let args = fetch_args(&name);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(GitError::Timeout {
                    args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                });
            }
            let captured = self.network_as(dir, &args, remaining, credential)?;
            if captured.succeeded() {
                continue;
            }
            match captured.failure() {
                GitError::Failed { args, code, stderr } => {
                    failure.get_or_insert((args, code));
                    if !stderr.is_empty() {
                        messages.push(stderr);
                    }
                    messages.push(format!("error: could not fetch {name}"));
                }
                other => return Err(other),
            }
        }
        match failure {
            None => Ok(()),
            Some((args, code)) => Err(GitError::Failed {
                args,
                code,
                stderr: messages.join("\n"),
            }),
        }
    }

    fn skips_default_update(&self, dir: &Path, remote: &str) -> Result<bool, GitError> {
        let key = format!("remote.{remote}.skipDefaultUpdate");
        let captured = self.run(Some(dir), ["config", "--bool", "--get", key.as_str()])?;
        Ok(captured.succeeded() && captured.text()?.trim() == "true")
    }

    fn current_branch_name(&self, dir: &Path) -> Result<Option<String>, GitError> {
        let captured = self.run(Some(dir), ["symbolic-ref", "--short", "-q", "HEAD"])?;
        if !captured.succeeded() {
            return Ok(None);
        }
        Ok(Some(captured.text()?.trim().to_owned()))
    }

    fn default_remote_name(&self, dir: &Path) -> Result<Option<String>, GitError> {
        if let Some(branch) = self.current_branch_name(dir)?
            && let Some(remote) = self.config_value(dir, &format!("branch.{branch}.remote"))?
        {
            return Ok(Some(remote));
        }
        let captured = self.run(Some(dir), ["remote"])?;
        captured.require_success()?;
        Ok(captured
            .text()?
            .lines()
            .any(|line| line == "origin")
            .then(|| "origin".to_owned()))
    }

    fn config_value(&self, dir: &Path, key: &str) -> Result<Option<String>, GitError> {
        let captured = self.run(Some(dir), ["config", "--get", key])?;
        captured
            .succeeded()
            .then(|| captured.text().map(|text| text.trim().to_owned()))
            .transpose()
    }

    fn branch_name(&self, dir: &Path) -> Result<String, RemoteError> {
        let captured = self.run(Some(dir), ["symbolic-ref", "--short", "-q", "HEAD"])?;
        if !captured.succeeded() {
            return refuse(codes::GIT_DETACHED_HEAD, "HEAD is not on a branch");
        }
        Ok(captured.text()?.trim().to_owned())
    }

    /// The upstream's remote and short name (`origin`, `origin/main`), when the branch has one that resolves.
    fn upstream_of(&self, dir: &Path, branch: &str) -> Result<Option<(String, String)>, GitError> {
        let remote = self.config_value(dir, &format!("branch.{branch}.remote"))?;
        let upstream = format!("{branch}@{{upstream}}");
        let captured = self.run(
            Some(dir),
            [
                "rev-parse",
                "--abbrev-ref",
                "--verify",
                "-q",
                upstream.as_str(),
            ],
        )?;
        if !captured.succeeded() {
            return Ok(None);
        }
        let short = captured.text()?.trim().to_owned();
        Ok(remote.map(|remote| (remote, short)))
    }

    /// The remote and branch of a `refs/remotes/<remote>/<branch>` revision; remote names may hold `/`, so the
    /// longest configured name that prefixes it wins.
    fn tracking_branch_of(
        &self,
        dir: &Path,
        revision: &str,
    ) -> Result<Option<(String, String)>, GitError> {
        let Some(tail) = revision.strip_prefix("refs/remotes/") else {
            return Ok(None);
        };
        let captured = self.run(Some(dir), ["remote"])?;
        captured.require_success()?;
        let remote = captured
            .text()?
            .lines()
            .filter(|name| {
                tail.strip_prefix(*name)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .is_some_and(|branch| !branch.is_empty() && branch != "HEAD")
            })
            .max_by_key(|name| name.len());
        Ok(remote.map(|name| (name.to_owned(), tail[name.len() + 1..].to_owned())))
    }

    fn known_remote(&self, dir: &Path, name: &str) -> Result<String, RemoteError> {
        let captured = self.run(Some(dir), ["remote"])?;
        captured.require_success()?;
        if captured.text()?.lines().any(|line| line == name) {
            Ok(name.to_owned())
        } else {
            refuse(
                codes::GIT_REMOTE_NOT_FOUND,
                format!("no remote named `{name}`"),
            )
        }
    }

    fn default_remote(&self, dir: &Path) -> Result<String, RemoteError> {
        if let Ok(branch) = self.branch_name(dir)
            && let Some(remote) = self.config_value(dir, &format!("branch.{branch}.remote"))?
        {
            return Ok(remote);
        }
        self.known_remote(dir, "origin")
    }

    fn rev(&self, dir: &Path, revision: &str) -> Result<String, GitError> {
        let commit = format!("{revision}^{{commit}}");
        let captured = self.run(Some(dir), ["rev-parse", "--verify", commit.as_str()])?;
        captured.require_success()?;
        Ok(captured.text()?.trim().to_owned())
    }

    fn ahead_behind(&self, dir: &Path, ours: &str, theirs: &str) -> Result<(u64, u64), GitError> {
        let range = format!("{ours}...{theirs}");
        let captured = self.run(
            Some(dir),
            ["rev-list", "--left-right", "--count", range.as_str()],
        )?;
        captured.require_success()?;
        let text = captured.text()?;
        let mut counts = text.split_whitespace().map(str::parse::<u64>);
        match (counts.next(), counts.next()) {
            (Some(Ok(ahead)), Some(Ok(behind))) => Ok((ahead, behind)),
            _ => Err(captured.invalid_output("rev-list printed no counts")),
        }
    }

    fn remote_refs(&self, dir: &Path) -> Result<BTreeMap<String, String>, GitError> {
        let captured = self.run(
            Some(dir),
            [
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/remotes",
            ],
        )?;
        captured.require_success()?;
        // `refs/remotes/<remote>/HEAD` is a pointer, not a branch; its short name would be just `<remote>`.
        Ok(captured
            .text()?
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(id, name)| Some((name.strip_prefix("refs/remotes/")?, id)))
            .filter(|(name, _)| !name.ends_with("/HEAD"))
            .map(|(name, id)| (name.to_owned(), id.to_owned()))
            .collect())
    }
}

fn changes(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<RefChange> {
    let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|name| before.get(*name) != after.get(*name))
        .map(|name| RefChange {
            name: name.clone(),
            old: before.get(name).cloned(),
            new: after.get(name).cloned(),
        })
        .collect()
}

/// The ref line of `push --porcelain`: `<flag>\t<from>:<to>\t<summary>`.
fn parse_push(stdout: &str) -> Option<PushOutcome> {
    let line = stdout.lines().find(|line| line.split('\t').count() >= 3)?;
    let mut fields = line.split('\t');
    let flag = fields.next()?.chars().next()?;
    let summary = fields.nth(1).unwrap_or_default();
    Some(match flag {
        '*' => PushOutcome::Created,
        ' ' => PushOutcome::FastForward,
        '+' => PushOutcome::Forced,
        '=' => PushOutcome::UpToDate,
        '!' => {
            let reason = summary
                .split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .map_or(summary, |(reason, _)| reason);
            PushOutcome::Rejected {
                reason: reason.to_owned(),
            }
        }
        _ => PushOutcome::Unknown,
    })
}

/// The environment of a network run: SSH in batch mode, unless the user set an SSH command of their own.
pub(crate) fn ssh_env(user_ssh: bool) -> &'static [(&'static str, &'static str)] {
    if user_ssh {
        &[]
    } else {
        &[("GIT_SSH_COMMAND", BATCH_SSH)]
    }
}

/// The lowercased `host[:port]` of an `https://` remote URL (with `:443` stripped), or `None` for
/// any other scheme or local path.
pub(crate) fn https_remote_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = trimmed
        .get(..8)
        .filter(|prefix| prefix.eq_ignore_ascii_case("https://"))
        .map(|_| &trimmed[8..])?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host_port.is_empty() {
        return None;
    }
    let lower = host_port.to_ascii_lowercase();
    Some(lower.strip_suffix(":443").unwrap_or(&lower).to_owned())
}

fn account_host_matches(remote_url: &str, account_host: &str) -> bool {
    let Some(remote_host) = https_remote_host(remote_url) else {
        return false;
    };
    let account_host = account_host.trim().to_ascii_lowercase();
    let account_host = account_host.strip_suffix(":443").unwrap_or(&account_host);
    !account_host.is_empty() && remote_host == account_host
}

pub(crate) fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, RemoteError> {
    Err(RemoteError::Refused {
        code,
        message: message.into(),
    })
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::git::remote::PushOutcome;

    use super::{account_host_matches, https_remote_host, parse_push};

    #[test]
    fn https_remote_host_matches_only_https_remotes_for_the_same_host() {
        assert_eq!(
            https_remote_host("https://github.com/acme/app.git").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            https_remote_host("HTTPS://user@GitHub.com:443/acme/app.git").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            https_remote_host("https://ghe.example.com:8443/acme/app.git").as_deref(),
            Some("ghe.example.com:8443")
        );
        assert_eq!(https_remote_host("http://github.com/acme/app.git"), None);
        assert_eq!(https_remote_host("git@github.com:acme/app.git"), None);
        assert_eq!(https_remote_host("ssh://git@github.com/acme/app.git"), None);
        assert_eq!(https_remote_host("/tmp/repo.git"), None);
        assert_eq!(https_remote_host("file:///tmp/repo.git"), None);

        assert!(account_host_matches(
            "https://GitHub.com/acme/app.git",
            "github.com"
        ));
        assert!(account_host_matches(
            "https://ghe.example.com:8443/acme/app.git",
            "ghe.example.com:8443"
        ));
        assert!(!account_host_matches(
            "https://ghe.example.com:8443/acme/app.git",
            "ghe.example.com"
        ));
        assert!(!account_host_matches(
            "https://gitlab.com/acme/app.git",
            "github.com"
        ));
        assert!(!account_host_matches(
            "https://github.com.evil.example/acme/app.git",
            "github.com"
        ));
    }

    #[test]
    fn porcelain_push_lines_map_to_outcomes() {
        let created = "To /tmp/r.git\n*\trefs/heads/f:refs/heads/f\t[new branch]\nDone\n";
        assert_eq!(parse_push(created), Some(PushOutcome::Created));
        let rejected =
            "To /tmp/r.git\n!\trefs/heads/f:refs/heads/f\t[rejected] (non-fast-forward)\nDone\n";
        assert_eq!(
            parse_push(rejected),
            Some(PushOutcome::Rejected {
                reason: "non-fast-forward".to_owned()
            })
        );
        let lease = "To x\n!\trefs/heads/f:refs/heads/f\t[rejected] (stale info)\nDone\n";
        assert_eq!(
            parse_push(lease),
            Some(PushOutcome::Rejected {
                reason: "stale info".to_owned()
            })
        );
        assert_eq!(
            parse_push("To x\n=\trefs/heads/f:refs/heads/f\t[up to date]\nDone\n"),
            Some(PushOutcome::UpToDate)
        );
        assert_eq!(parse_push("fatal: nothing\n"), None);
    }
}
