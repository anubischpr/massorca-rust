//! The askpass path of `host add-ssh --interactive` (decision 0139), end to end. The fake ssh asks each prompt through
//! SSH_ASKPASS, the `massorca` binary answers through the run's broker, and a scripted answerer plays the terminal.
//! Only fake programs and throwaway folders are used: no real ssh, key, agent, known_hosts or config is read.

mod harness;

use std::collections::VecDeque;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harness::{
    ChildGuard, Sandbox, eventually, execute, execute_with_stdin, massorca_in, single_document,
    with_json,
};
use massorca_client::{Client, ClientError, Hosts, RouteDialOptions, SshRoute};
use massorca_core_remote::ssh::{RemoteOutput, RemoteShell, SshMode, SystemSsh};
use massorca_core_remote::ssh_askpass::{ENDPOINT_ENV, NONCE_ENV};
use massorca_core_remote::ssh_prompt::{
    AnswerCancel, AnswerError, MAX_PROMPT_CHARS, Prompt, PromptAnswerer, PromptKind, PromptSetup,
};
use massorca_core_remote::ssh_prompt_broker::PromptBroker;
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::devices::{self, WhoAmI};
use massorca_protocol::pairing::Offer;
use serde_json::Value;
use tempfile::TempDir;
use zeroize::Zeroizing;

/// The `massorca` binary under test: the one ssh runs as its askpass program.
const MASSORCA: &str = env!("CARGO_BIN_EXE_massorca");
/// A stand-in secret. It must never reach argv, the environment or the log.
const SECRET: &str = "test-only-passphrase-7f3a";
const PASSWORD_PROMPT: &str = "Password for askpass@vps: ";
const HOST_KEY_PROMPT: &str =
    "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
const CONFIRM_PROMPT: &str = "Allow use of key deploy@vps?";
const TOUCH_NOTICE: &str = "Confirm user presence for key ED25519-SK SHA256:placeholder";

/// Answers from a script and records each prompt, as the terminal would show it, and each notice shown.
struct Scripted {
    replies: Mutex<VecDeque<Result<String, AnswerError>>>,
    asked: Mutex<Vec<Prompt>>,
    noticed: Mutex<Vec<Prompt>>,
}

impl Scripted {
    fn new(replies: Vec<Result<&str, AnswerError>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(
                replies
                    .into_iter()
                    .map(|reply| reply.map(str::to_owned))
                    .collect(),
            ),
            asked: Mutex::new(Vec::new()),
            noticed: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self) -> Vec<Prompt> {
        self.asked.lock().expect("the record").clone()
    }

    fn noticed(&self) -> Vec<Prompt> {
        self.noticed.lock().expect("the record").clone()
    }
}

impl PromptAnswerer for Scripted {
    fn notify(&self, prompt: &Prompt) {
        self.noticed
            .lock()
            .expect("the record")
            .push(prompt.clone());
    }

    fn answer(
        &self,
        prompt: &Prompt,
        _cancel: &AnswerCancel,
    ) -> Result<Zeroizing<String>, AnswerError> {
        self.asked.lock().expect("the record").push(prompt.clone());
        let reply = self
            .replies
            .lock()
            .expect("the script")
            .pop_front()
            .unwrap_or(Err(AnswerError::Declined));
        reply.map(Zeroizing::new)
    }
}

/// Throwaway folders and the fake ssh that `MASSORCA_SSH` names. The fake appends to `log` when it runs.
struct Throwaway {
    _temp: TempDir,
    home: PathBuf,
    path_dir: PathBuf,
    program: PathBuf,
    log: PathBuf,
}

