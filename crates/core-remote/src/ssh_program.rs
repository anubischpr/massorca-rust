//! Finds the `ssh` program that every SSH connection runs (decision 0135): one resolver, with its inputs passed in.

use std::ffi::OsString;
use std::path::PathBuf;

use serde::Serialize;

use crate::process;
use crate::ssh::{SSH_PROGRAM_ENV, SshError};

/// Where the `ssh` that `resolve_ssh` chose came from; serialised as `env`, `fixed_path` or `path`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SshSource {
    /// The absolute path in `MASSORCA_SSH`.
    Env,
    /// One of the OpenSSH locations fixed for this operating system.
    FixedPath,
    /// The first `ssh` on `PATH`.
    Path,
}

/// The `ssh` program a connection runs, and where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSsh {
    pub program: PathBuf,
    pub source: SshSource,
}

/// The system `ssh`: the absolute path in `MASSORCA_SSH`, else the first fixed OpenSSH location of this system, else
/// `PATH`. Nothing is spawned to find it.
pub fn resolve_ssh() -> Result<ResolvedSsh, SshError> {
    resolve_from(
        std::env::var_os(SSH_PROGRAM_ENV),
        std::env::var_os("PATH"),
        &fixed_locations(cfg!(windows), std::env::var_os("SystemRoot")),
    )
}

/// The order of `resolve_ssh`, with every input passed in so tests never read this machine's `PATH` or locations. A
/// relative `MASSORCA_SSH` is refused rather than ignored, so a typo never falls back to another ssh.
fn resolve_from(
    named: Option<OsString>,
    path: Option<OsString>,
    fixed: &[PathBuf],
) -> Result<ResolvedSsh, SshError> {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        let program = PathBuf::from(named);
        if !program.is_absolute() {
            return Err(SshError::Refused(format!(
                "{SSH_PROGRAM_ENV} must be an absolute path, not {}",
                program.display()
            )));
        }
        return Ok(ResolvedSsh {
            program,
            source: SshSource::Env,
        });
    }
    if let Some(program) = process::first_executable(fixed) {
        return Ok(ResolvedSsh {
            program,
            source: SshSource::FixedPath,
        });
    }
    let name = if cfg!(windows) { "ssh.exe" } else { "ssh" };
    path.and_then(|path| process::find_in_dirs(std::env::split_paths(&path), name))
        .map(|program| ResolvedSsh {
            program,
            source: SshSource::Path,
        })
        .ok_or(SshError::NotFound)
}

/// The OpenSSH locations fixed for a system, in the order they are tried. On Windows that is the OpenSSH feature under
/// `SystemRoot`, which defaults to `C:\Windows`.
pub fn fixed_locations(windows: bool, system_root: Option<OsString>) -> Vec<PathBuf> {
    if !windows {
        return [
            "/usr/bin/ssh",
            "/usr/local/bin/ssh",
            "/opt/homebrew/bin/ssh",
        ]
        .map(PathBuf::from)
        .to_vec();
    }
    let root = system_root
        .map(|root| root.to_string_lossy().into_owned())
        .filter(|root| is_absolute_windows(root))
        .unwrap_or_else(|| r"C:\Windows".to_owned());
    let root = root.trim_end_matches(['\\', '/']);
    vec![PathBuf::from(format!(r"{root}\System32\OpenSSH\ssh.exe"))]
}

