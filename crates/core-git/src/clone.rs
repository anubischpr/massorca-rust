//! `git clone` of a new project (decision 0201). The URL and the destination are checked before any process runs,
//! and the clone runs on the network runner: no prompt, SSH in batch mode, credentials redacted from errors.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Duration;

use massorca_protocol::codes;

use crate::error::GitError;
use crate::git::Git;
use crate::remote::{RemoteError, refuse, ssh_env};
use crate::repository_init::clear_read_only;

/// The longest a clone may run; a slower one is stopped and the folder it created removed (decision 0201).
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(600);

/// The URL schemes a clone accepts; any other `scheme://` is refused.
const SCHEMES: [&str; 5] = ["https", "http", "ssh", "git", "file"];

impl Git {
    /// Clones `url` into `dest`, which must be missing or an empty folder. A refused URL or destination runs nothing;
    /// a clone that times out removes `dest` when this call created it, and nothing else.
    pub fn clone_repository(
        &self,
        url: &str,
        dest: &Path,
        timeout: Duration,
    ) -> Result<(), RemoteError> {
        check_url(url)?;
        let existed = destination_existed(dest)?;
        let user_ssh = std::env::var_os("GIT_SSH_COMMAND").is_some()
            || std::env::var_os("GIT_SSH").is_some()
            || self.global_ssh_command()?;
        let args = [
            OsStr::new("-c"),
            OsStr::new("protocol.ext.allow=never"),
            OsStr::new("clone"),
            OsStr::new("--no-recurse-submodules"),
            OsStr::new("--"),
            OsStr::new(url),
            dest.as_os_str(),
        ];
        match self.run_network(None, args, timeout, ssh_env(user_ssh)) {
            Ok(captured) => Ok(captured.require_success()?),
            Err(error @ GitError::Timeout { .. }) => {
                // A killed clone cannot clean up after itself; git removes its folder on any other failure.
                if !existed {
                    discard_partial_clone(dest);
                }
                Err(error.into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Whether the user's global configuration names an SSH command; there is no repository yet to read.
    fn global_ssh_command(&self) -> Result<bool, GitError> {
        let captured = self.run(None, ["config", "--global", "--get", "core.sshCommand"])?;
        Ok(captured.succeeded())
    }
}

/// Refuses a URL git could read as an option, a command or a transport other than the plain ones.
fn check_url(url: &str) -> Result<(), RemoteError> {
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
    } else {
        return Ok(());
    };
    refuse(codes::REQUEST_INVALID_PARAMS, reason)
}

/// Whether `dest` already exists; anything but a missing path or an empty folder is refused.
fn destination_existed(dest: &Path) -> Result<bool, RemoteError> {
    let metadata = match std::fs::symlink_metadata(dest) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return refuse(
                codes::REQUEST_INVALID_PARAMS,
                format!("cannot read {}: {error}", dest.display()),
            );
        }
    };
    if !metadata.is_dir() {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("{} exists and is not a folder", dest.display()),
        );
    }
    let empty = std::fs::read_dir(dest)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false);
    if !empty {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("{} is not an empty folder", dest.display()),
        );
    }
    Ok(true)
}

/// Removes the folder a stopped clone created. Git writes some object files read-only, which Windows will not delete.
fn discard_partial_clone(dest: &Path) {
    clear_read_only(dest);
    if let Err(error) = std::fs::remove_dir_all(dest) {
        tracing::warn!(path = %dest.display(), %error, "could not remove the folder of a stopped clone");
    }
}

#[cfg(test)]
mod tests {
    use super::check_url;

    #[test]
    fn plain_urls_scp_addresses_and_local_paths_are_accepted() {
        for url in [
            "https://git.example.invalid/acme/app.git",
            "http://git.example.invalid/app",
            "ssh://git@git.example.invalid/acme/app.git",
            "git://git.example.invalid/app.git",
            "file:///srv/app.git",
            "git@git.example.invalid:acme/app.git",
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
}
