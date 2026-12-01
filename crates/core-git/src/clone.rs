//! `git clone` of a new project (decision 0201). The URL and the destination are checked before any process runs,
//! and the clone runs on the network runner: no prompt, SSH in batch mode, credentials redacted from errors.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_protocol::codes;

use crate::error::GitError;
use crate::git::Git;
use crate::remote::{RemoteError, refuse, ssh_env};
use crate::repository_init::clear_read_only;

/// The longest a clone may run; a slower one is stopped and what it wrote removed (decision 0201).
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(600);

/// The URL schemes a clone accepts; any other `scheme://` is refused.
const SCHEMES: [&str; 5] = ["https", "http", "ssh", "git", "file"];

/// The destinations a clone in this process is writing, so a second clone into one is refused, not interleaved.
static CLAIMED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

impl Git {
    /// Clones `url` into `dest`, which must be missing or an empty folder. A refused URL or destination runs nothing.
    /// On a failure the folder this call created is removed; a folder that existed keeps only itself.
    pub fn clone_repository(
        &self,
        url: &str,
        dest: &Path,
        timeout: Duration,
    ) -> Result<(), RemoteError> {
        check_url(url)?;
        let claim = claim_destination(dest)?;
        let user_ssh = std::env::var_os("GIT_SSH_COMMAND").is_some()
            || std::env::var_os("GIT_SSH").is_some()
            || self.configured_ssh_command(&std::env::temp_dir());
        let args = [
            OsStr::new("-c"),
            OsStr::new("protocol.ext.allow=never"),
            OsStr::new("clone"),
            OsStr::new("--no-recurse-submodules"),
            OsStr::new("--"),
            OsStr::new(url),
            dest.as_os_str(),
        ];
        let (outcome, timed_out) = match self.run_network(None, args, timeout, ssh_env(user_ssh)) {
            Ok(captured) => (captured.require_success().map_err(Into::into), false),
            Err(GitError::Timeout { .. }) => (
                refuse(
                    codes::GIT_REMOTE_UNREACHABLE,
                    "the clone reached its ten-minute limit and was stopped; what it wrote was removed",
                ),
                true,
            ),
            Err(error) => (Err(error.into()), false),
        };
        if outcome.is_err() {
            if claim.created {
                discard_folder(dest);
            } else if timed_out {
                // A killed git cannot clean up; the folder was empty when claimed, so every entry is this clone's.
                empty_folder(dest);
            }
        }
        outcome
    }

    /// Whether git's configuration names an SSH command for a run outside any repository: the system, global and
    /// included levels, read from `neutral`. A read that fails counts as none; the clone then reports git's state.
    fn configured_ssh_command(&self, neutral: &Path) -> bool {
        self.run(
            Some(neutral),
            ["config", "--includes", "--get", "core.sshCommand"],
        )
        .is_ok_and(|captured| captured.succeeded())
    }
}

/// A destination this process alone writes to until the clone ends; `created` when this call made the folder.
struct Claim {
    key: PathBuf,
    created: bool,
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// Claims `dest`: in this process first, then on disk by creating it, so two writers never share one folder. A folder
/// that already exists is accepted only when it is empty.
fn claim_destination(dest: &Path) -> Result<Claim, RemoteError> {
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        return refuse(
            codes::REQUEST_INVALID_PARAMS,
            format!("{} names no folder to clone into", dest.display()),
        );
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        return refuse(
            codes::REQUEST_INVALID_PARAMS,
            format!("cannot create {}: {error}", parent.display()),
        );
    }
    let key = claim_key(
        &dunce::canonicalize(parent)
            .unwrap_or_else(|_| parent.to_path_buf())
            .join(name),
    );
    if !CLAIMED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone())
    {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("a clone into {} is already running", dest.display()),
        );
    }
    let mut claim = Claim {
        key,
        created: false,
    };
    match std::fs::create_dir(dest) {
        Ok(()) => claim.created = true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => require_empty_folder(dest)?,
        Err(error) => {
            return refuse(
                codes::REQUEST_INVALID_PARAMS,
                format!("cannot create {}: {error}", dest.display()),
            );
        }
    }
    Ok(claim)
}

/// Windows paths compare without case, so two spellings of one folder are one claim.
fn claim_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

/// Refuses an existing `dest` that is not an empty folder.
fn require_empty_folder(dest: &Path) -> Result<(), RemoteError> {
    let is_dir = std::fs::symlink_metadata(dest).is_ok_and(|metadata| metadata.is_dir());
    if !is_dir {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("{} exists and is not a folder", dest.display()),
        );
    }
    let empty = std::fs::read_dir(dest).is_ok_and(|mut entries| entries.next().is_none());
    if !empty {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("{} is not an empty folder", dest.display()),
        );
    }
    Ok(())
}

