//! The working-tree side of `git.file_content` (decision 0103): a file on disk, read only once the file that was opened
//! is known to be inside the work tree. The checks live in `massorca_core_files`, which `file.read` shares (decision 0136).

use std::path::{Path, PathBuf};

use massorca_core_files::{Bounded, ContainedRoot, Containment, Refusal, read_bounded};
use massorca_protocol::codes;

use crate::file_content::{FileContentError, SideContent, outside, refused, unreadable};
use crate::git::Git;

/// The bytes of `path` in the work tree `dir`, for a `path` that `normalize_request` has already spelled.
pub(crate) fn worktree_content(
    git: &Git,
    dir: &Path,
    path: &str,
    max_bytes: usize,
) -> Result<SideContent, FileContentError> {
    let root = ContainedRoot::new(dir).map_err(|source| unreadable(path, source))?;
    let Some(located) = root
        .locate(path)
        .map_err(|source| unreadable(path, source))?
    else {
        return Ok(SideContent::Absent);
    };
    let folders = git.git_folders(dir, path)?;
    let Some(opened) = root
        .open_file(&folders, &located)
        .map_err(|error| containment_error(path, error))?
    else {
        return Ok(SideContent::Absent);
    };
    let cap = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if opened.metadata.len() > cap {
        return Ok(SideContent::TooLarge {
            size: opened.metadata.len(),
        });
    }
    let file = &opened.file;
    match read_bounded(file, cap, || file.metadata().map(|metadata| metadata.len())) {
        Ok(Bounded::TooLarge { size }) => Ok(SideContent::TooLarge { size }),
        Ok(Bounded::Bytes(bytes)) => Ok(SideContent::Bytes(bytes)),
        Err(source) => Err(unreadable(path, source)),
    }
}

impl Git {
    /// This worktree's own git folder and the common folder that linked worktrees share, canonical (decision 0103).
    fn git_folders(&self, dir: &Path, path: &str) -> Result<Vec<PathBuf>, FileContentError> {
        let captured = self.run(
            Some(dir),
            ["rev-parse", "--absolute-git-dir", "--git-common-dir"],
        )?;
        captured.require_success()?;
        captured
            .text()?
            .lines()
            .map(|line| {
                dunce::canonicalize(dir.join(line)).map_err(|source| unreadable(path, source))
            })
            .collect()
    }
}

/// A containment refusal with the codes and messages decision 0103 gives it.
fn containment_error(path: &str, error: Containment) -> FileContentError {
    match error {
        Containment::Unreadable(source) => unreadable(path, source),
        Containment::Refused(Refusal::Outside) => outside(path),
        Containment::Refused(Refusal::GitFolder) => refused(
            codes::REQUEST_INVALID_PARAMS,
            format!("`{path}` is inside git's own folder, not a workspace file"),
        ),
        Containment::Refused(Refusal::Directory | Refusal::NotDirectory) => refused(
            codes::GIT_PATH_IS_DIRECTORY,
            format!("`{path}` names a directory, not a file"),
        ),
        Containment::Refused(Refusal::NotRegular) => refused(
            codes::REQUEST_INVALID_PARAMS,
            format!("`{path}` is not a regular file"),
        ),
    }
}