impl Throwaway {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let home = temp.path().join("home");
        let path_dir = temp.path().join("path");
        fs::create_dir_all(&home).expect("a home");
        fs::create_dir_all(&path_dir).expect("an empty PATH folder");
        let log = temp.path().join("ssh-runs.jsonl");
        Self {
            program: fake_ssh_program(),
            _temp: temp,
            home,
            path_dir,
            log,
        }
    }

    /// `massorca <args>` with this computer's ssh replaced: the fake, an empty PATH and throwaway homes.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = massorca_in(&self.home);
        command
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("PATH", &self.path_dir)
            .env("MASSORCA_SSH", &self.program)
            .env("FAKE_SSH_LOG", &self.log)
            .args(args);
        command
    }

    /// The JSON of every run the fake logged, in order. A run's `args` and askpass `env` are what a test checks.
    fn logged_runs(&self) -> Vec<Value> {
        let Ok(text) = fs::read_to_string(&self.log) else {
            return Vec::new();
        };
        text.lines()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .collect()
    }
}

/// The example `massorca-fake-ssh`, built on demand the way `host_ssh_info.rs` does it.
fn fake_ssh_program() -> PathBuf {
    let test_binary = std::env::current_exe().expect("the test binary");
    let program = test_binary
        .parent()
        .and_then(Path::parent)
        .expect("the profile folder")
        .join("examples")
        .join(format!("massorca-fake-ssh{}", std::env::consts::EXE_SUFFIX));
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        if program.is_file() {
            return;
        }
        let status = massorca_process::command(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "-p",
                "massorca-cli",
                "--example",
                "massorca-fake-ssh",
            ])
            .status()
            .expect("cargo runs");
        assert!(status.success(), "the fake ssh example builds");
    });
    program
}

/// Runs one interactive ssh step through the fake, which asks `prompts` through SSH_ASKPASS with no prompt type, as
/// ssh asks for a secret, with `answerer` as the terminal. The fake logs the run to this fixture's log.
fn askpass_run(fixture: &Throwaway, answerer: &Arc<Scripted>, prompts: &[&str]) -> RemoteOutput {
    let typed: Vec<(Option<&str>, &str)> = prompts.iter().map(|prompt| (None, *prompt)).collect();
    typed_askpass_run(fixture, answerer, &typed)
}

/// As `askpass_run`, with the `SSH_ASKPASS_PROMPT` the fake sets for each prompt, as real ssh does.
fn typed_askpass_run(
    fixture: &Throwaway,
    answerer: &Arc<Scripted>,
    prompts: &[(Option<&str>, &str)],
) -> RemoteOutput {
    let mut extra = vec![format!("--fake-ssh-log={}", fixture.log.display())];
    for (prompt_type, prompt) in prompts {
        if let Some(prompt_type) = prompt_type {
            extra.push(format!("--fake-prompt-type={prompt_type}"));
        }
        extra.push(format!("--fake-prompt={prompt}"));
    }
    let setup = PromptSetup {
        helper: PathBuf::from(MASSORCA),
        answerer: Arc::clone(answerer) as Arc<dyn PromptAnswerer>,
    };
    SystemSsh::with_program("askpass@vps", extra, fixture.program.clone())
        .expect("a destination")
        .with_mode(SshMode::Interactive)
        .with_prompts(Some(setup))
        .run("ask", None)
        .expect("the fake ssh runs")
}

/// The `massorca` helper, run the way ssh runs it: the prompt is its only argument, the endpoint and nonce are env.
fn helper(endpoint: &str, nonce: &str, prompt: &str) -> Output {
    massorca_process::command(MASSORCA)
        .arg(prompt)
        .env(ENDPOINT_ENV, endpoint)
        .env(NONCE_ENV, nonce)
        .output()
        .expect("the helper runs")
}

fn stdout_of(output: &RemoteOutput) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn an_unset_prompt_type_asks_for_a_secret_read_without_echo() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok(SECRET)]);
    let output = typed_askpass_run(&fixture, &answerer, &[(None, PASSWORD_PROMPT)]);
    assert_eq!(output.status, 0, "{}", stdout_of(&output));
    assert_eq!(stdout_of(&output), format!("answer: {SECRET}\n"));
    assert_eq!(
        answerer.asked()[0].kind,
        PromptKind::Secret,
        "a secret prompt, which the terminal reads hidden"
    );
}

