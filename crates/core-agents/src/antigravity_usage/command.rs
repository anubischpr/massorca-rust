//! The agy invocations: the program the caller resolved, and the arguments, time limits and output cap of each run.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Characters a shell would read in a program path. None is ever run through a shell, so a path with one is refused.
const REFUSED_CHARACTERS: &str = "\"'|&;<>$`()";

/// Whether `text` is non-empty and holds no whitespace and no shell character.
fn is_plain(text: &str) -> bool {
    let shell = |c: char| c.is_whitespace() || REFUSED_CHARACTERS.contains(c);
    !text.is_empty() && !text.contains(shell)
}

/// A program path the caller resolved to a plain executable: no whitespace and none of the shell characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyProgram(PathBuf);

/// A program path that is not a plain executable, so it is never run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the agy program path is not a plain executable path")]
pub struct RefusedProgram;

impl AgyProgram {
    /// Accepts `path` when it is UTF-8 and holds no whitespace and none of the shell characters.
    pub fn new(path: &Path) -> Result<Self, RefusedProgram> {
        match path.to_str() {
            Some(text) if is_plain(text) => Ok(Self(path.to_path_buf())),
            _ => Err(RefusedProgram),
        }
    }

    /// The executable's path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// The version probe: no conversation and no quota.
pub(crate) const VERSION_ARGS: &[&str] = &["--version"];
/// How long the version probe may run before it is stopped.
pub(crate) const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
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
    use super::*;

    #[test]
    fn a_plain_path_is_accepted() {
        assert!(AgyProgram::new(Path::new("/usr/local/bin/agy")).is_ok());
        assert!(AgyProgram::new(Path::new("C:/tools/agy/agy.exe")).is_ok());
    }

    #[test]
    fn a_path_a_shell_would_read_is_refused() {
        for path in [
            "",
            "agy --version",
            "agy\tx",
            "agy|tee",
            "agy&",
            "agy;x",
            "agy<in",
            "agy>out",
            "$HOME/agy",
            "agy`x`",
            "agy(1)",
            "agy'x",
            "agy\"x",
        ] {
            assert_eq!(
                AgyProgram::new(Path::new(path)),
                Err(RefusedProgram),
                "{path:?}"
            );
        }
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
