//! The shell a terminal runs and the environment it runs with (decision 0032).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::credential_guard::{self, CREDENTIAL_GUARD_ENV};
use crate::long_path;

/// Known shell kinds, used to choose readiness-barrier policy (TERM-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellKind {
    Zsh,
    Bash,
    Fish,
    Pwsh,
    PowerShell,
    Cmd,
    Sh,
    Other,
}

impl ShellKind {
    /// Recognizes the shell kind from `program`'s file name (including `.exe` and versioned names).
    #[must_use]
    pub fn from_program(program: &Path) -> Self {
        let Some(file_name) = program.file_name().and_then(|name| name.to_str()) else {
            return Self::Other;
        };
        let lower = file_name.to_ascii_lowercase();
        let stem = lower
            .strip_suffix(".exe")
            .or_else(|| lower.strip_suffix(".cmd"))
            .or_else(|| lower.strip_suffix(".bat"))
            .unwrap_or(&lower);

        if matches_shell_name(stem, "zsh") {
            Self::Zsh
        } else if matches_shell_name(stem, "bash") || matches_shell_name(stem, "rbash") {
            Self::Bash
        } else if matches_shell_name(stem, "fish") {
            Self::Fish
        } else if matches_shell_name(stem, "pwsh") {
            Self::Pwsh
        } else if matches_shell_name(stem, "powershell") {
            Self::PowerShell
        } else if matches_shell_name(stem, "cmd") {
            Self::Cmd
        } else if matches_shell_name(stem, "sh")
            || matches_shell_name(stem, "dash")
            || matches_shell_name(stem, "ash")
        {
            Self::Sh
        } else {
            Self::Other
        }
    }

    /// Whether `args` start an interactive shell rather than a one-shot `-c` / `/c` command.
    #[must_use]
    pub fn is_interactive_invocation(self, args: &[String]) -> bool {
        match self {
            Self::Zsh | Self::Bash | Self::Fish | Self::Sh => !args.iter().any(|arg| {
                if arg == "--command" {
                    return true;
                }
                arg.starts_with('-')
                    && !arg.starts_with("--")
                    && arg.bytes().skip(1).any(|b| b == b'c')
            }),
            Self::Pwsh | Self::PowerShell => !args.iter().any(|arg| {
                let lower = arg.to_ascii_lowercase();
                matches!(
                    lower.as_str(),
                    "-c" | "-command"
                        | "-f"
                        | "-file"
                        | "-e"
                        | "-ec"
                        | "-encodedcommand"
                        | "/c"
                        | "/command"
                        | "/file"
                )
            }),
            Self::Cmd => !args
                .iter()
                .any(|arg| arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k")),
            Self::Other => false,
        }
    }

    /// Whether interactive launches of this shell support the startup readiness barrier (TERM-11).
    #[must_use]
    pub const fn supports_readiness_barrier(self) -> bool {
        matches!(
            self,
            Self::Zsh | Self::Bash | Self::Fish | Self::Pwsh | Self::PowerShell
        )
    }
}

fn matches_shell_name(stem: &str, expected: &str) -> bool {
    let Some(rest) = stem.strip_prefix(expected) else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix('-')
            .is_some_and(|suffix| !suffix.is_empty())
        || rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// A copy of environment variables. `Debug` shows names only: values can be secrets.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EnvSnapshot {
    vars: Vec<(String, String)>,
}

impl fmt::Debug for EnvSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.vars.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("EnvSnapshot")
            .field("names", &names)
            .finish()
    }
}

impl EnvSnapshot {
    /// The service's own environment. Entries that are not valid UTF-8 are skipped.
    pub fn current() -> Self {
        Self::from_pairs(std::env::vars_os().filter_map(|(name, value)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        }))
    }

    /// Builds a snapshot from name and value pairs; the first of a repeated name wins.
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let vars = pairs
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .filter(|(name, _): &(String, String)| !name.is_empty() && !name.starts_with('='))
            .collect();
        Self { vars }
    }

    /// The value of `name`; case-insensitive on Windows.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(key, _)| names_match(key, name))
            .map(|(_, value)| value.as_str())
    }

    /// A copy with `name` set to `value`, replacing every entry of that name.
    #[must_use]
    pub fn with_var(mut self, name: &str, value: &str) -> Self {
        self.vars.retain(|(key, _)| !names_match(key, name));
        self.vars.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// Whether two variable names are the same: case-insensitive on Windows only.
pub(crate) fn names_match(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("no usable shell was found")]
    NotFound,
}

