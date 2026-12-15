//! One host `gh` account used per invocation (decision 0262). The token comes from `gh auth token --hostname <host>
//! --user <login>` at the moment of use and lives only in memory: it is passed to a child process as an environment
//! variable, never on a command line, never written, logged or returned to a client. The host's active `gh` account is
//! never switched, so two projects with different accounts can run side by side.

use std::fmt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::command::{self, StatusFailure};
use crate::error::ReviewError;
use crate::sign_in::{plain_host, plain_name};

/// `gh auth token` answers from its local store, so a short limit is enough.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(10);
/// GitHub tokens are well under this; a longer answer is not a token.
const MAX_TOKEN_CHARS: usize = 512;
/// The only host whose token `gh` reads from `GH_TOKEN`; any other host reads `GH_ENTERPRISE_TOKEN` (decision 0262).
const GITHUB_DOT_COM: &str = "github.com";

/// The token of one host `gh` account. `Debug` never prints the token, and nothing in this crate writes it anywhere but
/// a child's environment.
#[derive(Clone, PartialEq, Eq)]
pub struct GhAccountToken {
    host: String,
    login: String,
    token: String,
}

impl GhAccountToken {
    /// The host the account is signed in to, such as `github.com`.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn login(&self) -> &str {
        &self.login
    }

    /// The token itself, for a child process's environment only. Never log, store or return it.
    pub fn secret(&self) -> &str {
        &self.token
    }

    /// Sets the variables that make a `gh` child act as this account: `GH_TOKEN` for `github.com`, otherwise
    /// `GH_ENTERPRISE_TOKEN` with `GH_HOST`.
    pub(crate) fn apply_to_gh(&self, command: &mut Command) {
        if self.host.eq_ignore_ascii_case(GITHUB_DOT_COM) {
            command.env("GH_TOKEN", &self.token);
        } else {
            command
                .env("GH_ENTERPRISE_TOKEN", &self.token)
                .env("GH_HOST", &self.host);
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(host: &str, login: &str, token: &str) -> Self {
        Self {
            host: host.to_owned(),
            login: login.to_owned(),
            token: token.to_owned(),
        }
    }
}

impl fmt::Debug for GhAccountToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GhAccountToken")
            .field("host", &self.host)
            .field("login", &self.login)
            .field("token", &"[redacted]")
            .finish()
    }
}

/// A plain host and login, refused before any process runs when either could be read as an option. Returns them
/// trimmed.
///
/// # Errors
/// `ReviewError::Unavailable` naming which of the two is not plain.
pub fn checked_account(host: &str, login: &str) -> Result<(String, String), ReviewError> {
    let host = plain_host(host.trim())
        .ok_or_else(|| ReviewError::Unavailable("invalid GitHub host name".to_owned()))?;
    let login = plain_name(login.trim())
        .filter(|name| !name.starts_with('-') && name == login.trim())
        .ok_or_else(|| ReviewError::Unavailable("invalid GitHub account login".to_owned()))?;
    Ok((host, login))
}

/// Asks the host's `gh` for the token of `login` on `host`, in the neutral folder with the status environment. The
/// errors name the account, never the tool's output.
pub(crate) fn account_token(
    program: &Path,
    host: &str,
    login: &str,
) -> Result<GhAccountToken, ReviewError> {
    let (host, login) = checked_account(host, login)?;
    let run = command::run_status(
        program,
        &[
            "auth",
            "token",
            "--hostname",
            host.as_str(),
            "--user",
            login.as_str(),
        ],
        TOKEN_TIMEOUT,
    )
    .map_err(|failure| match failure {
        StatusFailure::Missing => ReviewError::CliMissing,
        StatusFailure::NotStarted => {
            ReviewError::Unavailable("gh could not be started on this host".to_owned())
        }
        StatusFailure::Unanswered => {
            ReviewError::Unavailable("gh did not answer in time".to_owned())
        }
    })?;
    let token = run.stdout.trim();
    let usable = run.succeeded()
        && !token.is_empty()
        && token.len() <= MAX_TOKEN_CHARS
        && token.chars().all(|c| c.is_ascii_graphic());
    if !usable {
        return Err(ReviewError::AccountUnavailable { host, login });
    }
    Ok(GhAccountToken {
        token: token.to_owned(),
        host,
        login,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::{GhAccountToken, checked_account};

    #[test]
    fn debug_never_prints_the_token() {
        let token = GhAccountToken::for_test("github.com", "work-user", "gho_SECRETVALUE");
        let printed = format!("{token:?}");
        assert!(!printed.contains("gho_SECRETVALUE"), "{printed}");
        assert!(printed.contains("work-user"));
    }

    #[test]
    fn github_dot_com_takes_gh_token_and_another_host_the_enterprise_pair() {
        let mut command = massorca_process::command("gh");
        GhAccountToken::for_test("github.com", "u", "t1").apply_to_gh(&mut command);
        let names: Vec<&OsStr> = command.get_envs().map(|(name, _)| name).collect();
        assert_eq!(names, [OsStr::new("GH_TOKEN")]);

        let mut command = massorca_process::command("gh");
        GhAccountToken::for_test("ghe.example.invalid", "u", "t2").apply_to_gh(&mut command);
        let mut names: Vec<&OsStr> = command.get_envs().map(|(name, _)| name).collect();
        names.sort();
        assert_eq!(
            names,
            [OsStr::new("GH_ENTERPRISE_TOKEN"), OsStr::new("GH_HOST")]
        );
    }

    #[test]
    fn options_and_loose_names_are_refused() {
        assert!(checked_account("github.com", "work-user").is_ok());
        for (host, login) in [
            ("--hostname", "u"),
            ("github.com", "--user"),
            ("github.com", "a b"),
            ("github.com", "(user)"),
            ("", "u"),
            ("github.com", ""),
        ] {
            assert!(checked_account(host, login).is_err(), "{host} {login}");
        }
    }
}