#[test]
fn a_confirm_question_is_answered_yes_only_for_an_explicit_yes() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("yes")]);
    let output = typed_askpass_run(&fixture, &answerer, &[(Some("confirm"), CONFIRM_PROMPT)]);
    assert_eq!(output.status, 0, "{}", stdout_of(&output));
    assert_eq!(stdout_of(&output), "answer: yes\n");
    assert_eq!(answerer.asked()[0].kind, PromptKind::Confirm);
}

#[test]
fn a_confirm_question_answered_with_enter_is_no_and_the_helper_exits_non_zero() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("")]);
    let output = typed_askpass_run(&fixture, &answerer, &[(Some("confirm"), CONFIRM_PROMPT)]);
    assert_eq!(stdout_of(&output), "refused: exit 1\n", "never a yes");
}

#[test]
fn a_confirm_question_that_fails_or_is_closed_is_no_and_the_helper_exits_non_zero() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![
        Err(AnswerError::TimedOut),
        Err(AnswerError::Declined),
        Err(AnswerError::Failed("the terminal went away".to_owned())),
    ]);
    let confirm = (Some("confirm"), CONFIRM_PROMPT);
    let output = typed_askpass_run(&fixture, &answerer, &[confirm, confirm, confirm]);
    assert_eq!(
        stdout_of(&output),
        "refused: exit 1\n".repeat(3),
        "never a yes"
    );
}

#[test]
fn a_notice_returns_at_once_without_reading_and_is_shown() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("must not be read")]);
    let started = Instant::now();
    let output = typed_askpass_run(&fixture, &answerer, &[(Some("none"), TOUCH_NOTICE)]);
    assert!(started.elapsed() < Duration::from_secs(60), "no waiting");
    assert_eq!(output.status, 0, "{}", stdout_of(&output));
    assert_eq!(stdout_of(&output), "notice: exit 0, 0 stdout bytes\n");
    assert!(answerer.asked().is_empty(), "a notice reads nothing");
    let noticed = answerer.noticed();
    assert_eq!(noticed.len(), 1, "the notice is shown");
    assert_eq!(noticed[0].kind, PromptKind::Notice);
    assert_eq!(noticed[0].text, TOUCH_NOTICE);
}

#[test]
fn an_unknown_prompt_type_is_a_confirm_question_so_enter_is_no() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("")]);
    let output = typed_askpass_run(&fixture, &answerer, &[(Some("future-kind"), "Proceed?")]);
    assert_eq!(stdout_of(&output), "refused: exit 1\n", "never a yes");
    assert_eq!(answerer.asked()[0].kind, PromptKind::Confirm);
}

#[test]
fn a_host_key_prompt_longer_than_the_display_cut_is_still_a_host_key_question() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("")]);
    let long = format!("{}{HOST_KEY_PROMPT}", "a".repeat(MAX_PROMPT_CHARS + 100));
    let output = typed_askpass_run(&fixture, &answerer, &[(None, &long)]);
    assert_eq!(
        stdout_of(&output),
        "answer: no\n",
        "Enter is no, never a secret"
    );
    let asked = answerer.asked();
    assert_eq!(asked[0].kind, PromptKind::HostKey);
    assert_eq!(
        asked[0].text.chars().count(),
        MAX_PROMPT_CHARS,
        "cut for display"
    );
}

#[test]
fn the_endpoint_variable_with_normal_cli_arguments_runs_the_cli() {
    let fixture = Throwaway::new();
    let mut command = fixture.command(&with_json(&["host", "ssh-info"]));
    command
        .env(
            ENDPOINT_ENV,
            fixture.home.join("massorca-askpass-none.sock"),
        )
        .env(NONCE_ENV, "inherited-by-a-proxy-command");
    let outcome = execute(&mut command).success();
    let document = single_document(&outcome);
    assert_eq!(document["result"]["found"], true, "{document}");
    assert_eq!(fixture.logged_runs().len(), 0, "ssh-info runs nothing");
}