/// The program a terminal starts when the client names none (0032).
/// Windows: `pwsh.exe`, then `powershell.exe` on `PATH`, then Windows PowerShell under `SystemRoot`.
/// Unix: `$SHELL` when it is an absolute executable, then `/bin/zsh`, `/bin/bash`, `/bin/sh`.
pub fn default_shell(env: &EnvSnapshot) -> Result<PathBuf, ShellError> {
    #[cfg(windows)]
    {
        for name in ["pwsh.exe", "powershell.exe"] {
            if let Some(path) = resolve_program(name, env).filter(|path| path.is_absolute()) {
                return Ok(path);
            }
        }
        if let Some(root) = env.get("SystemRoot") {
            let path = Path::new(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe");
            if is_file(&path) {
                return Ok(path);
            }
        }
        Err(ShellError::NotFound)
    }
    #[cfg(not(windows))]
    {
        if let Some(shell) = env.get("SHELL") {
            let path = Path::new(shell);
            if path.is_absolute() && is_executable(path) {
                return Ok(path.to_path_buf());
            }
        }
        ["/bin/zsh", "/bin/bash", "/bin/sh"]
            .into_iter()
            .map(PathBuf::from)
            .find(|path| is_executable(path))
            .ok_or(ShellError::NotFound)
    }
}

/// Finds the file a program name refers to. A name with a separator is taken as a path;
/// a bare name is searched in `PATH`, with `PATHEXT` extensions on Windows when it has none.
pub fn resolve_program(name: &str, env: &EnvSnapshot) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if Path::new(name).is_absolute() || has_separator(name) {
        let path = Path::new(name);
        return is_file(path).then(|| path.to_path_buf());
    }
    let search_path = env.get("PATH")?;
    let candidates = candidate_names(name, env);
    std::env::split_paths(search_path)
        .flat_map(|dir| candidates.iter().map(move |candidate| dir.join(candidate)))
        .find(|path| is_file(path))
}

fn has_separator(name: &str) -> bool {
    name.contains('/') || (cfg!(windows) && name.contains('\\'))
}

/// The file names to try for a bare program name.
fn candidate_names(name: &str, env: &EnvSnapshot) -> Vec<String> {
    if !cfg!(windows) || Path::new(name).extension().is_some() {
        return vec![name.to_owned()];
    }
    let extensions = env.get("PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD");
    extensions
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(|extension| format!("{name}{extension}"))
        .collect()
}

fn is_file(path: &Path) -> bool {
    long_path::is_file(path)
}

#[cfg(not(windows))]
fn is_executable(path: &Path) -> bool {
    long_path::is_executable(path)
}

/// What a terminal knows about itself, for its environment.
#[derive(Debug, Clone)]
pub struct TerminalEnv<'a> {
    pub terminal_id: &'a str,
    pub workspace_id: &'a str,
    pub service_version: &'a str,
    /// The service's profile home, so `massorca` typed inside the terminal reaches the same profile.
    pub massorca_home: Option<&'a str>,
    pub massorca_profile: Option<&'a str>,
    /// Caller variables, applied last; they may override anything set here.
    pub extra: &'a BTreeMap<String, crate::EnvValue>,
}

/// Variables removed from the inherited environment: colour switches that would
/// change how the shell's tools paint.
const REMOVED: [&str; 4] = ["NO_COLOR", "FORCE_COLOR", "CLICOLOR", "CLICOLOR_FORCE"];

