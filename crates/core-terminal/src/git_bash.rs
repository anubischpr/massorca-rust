//! Git Bash detection and shell resolution on Windows (PLAT-24, decision 0086).
//!
//! Only a `bin\bash.exe` belonging to a Git for Windows installation counts as Git Bash;
//! anything under `SystemRoot` (such as Windows' `System32\bash.exe` WSL launcher) is rejected.

use std::path::{Path, PathBuf};

use crate::shell::{EnvSnapshot, resolve_program};

/// Canonical shell id for Git Bash on Windows.
pub const GIT_BASH_SHELL_ID: &str = "git-bash";

/// A terminal shell option detected on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedShell {
    pub id: &'static str,
    pub label: &'static str,
    pub path: PathBuf,
}

/// Whether `name` refers to the Git Bash shell option rather than a literal executable path.
pub fn is_git_bash_choice(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("git-bash")
        || trimmed.eq_ignore_ascii_case("git_bash")
        || trimmed.eq_ignore_ascii_case("git bash")
}

/// Resolves a shell choice to its executable. On Windows, `"git-bash"` (and `"git_bash"` / `"git bash"`)
/// resolves to Git for Windows' `bin\bash.exe`; every other name uses [`resolve_program`].
pub fn resolve_shell_program(name: &str, env: &EnvSnapshot) -> Option<PathBuf> {
    if cfg!(windows) && is_git_bash_choice(name) {
        return find_git_bash(env);
    }
    resolve_program(name, env)
}

/// Finds Git for Windows' `bin\bash.exe` beside `git` or in standard install locations.
/// Returns `None` on non-Windows hosts or when no verified Git for Windows installation exists.
pub fn find_git_bash(env: &EnvSnapshot) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        find_git_bash_in_env(env)
    }
    #[cfg(not(windows))]
    {
        let _ = env;
        None
    }
}

/// Searches `env` for a Git for Windows `bin\bash.exe` installation, rejecting anything under `SystemRoot`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn find_git_bash_in_env(env: &EnvSnapshot) -> Option<PathBuf> {
    let git = env
        .get("MASSORCA_GIT")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| resolve_program("git", env));
    let beside_git = git.into_iter().flat_map(|git| {
        git.ancestors()
            .skip(1)
            .take(3)
            .map(|dir| dir.join("bin").join("bash.exe"))
            .collect::<Vec<_>>()
    });
    let program_files = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(|name| env.get(name))
        .map(|dir| Path::new(dir).join("Git").join("bin").join("bash.exe"));
    let local_app_data = env
        .get("LOCALAPPDATA")
        .map(|dir| {
            Path::new(dir)
                .join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe")
        })
        .into_iter();
    beside_git
        .chain(program_files)
        .chain(local_app_data)
        .find(|path| is_git_for_windows_bash(path) && !is_under_system_root(path, env))
}

/// Whether `bash` is `<root>/bin/bash.exe` of a Git for Windows install (`<root>` also has `cmd/git.exe` or `git-bash.exe`).
pub fn is_git_for_windows_bash(bash: &Path) -> bool {
    let Some(root) = bash.parent().and_then(Path::parent) else {
        return false;
    };
    bash.is_file()
        && (root.join("cmd").join("git.exe").is_file() || root.join("git-bash.exe").is_file())
}

/// Rejects executables inside `SystemRoot` so Windows' `System32\bash.exe` WSL launcher is never mistaken for Git Bash.
fn is_under_system_root(path: &Path, env: &EnvSnapshot) -> bool {
    let Some(root) = env.get("SystemRoot") else {
        return false;
    };
    let normalized_root = root.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    if normalized_root.is_empty() {
        return false;
    }
    let candidate = path.to_string_lossy().to_ascii_lowercase();
    candidate == normalized_root
        || candidate.starts_with(&format!("{normalized_root}\\"))
        || candidate.starts_with(&format!("{normalized_root}/"))
}

