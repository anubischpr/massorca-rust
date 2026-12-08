//! Merges into the checked-out branch, for bring-back (ADR 0055): a `--no-ff` merge that
//! is aborted when it stops on conflicts.

use std::collections::BTreeSet;
use std::path::Path;

use crate::availability::GitAvailability;
use crate::error::GitError;
use crate::git::Git;
use crate::version::GitVersion;

/// Minimum git version that supports `git merge-tree --write-tree`.
const MERGE_TREE_WRITE_TREE_MIN: GitVersion = GitVersion {
    major: 2,
    minor: 38,
    patch: 0,
};

/// What `Git::check_merge_conflicts` found without modifying the working tree, index, or refs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeCheckOutcome {
    /// Merging the branch into HEAD is clean (including when it is already contained in HEAD).
    Clean,
    /// Merging the branch into HEAD would conflict in `paths`.
    Conflict { paths: Vec<String> },
}

/// What `Git::merge_no_ff` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The branch is merged, or was already contained in HEAD; `commit` is the new HEAD.
    Merged { commit: String },
    /// The merge stopped on conflicts in `paths`. It was aborted, so HEAD and the worktree are as they were.
    Conflict { paths: Vec<String> },
}

impl Git {
    /// Performs a dry-run merge conflict pre-check for `branch` into HEAD in `dir` without modifying
    /// the working tree, index, or refs.
    pub fn check_merge_conflicts(
        &self,
        dir: &Path,
        branch: &str,
    ) -> Result<MergeCheckOutcome, GitError> {
        // `git merge-tree` / `merge-base` can misinterpret a dash-led ref as an option.
        if branch.starts_with('-') {
            return Err(GitError::Failed {
                args: vec!["merge-tree".to_owned()],
                code: None,
                stderr: format!("refusing branch name `{branch}`: it starts with a dash"),
            });
        }
        let reference = format!("refs/heads/{branch}");
        let _head = self.head(dir)?;
        if self.resolve_commit(dir, &reference)?.is_none() {
            return Err(GitError::Failed {
                args: vec!["rev-parse".to_owned(), reference],
                code: Some(128),
                stderr: format!("branch `{branch}` does not exist"),
            });
        }
        if self.is_ancestor(dir, &reference, "HEAD")? {
            return Ok(MergeCheckOutcome::Clean);
        }
        match self.availability() {
            GitAvailability::Present(version) if version < MERGE_TREE_WRITE_TREE_MIN => {
                self.check_merge_conflicts_trivial(dir, &reference)
            }
            _ => self.check_merge_conflicts_write_tree(dir, &reference),
        }
    }

    fn check_merge_conflicts_write_tree(
        &self,
        dir: &Path,
        reference: &str,
    ) -> Result<MergeCheckOutcome, GitError> {
        let captured = self.run(
            Some(dir),
            [
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "-z",
                "HEAD",
                reference,
            ],
        )?;
        match captured.exit_code() {
            Some(0) => Ok(MergeCheckOutcome::Clean),
            Some(1) => {
                let paths = parse_write_tree_conflicts(captured.text()?);
                Ok(MergeCheckOutcome::Conflict { paths })
            }
            _ => Err(captured.failure()),
        }
    }

    fn check_merge_conflicts_trivial(
        &self,
        dir: &Path,
        reference: &str,
    ) -> Result<MergeCheckOutcome, GitError> {
        let base_captured = self.run(Some(dir), ["merge-base", "HEAD", reference])?;
        base_captured.require_success()?;
        let base = base_captured.text()?.trim();
        let captured = self.run(Some(dir), ["merge-tree", base, "HEAD", reference])?;
        captured.require_success()?;
        let paths = parse_trivial_merge_tree_conflicts(captured.text()?);
        if paths.is_empty() {
            Ok(MergeCheckOutcome::Clean)
        } else {
            Ok(MergeCheckOutcome::Conflict { paths })
        }
    }
    /// Merges the local branch `branch` into HEAD in `dir` with `git merge --no-ff --no-edit refs/heads/<branch>`, so a
    /// tag of the same name is never taken instead. A merge that stops on conflicts is aborted and the conflicting paths
    /// are returned. Any other failure (a refusing hook, a missing identity) is an error, and a merge it left in
    /// progress is aborted too. Either way HEAD is checked to be where it was before the merge.
    pub fn merge_no_ff(&self, dir: &Path, branch: &str) -> Result<MergeOutcome, GitError> {
        // `git merge` takes no `--` before the branch, so a dash-led name is refused here.
        if branch.starts_with('-') {
            return Err(GitError::Failed {
                args: vec!["merge".to_owned(), "--no-ff".to_owned()],
                code: None,
                stderr: format!("refusing branch name `{branch}`: it starts with a dash"),
            });
        }
        let reference = format!("refs/heads/{branch}");
        let before = self.head(dir)?;
        let captured = self.run_mutation(
            Some(dir),
            ["merge", "--no-ff", "--no-edit", reference.as_str()],
        )?;
        if captured.succeeded() {
            return Ok(MergeOutcome::Merged {
                commit: self.head(dir)?,
            });
        }
        let paths = self.unmerged_paths(dir)?;
        if self.operation_in_progress(dir)?.is_some() {
            self.run_mutation(Some(dir), ["merge", "--abort"])?
                .require_success()?;
        }
        let after = self.head(dir)?;
        if after != before {
            return Err(GitError::InvalidOutput {
                args: vec!["merge".to_owned(), "--abort".to_owned()],
                reason: format!("HEAD is {after} after the failed merge, not {before}"),
            });
        }
        if paths.is_empty() {
            return Err(captured.failure());
        }
        Ok(MergeOutcome::Conflict { paths })
    }