/// The full environment for a terminal's program, sorted by name (0032). Values are never logged.
pub fn build_environment(
    base: &EnvSnapshot,
    terminal: &TerminalEnv,
) -> Vec<(String, crate::EnvValue)> {
    let mut vars: EnvMap = BTreeMap::new();
    for (name, value) in &base.vars {
        if !REMOVED.iter().any(|removed| names_match(removed, name)) {
            vars.insert(
                key(name),
                (name.clone(), crate::EnvValue::new(value.clone())),
            );
        }
    }
    let mut set = |name: &str, value: &str| set_var(&mut vars, name, value);
    set("TERM", "xterm-256color");
    set("COLORTERM", "truecolor");
    set("TERM_PROGRAM", "MassOrca");
    set("TERM_PROGRAM_VERSION", terminal.service_version);
    set("MASSORCA_TERMINAL_ID", terminal.terminal_id);
    set("MASSORCA_WORKSPACE_ID", terminal.workspace_id);
    if let Some(home) = terminal.massorca_home {
        set("MASSORCA_HOME", home);
    }
    if let Some(profile) = terminal.massorca_profile {
        set("MASSORCA_PROFILE", profile);
    }
    for (name, value) in terminal.extra {
        set(name, value.as_str());
    }
    // Consumed here, so the program never sees the request, from either source (TERM-24).
    let guarded = credential_guard::requested(terminal.extra);
    vars.remove(&key(CREDENTIAL_GUARD_ENV));
    if guarded {
        credential_guard::apply(&mut vars);
    }
    vars.into_values().collect()
}

/// A terminal's environment, keyed by the map key of each name; each entry keeps the name as given.
pub(crate) type EnvMap = BTreeMap<String, (String, crate::EnvValue)>;

/// Sets `name` in a terminal's environment, replacing a value under the same name.
pub(crate) fn set_var(vars: &mut EnvMap, name: &str, value: &str) {
    vars.insert(
        key(name),
        (name.to_owned(), crate::EnvValue::new(value.to_owned())),
    );
}

/// The map key for a variable name: Windows names are case-insensitive.
pub(crate) fn key(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::ShellKind;

    #[test]
    fn shell_kind_recognizes_common_versioned_and_nix_shells() {
        assert_eq!(
            ShellKind::from_program(Path::new("/bin/zsh")),
            ShellKind::Zsh
        );
        assert_eq!(
            ShellKind::from_program(Path::new("/nix/store/abc-bash-5.2/bin/bash-5.2")),
            ShellKind::Bash
        );
        assert_eq!(
            ShellKind::from_program(Path::new("/usr/local/bin/fish")),
            ShellKind::Fish
        );
        assert_eq!(
            ShellKind::from_program(Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe")),
            ShellKind::Pwsh
        );
        assert_eq!(
            ShellKind::from_program(Path::new(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
            )),
            ShellKind::PowerShell
        );
        assert_eq!(
            ShellKind::from_program(Path::new(r"C:\Windows\System32\cmd.exe")),
            ShellKind::Cmd
        );
        assert_eq!(ShellKind::from_program(Path::new("/bin/sh")), ShellKind::Sh);
        assert_eq!(
            ShellKind::from_program(Path::new("/usr/bin/ssh")),
            ShellKind::Other
        );
    }

    #[test]
    fn interactive_invocation_distinguishes_one_shot_command_flags() {
        assert!(ShellKind::Bash.is_interactive_invocation(&["-l".to_owned()]));
        assert!(
            !ShellKind::Bash.is_interactive_invocation(&["-c".to_owned(), "echo hi".to_owned()])
        );
        assert!(!ShellKind::Zsh.is_interactive_invocation(&["-lc".to_owned(), "pwd".to_owned()]));
        assert!(ShellKind::Pwsh.is_interactive_invocation(&["-NoLogo".to_owned()]));
        assert!(
            !ShellKind::Pwsh.is_interactive_invocation(&["-Command".to_owned(), "1".to_owned()])
        );
        assert!(ShellKind::Cmd.is_interactive_invocation(&["/d".to_owned()]));
        assert!(!ShellKind::Cmd.is_interactive_invocation(&[
            "/d".to_owned(),
            "/c".to_owned(),
            "dir".to_owned()
        ]));
        assert!(ShellKind::Bash.supports_readiness_barrier());
        assert!(!ShellKind::Cmd.supports_readiness_barrier());
        assert!(!ShellKind::Sh.supports_readiness_barrier());
    }
}
