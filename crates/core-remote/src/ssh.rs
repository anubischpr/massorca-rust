//! Runs commands on a remote host with the system OpenSSH client (decision 0044).

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

use crate::process::{self, CaptureError, StderrTo};
use crate::ssh_askpass::{ENDPOINT_ENV, NONCE_ENV};
use crate::ssh_program::resolve_ssh;
use crate::ssh_prompt::PromptSetup;
use crate::ssh_prompt_broker::{PromptBroker, PromptWiring};

/// One remote command may run this long before its ssh process is stopped.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);
/// The stderr of a failed interactive ssh: it went to the terminal, so the error points there.
const INTERACTIVE_STDERR: &str = "ssh printed its reason above";
/// OpenSSH exits with 255 when its own connection or authentication fails.
pub(crate) const SSH_OWN_FAILURE: i32 = 255;

/// Runs one command through the remote login shell. The real implementation spawns `ssh`.
pub trait RemoteShell {
    /// Runs `command` on the host, piping `stdin` to it when given.
    fn run(&self, command: &str, stdin: Option<&[u8]>) -> Result<RemoteOutput, SshError>;
}

/// What a remote command printed and how it exited. `status` is -1 when ssh was stopped by a signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteOutput {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// How an ssh run may reach the user (decision 0137).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SshMode {
    /// `BatchMode=yes`: ssh never asks and fails at once; its stderr is captured for the error.
    #[default]
    Batch,
    /// No `BatchMode`: ssh's stderr is this process's, so a touch notice or prompt reaches the terminal, and ssh reads
    /// the answer from the terminal itself, not from the piped stdin.
    Interactive,
}

/// The options a mode puts before the caller's own. Neither names an authentication method, so the user's config
/// decides between keys, security keys, GSSAPI and passwords.
pub fn mode_options(mode: SshMode) -> &'static [&'static str] {
    match mode {
        SshMode::Batch => &["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"],
        SshMode::Interactive => &["-o", "ConnectTimeout=15"],
    }
}

/// A host reached with the system `ssh`, so the user's config, agent and host-key policy apply. Batch mode unless
/// `with_mode` says otherwise.
#[derive(Debug)]
pub struct SystemSsh {
    destination: String,
    extra_args: Vec<String>,
    program: PathBuf,
    mode: SshMode,
    /// Who answers this run's prompts. Used only by an interactive run (decision 0139).
    prompts: Option<PromptSetup>,
}

/// Why a remote command could not complete.
#[derive(Debug, Error)]
pub enum SshError {
    #[error(
        "OpenSSH (ssh) was not found on this computer; install OpenSSH or set MASSORCA_SSH to its absolute path"
    )]
    NotFound,
    #[error("could not run ssh: {0}")]
    Spawn(#[source] io::Error),
    #[error("ssh failed with exit status {status}: {stderr}")]
    Failed { status: i32, stderr: String },
    #[error("{0}")]
    Refused(String),
    #[error("ssh did not finish within {} s and was stopped", .0.as_secs())]
    TimedOut(Duration),
}

impl SystemSsh {
    /// Targets `destination` (`[user@]host`) with extra `ssh` options, such as `-p 2222`.
    pub fn new(destination: &str, extra_args: Vec<String>) -> Result<Self, SshError> {
        check_destination(destination)?;
        let program = resolve_ssh()?.program;
        Ok(Self {
            destination: destination.to_owned(),
            extra_args,
            program,
            mode: SshMode::Batch,
            prompts: None,
        })
    }

    /// The same host, reached through `program` rather than the resolved ssh. A stand-in ssh in tests uses it;
    /// production code resolves the program with `new`.
    pub fn with_program(
        destination: &str,
        extra_args: Vec<String>,
        program: PathBuf,
    ) -> Result<Self, SshError> {
        check_destination(destination)?;
        Ok(Self {
            destination: destination.to_owned(),
            extra_args,
            program,
            mode: SshMode::Batch,
            prompts: None,
        })
    }

    /// The same host, run in `mode`.
    #[must_use]
    pub fn with_mode(mut self, mode: SshMode) -> Self {
        self.mode = mode;
        self
    }

    /// The same host, with `setup` answering its prompts. Only an interactive run uses it; `None` keeps the user's own
    /// `SSH_ASKPASS`, if any, and lets ssh ask on the terminal.
    #[must_use]
    pub fn with_prompts(mut self, setup: Option<PromptSetup>) -> Self {
        self.prompts = setup;
        self
    }

