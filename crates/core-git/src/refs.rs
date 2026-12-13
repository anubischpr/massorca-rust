//! Branch and ref queries. Yes/no answers come from git's exit status, and deletion
//! asks git's merge test directly, so nothing here reads git's message text.

use std::path::Path;

use crate::error::GitError;
use crate::git::{Captured, Git};

impl Git {
    /// Whether the local branch `branch` exists in `repo`.
    pub fn branch_exists(&self, repo: &Path, branch: &str) -> Result<bool, GitError> {
        let reference = format!("refs/heads/{branch}");
        let captured = self.run(
            Some(repo),
            ["show-ref", "--verify", "--quiet", reference.as_str()],
        )?;
        exit_code_answer(&captured)
    }

    /// Whether `refs/remotes/<remote>/<branch>` exists for a remote configured in `repo`.
    /// Each remote name is matched whole, so a remote whose name contains `/` works.
    pub fn remote_branch_exists(&self, repo: &Path, branch: &str) -> Result<bool, GitError> {
        let remotes = self.run(Some(repo), ["remote"])?;
        remotes.require_success()?;
        for remote in remotes.text()?.lines() {
            let reference = format!("refs/remotes/{remote}/{branch}");
            let captured = self.run(
                Some(repo),
                ["show-ref", "--verify", "--quiet", reference.as_str()],
            )?;
            if exit_code_answer(&captured)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The branch part of every `refs/remotes/<remote>/<branch>` of a remote configured in `repo`, the
    /// `<remote>/HEAD` pointers left out. Each remote name is matched whole, as in `remote_branch_exists`.
    pub fn remote_branch_names(&self, repo: &Path) -> Result<Vec<String>, GitError> {
        let remotes = self.run(Some(repo), ["remote"])?;
        remotes.require_success()?;
        let prefixes: Vec<String> = remotes
            .text()?
            .lines()
            .map(|remote| format!("refs/remotes/{remote}/"))
            .collect();
        let captured = self.run(
            Some(repo),
            ["for-each-ref", "--format=%(refname)", "refs/remotes"],
        )?;
        captured.require_success()?;
        Ok(captured
            .text()?
            .lines()
            .flat_map(|reference| {
                prefixes
                    .iter()
                    .filter_map(move |prefix| reference.strip_prefix(prefix.as_str()))
            })
            .filter(|branch| *branch != "HEAD")
            .map(str::to_owned)
            .collect())
    }

    /// Whether the local branch `branch` has an upstream configured, as a push with `-u` leaves it. A git failure is
    /// an error, never a no, so a caller that refuses published branches fails closed.
    pub fn branch_has_upstream(&self, repo: &Path, branch: &str) -> Result<bool, GitError> {
        if branch.starts_with('-') {
            return Ok(false);
        }
        let reference = format!("refs/heads/{branch}");
        let captured = self.run(
            Some(repo),
            [
                "for-each-ref",
                "--format=%(refname)%00%(upstream)",
                reference.as_str(),
            ],
        )?;
        captured.require_success()?;
        // A pattern also matches refs below it, so only the exact ref counts.
        Ok(captured.text()?.lines().any(|line| {
            line.split_once('\0')
                .is_some_and(|(name, upstream)| name == reference && !upstream.is_empty())
        }))
    }

    /// Whether `rev` resolves to a commit in `repo`.
    pub fn ref_exists(&self, repo: &Path, rev: &str) -> Result<bool, GitError> {
        // No ref starts with a dash, and a leading one would be read as an option.
        if rev.starts_with('-') {
            return Ok(false);
        }
        let commit = format!("{rev}^{{commit}}");
        let captured = self.run(
            Some(repo),
            ["rev-parse", "--verify", "--quiet", commit.as_str()],
        )?;
        exit_code_answer(&captured)
    }

    /// Deletes `branch` with `git branch -d`, once git's merge rule says it is merged:
    /// contained in its upstream when that resolves, else in HEAD. Returns `false` for a
    /// branch that is not merged; any other failure is an error.
    pub fn delete_branch_if_merged(&self, repo: &Path, branch: &str) -> Result<bool, GitError> {
        let reference = format!("refs/heads/{branch}");
        let target = self.merge_target(repo, branch)?;
        if !self.is_ancestor(repo, &reference, &target)? {
            return Ok(false);
        }
        self.run_mutation(Some(repo), ["branch", "-d", "--", branch])?
            .require_success()?;
        Ok(true)
    }

    /// The commit `git branch -d` tests `branch` against: its upstream when that commit
    /// exists, else HEAD. A gone upstream therefore falls back to HEAD, as in git.
    fn merge_target(&self, repo: &Path, branch: &str) -> Result<String, GitError> {
        let listed = self.run_mutation(
            Some(repo),
            ["branch", "--list", "--format=%(upstream)", "--", branch],
        )?;
        listed.require_success()?;
        let upstream = listed.text()?.trim();
        if upstream.is_empty() {
            return Ok("HEAD".to_owned());
        }
        let commit = format!("{upstream}^{{commit}}");
        let captured = self.run_mutation(
            Some(repo),
            ["rev-parse", "--verify", "--quiet", commit.as_str()],
        )?;
        match captured.exit_code() {
            Some(0) => Ok(upstream.to_owned()),
            Some(1) => Ok("HEAD".to_owned()),
            _ => Err(captured.failure()),
        }
    }

    /// Whether `ancestor` is reachable from `descendant`, by `merge-base --is-ancestor`.
    pub(crate) fn is_ancestor(
        &self,
        repo: &Path,
        ancestor: &str,
        descendant: &str,
    ) -> Result<bool, GitError> {
        let captured = self.run_mutation(
            Some(repo),
            ["merge-base", "--is-ancestor", ancestor, descendant],
        )?;
        exit_code_answer(&captured)
    }

    /// Whether git accepts `name` as a branch name.
    pub fn check_branch_name(&self, repo: &Path, name: &str) -> Result<bool, GitError> {
        // These never pass as branch names. Checking them here keeps git from reading a
        // dash as an option and from expanding `@{-1}` to the previous branch.
        if name.is_empty() || name.starts_with('-') || name.contains("@{") {
            return Ok(false);
        }
        let captured = self.run(Some(repo), ["check-ref-format", "--branch", name])?;
        match captured.exit_code() {
            Some(0) => Ok(true),
            // Under `--branch`, git exits 128 for an invalid name; 1 is the plain-refname answer.
            Some(1 | 128) => Ok(false),
            _ => Err(captured.failure()),
        }
    }

    /// Creates or updates `refname` (which must live under `refs/massorca/`) to point to `target`,
    /// returning the resolved commit SHA.
    pub fn update_ref(&self, repo: &Path, refname: &str, target: &str) -> Result<String, GitError> {
        if !refname.starts_with("refs/massorca/") {
            return Err(GitError::Failed {
                args: vec!["update-ref".to_owned()],
                code: None,
                stderr: format!("refusing ref `{refname}`: must start with `refs/massorca/`"),
            });
        }
        if target.is_empty() || target.starts_with('-') {
            return Err(GitError::Failed {
                args: vec!["update-ref".to_owned()],
                code: None,
                stderr: format!("refusing target `{target}`: invalid target revision"),
            });
        }
        self.run_mutation(Some(repo), ["update-ref", refname, target])?
            .require_success()?;
        let commit_ref = format!("{refname}^{{commit}}");
        let captured = self.run(Some(repo), ["rev-parse", "--verify", commit_ref.as_str()])?;
        captured.require_success()?;
        let sha = captured.text()?.trim().to_owned();
        if sha.is_empty() {
            return Err(captured.invalid_output("rev-parse returned an empty commit SHA"));
        }
        Ok(sha)
    }
}

/// Maps a yes/no query's exit status: 0 is yes, 1 is no, anything else is a failure.
fn exit_code_answer(captured: &Captured) -> Result<bool, GitError> {
    match captured.exit_code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(captured.failure()),
    }
}

#[cfg(test)]
mod tests {
    use crate::error::GitError;
    use crate::git::Git;