#[test]
fn a_password_is_answered_through_the_broker_and_never_reaches_argv_or_env() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok(SECRET)]);
    let output = askpass_run(&fixture, &answerer, &[PASSWORD_PROMPT]);
    assert_eq!(output.status, 0, "{}", stdout_of(&output));
    assert!(
        stdout_of(&output).contains(&format!("answer: {SECRET}")),
        "the helper answered: {}",
        stdout_of(&output)
    );
    let asked = answerer.asked();
    assert_eq!(asked.len(), 1, "one prompt");
    assert_eq!(asked[0].kind, PromptKind::Secret);
    assert_eq!(asked[0].text, PASSWORD_PROMPT);

    let runs = fixture.logged_runs();
    assert_eq!(runs.len(), 1, "one ssh run: {runs:?}");
    let run = &runs[0];
    assert_eq!(run["env"]["SSH_ASKPASS"], MASSORCA);
    assert_eq!(run["env"]["SSH_ASKPASS_REQUIRE"], "force");
    let nonce = run["env"][NONCE_ENV].as_str().expect("the run has a nonce");
    assert!(!run["args"].to_string().contains(nonce), "no nonce on argv");
    assert!(
        !run["args"].to_string().contains(SECRET),
        "no secret on argv"
    );
    assert!(!run["env"].to_string().contains(SECRET), "no secret in env");
    let log = fs::read_to_string(&fixture.log).expect("the log");
    assert!(!log.contains(SECRET), "no secret in the log");
}

#[test]
fn a_host_key_question_is_answered_no_when_the_user_only_presses_enter() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("")]);
    let output = askpass_run(&fixture, &answerer, &[HOST_KEY_PROMPT]);
    assert_eq!(output.status, 0, "{}", stdout_of(&output));
    assert!(
        stdout_of(&output).contains("answer: no\n"),
        "{}",
        stdout_of(&output)
    );
    assert_eq!(answerer.asked()[0].kind, PromptKind::HostKey);
}

#[test]
fn a_host_key_question_is_answered_yes_only_when_the_user_types_yes() {
    let fixture = Throwaway::new();
    let answerer = Scripted::new(vec![Ok("yes")]);
    let output = askpass_run(&fixture, &answerer, &[HOST_KEY_PROMPT]);
    assert_eq!(output.status, 0, "{}", stdout_of(&output));
    assert!(
        stdout_of(&output).contains("answer: yes\n"),
        "{}",
        stdout_of(&output)
    );
}

#[test]
fn the_helper_is_refused_a_wrong_nonce_and_answers_only_the_run_that_owns_it() {
    let answerer = Scripted::new(vec![Ok(SECRET)]);
    let broker = PromptBroker::start(&PromptSetup {
        helper: PathBuf::from(MASSORCA),
        answerer: Arc::clone(&answerer) as Arc<dyn PromptAnswerer>,
    })
    .expect("a broker");
    let endpoint = broker.wiring().endpoint.clone();

    let wrong = helper(&endpoint, "not-the-nonce", PASSWORD_PROMPT);
    assert!(!wrong.status.success(), "a wrong nonce is refused");
    assert!(
        String::from_utf8_lossy(&wrong.stderr).contains("not allowed"),
        "{}",
        String::from_utf8_lossy(&wrong.stderr)
    );
    assert!(
        answerer.asked().is_empty(),
        "the user is never asked for a wrong nonce"
    );

    let nonce = broker.wiring().nonce.as_str().to_owned();
    let right = helper(&endpoint, &nonce, PASSWORD_PROMPT);
    assert!(
        right.status.success(),
        "{}",
        String::from_utf8_lossy(&right.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&right.stdout),
        format!("{SECRET}\n")
    );
}

#[test]
fn a_missing_endpoint_refuses_at_once_with_a_clear_message() {
    let fixture = Throwaway::new();
    let missing = fixture.home.join("massorca-askpass-none.sock");
    let started = Instant::now();
    let output = helper(&missing.to_string_lossy(), "nonce", PASSWORD_PROMPT);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no prompt broker is running"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(started.elapsed() < Duration::from_secs(20), "no waiting");
}