    /// The mode's options, the caller's options, then `--`. It must come before the destination:
    /// POSIX getopt stops at the first operand, so a later `--` would reach the remote shell.
    fn arguments<'a>(&'a self, command: &'a str) -> Vec<&'a str> {
        let mut args = mode_options(self.mode).to_vec();
        args.extend(self.extra_args.iter().map(String::as_str));
        args.extend(["--", self.destination.as_str(), command]);
        args
    }
}

impl RemoteShell for SystemSsh {
    fn run(&self, command: &str, stdin: Option<&[u8]>) -> Result<RemoteOutput, SshError> {
        // The broker lives as long as this ssh run: its endpoint and nonce are gone when the run ends (decision 0139).
        let broker = match (self.mode, &self.prompts) {
            (SshMode::Interactive, Some(setup)) => {
                Some(PromptBroker::start(setup).map_err(broker_failure)?)
            }
            _ => None,
        };
        // An interactive ssh shares this console on Windows: a hidden one of its own would swallow its prompts.
        let (mut ssh_command, stderr_to) = match self.mode {
            SshMode::Batch => (massorca_process::command(&self.program), StderrTo::Capture),
            SshMode::Interactive => {
                let mut ssh_command = massorca_process::command_sharing_console(&self.program);
                interactive_prompt_wiring(
                    &mut ssh_command,
                    broker.as_ref().map(PromptBroker::wiring),
                );
                (ssh_command, StderrTo::Terminal)
            }
        };
        ssh_command.args(self.arguments(command));
        let captured = process::run_captured_with(ssh_command, stdin, COMMAND_TIMEOUT, stderr_to)
            .map_err(|err| match err {
            CaptureError::Spawn(err) | CaptureError::Wait(err) => SshError::Spawn(err),
            CaptureError::TimedOut => SshError::TimedOut(COMMAND_TIMEOUT),
        })?;
        let status = captured.status.code().unwrap_or(-1);
        if status == SSH_OWN_FAILURE {
            let stderr = match self.mode {
                SshMode::Batch => process::excerpt(&captured.stderr),
                SshMode::Interactive => INTERACTIVE_STDERR.to_owned(),
            };
            return Err(SshError::Failed { status, stderr });
        }
        Ok(RemoteOutput {
            status,
            stdout: captured.stdout,
            stderr: captured.stderr,
        })
    }
}

/// The one seam where an interactive ssh's prompts are wired (decisions 0137 and 0139). With no broker, nothing changes:
/// the user's own `SSH_ASKPASS` and `SSH_ASKPASS_REQUIRE`, if any, pass through, and OpenSSH asks on the terminal. With
/// a broker, ssh runs the `massorca` helper as its askpass program, forced on, and the helper finds the run's endpoint
/// and nonce in the environment. The nonce is an environment value only: never an argument, never logged.
pub fn interactive_prompt_wiring(
    command: &mut std::process::Command,
    wiring: Option<&PromptWiring>,
) {
    let Some(wiring) = wiring else {
        return;
    };
    command
        .env("SSH_ASKPASS", &wiring.helper)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env(ENDPOINT_ENV, &wiring.endpoint)
        .env(NONCE_ENV, wiring.nonce.as_str());
}

/// Why a broker could not be started, as the run's error. Its text names no secret.
fn broker_failure(error: crate::ssh_askpass::AskpassError) -> SshError {
    SshError::Spawn(io::Error::other(error.to_string()))
}

/// The arguments of `ssh -W <forward> <destination>`, OpenSSH's stdio forward, which a client dials a paired host
/// through (decision 0133): batch mode, the route's own options such as `-J bastion`, then the forward. `-W` implies
/// no TTY, no remote command and no other forwardings. Each value stays one argument, so no shell reads it.
pub fn stdio_forward_arguments(
    destination: &str,
    extra_args: &[String],
    forward: &str,
) -> Result<Vec<String>, SshError> {
    stdio_forward_arguments_in(SshMode::Batch, destination, extra_args, forward)
}

/// As [`stdio_forward_arguments`], in `mode`: [`SshMode::Interactive`] omits `BatchMode=yes` so `SSH_ASKPASS` can
/// answer prompts on demand during a route dial (decision 0139).
pub fn stdio_forward_arguments_in(
    mode: SshMode,
    destination: &str,
    extra_args: &[String],
    forward: &str,
) -> Result<Vec<String>, SshError> {
    check_destination(destination)?;
    check_forward(forward)?;
    check_route_options(extra_args)?;
    let mut args: Vec<String> = mode_options(mode)
        .iter()
        .map(|option| (*option).to_owned())
        .collect();
    args.extend(extra_args.iter().cloned());
    args.extend([
        "-W".to_owned(),
        forward.to_owned(),
        "--".to_owned(),
        destination.to_owned(),
    ]);
    Ok(args)
}