/// Refuses a URL git could read as an option, a command or a transport other than the plain ones, or one that
/// carries a password, which git would store in the clone's configuration.
fn check_url(url: &str) -> Result<(), RemoteError> {
    let authority = url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default());
    let reason = if url.trim().is_empty() {
        "the URL is empty"
    } else if url.trim() != url {
        "the URL has spaces around it"
    } else if url.starts_with('-') {
        "a URL cannot start with `-`"
    } else if url.chars().any(char::is_control) {
        "the URL holds a control character"
    } else if url.contains("::") {
        "remote-helper transports (`<transport>::<address>`) are not allowed"
    } else if url
        .split_once("://")
        .is_some_and(|(scheme, _)| !SCHEMES.contains(&scheme))
    {
        "only https, http, ssh, git and file URLs are allowed"
    } else if authority
        .and_then(|authority| authority.rsplit_once('@'))
        .is_some_and(|(user_info, _)| user_info.contains(':'))
    {
        "the URL holds a password or token, which git would store in the clone; use a credential helper instead"
    } else {
        return Ok(());
    };
    refuse(codes::REQUEST_INVALID_PARAMS, reason)
}

/// Removes the folder a failed clone created. Git writes some object files read-only, which Windows will not delete.
fn discard_folder(dest: &Path) {
    clear_read_only(dest);
    if let Err(error) = std::fs::remove_dir_all(dest) {
        tracing::warn!(path = %dest.display(), %error, "could not remove the folder of a failed clone");
    }
}

/// Removes each entry of `dest`, by its exact path, and keeps the folder itself.
fn empty_folder(dest: &Path) {
    let Ok(entries) = std::fs::read_dir(dest) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        clear_read_only(&path);
        let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if let Err(error) = removed {
            tracing::warn!(path = %path.display(), %error, "could not remove what a stopped clone wrote");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use massorca_protocol::codes;

    use super::{check_url, claim_destination};
    use crate::git::Git;
    use crate::remote::RemoteError;

    #[test]
    fn plain_urls_scp_addresses_and_local_paths_are_accepted() {
        for url in [
            "https://git.example.invalid/acme/app.git",
            "https://user@git.example.invalid/acme/app.git",
            "http://git.example.invalid/app",
            "ssh://git@git.example.invalid/acme/app.git",
            "git://git.example.invalid/app.git",
            "file:///srv/app.git",
            "git@git.example.invalid:acme/app.git",
            "https://git.example.invalid/a@b:c",
            "/srv/app.git",
            "C:\\repos\\app.git",
            "../app",
        ] {
            assert!(check_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn options_commands_helpers_and_other_schemes_are_refused() {
        for url in [
            "",
            " ",
            " https://git.example.invalid/app",
            "-uploadpack=x",
            "--config=core.sshCommand=x",
            "ext::sh -c x",
            "fd::3",
            "https::git.example.invalid/app",
            "ftp://git.example.invalid/app.git",
            "HTTPS://git.example.invalid/app.git",
            "git+ssh://git.example.invalid/app.git",
            "https://git.example.invalid/app\n",
            "https://git.example.invalid/a\u{0}pp",
            "https://git.example.invalid/a\tpp",
        ] {
            assert!(check_url(url).is_err(), "{url:?}");
        }
    }

    #[test]
    fn a_url_with_a_password_or_token_is_refused_without_echoing_it() {
        for url in [
            "https://user:s3cret@git.example.invalid/app.git",
            "https://:tok3n@git.example.invalid/app.git",
            "ssh://git:s3cret@git.example.invalid/app.git",
        ] {
            let Err(RemoteError::Refused { code, message }) = check_url(url) else {
                panic!("{url} is refused");
            };
            assert_eq!(code, codes::REQUEST_INVALID_PARAMS);
            assert!(message.contains("credential helper"), "{message}");
            assert!(!message.contains("s3cret") && !message.contains("tok3n"));
        }
    }

    #[test]
    fn a_destination_another_clone_holds_is_refused_and_its_files_are_kept() {
        let root = tempfile::tempdir().expect("temp dir");
        let dest = root.path().join("shared");
        let first = claim_destination(&dest).expect("the first clone claims the folder");
        std::fs::write(dest.join("first.txt"), "the first clone's file").expect("write");

        let second = Git::discover()
            .expect("git on PATH")
            .clone_repository("/srv/none.git", &dest, Duration::from_secs(5))
            .expect_err("the second clone is refused");

        assert!(
            matches!(&second, RemoteError::Refused { code, .. } if *code == codes::PROJECT_CLONE_TARGET_EXISTS),
            "{second:?}"
        );
        assert!(
            dest.join("first.txt").is_file(),
            "the first clone's file stays"
        );
        drop(first);
        assert!(claim_destination(&root.path().join("other")).is_ok());
    }

    #[test]
    fn an_ssh_command_from_an_included_file_counts() {
        let root = tempfile::tempdir().expect("temp dir");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        let git = Git::discover().expect("git on PATH");
        git.run_mutation(Some(&repo), ["init", "-q"])
            .expect("init")
            .require_success()
            .expect("init succeeds");
        let included = root.path().join("ssh.gitconfig");
        std::fs::write(&included, "[core]\n\tsshCommand = ssh -i key\n").expect("write include");
        let include_path = included.to_string_lossy().replace('\\', "/");
        git.run_mutation(
            Some(&repo),
            ["config", "include.path", include_path.as_str()],
        )
        .expect("config")
        .require_success()
        .expect("config succeeds");

        assert!(git.configured_ssh_command(&repo));
    }
}