#[cfg(unix)]
#[test]
fn an_endpoint_in_a_folder_other_users_can_enter_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Throwaway::new();
    let folder = fixture.home.join("open");
    fs::create_dir(&folder).expect("a folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("open it up");
    let socket = folder.join("prompt.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("a socket");
    let output = helper(&socket.to_string_lossy(), "nonce", PASSWORD_PROMPT);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("open to other users"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_version_below_8_4_is_refused_before_any_install_step_with_its_code() {
    let fixture = Throwaway::new();
    let binary = fixture.home.join("massorca");
    fs::write(&binary, b"not a real binary").expect("a binary placeholder");
    let mut command = fixture.command(&with_json(&[
        "host",
        "add-ssh",
        "deploy@ssh-host.example",
        "--binary",
        binary.to_str().expect("a UTF-8 path"),
        "--interactive",
    ]));
    command.env("FAKE_SSH_VERSION", "OpenSSH_8.3p1, OpenSSL 1.1.1");
    let outcome = execute(&mut command).code(4);
    let document = single_document(&outcome);
    assert_eq!(
        document["error"]["code"], "ssh.askpass_unsupported",
        "{document}"
    );
    let runs = fixture.logged_runs();
    assert_eq!(runs.len(), 1, "only the version probe ran: {runs:?}");
    assert_eq!(runs[0]["args"], serde_json::json!(["-V"]));
}

#[test]
fn an_unreadable_version_is_refused_with_the_same_code() {
    let fixture = Throwaway::new();
    let binary = fixture.home.join("massorca");
    fs::write(&binary, b"not a real binary").expect("a binary placeholder");
    let mut command = fixture.command(&with_json(&[
        "host",
        "add-ssh",
        "deploy@ssh-host.example",
        "--binary",
        binary.to_str().expect("a UTF-8 path"),
        "--interactive",
    ]));
    command.env("FAKE_SSH_VERSION", "not openssh at all");
    let outcome = execute(&mut command).code(4);
    let document = single_document(&outcome);
    assert_eq!(
        document["error"]["code"], "ssh.askpass_unsupported",
        "{document}"
    );
    assert_eq!(fixture.logged_runs().len(), 1, "only the version probe ran");
}

#[test]
fn a_version_of_8_4_or_later_passes_the_gate_and_the_install_steps_run() {
    let fixture = Throwaway::new();
    let binary = fixture.home.join("massorca");
    fs::write(&binary, b"not a real binary").expect("a binary placeholder");
    let mut command = fixture.command(&with_json(&[
        "host",
        "add-ssh",
        "deploy@ssh-host.example",
        "--binary",
        binary.to_str().expect("a UTF-8 path"),
        "--interactive",
    ]));
    command.env("FAKE_SSH_VERSION", "OpenSSH_8.4p1, OpenSSL 1.1.1");
    let outcome = execute(&mut command).code(4);
    let document = single_document(&outcome);
    assert_ne!(
        document["error"]["code"], "ssh.askpass_unsupported",
        "{document}"
    );
    assert!(
        fixture.logged_runs().len() > 1,
        "the install's ssh ran after the probe"
    );
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a free local port")
        .local_addr()
        .expect("the local address")
        .port()
}

fn start_local_server(server: &Sandbox) -> ChildGuard {
    let listen = format!("localhost:{}", free_port());
    let guard = server.spawn_service_with(
        "server",
        &["--listen", listen.as_str()],
        Stdio::null(),
        Stdio::null(),
    );
    eventually("the server listener", || {
        let outcome = server.run(
            "server",
            &with_json(&["--no-autostart", "server", "status"]),
        );
        if !outcome.get_output().status.success() {
            return None;
        }
        let document = single_document(&outcome);
        (document["result"]["network"]["listeners"][0]["state"] == "listening").then_some(())
    });
    guard
}

fn pair_client(server: &Sandbox, client: &Sandbox) {
    let offer = server.json_ok("server", &["--no-autostart", "pair", "offer"]);
    let offer = offer["offer"].as_str().expect("the offer is a string");
    let mut command = client.command("client");
    command.args([
        "--json",
        "pair",
        "accept",
        "-",
        "--name",
        "srv",
        "--device-name",
        "laptop",
    ]);
    execute_with_stdin(&mut command, offer).success();
}

fn hosts_of(sandbox: &Sandbox, profile_name: &str) -> Hosts {
    let profile = Profile::resolve_with(
        Some(sandbox.home().to_path_buf()),
        Some(profile_name.to_owned()),
        |_| None,
    )
    .expect("the profile resolves");
    Hosts::of(&profile)
}

fn test_peer() -> PeerInfo {
    PeerInfo {
        name: "massorca-test".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

fn read_logged_runs(log: &Path) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(log) else {
        return Vec::new();
    };
    text.lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

fn askpass_route(log: &Path, prompts: &[(Option<&str>, &str)]) -> SshRoute {
    let mut ssh_args = vec![format!("--fake-ssh-log={}", log.display())];
    for (kind, text) in prompts {
        if let Some(kind) = kind {
            ssh_args.push(format!("--fake-prompt-type={kind}"));
        }
        ssh_args.push(format!("--fake-prompt={text}"));
    }
    SshRoute {
        ssh_target: "askpass@vps.example.ts.net".to_owned(),
        ssh_args,
        forward: None,
    }
}

#[test]
fn a_batch_route_dial_without_prompts_passes_batch_mode_and_refuses_askpass_target() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_local_server(&server);
    pair_client(&server, &client);

    let log_dir = tempfile::tempdir().expect("log dir");
    let log = log_dir.path().join("ssh-runs.jsonl");
    let hosts = hosts_of(&client, "client");
    let route = askpass_route(&log, &[(None, PASSWORD_PROMPT)]);
    hosts.set_route("srv", Some(&route)).expect("route saved");

    let fake_ssh = fake_ssh_program();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let err = runtime
        .block_on(Client::connect_host_with(
            &hosts,
            "srv",
            &test_peer(),
            RouteDialOptions {
                prompts: None,
                ssh_program: Some(&fake_ssh),
            },
        ))
        .expect_err("batch mode cannot answer askpass");
    match err {
        ClientError::HostUnreachable(message) => {
            assert!(message.contains("Permission denied"), "{message}");
        }
        other => panic!("expected HostUnreachable, got {other:?}"),
    }

    let runs = read_logged_runs(&log);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let args = runs[0]["args"].as_array().expect("args");
    assert!(args.iter().any(|arg| arg == "BatchMode=yes"), "{args:?}");
    assert!(runs[0]["askpass"].is_null(), "{runs:?}");
    assert!(runs[0]["env"][ENDPOINT_ENV].is_null(), "{runs:?}");
}

#[test]
fn an_interactive_route_dial_answers_prompts_through_the_broker_and_drops_it_after_connect() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_local_server(&server);
    pair_client(&server, &client);

    let log_dir = tempfile::tempdir().expect("log dir");
    let log = log_dir.path().join("ssh-runs.jsonl");
    let hosts = hosts_of(&client, "client");
    let route = askpass_route(
        &log,
        &[
            (None, HOST_KEY_PROMPT),
            (Some("none"), TOUCH_NOTICE),
            (None, PASSWORD_PROMPT),
        ],
    );
    hosts.set_route("srv", Some(&route)).expect("route saved");

    let answerer = Scripted::new(vec![Ok("yes"), Ok(SECRET)]);
    let setup = PromptSetup {
        helper: PathBuf::from(MASSORCA),
        answerer: Arc::clone(&answerer) as Arc<dyn PromptAnswerer>,
    };
    let fake_ssh = fake_ssh_program();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let connected = runtime
        .block_on(Client::connect_host_with(
            &hosts,
            "srv",
            &test_peer(),
            RouteDialOptions {
                prompts: Some(&setup),
                ssh_program: Some(&fake_ssh),
            },
        ))
        .expect("interactive route dial connects");

    let me: WhoAmI = runtime
        .block_on(connected.call(devices::WHOAMI, &()))
        .expect("connected client answers device.whoami");
    assert_eq!(me.principal, "device");

    let asked = answerer.asked();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].kind, PromptKind::HostKey);
    assert_eq!(asked[0].text, HOST_KEY_PROMPT);
    assert_eq!(asked[1].kind, PromptKind::Secret);
    assert_eq!(asked[1].text, PASSWORD_PROMPT);

    let noticed = answerer.noticed();
    assert_eq!(noticed.len(), 1, "{noticed:?}");
    assert_eq!(noticed[0].kind, PromptKind::Notice);
    assert_eq!(noticed[0].text, TOUCH_NOTICE);

    let runs = read_logged_runs(&log);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = &runs[0];
    let args = run["args"].as_array().expect("args");
    assert!(
        !args.iter().any(|arg| arg == "BatchMode=yes"),
        "interactive dial must omit BatchMode=yes: {args:?}"
    );
    assert!(
        args.iter().any(|arg| arg == "ConnectTimeout=15"),
        "{args:?}"
    );
    assert_eq!(run["env"]["SSH_ASKPASS"], MASSORCA);
    assert_eq!(run["env"]["SSH_ASKPASS_REQUIRE"], "force");
    let endpoint = run["env"][ENDPOINT_ENV].as_str().expect("endpoint");
    let nonce = run["env"][NONCE_ENV].as_str().expect("nonce");
    assert!(!run["args"].to_string().contains(nonce), "no nonce on argv");
    assert!(
        !run["args"].to_string().contains(SECRET),
        "no secret on argv"
    );
    assert!(!run["env"].to_string().contains(SECRET), "no secret in env");
    let raw_log = fs::read_to_string(&log).expect("log text");
    assert!(!raw_log.contains(SECRET), "no secret in log");

    // Once the tunnel connected, the dial broker was dropped and its endpoint is gone while the client stays open.
    let stale = helper(endpoint, nonce, PASSWORD_PROMPT);
    assert!(
        !stale.status.success(),
        "broker must stop after dial finishes"
    );
    let still_open: WhoAmI = runtime
        .block_on(connected.call(devices::WHOAMI, &()))
        .expect("connection stays open after broker drops");
    assert_eq!(still_open.principal, "device");
}

#[test]
fn a_declined_or_refused_route_prompt_fails_with_host_unreachable() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_local_server(&server);
    pair_client(&server, &client);

    let log_dir = tempfile::tempdir().expect("log dir");
    let log = log_dir.path().join("ssh-runs.jsonl");
    let hosts = hosts_of(&client, "client");
    let fake_ssh = fake_ssh_program();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");

    // Declining a secret prompt refuses the dial.
    let secret_route = askpass_route(&log, &[(None, PASSWORD_PROMPT)]);
    hosts
        .set_route("srv", Some(&secret_route))
        .expect("route saved");
    let setup_declined = PromptSetup {
        helper: PathBuf::from(MASSORCA),
        answerer: Scripted::new(vec![Err(AnswerError::Declined)]) as Arc<dyn PromptAnswerer>,
    };
    let err = runtime
        .block_on(Client::connect_host_with(
            &hosts,
            "srv",
            &test_peer(),
            RouteDialOptions {
                prompts: Some(&setup_declined),
                ssh_program: Some(&fake_ssh),
            },
        ))
        .expect_err("declined secret fails route dial");
    assert!(matches!(err, ClientError::HostUnreachable(_)), "{err:?}");

    // Pressing Enter on a host-key prompt sends "no" and refuses the dial.
    let host_key_route = askpass_route(&log, &[(None, HOST_KEY_PROMPT)]);
    hosts
        .set_route("srv", Some(&host_key_route))
        .expect("route saved");
    let setup_no = PromptSetup {
        helper: PathBuf::from(MASSORCA),
        answerer: Scripted::new(vec![Ok("")]) as Arc<dyn PromptAnswerer>,
    };
    let err = runtime
        .block_on(Client::connect_host_with(
            &hosts,
            "srv",
            &test_peer(),
            RouteDialOptions {
                prompts: Some(&setup_no),
                ssh_program: Some(&fake_ssh),
            },
        ))
        .expect_err("Enter on host key refuses route dial");
    match err {
        ClientError::HostUnreachable(message) => {
            assert!(
                message.contains("Host key verification failed"),
                "{message}"
            );
        }
        other => panic!("expected HostUnreachable, got {other:?}"),
    }
}

