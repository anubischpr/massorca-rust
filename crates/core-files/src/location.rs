//! Where a resolved location lies against a canonical root (decisions 0103, 0136). Both sides come from the operating
//! system's own resolution, so they share its spelling; a comparison that differs only in case is refused, never let
//! through.

use std::path::{Path, PathBuf};

/// Why a location or the file at it was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The location is not the root and not below it.
    Outside,
    /// The location is inside one of git's folders, or a part below the root is named `.git` in any case.
    GitFolder,
    /// A directory where a file was asked for.
    Directory,
    /// A file, or something else, where a directory was asked for.
    NotDirectory,
    /// Neither a regular file nor a directory: a FIFO, a socket or a device.
    NotRegular,
}

/// A location must lie inside `root`, outside the `forbidden` folders, and carry no `.git` part below the root.
pub fn check_location(root: &Path, forbidden: &[PathBuf], location: &Path) -> Result<(), Refusal> {
    if !is_within(root, location) {
        return Err(Refusal::Outside);
    }
    if forbidden.iter().any(|folder| is_within(folder, location)) || has_git_part(root, location) {
        return Err(Refusal::GitFolder);
    }
    Ok(())
}

/// Whether `location` is `root` or lies below it. Both are compared without a verbatim (`\\?\`) prefix, which Windows
/// keeps on a long path and drops from a short one.
pub fn is_within(root: &Path, location: &Path) -> bool {
    strip_verbatim(location).starts_with(strip_verbatim(root))
}

/// Whether a part of `location` below `root` is named `.git` in any case; a link can lead to git's own file.
fn has_git_part(root: &Path, location: &Path) -> bool {
    strip_verbatim(location)
        .strip_prefix(strip_verbatim(root))
        .is_ok_and(|below| {
            below
                .components()
                .any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
        })
}

/// The path with its verbatim prefix replaced by the ordinary spelling: `\\?\C:\x` becomes `C:\x`, and
/// `\\?\UNC\server\share` becomes `\\server\share`.
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    text.strip_prefix(r"\\?\")
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Refusal, check_location, is_within, strip_verbatim};

    #[test]
    fn a_location_is_within_its_root_and_not_within_a_sibling_that_shares_a_prefix() {
        let root = Path::new("work");
        assert!(is_within(root, Path::new("work")));
        assert!(is_within(
            root,
            Path::new("work").join("a").join("b").as_path()
        ));
        assert!(!is_within(root, Path::new("workshop").join("a").as_path()));
        assert!(!is_within(root, Path::new("other").join("a").as_path()));
    }

    #[test]
    fn a_location_spelled_in_another_case_is_not_within() {
        assert!(!is_within(
            Path::new("Work"),
            Path::new("work").join("a").as_path()
        ));
    }

    #[test]
    fn a_location_under_a_git_folder_or_named_git_is_refused_and_one_beside_it_is_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dunce::canonicalize(dir.path()).expect("root");
        let folder = root.join(".git");
        std::fs::create_dir_all(folder.join("refs")).expect("create folder");
        let folders = vec![folder.clone()];
        let refusal = |location: &Path| check_location(&root, &folders, location).err();

        assert_eq!(refusal(&folder.join("config")), Some(Refusal::GitFolder));
        assert_eq!(
            refusal(&root.join("sub").join(".GIT")),
            Some(Refusal::GitFolder)
        );
        assert_eq!(refusal(&root.join("README.md")), None);
        let sibling = dir.path().parent().expect("a parent").join("elsewhere");
        assert_eq!(refusal(&sibling), Some(Refusal::Outside));
        // Without git's folders, a `.git` part below the root is still refused.
        assert_eq!(
            check_location(&root, &[], &root.join(".git").join("config")),
            Err(Refusal::GitFolder)
        );
    }

    #[test]
    fn a_verbatim_prefix_is_dropped_for_comparison_on_both_sides() {
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\C:\ws\a")),
            Path::new(r"C:\ws\a")
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\UNC\server\share\ws")),
            Path::new(r"\\server\share\ws")
        );
        assert_eq!(strip_verbatim(Path::new(r"C:\ws")), Path::new(r"C:\ws"));
    }

    #[cfg(windows)]
    #[test]
    fn a_long_verbatim_location_is_within_a_short_root_and_a_long_root_contains_a_short_location() {
        let long = format!(
            r"\\?\C:\ws\{}\file.txt",
            "a-long-folder-name-0123456789\\".repeat(10)
        );
        assert!(is_within(Path::new(r"C:\ws"), Path::new(&long)));
        assert!(!is_within(Path::new(r"C:\wsx"), Path::new(&long)));
        assert!(is_within(
            Path::new(r"\\?\C:\ws\a-long-folder-name-0123456789"),
            Path::new(r"C:\ws\a-long-folder-name-0123456789\file.txt")
        ));
    }
}
