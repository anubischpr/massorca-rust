//! The agy invocations: the program the caller resolved, and the arguments, time limits and output cap of each run.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// A program the caller resolved from the kind's declared program on this host: the absolute path of an existing
/// regular file. It runs without a shell, so no spelling of the path is refused (decision 0158).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyProgram(PathBuf);

/// A path that is not the absolute path of an existing regular file, so it is never run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the agy program is not an absolute path to an existing file")]
pub struct RefusedProgram;

impl AgyProgram {
    /// Accepts `path` when it is absolute and names an existing regular file.
    pub fn new(path: &Path) -> Result<Self, RefusedProgram> {
        let is_file = std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file());
        if path.is_absolute() && is_file {
            Ok(Self(path.to_path_buf()))
        } else {
            Err(RefusedProgram)
        }
    }

    /// The executable's path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// The version probe: no conversation and no quota.
pub(crate) const VERSION_ARGS: &[&str] = &["--version"];
/// How long the version probe may run before it is stopped: a busy host can take seconds to start a program.
pub(crate) const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
/// The usage read in print mode. `--disable-slash-commands` is never passed: with it `/usage` goes to the model as a
/// prompt, which starts a conversation and spends quota.
pub(crate) const USAGE_ARGS: &[&str] = &[
    "-p",
    "/usage",
    "--output-format",
    "json",
    "--print-timeout",
    "20s",
];
/// How long the usage read may run before it is stopped.
pub(crate) const USAGE_TIMEOUT: Duration = Duration::from_secs(30);
/// The pause before the one retry of a usage read that timed out.
pub(crate) const RETRY_PAUSE: Duration = Duration::from_millis(1_500);
/// The most output read from each stream of a run.
pub(crate) const OUTPUT_LIMIT: u64 = 512 * 1024;

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn an_absolute_file_is_accepted_whatever_its_spelling() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let folder = dir.path().join("Program Files (x86)");
        fs::create_dir_all(&folder).expect("create the folder");
        let file = folder.join("agy & friends.exe");
        fs::write(&file, b"").expect("write the file");
        let program = AgyProgram::new(&file).expect("an absolute file");
        assert_eq!(program.path(), file.as_path());
    }

    #[test]
    fn a_relative_path_is_refused() {
        assert_eq!(AgyProgram::new(Path::new("agy")), Err(RefusedProgram));
        assert_eq!(AgyProgram::new(Path::new("bin/agy")), Err(RefusedProgram));
    }

    #[test]
    fn a_folder_or_a_missing_file_is_refused() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        assert_eq!(AgyProgram::new(dir.path()), Err(RefusedProgram));
        assert_eq!(
            AgyProgram::new(&dir.path().join("agy-missing")),
            Err(RefusedProgram)
        );
    }

    #[test]
    fn the_usage_read_is_print_mode_with_slash_commands_enabled() {
        assert_eq!(
            USAGE_ARGS,
            [
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--print-timeout",
                "20s"
            ]
        );
        assert!(!USAGE_ARGS.contains(&"--disable-slash-commands"));
    }
}