    /// The commit HEAD points to in `dir`; an unborn HEAD has nothing to merge into.
    pub(crate) fn head(&self, dir: &Path) -> Result<String, GitError> {
        self.resolve_commit(dir, "HEAD")?
            .ok_or_else(|| GitError::InvalidOutput {
                args: vec!["rev-parse".to_owned(), "HEAD".to_owned()],
                reason: "HEAD names no commit".to_owned(),
            })
    }

    /// The paths git reports as unmerged in `dir`, read NUL-separated so no path is quoted.
    pub(crate) fn unmerged_paths(&self, dir: &Path) -> Result<Vec<String>, GitError> {
        let captured = self.run(Some(dir), ["diff", "--name-only", "-z", "--diff-filter=U"])?;
        captured.require_success()?;
        Ok(captured
            .text()?
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }
}

/// Parses `git merge-tree --write-tree --name-only --no-messages -z` output when exit status is 1.
/// The first NUL-delimited token is the synthesized tree OID; the remaining non-empty tokens are
/// conflicted paths.
fn parse_write_tree_conflicts(output: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    for path in output.split('\0').skip(1).filter(|entry| !entry.is_empty()) {
        if seen.insert(path.to_owned()) {
            paths.push(path.to_owned());
        }
    }
    paths
}

/// Parses 3-argument `git merge-tree <base> <head> <branch>` output (Git 2.25..2.37 fallback).
/// Conflict entries begin at column 0 (`changed in both`, `added in both`, `removed in both`) and
/// are followed by indented `base`/`our`/`their` lines carrying `<mode> <oid> <path>`. A section
/// is counted only when it contains conflict markers (`<<<<<<<`).
fn parse_trivial_merge_tree_conflicts(output: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    let mut in_both_section = false;
    let mut current_path: Option<String> = None;
    let mut has_conflict_marker = false;

    let flush = |current_path: &mut Option<String>,
                 has_marker: &mut bool,
                 seen: &mut BTreeSet<String>,
                 paths: &mut Vec<String>| {
        if *has_marker
            && let Some(path) = current_path.take()
            && seen.insert(path.clone())
        {
            paths.push(path);
        }
        *current_path = None;
        *has_marker = false;
    };

    for line in output.lines() {
        if !line.starts_with(' ')
            && !line.starts_with('\t')
            && !line.starts_with('@')
            && !line.starts_with('+')
            && !line.starts_with('-')
            && !line.starts_with('<')
            && !line.starts_with('=')
            && !line.starts_with('>')
            && !line.is_empty()
        {
            flush(
                &mut current_path,
                &mut has_conflict_marker,
                &mut seen,
                &mut paths,
            );
            in_both_section =
                line == "changed in both" || line == "added in both" || line == "removed in both";
            continue;
        }
        if !in_both_section {
            continue;
        }
        if current_path.is_none()
            && let Some(rest) = line.strip_prefix("  ")
            && let Some((_, path)) = rest.rsplit_once('\t')
            && !path.is_empty()
        {
            current_path = Some(path.to_owned());
            continue;
        }
        if line.starts_with("<<<<<<<") || line.starts_with("+<<<<<<<") {
            has_conflict_marker = true;
        }
    }
    flush(
        &mut current_path,
        &mut has_conflict_marker,
        &mut seen,
        &mut paths,
    );
    paths
}

#[cfg(test)]
mod tests {
    use super::{parse_trivial_merge_tree_conflicts, parse_write_tree_conflicts};

    #[test]
    fn parses_write_tree_conflict_paths_preserving_order_and_deduping() {
        let raw = "96c13f20f484ec472da649af0053803232f3f88d\0src/lib.rs\0README.md\0src/lib.rs\0";
        assert_eq!(
            parse_write_tree_conflicts(raw),
            vec!["src/lib.rs".to_owned(), "README.md".to_owned()]
        );
    }

    #[test]
    fn parses_trivial_merge_tree_output_only_for_conflicted_sections() {
        let raw = "\
changed in both
  base   100644 1111111111111111111111111111111111111111\tclean.txt
  our    100644 2222222222222222222222222222222222222222\tclean.txt
  their  100644 3333333333333333333333333333333333333333\tclean.txt
@@ -1,3 +1,3 @@
+top
 middle
+bottom
changed in both
  base   100644 1111111111111111111111111111111111111111\tconflict.txt
  our    100644 2222222222222222222222222222222222222222\tconflict.txt
  their  100644 3333333333333333333333333333333333333333\tconflict.txt
@@ -1 +1,5 @@
+<<<<<<< .our
 ours
+=======
 theirs
+>>>>>>> .their
";
        assert_eq!(
            parse_trivial_merge_tree_conflicts(raw),
            vec!["conflict.txt".to_owned()]
        );
    }
}