#[test]
fn pair_through_with_prompts_pairs_over_an_interactive_ssh_route() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_local_server(&server);
    client.prepare_profile("client");

    let offer_json = server.json_ok("server", &["--no-autostart", "pair", "offer"]);
    let offer = Offer::decode(offer_json["offer"].as_str().expect("offer string")).expect("offer");
    let hosts = hosts_of(&client, "client");

    let log_dir = tempfile::tempdir().expect("log dir");
    let log = log_dir.path().join("ssh-runs.jsonl");
    let route = askpass_route(&log, &[(None, PASSWORD_PROMPT)]);
    let answerer = Scripted::new(vec![Ok(SECRET)]);
    let setup = PromptSetup {
        helper: PathBuf::from(MASSORCA),
        answerer: Arc::clone(&answerer) as Arc<dyn PromptAnswerer>,
    };
    let fake_ssh = fake_ssh_program();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");

    let (connected, record) = runtime
        .block_on(Client::pair_through_with(
            &hosts,
            &offer,
            "srv",
            "laptop",
            &test_peer(),
            Some(&route),
            RouteDialOptions {
                prompts: Some(&setup),
                ssh_program: Some(&fake_ssh),
            },
        ))
        .expect("pair_through_with succeeds over interactive ssh route");
    assert_eq!(record.name, "srv");
    let me: WhoAmI = runtime
        .block_on(connected.call(devices::WHOAMI, &()))
        .expect("paired client answers");
    assert_eq!(me.principal, "device");
    assert_eq!(answerer.asked().len(), 1);
    assert_eq!(answerer.asked()[0].kind, PromptKind::Secret);

    let runs = read_logged_runs(&log);
    assert_eq!(runs.len(), 1);
    let endpoint = runs[0]["env"][ENDPOINT_ENV].as_str().expect("endpoint");
    let nonce = runs[0]["env"][NONCE_ENV].as_str().expect("nonce");
    assert!(!helper(endpoint, nonce, PASSWORD_PROMPT).status.success());
}

