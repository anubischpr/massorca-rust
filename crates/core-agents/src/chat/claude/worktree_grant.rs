//! Linked-worktree design-system grant for Claude structured chat launches (AG-17, AG-36).
//!
//! When a Claude chat starts in a linked git worktree, the shared design system lives in the main
//! checkout's `design/system` folder. MassOrca creates that folder if it is missing and passes
//! `--add-dir <main>/design/system` so Claude can read and write it without leaving the linked
//! worktree. Main checkouts, bare-repository worktrees, and plain folders receive no grant.

use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum bytes read from a `.git` or `commondir` admin file.
const MAX_ADMIN_FILE_BYTES: u64 = 4096;

/// Reads at most [`MAX_ADMIN_FILE_BYTES`] of a small UTF-8 git admin file.
fn read_small_text(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(MAX_ADMIN_FILE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Whether two paths name the same directory, comparing canonical paths when both resolve.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (dunce::canonicalize(a), dunce::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Resolves the main checkout directory when `cwd` is inside a linked git worktree.
///
/// Returns `None` for a main checkout, a plain folder outside git, or a linked worktree of a bare
/// repository (which has no main checkout).
pub(crate) fn linked_main_checkout(cwd: &Path) -> Option<PathBuf> {
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        let meta = match fs::symlink_metadata(&dot_git) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            return None;
        }
        if !meta.is_file() {
            return None;
        }
        let text = read_small_text(&dot_git)?;
        let raw_gitdir = text.trim().strip_prefix("gitdir:")?.trim();
        if raw_gitdir.is_empty() {
            return None;
        }
        let gitdir = if Path::new(raw_gitdir).is_absolute() {
            PathBuf::from(raw_gitdir)
        } else {
            dir.join(raw_gitdir)
        };
        let common_dir = resolve_common_dir(&gitdir)?;
        let common_dir = dunce::canonicalize(&common_dir).ok()?;
        // A bare repository's common dir is not named `.git`.
        if common_dir.file_name() != Some(OsStr::new(".git")) || !common_dir.is_dir() {
            return None;
        }
        let main_checkout = common_dir.parent()?.to_path_buf();
        if !main_checkout.is_dir() || same_dir(dir, &main_checkout) {
            return None;
        }
        return Some(main_checkout);
    }
    None
}

fn resolve_common_dir(gitdir: &Path) -> Option<PathBuf> {
    let commondir_file = gitdir.join("commondir");
    if commondir_file.is_file() {
        let text = read_small_text(&commondir_file)?;
        let raw = text.trim();
        if raw.is_empty() {
            return None;
        }
        let path = Path::new(raw);
        return Some(if path.is_absolute() {
            path.to_path_buf()
        } else {
            gitdir.join(path)
        });
    }
    if gitdir.parent().and_then(Path::file_name) == Some(OsStr::new("worktrees")) {
        return gitdir.parent()?.parent().map(Path::to_path_buf);
    }
    None
}

/// Ensures `<main_checkout>/design/system` exists as a directory and returns its path.
///
/// Fails closed (`None`) if `design` or `design/system` already exists as a non-directory entry.
fn ensure_design_system_dir(main_checkout: &Path) -> Option<PathBuf> {
    let design = main_checkout.join("design");
    if design.exists() && !design.is_dir() {
        return None;
    }
    let system = design.join("system");
    if system.exists() && !system.is_dir() {
        return None;
    }
    if fs::create_dir_all(&system).is_err() {
        return None;
    }
    Some(dunce::canonicalize(&system).unwrap_or(system))
}

/// Returns the granted `design/system` directory when `cwd` is inside a linked git worktree.
pub fn design_system_grant(cwd: &Path) -> Option<PathBuf> {
    let main_checkout = linked_main_checkout(cwd)?;
    ensure_design_system_dir(&main_checkout)
}

/// Whether `args` already carries `--add-dir` pointing at `dir`.
fn has_add_dir(args: &[String], dir: &Path) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--add-dir" {
            if let Some(value) = iter.next()
                && same_dir(Path::new(value), dir)
            {
                return true;
            }
        } else if let Some(value) = arg.strip_prefix("--add-dir=")
            && same_dir(Path::new(value), dir)
        {
            return true;
        }
    }
    false
}

/// Appends `--add-dir <main>/design/system` to `args` when `cwd` is a linked worktree and the
/// grant is not already present.
pub fn append_design_system_grant(cwd: &Path, args: &mut Vec<String>) -> Option<PathBuf> {
    let grant = design_system_grant(cwd)?;
    if !has_add_dir(args, &grant) {
        args.push("--add-dir".to_owned());
        args.push(grant.to_string_lossy().into_owned());
    }
    Some(grant)
}