/// Whether a Windows root is absolute: a drive letter then a separator, or a UNC share. Checked as text, so the answer
/// is the same on every platform.
fn is_absolute_windows(root: &str) -> bool {
    let bytes = root.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive || root.starts_with(r"\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::Path;

    const SSH_FILE: &str = if cfg!(windows) { "ssh.exe" } else { "ssh" };

    /// Writes a fake `ssh` into a new folder under `root` and returns its path.
    fn fake_ssh(root: &Path, folder: &str) -> PathBuf {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).expect("a folder");
        let path = dir.join(SSH_FILE);
        massorca_process::test_executable::write_executable(&path, "#!/bin/sh\nexit 0\n");
        path
    }

    fn path_of(dir_of: &Path) -> Option<OsString> {
        Some(std::env::join_paths([dir_of]).expect("a joinable path"))
    }

    #[test]
    fn massorca_ssh_wins_over_the_fixed_locations_and_path() {
        let root = tempfile::tempdir().expect("a temp dir");
        let named = fake_ssh(root.path(), "env");
        let fixed = fake_ssh(root.path(), "fixed");
        let on_path = fake_ssh(root.path(), "path");
        let resolved = resolve_from(
            Some(named.clone().into_os_string()),
            path_of(on_path.parent().expect("a folder")),
            &[fixed],
        )
        .expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: named,
                source: SshSource::Env,
            }
        );
    }

    #[test]
    fn a_relative_massorca_ssh_is_refused_rather_than_ignored() {
        match resolve_from(Some(OsString::from("bin/ssh")), None, &[]) {
            Err(SshError::Refused(message)) => {
                assert!(
                    message.contains("MASSORCA_SSH must be an absolute path"),
                    "{message}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_fixed_location_wins_over_path() {
        let root = tempfile::tempdir().expect("a temp dir");
        let fixed = fake_ssh(root.path(), "fixed");
        let on_path = fake_ssh(root.path(), "path");
        let resolved = resolve_from(
            None,
            path_of(on_path.parent().expect("a folder")),
            std::slice::from_ref(&fixed),
        )
        .expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: fixed,
                source: SshSource::FixedPath,
            }
        );
    }

    #[test]
    fn the_first_existing_fixed_location_is_used() {
        let root = tempfile::tempdir().expect("a temp dir");
        let missing = root.path().join("missing").join(SSH_FILE);
        let second = fake_ssh(root.path(), "second");
        let third = fake_ssh(root.path(), "third");
        let resolved = resolve_from(None, None, &[missing, second.clone(), third]).expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: second,
                source: SshSource::FixedPath,
            }
        );
    }

    #[test]
    fn path_is_used_when_no_fixed_location_exists() {
        let root = tempfile::tempdir().expect("a temp dir");
        let missing = root.path().join("missing").join(SSH_FILE);
        let on_path = fake_ssh(root.path(), "path");
        let resolved = resolve_from(
            None,
            path_of(on_path.parent().expect("a folder")),
            &[missing],
        )
        .expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: on_path,
                source: SshSource::Path,
            }
        );
    }

    #[test]
    fn nothing_found_names_the_fix() {
        let root = tempfile::tempdir().expect("a temp dir");
        let empty = root.path().join("empty");
        std::fs::create_dir_all(&empty).expect("a folder");
        let missing = root.path().join("missing").join(SSH_FILE);
        for path in [None, path_of(&empty)] {
            let error =
                resolve_from(None, path, std::slice::from_ref(&missing)).expect_err("not found");
            assert!(matches!(error, SshError::NotFound), "{error:?}");
            let text = error.to_string();
            assert!(text.contains("install OpenSSH"), "{text}");
            assert!(text.contains("MASSORCA_SSH"), "{text}");
        }
    }

    #[test]
    fn posix_fixed_locations_keep_pv96_order() {
        assert_eq!(
            fixed_locations(false, None),
            [
                PathBuf::from("/usr/bin/ssh"),
                PathBuf::from("/usr/local/bin/ssh"),
                PathBuf::from("/opt/homebrew/bin/ssh"),
            ]
        );
    }

    #[test]
    fn windows_fixed_location_is_under_system_root_then_c_windows() {
        assert_eq!(
            fixed_locations(true, Some(OsString::from(r"D:\WINDOWS"))),
            [PathBuf::from(r"D:\WINDOWS\System32\OpenSSH\ssh.exe")]
        );
        for root in [None, Some(OsString::new())] {
            assert_eq!(
                fixed_locations(true, root),
                [PathBuf::from(r"C:\Windows\System32\OpenSSH\ssh.exe")]
            );
        }
    }

    #[test]
    fn a_relative_system_root_falls_back_to_c_windows() {
        assert_eq!(
            fixed_locations(true, Some(OsString::from(r"System32"))),
            [PathBuf::from(r"C:\Windows\System32\OpenSSH\ssh.exe")]
        );
    }

    #[test]
    fn an_empty_massorca_ssh_is_unset() {
        let root = tempfile::tempdir().expect("a temp dir");
        let on_path = fake_ssh(root.path(), "path");
        let resolved = resolve_from(
            Some(OsString::new()),
            path_of(on_path.parent().expect("a folder")),
            &[],
        )
        .expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: on_path,
                source: SshSource::Path,
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fixed_location_without_the_execute_bit_is_skipped() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("a temp dir");
        let plain = root.path().join("plain").join(SSH_FILE);
        std::fs::create_dir_all(plain.parent().expect("a folder")).expect("a folder");
        std::fs::write(&plain, "not a program").expect("a file");
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644))
            .expect("a non-executable mode");
        let executable = fake_ssh(root.path(), "fixed");
        let resolved = resolve_from(None, None, &[plain, executable.clone()]).expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: executable,
                source: SshSource::FixedPath,
            }
        );
    }

    #[test]
    fn a_path_entry_whose_ssh_is_a_directory_is_skipped() {
        let root = tempfile::tempdir().expect("a temp dir");
        let directory_entry = root.path().join("dirs");
        std::fs::create_dir_all(directory_entry.join(SSH_FILE)).expect("a directory named ssh");
        let real = fake_ssh(root.path(), "real");
        let real_dir = real.parent().expect("a folder");
        let path = std::env::join_paths([directory_entry.as_path(), real_dir]).expect("joinable");
        let resolved = resolve_from(None, Some(path), &[]).expect("found");
        assert_eq!(
            resolved,
            ResolvedSsh {
                program: real,
                source: SshSource::Path,
            }
        );
        let only_directory = std::env::join_paths([directory_entry.as_path()]).expect("joinable");
        assert!(matches!(
            resolve_from(None, Some(only_directory), &[]),
            Err(SshError::NotFound)
        ));
    }

    #[test]
    fn sources_serialise_as_stable_names() {
        let names: Vec<String> = [SshSource::Env, SshSource::FixedPath, SshSource::Path]
            .iter()
            .map(|source| serde_json::to_string(source).expect("serialises"))
            .collect();
        assert_eq!(names, ["\"env\"", "\"fixed_path\"", "\"path\""]);
    }
}