#[test]
fn add_ssh_with_tunnel_and_interactive_enforces_version_gate_and_wires_askpass() {
    let fixture = Throwaway::new();
    let binary = fixture.home.join("massorca");
    fs::write(&binary, b"not a real binary").expect("a binary placeholder");

    let mut old_ssh = fixture.command(&with_json(&[
        "host",
        "add-ssh",
        "deploy@ssh-host.example",
        "--binary",
        binary.to_str().expect("a UTF-8 path"),
        "--tunnel",
        "--interactive",
    ]));
    old_ssh.env("FAKE_SSH_VERSION", "OpenSSH_8.3p1, OpenSSL 1.1.1");
    let outcome = execute(&mut old_ssh).code(4);
    assert_eq!(
        single_document(&outcome)["error"]["code"],
        "ssh.askpass_unsupported"
    );
    assert_eq!(fixture.logged_runs().len(), 1, "only the version probe ran");

    let fixture = Throwaway::new();
    let binary = fixture.home.join("massorca");
    fs::write(&binary, b"not a real binary").expect("a binary placeholder");
    let mut supported = fixture.command(&with_json(&[
        "host",
        "add-ssh",
        "sk@ssh-host.example",
        "--binary",
        binary.to_str().expect("a UTF-8 path"),
        "--tunnel",
        "--interactive",
    ]));
    supported.env("FAKE_SSH_UNAME", "Linux x86_64");
    let outcome = execute(&mut supported).code(1);
    assert_eq!(
        single_document(&outcome)["error"]["code"],
        "host.binary_mismatch"
    );
    let runs = fixture.logged_runs();
    assert_eq!(runs[0]["args"], serde_json::json!(["-V"]), "{runs:?}");
    assert!(
        !runs[1]["args"]
            .as_array()
            .expect("args")
            .iter()
            .any(|arg| arg == "BatchMode=yes"),
        "{runs:?}"
    );
    assert_eq!(runs[1]["env"]["SSH_ASKPASS_REQUIRE"], "force");
}