/// The `ssh` a client dials a host through: the same program `SystemSsh` runs (decision 0135).
pub fn find_system_ssh() -> Result<PathBuf, SshError> {
    Ok(resolve_ssh()?.program)
}

/// ssh options that take a value, so the next argument, or the rest of a cluster, is that value.
const SSH_OPTIONS_WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";

/// Refuses route options that would leave ssh running after the connection ends: `-f`, alone or in a cluster such as
/// `-fN`, and `-o ForkAfterAuthentication`.
pub fn check_route_options(extra_args: &[String]) -> Result<(), SshError> {
    let refused = |what: &str| {
        Err(SshError::Refused(format!(
            "the ssh option {what} would keep ssh running after the connection ends"
        )))
    };
    let mut value_of: Option<char> = None;
    for arg in extra_args {
        if let Some(option) = value_of.take() {
            if option == 'o' && forks(arg) {
                return refused(arg);
            }
            continue;
        }
        let Some(cluster) = arg.strip_prefix('-').filter(|rest| !rest.starts_with('-')) else {
            continue;
        };
        for (at, letter) in cluster.char_indices() {
            if letter == 'f' {
                return refused(arg);
            }
            if SSH_OPTIONS_WITH_VALUE.contains(letter) {
                let value = &cluster[at + letter.len_utf8()..];
                if value.is_empty() {
                    value_of = Some(letter);
                } else if letter == 'o' && forks(value) {
                    return refused(arg);
                }
                break;
            }
        }
    }
    Ok(())
}

/// Whether an `-o` value turns on `ForkAfterAuthentication`; ssh reads option names in any case.
fn forks(value: &str) -> bool {
    value
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("forkafterauthentication")
}

/// Names the ssh program of `find_system_ssh`.
pub const SSH_PROGRAM_ENV: &str = "MASSORCA_SSH";

/// Quotes `value` as one POSIX shell word, so the remote shell reads it literally.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Refuses what ssh could read as an option or split into several arguments.
fn check_destination(destination: &str) -> Result<(), SshError> {
    if destination.is_empty() {
        return Err(SshError::Refused("the destination is empty".to_owned()));
    }
    if destination.starts_with('-') {
        return Err(SshError::Refused(format!(
            "the destination {destination:?} must not start with '-'"
        )));
    }
    if destination
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(SshError::Refused(format!(
            "the destination {destination:?} contains a space or a control character"
        )));
    }
    Ok(())
}

