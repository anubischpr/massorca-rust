//! Runs the provider's command through `massorca_process`, with argv only, a deadline, and no provider token passed.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::account::GhAccountToken;
use crate::error::ReviewError;

/// A provider's answer is a list or a URL; anything longer is cut rather than held in memory.
const MAX_OUTPUT: u64 = 4 << 20;
const POLL: Duration = Duration::from_millis(10);

/// What the command printed and how it exited.
#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Run {
    pub(crate) fn succeeded(&self) -> bool {
        self.code == Some(0)
    }
}

/// The variables removed from every provider command: the tokens of `gh` and `glab`, and the variables that redirect
/// them (host, repository, debug output). Decisions 0186 and 0188.
pub(crate) const REMOVED_VARIABLES: [&str; 26] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GH_HOST",
    "GH_REPO",
    "GH_DEBUG",
    "GITLAB_TOKEN",
    "GITLAB_ACCESS_TOKEN",
    "OAUTH_TOKEN",
    "GITLAB_HOST",
    "GL_HOST",
    "GITLAB_API_HOST",
    "GITLAB_URI",
    "DEBUG",
    "CI_JOB_TOKEN",
    "GLAB_ENABLE_CI_AUTOLOGIN",
    "GITLAB_CLIENT_ID",
    "GLAB_DEBUG_HTTP",
    "DEBUG_HTTP",
    "GLAB_CHECK_UPDATE",
    "GLAB_SEND_TELEMETRY",
    "FORCE_COLOR",
    "CLICOLOR_FORCE",
    "GH_FORCE_TTY",
    "FORCE_HYPERLINKS",
];

/// The only variables a sign-in status command inherits (decision 0188): what finds the program and the user's login,
/// the system folders Windows programs need, and the proxy and certificate settings. Everything else is dropped.
pub(crate) const STATUS_ALLOWED_VARIABLES: [&str; 23] = [
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "GH_CONFIG_DIR",
    "GLAB_CONFIG_DIR",
    "SystemRoot",
    "SYSTEMDRIVE",
    "WINDIR",
    "ComSpec",
    "TEMP",
    "TMP",
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// The fixed settings of a sign-in status command: no colour, prompts, update checks or telemetry.
pub(crate) const STATUS_SET_VARIABLES: [(&str, &str); 6] = [
    ("NO_COLOR", "1"),
    ("GLAB_CHECK_UPDATE", "false"),
    ("GLAB_SEND_TELEMETRY", "false"),
    ("GH_PROMPT_DISABLED", "1"),
    ("NO_PROMPT", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
];

/// Why a sign-in status command gave no output to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusFailure {
    /// The program is not there.
    Missing,
    /// The program is there but could not be started.
    NotStarted,
    /// It overran its deadline or could not be waited for.
    Unanswered,
}

/// The sign-in status command for `args`: run in the neutral temporary folder, never a workspace, from an empty
/// environment with only [`STATUS_ALLOWED_VARIABLES`] passed back and [`STATUS_SET_VARIABLES`] set.
pub(crate) fn status_command(program: &Path, args: &[&str]) -> Command {
    let mut command = massorca_process::command(program);
    command.args(args).current_dir(std::env::temp_dir());
    status_environment(&mut command);
    command.stdin(Stdio::null());
    command
}

/// Replaces whatever environment `command` would pass with the status environment: nothing inherited but the allowed
/// variables, then the fixed settings.
pub(crate) fn status_environment(command: &mut Command) {
    command.env_clear();
    for name in STATUS_ALLOWED_VARIABLES {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for (name, value) in STATUS_SET_VARIABLES {
        command.env(name, value);
    }
}

/// Runs a sign-in status command and waits at most `timeout`.
pub(crate) fn run_status(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<Run, StatusFailure> {
    run_status_command(status_command(program, args), timeout)
}

/// Runs a prepared sign-in status command, such as one that also carries an account's token (decision 0262).
pub(crate) fn run_status_command(
    mut command: Command,
    timeout: Duration,
) -> Result<Run, StatusFailure> {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => StatusFailure::Missing,
            _ => StatusFailure::NotStarted,
        })?;
    finish(child, timeout).map_err(|_| StatusFailure::Unanswered)
}

/// The command for `args` in `dir`. The tokens and the variables that redirect the tool are removed from its
/// environment, so the host's own login answers and nothing points it elsewhere; prompts and update checks are off.
/// `GH_CONFIG_DIR` and `GLAB_CONFIG_DIR` stay, because the tools need them to find the user's login.
pub(crate) fn command(
    program: &Path,
    dir: &Path,
    args: &[&str],
    account: Option<&GhAccountToken>,
) -> Command {
    let mut command = massorca_process::command(program);
    command.args(args).current_dir(dir);
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    // A project's own account (decision 0262) is set after the removal, so it alone answers.
    if let Some(account) = account {
        account.apply_to_gh(&mut command);
    }
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_PROMPT", "1")
        .stdin(Stdio::null());
    command
}

/// Runs the command and waits at most `timeout`; a command that overruns is killed and reported as unavailable.
pub(crate) fn run(
    program: &Path,
    dir: &Path,
    args: &[&str],
    timeout: Duration,
    account: Option<&GhAccountToken>,
) -> Result<Run, ReviewError> {
    let child = command(program, dir, args, account)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ReviewError::CliMissing,
            _ => ReviewError::Unavailable("the provider's command could not start".to_owned()),
        })?;
    finish(child, timeout)
}