    #[test]
    fn update_ref_creates_and_updates_massorca_refs_and_rejects_others() {
        let dir = tempfile::tempdir().expect("tempdir");
        let git = Git::from_env();
        git.init_repository(dir.path()).expect("init repository");

        let first_head = git
            .resolve_commit(dir.path(), "HEAD")
            .expect("resolve HEAD")
            .expect("initial commit");

        let refname = "refs/massorca/teamwork/run-1/m1";
        let sha = git
            .update_ref(dir.path(), refname, "HEAD")
            .expect("create refs/massorca ref");
        assert_eq!(sha, first_head);
        assert!(git.ref_exists(dir.path(), refname).expect("ref exists"));
        assert_eq!(
            git.resolve_commit(dir.path(), refname)
                .expect("resolve ref"),
            Some(first_head)
        );

        git.run_mutation(
            Some(dir.path()),
            [
                "-c",
                "user.name=MassOrca",
                "-c",
                "user.email=massorca@localhost",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "Second commit",
            ],
        )
        .expect("second commit")
        .require_success()
        .expect("commit succeeded");
        let second_head = git
            .resolve_commit(dir.path(), "HEAD")
            .expect("resolve second HEAD")
            .expect("second commit SHA");

        let updated_sha = git
            .update_ref(dir.path(), refname, "HEAD")
            .expect("update refs/massorca ref");
        assert_eq!(updated_sha, second_head);

        for invalid_ref in ["refs/heads/main", "refs/tags/v1", "HEAD", "", "-bad"] {
            let err = git
                .update_ref(dir.path(), invalid_ref, "HEAD")
                .expect_err("non-massorca ref must be rejected");
            assert!(matches!(err, GitError::Failed { .. }), "{err:?}");
        }

        for invalid_target in ["", "-bad", "--verify"] {
            let err = git
                .update_ref(dir.path(), refname, invalid_target)
                .expect_err("dash-led or empty target must be rejected");
            assert!(matches!(err, GitError::Failed { .. }), "{err:?}");
        }
    }
}