/// Refuses a forward that is not one `host:port` word ssh would read as such.
fn check_forward(forward: &str) -> Result<(), SshError> {
    let well_formed = !forward.starts_with('-')
        && !forward.chars().any(|c| c.is_whitespace() || c.is_control())
        && forward
            .rsplit_once(':')
            .is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok());
    if well_formed {
        Ok(())
    } else {
        Err(SshError::Refused(format!(
            "the forward {forward:?} is not host:port"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_mode_then_extra_options_then_the_destination_and_the_command() {
        let ssh = SystemSsh {
            destination: "deploy@203.0.113.7".to_owned(),
            extra_args: vec!["-p".to_owned(), "2222".to_owned()],
            program: PathBuf::from("ssh"),
            mode: SshMode::Batch,
            prompts: None,
        };
        assert_eq!(
            ssh.arguments("uname -sm"),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-p",
                "2222",
                "--",
                "deploy@203.0.113.7",
                "uname -sm",
            ]
        );
    }

    #[test]
    fn interactive_mode_drops_batch_mode_and_keeps_the_timeout_and_the_options() {
        let ssh = SystemSsh {
            destination: "deploy@203.0.113.7".to_owned(),
            extra_args: vec!["-p".to_owned(), "2222".to_owned()],
            program: PathBuf::from("ssh"),
            mode: SshMode::Batch,
            prompts: None,
        }
        .with_mode(SshMode::Interactive);
        assert_eq!(
            ssh.arguments("uname -sm"),
            [
                "-o",
                "ConnectTimeout=15",
                "-p",
                "2222",
                "--",
                "deploy@203.0.113.7",
                "uname -sm",
            ]
        );
    }

    #[test]
    fn no_mode_names_an_authentication_method_so_gssapi_and_security_keys_stay_the_configs() {
        let forward_batch =
            stdio_forward_arguments("vps", &[], "127.0.0.1:7347").expect("a batch route");
        let forward_interactive =
            stdio_forward_arguments_in(SshMode::Interactive, "vps", &[], "127.0.0.1:7347")
                .expect("an interactive route");
        let lists = [
            mode_options(SshMode::Batch).to_vec(),
            mode_options(SshMode::Interactive).to_vec(),
            forward_batch.iter().map(String::as_str).collect(),
            forward_interactive.iter().map(String::as_str).collect(),
        ];
        for args in lists {
            for arg in &args {
                let lower = arg.to_ascii_lowercase();
                for refused in [
                    "preferredauthentications",
                    "gssapi",
                    "pubkeyauthentication",
                    "passwordauthentication",
                    "securitykeyprovider",
                    "identitiesonly",
                ] {
                    assert!(!lower.contains(refused), "{arg} in {args:?}");
                }
            }
        }
    }

    #[test]
    fn a_route_option_that_backgrounds_ssh_is_refused() {
        let owned = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        for args in [
            &["-f"][..],
            &["-fN"],
            &["-Nf"],
            &["-4", "-f"],
            &["-o", "ForkAfterAuthentication=yes"],
            &["-oforkafterauthentication yes"],
        ] {
            assert!(
                matches!(check_route_options(&owned(args)), Err(SshError::Refused(_))),
                "{args:?}"
            );
            assert!(
                stdio_forward_arguments("vps", &owned(args), "127.0.0.1:7347").is_err(),
                "{args:?}"
            );
        }
        for args in [
            &["-J", "f"][..],
            &["-p", "2222"],
            &["-i", "/home/f/key"],
            &["-vv", "-4"],
            &["-o", "User=f"],
        ] {
            assert!(check_route_options(&owned(args)).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn a_stdio_forward_is_batch_mode_then_the_route_options_then_the_forward_and_the_destination() {
        let route_args = ["-J", "bastion", "-o", "User=$(id) x"].map(str::to_owned);
        let args =
            stdio_forward_arguments("deploy@vps.example.ts.net", &route_args, "100.64.0.10:7347")
                .expect("a valid route");
        assert_eq!(
            args,
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-J",
                "bastion",
                "-o",
                "User=$(id) x",
                "-W",
                "100.64.0.10:7347",
                "--",
                "deploy@vps.example.ts.net",
            ],
            "every value stays one argument, unquoted and unexpanded"
        );
        let bracketed = stdio_forward_arguments("vps", &[], "[::1]:7347").expect("an IPv6 forward");
        assert_eq!(bracketed[bracketed.len() - 3], "[::1]:7347");
    }

    #[test]
    fn an_interactive_stdio_forward_omits_batch_mode_and_keeps_the_timeout_and_options() {
        let route_args = ["-J", "bastion"].map(str::to_owned);
        let args = stdio_forward_arguments_in(
            SshMode::Interactive,
            "deploy@vps.example.ts.net",
            &route_args,
            "100.64.0.10:7347",
        )
        .expect("a valid interactive route");
        assert_eq!(
            args,
            [
                "-o",
                "ConnectTimeout=15",
                "-J",
                "bastion",
                "-W",
                "100.64.0.10:7347",
                "--",
                "deploy@vps.example.ts.net",
            ]
        );
    }

    #[test]
    fn a_destination_or_forward_ssh_could_misread_is_refused() {
        for destination in ["", "-oProxyCommand=evil", "vps extra", "vps\tx"] {
            assert!(
                matches!(
                    stdio_forward_arguments(destination, &[], "127.0.0.1:7347"),
                    Err(SshError::Refused(_))
                ),
                "{destination:?}"
            );
        }
        for forward in [
            "",
            "-W",
            "127.0.0.1",
            "127.0.0.1:port",
            ":7347",
            "a b:7347",
            "127.0.0.1:99999",
        ] {
            assert!(
                matches!(
                    stdio_forward_arguments("vps", &[], forward),
                    Err(SshError::Refused(_))
                ),
                "{forward:?}"
            );
        }
    }

    #[test]
    fn with_no_broker_the_environment_is_left_as_the_user_has_it() {
        let mut command = massorca_process::command("ssh");
        interactive_prompt_wiring(&mut command, None);
        assert!(
            command.get_envs().next().is_none(),
            "nothing is set, so the user's own SSH_ASKPASS passes through"
        );
    }

    #[test]
    fn with_a_broker_ssh_runs_the_helper_forced_on_and_the_nonce_is_never_an_argument() {
        let wiring = PromptWiring {
            helper: PathBuf::from("/opt/massorca/bin/massorca"),
            endpoint: "/tmp/massorca-askpass-0123/prompt.sock".to_owned(),
            nonce: zeroize::Zeroizing::new("0123456789abcdef0123456789abcdef".to_owned()),
        };
        let mut command = massorca_process::command("ssh");
        interactive_prompt_wiring(&mut command, Some(&wiring));
        let envs: std::collections::HashMap<String, String> = command
            .get_envs()
            .filter_map(|(name, value)| {
                Some((
                    name.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        let value = |name: &str| envs.get(name).map(String::as_str).map(str::to_owned);
        assert_eq!(
            value("SSH_ASKPASS").as_deref(),
            Some("/opt/massorca/bin/massorca")
        );
        assert_eq!(value("SSH_ASKPASS_REQUIRE").as_deref(), Some("force"));
        assert_eq!(value(ENDPOINT_ENV), Some(wiring.endpoint.clone()));
        assert_eq!(value(NONCE_ENV).as_deref(), Some(wiring.nonce.as_str()));
        assert!(
            command.get_args().next().is_none(),
            "the nonce is an environment value, never an argument"
        );
    }

    #[cfg(unix)]
    mod with_fake_ssh {
        use super::*;
        use massorca_process::test_executable::write_executable;
        use std::path::Path;

        /// A stand-in `ssh`: prints its arguments, fails on demand, then echoes stdin.
        fn fake_ssh(dir: &Path) -> PathBuf {
            let path = dir.join("ssh");
            let script = r#"#!/bin/sh
printf 'args:'
for arg in "$@"; do printf ' [%s]' "$arg"; done
printf '\n'
case "$*" in
  *FAIL255*) echo boom >&2; exit 255 ;;
  *EXIT3*) exit 3 ;;
esac
cat
"#;
            write_executable(&path, script);
            path
        }

        fn ssh_with(dir: &Path) -> SystemSsh {
            SystemSsh {
                destination: "vps".to_owned(),
                extra_args: Vec::new(),
                program: fake_ssh(dir),
                mode: SshMode::Batch,
                prompts: None,
            }
        }

        #[test]
        fn an_interactive_failure_points_at_the_terminal_instead_of_capturing_stderr() {
            let dir = tempfile::tempdir().expect("temp dir");
            let ssh = ssh_with(dir.path()).with_mode(SshMode::Interactive);
            match ssh.run("FAIL255 now", None) {
                Err(SshError::Failed { status, stderr }) => {
                    assert_eq!(status, 255);
                    assert_eq!(stderr, INTERACTIVE_STDERR);
                }
                other => panic!("expected an ssh failure, got {other:?}"),
            }
            let output = ssh
                .run("cat > file", Some(b"x"))
                .expect("the fake ssh runs");
            assert!(
                output
                    .stdout
                    .starts_with(b"args: [-o] [ConnectTimeout=15] [--] [vps]"),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(output.stderr.is_empty(), "stderr is the terminal's");
        }

        #[test]
        fn arguments_arrive_as_given_and_stdin_reaches_the_command() {
            let dir = tempfile::tempdir().expect("temp dir");
            let input: Vec<u8> = (0..2_000_000_u32).map(|i| (i % 251) as u8).collect();
            let output = ssh_with(dir.path())
                .run("cat > file", Some(&input))
                .expect("the fake ssh runs");
            assert_eq!(output.status, 0);
            let header =
                b"args: [-o] [BatchMode=yes] [-o] [ConnectTimeout=15] [--] [vps] [cat > file]\n";
            assert!(output.stdout.starts_with(header), "unexpected arguments");
            assert!(
                output.stdout[header.len()..] == input[..],
                "stdin was not echoed back"
            );
        }

        #[test]
        fn exit_255_is_an_ssh_failure_with_its_error_text() {
            let dir = tempfile::tempdir().expect("temp dir");
            match ssh_with(dir.path()).run("FAIL255 now", None) {
                Err(SshError::Failed { status, stderr }) => {
                    assert_eq!(status, 255);
                    assert_eq!(stderr, "boom");
                }
                other => panic!("expected an ssh failure, got {other:?}"),
            }
        }

        #[test]
        fn other_exit_codes_come_back_as_the_remote_status() {
            let dir = tempfile::tempdir().expect("temp dir");
            let output = ssh_with(dir.path())
                .run("EXIT3", None)
                .expect("the fake ssh runs");
            assert_eq!(output.status, 3);
        }
    }
}
