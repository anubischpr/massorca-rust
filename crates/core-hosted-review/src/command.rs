//! Runs the provider's command through `massorca_process`, with argv only, a deadline, and no provider token passed.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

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
pub(crate) const REMOVED_VARIABLES: [&str; 15] = [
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
];

/// The command for `args` in `dir`. The tokens and the variables that redirect the tool are removed from its
/// environment, so the host's own login answers and nothing points it elsewhere; prompts and update checks are off.
/// `GH_CONFIG_DIR` and `GLAB_CONFIG_DIR` stay, because the tools need them to find the user's login.
pub(crate) fn command(program: &Path, dir: &Path, args: &[&str]) -> Command {
    let mut command = massorca_process::command(program);
    command.args(args).current_dir(dir);
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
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
) -> Result<Run, ReviewError> {
    let mut child = command(program, dir, args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ReviewError::CliMissing,
            _ => ReviewError::Unavailable("the provider's command could not start".to_owned()),
        })?;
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

    use super::{collect, command};
    use crate::error::ReviewError;

    #[test]
    fn the_provider_tokens_are_removed_from_the_child_environment_and_never_set() {
        let command = command(Path::new("gh"), Path::new("."), &["pr", "list"]);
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
        );
        let args: Vec<&OsStr> = command.get_args().collect();
        assert_eq!(args, ["pr", "list", "--head", "a b"]);
    }
}