/// Detects the interactive terminal shells available on this host (no WSL detection).
pub fn detected_shells(env: &EnvSnapshot) -> Vec<DetectedShell> {
    let mut shells = Vec::new();
    #[cfg(windows)]
    {
        if let Some(path) = resolve_program("pwsh.exe", env) {
            shells.push(DetectedShell {
                id: "pwsh",
                label: "PowerShell 7",
                path,
            });
        }
        let powershell = resolve_program("powershell.exe", env).or_else(|| {
            env.get("SystemRoot")
                .map(|root| {
                    Path::new(root)
                        .join("System32")
                        .join("WindowsPowerShell")
                        .join("v1.0")
                        .join("powershell.exe")
                })
                .filter(|path| path.is_file())
        });
        if let Some(path) = powershell {
            shells.push(DetectedShell {
                id: "powershell",
                label: "Windows PowerShell",
                path,
            });
        }
        if let Some(path) = find_git_bash(env) {
            shells.push(DetectedShell {
                id: GIT_BASH_SHELL_ID,
                label: "Git Bash",
                path,
            });
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(path) = resolve_program("pwsh", env) {
            shells.push(DetectedShell {
                id: "pwsh",
                label: "PowerShell",
                path,
            });
        }
        for (id, label, fallback) in [
            ("bash", "Bash", "/bin/bash"),
            ("zsh", "Zsh", "/bin/zsh"),
            ("sh", "sh", "/bin/sh"),
        ] {
            let path = resolve_program(id, env)
                .or_else(|| Some(PathBuf::from(fallback)).filter(|p| p.is_file()));
            if let Some(path) = path {
                shells.push(DetectedShell { id, label, path });
            }
        }
    }
    shells
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_git_for_windows(root: &Path, with_cmd_git: bool, with_git_bash_exe: bool) -> PathBuf {
        let bash = root.join("bin").join("bash.exe");
        std::fs::create_dir_all(bash.parent().expect("bin dir")).expect("mkdir bin");
        std::fs::write(&bash, b"").expect("write bash.exe");
        if with_cmd_git {
            let cmd_git = root.join("cmd").join("git.exe");
            std::fs::create_dir_all(cmd_git.parent().expect("cmd dir")).expect("mkdir cmd");
            std::fs::write(&cmd_git, b"").expect("write git.exe");
        }
        if with_git_bash_exe {
            std::fs::write(root.join("git-bash.exe"), b"").expect("write git-bash.exe");
        }
        bash
    }

    #[test]
    fn recognizes_git_bash_choice_variants() {
        assert!(is_git_bash_choice("git-bash"));
        assert!(is_git_bash_choice("  Git-Bash "));
        assert!(is_git_bash_choice("git_bash"));
        assert!(is_git_bash_choice("Git Bash"));
        assert!(!is_git_bash_choice("bash"));
        assert!(!is_git_bash_choice("pwsh"));
        assert!(!is_git_bash_choice("wsl"));
    }

    #[test]
    fn finds_git_bash_beside_git_and_rejects_unverified_bash() {
        let temp = tempfile::tempdir().expect("temp dir");
        let fake_git_root = temp.path().join("fake-git");
        let bash = create_git_for_windows(&fake_git_root, true, false);
        let git_exe = fake_git_root.join("cmd").join("git.exe");

        let env = EnvSnapshot::from_pairs([
            (
                "PATH",
                git_exe
                    .parent()
                    .expect("cmd dir")
                    .to_string_lossy()
                    .as_ref(),
            ),
            ("PATHEXT", ".EXE"),
        ]);
        assert_eq!(find_git_bash_in_env(&env), Some(bash));

        // A standalone bin\bash.exe without cmd\git.exe or git-bash.exe is not Git Bash.
        let non_git = temp.path().join("other");
        let non_git_bash = create_git_for_windows(&non_git, false, false);
        assert!(!is_git_for_windows_bash(&non_git_bash));
        let empty_env = EnvSnapshot::from_pairs([("PATH", "")]);
        assert_eq!(find_git_bash_in_env(&empty_env), None);
    }

    #[test]
    fn finds_git_bash_in_program_files_and_local_app_data() {
        let temp = tempfile::tempdir().expect("temp dir");
        let pf_root = temp.path().join("ProgramFiles");
        let pf_bash = create_git_for_windows(&pf_root.join("Git"), false, true);
        let env_pf =
            EnvSnapshot::from_pairs([("ProgramFiles", pf_root.to_string_lossy().as_ref())]);
        assert_eq!(find_git_bash_in_env(&env_pf), Some(pf_bash));

        let local_root = temp.path().join("LocalAppData");
        let local_bash =
            create_git_for_windows(&local_root.join("Programs").join("Git"), true, false);
        let env_local =
            EnvSnapshot::from_pairs([("LOCALAPPDATA", local_root.to_string_lossy().as_ref())]);
        assert_eq!(find_git_bash_in_env(&env_local), Some(local_bash));
    }

    #[test]
    fn rejects_bash_under_system_root_even_with_siblings() {
        let temp = tempfile::tempdir().expect("temp dir");
        let system_root = temp.path().join("Windows");
        let _system_bash = create_git_for_windows(&system_root, true, true);
        let system_git = system_root.join("cmd").join("git.exe");

        let env = EnvSnapshot::from_pairs([
            ("SystemRoot", system_root.to_string_lossy().as_ref()),
            ("MASSORCA_GIT", system_git.to_string_lossy().as_ref()),
        ]);
        assert_eq!(find_git_bash_in_env(&env), None);
    }

    #[cfg(windows)]
    #[test]
    fn resolve_shell_program_and_detected_shells_offer_git_bash_on_windows() {
        let temp = tempfile::tempdir().expect("temp dir");
        let git_root = temp.path().join("Git");
        let bash = create_git_for_windows(&git_root, true, true);
        let bin_dir = temp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let ps = bin_dir.join("powershell.exe");
        std::fs::write(&ps, b"").expect("write powershell");

        let env = EnvSnapshot::from_pairs([
            ("PATH", bin_dir.to_string_lossy().as_ref()),
            ("PATHEXT", ".EXE"),
            ("ProgramW6432", temp.path().to_string_lossy().as_ref()),
        ]);

        assert_eq!(resolve_shell_program("git-bash", &env), Some(bash.clone()));
        assert_eq!(resolve_shell_program("powershell.exe", &env), Some(ps));

        let shells = detected_shells(&env);
        let ids: Vec<&str> = shells.iter().map(|s| s.id).collect();
        assert!(ids.contains(&"powershell"), "{ids:?}");
        assert!(ids.contains(&"git-bash"), "{ids:?}");
        assert!(!ids.iter().any(|id| id.contains("wsl")), "{ids:?}");
        let gb = shells
            .iter()
            .find(|s| s.id == "git-bash")
            .expect("git-bash detected");
        assert_eq!(gb.path, bash);
    }
}