/// Collects a started command's output and exit, killing it when it overruns `timeout`.
fn finish(mut child: Child, timeout: Duration) -> Result<Run, ReviewError> {
    let stdout = child.stdout.take().map(read_on_thread);
    let stderr = child.stderr.take().map(read_on_thread);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ReviewError::Unavailable(
                    "the provider did not answer in time".to_owned(),
                ));
            }
            Ok(None) => thread::sleep(POLL),
            Err(_) => {
                return Err(ReviewError::Unavailable(
                    "the provider's command could not be waited for".to_owned(),
                ));
            }
        }
    };
    Ok(Run {
        code: status.code(),
        stdout: collect(stdout, deadline)?,
        stderr: collect(stderr, deadline)?,
    })
}

/// Reads the pipe on its own thread and sends the text when the pipe ends.
fn read_on_thread<R: Read + Send + 'static>(pipe: R) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.take(MAX_OUTPUT).read_to_end(&mut bytes);
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}

/// Waits for a reader's text until `deadline`. A pipe still open then (a grandchild holds it) is abandoned, and the call
/// answers unavailable rather than waiting without bound.
pub(crate) fn collect(
    reader: Option<Receiver<String>>,
    deadline: Instant,
) -> Result<String, ReviewError> {
    let Some(reader) = reader else {
        return Ok(String::new());
    };
    match reader.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(text) => Ok(text),
        Err(RecvTimeoutError::Disconnected) => Ok(String::new()),
        Err(RecvTimeoutError::Timeout) => Err(ReviewError::Unavailable(
            "the provider did not answer in time".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::path::Path;

    use std::time::{Duration, Instant};

    use super::{
        STATUS_ALLOWED_VARIABLES, STATUS_SET_VARIABLES, collect, command, status_command,
        status_environment,
    };
    use crate::error::ReviewError;

    #[test]
    fn the_provider_tokens_are_removed_from_the_child_environment_and_never_set() {
        let command = command(Path::new("gh"), Path::new("."), &["pr", "list"], None);
        let envs: Vec<(OsString, Option<OsString>)> = command
            .get_envs()
            .map(|(name, value)| (name.to_owned(), value.map(OsString::from)))
            .collect();
        for token in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GH_HOST",
            "GH_REPO",
            "GH_DEBUG",
            "GITLAB_TOKEN",
            "GITLAB_ACCESS_TOKEN",
            "OAUTH_TOKEN",
            "GITLAB_HOST",
            "GL_HOST",
        ] {
            assert!(
                envs.iter()
                    .any(|(name, value)| name == OsStr::new(token) && value.is_none()),
                "{token} must be removed: {envs:?}"
            );
        }
    }

    #[test]
    fn a_reader_still_open_at_the_deadline_is_abandoned_not_waited_for() {
        let (_sender, receiver) = std::sync::mpsc::channel::<String>();
        let started = Instant::now();
        let error = collect(Some(receiver), Instant::now() + Duration::from_millis(50))
            .expect_err("a pipe held open past the deadline times out");
        assert!(matches!(error, ReviewError::Unavailable(_)), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_command_takes_its_arguments_as_an_argv_vector() {
        let command = command(
            Path::new("gh"),
            Path::new("."),
            &["pr", "list", "--head", "a b"],
            None,
        );
        let args: Vec<&OsStr> = command.get_args().collect();
        assert_eq!(args, ["pr", "list", "--head", "a b"]);
    }

    #[test]
    fn the_status_environment_drops_a_forbidden_variable_set_on_the_builder() {
        let mut command = massorca_process::command("glab");
        for forbidden in [
            "CI_JOB_TOKEN",
            "GLAB_ENABLE_CI_AUTOLOGIN",
            "GITLAB_TOKEN",
            "GH_TOKEN",
            "FORCE_COLOR",
        ] {
            command.env(forbidden, "set-by-the-test");
        }

        status_environment(&mut command);

        let envs: Vec<(OsString, Option<OsString>)> = command
            .get_envs()
            .map(|(name, value)| (name.to_owned(), value.map(OsString::from)))
            .collect();
        for (name, value) in &envs {
            let name = name.to_string_lossy();
            assert_ne!(
                value.as_deref(),
                Some(OsStr::new("set-by-the-test")),
                "{name} survived"
            );
            assert!(
                STATUS_ALLOWED_VARIABLES.contains(&&*name)
                    || STATUS_SET_VARIABLES.iter().any(|(set, _)| *set == &*name),
                "{name} is not on the allowlist"
            );
        }
        for (name, value) in STATUS_SET_VARIABLES {
            assert!(
                envs.iter().any(|(set, set_value)| set == OsStr::new(name)
                    && set_value.as_deref() == Some(OsStr::new(value))),
                "{name} must be set: {envs:?}"
            );
        }
    }

    #[test]
    fn the_status_command_runs_in_the_temporary_folder_with_the_status_environment() {
        let command = status_command(Path::new("gh"), &["auth", "status"]);
        assert_eq!(
            command.get_current_dir(),
            Some(std::env::temp_dir().as_path())
        );
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == OsStr::new("NO_COLOR") && value.is_some())
        );
        assert!(
            !command
                .get_envs()
                .any(|(name, value)| name == OsStr::new("CI_JOB_TOKEN") && value.is_some())
        );
    }

    #[test]
    fn the_review_runner_also_removes_the_new_names() {
        let command = command(Path::new("gh"), Path::new("."), &["pr", "list"], None);
        for name in [
            "CI_JOB_TOKEN",
            "GLAB_ENABLE_CI_AUTOLOGIN",
            "FORCE_HYPERLINKS",
        ] {
            assert!(
                command
                    .get_envs()
                    .any(|(set, value)| set == OsStr::new(name) && value.is_none()),
                "{name} must be removed"
            );
        }
    }
}
