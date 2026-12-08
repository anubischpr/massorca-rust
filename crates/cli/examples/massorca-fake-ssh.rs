//! `massorca-fake-ssh`: a stand-in for OpenSSH, for the tests of dialing a host through SSH (decision 0133) and of the
//! batch and interactive logins of `host add-ssh` (decision 0137). It is an example, not a shipped binary, and it never
//! contacts the target.
//!
//! - It appends one JSON line `{"pid":..,"args":[..],"askpass":..}` to the file `FAKE_SSH_LOG` names.
//! - With `-W host:port` it is the stdio forward: a target starting with `denied@` prints an authentication failure
//!   and exits 255, as ssh does; otherwise it connects to the `-W` address on this computer, pipes its stdin and stdout
//!   through that connection, then waits up to a minute instead of exiting, so a test sees whether the client killed it.
//! - Without `-W` it runs a remote command, and the target's user picks what OpenSSH would print:
//!   - `sk@`: a FIDO2 key. Under `BatchMode=yes` the signature fails; otherwise it prints the touch notice and runs.
//!   - `krb@`: a host that offers only GSSAPI, with no Kerberos ticket here.
//!   - `pw@`: a host that wants a password a batch ssh cannot ask for.
//!   - `newkey@`: a host whose key is not in known_hosts, under batch mode.
//!   - `changedkey@`: a known host whose key changed, which ssh refuses in either mode.
//!   - `denied@`: an authentication failure, exit 255.
//!   - anyone else: the probes of an install (REM-23), as a test scripts them: `uname -sm` prints `FAKE_SSH_UNAME`, and a
//!     PowerShell probe prints `FAKE_SSH_POWERSHELL` or fails as a missing program when unset. Any other command, and
//!     `uname -sm` without `FAKE_SSH_UNAME`, fails as a refused login does, whatever `SSH_ASKPASS` is.
//! - After a touch (`sk@`), it answers the probes as any other target does: `uname -sm` prints `FAKE_SSH_UNAME`.
//! - `-V` prints its banner to stderr, as OpenSSH does: `FAKE_SSH_VERSION`, else OpenSSH 9.6.
//! - `askpass@`: asks each `--fake-prompt=TEXT` as OpenSSH does with `SSH_ASKPASS`: it runs the askpass program with the
//!   prompt as its only argument and `SSH_ASKPASS_PROMPT` set to the `--fake-prompt-type=TYPE` given just before that
//!   prompt (unset without one, as ssh leaves it for a secret). It reads the first stdout line and prints
//!   `answer: <line>`, or `refused: exit <code>` for a failed askpass, which ssh reads as no answer, and goes on.
//!   A notice (`none`) prints `notice: exit <code>, <n> stdout bytes`, since ssh reads nothing from it.
//! - `--fake-ssh-log=PATH` names the log instead of `FAKE_SSH_LOG`. The log also records the askpass variables, never
//!   a secret, which a test checks.

use std::env;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

/// The variables a test reads back from the log: the askpass wiring of a run, never a secret.
const LOGGED_ENV: [&str; 4] = [
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "MASSORCA_ASKPASS_ENDPOINT",
    "MASSORCA_ASKPASS_NONCE",
];

/// OpenSSH exits with 255 when its own connection or authentication fails.
const SSH_OWN_FAILURE: u8 = 255;

/// One prompt to ask through askpass, with the `SSH_ASKPASS_PROMPT` ssh would set for it.
struct FakePrompt {
    prompt_type: Option<String>,
    text: String,
}

fn main() -> ExitCode {
    let mut args: Vec<String> = Vec::new();
    let mut prompts: Vec<FakePrompt> = Vec::new();
    let mut prompt_type: Option<String> = None;
    let mut log_path: Option<PathBuf> = env::var_os("FAKE_SSH_LOG").map(PathBuf::from);
    for arg in env::args().skip(1) {
        if let Some(path) = arg.strip_prefix("--fake-ssh-log=") {
            log_path = Some(PathBuf::from(path));
        } else if let Some(kind) = arg.strip_prefix("--fake-prompt-type=") {
            prompt_type = Some(kind.to_owned());
        } else if let Some(text) = arg.strip_prefix("--fake-prompt=") {
            prompts.push(FakePrompt {
                prompt_type: prompt_type.take(),
                text: text.to_owned(),
            });
        } else {
            args.push(arg);
        }
    }
    log(&args, log_path);
    if args == ["-V"] {
        let banner = env::var("FAKE_SSH_VERSION")
            .unwrap_or_else(|_| "OpenSSH_9.6p1, OpenSSL 3.0.13".to_owned());
        say(&banner);
        return ExitCode::SUCCESS;
    }
    let forward = args
        .iter()
        .position(|arg| arg == "-W")
        .and_then(|at| args.get(at + 1));
    let Some(forward) = forward else {
        return remote_command(&args, &prompts);
    };
    if args
        .last()
        .is_some_and(|target| target.starts_with("denied@"))
    {
        say("denied@bastion: Permission denied (publickey).");
        return ExitCode::from(SSH_OWN_FAILURE);
    }
    if args
        .last()
        .is_some_and(|target| target.starts_with("askpass@"))
        && let Err(code) = ask_tunnel(&args, &prompts)
    {
        return code;
    }
    let Ok(stream) = TcpStream::connect(forward) else {
        say("channel 0: open failed: connect failed: Connection refused");
        return ExitCode::from(SSH_OWN_FAILURE);
    };
    let Ok(mut upstream) = stream.try_clone() else {
        return ExitCode::from(SSH_OWN_FAILURE);
    };
    let down = thread::spawn(move || pipe_to_stdout(stream));
    let _ = io::copy(&mut io::stdin().lock(), &mut upstream);
    let _ = upstream.shutdown(Shutdown::Write);
    let _ = down.join();
    thread::sleep(Duration::from_secs(60));
    ExitCode::SUCCESS
}

/// `ssh [options] -- <target> <command>`, answered as the target's user says.
fn remote_command(args: &[String], prompts: &[FakePrompt]) -> ExitCode {
    let operands = args
        .iter()
        .position(|arg| arg == "--")
        .map_or(&[][..], |at| &args[at + 1..]);
    let target = operands.first().map_or("", String::as_str);
    let command = operands.get(1).map_or("", String::as_str);
    let batch = args.iter().any(|arg| arg == "BatchMode=yes");
    match (target.split_once('@').map(|(user, _)| user), batch) {
        (Some("sk"), true) => {
            say(
                "sign_and_send_pubkey: signing failed for ED25519-SK \"/home/deploy/.ssh/id_ed25519_sk\" from agent: agent refused operation",
            );
            refused(&format!("{target}: Permission denied (publickey)."))
        }
        (Some("sk"), false) => {
            say("Confirm user presence for key ED25519-SK SHA256:placeholder");
            say("User presence confirmed");
            answer_probe(command)
        }
        (Some("krb"), _) => refused(&format!("{target}: Permission denied (gssapi-with-mic).")),
        (Some("pw"), _) => refused(&format!(
            "{target}: Permission denied (publickey,password,keyboard-interactive)."
        )),
        (Some("newkey"), true) => refused("Host key verification failed."),
        (Some("changedkey"), _) => {
            say("@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@");
            say("@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @");
            say("@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@");
            say("IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!");
            say(&format!(
                "Host key for {target} has changed and you have requested strict checking."
            ));
            refused("Host key verification failed.")
        }
        (Some("denied"), _) => refused(&format!("{target}: Permission denied (publickey).")),
        (Some("askpass"), _) => ask(prompts),
        _ => answer_probe(command),
    }
}

/// The probes of an install (REM-23): `uname -sm` and PowerShell, answered only as a test scripts them.
fn answer_probe(command: &str) -> ExitCode {
    if command == "uname -sm" {
        return match env::var("FAKE_SSH_UNAME") {
            Ok(reply) => print_reply(&reply),
            Err(_) => unscripted(command),
        };
    }
    if command.starts_with("powershell ") {
        return match env::var("FAKE_SSH_POWERSHELL") {
            Ok(reply) => print_reply(&reply),
            Err(_) => {
                say("powershell: command not found");
                ExitCode::from(127)
            }
        };
    }
    unscripted(command)
}

/// Prints a scripted reply, as the remote command's output.
fn print_reply(reply: &str) -> ExitCode {
    let _ = writeln!(io::stdout().lock(), "{reply}");
    ExitCode::SUCCESS
}

/// A command no test scripted: it fails as a refused login does, so the caller sees an unreachable host.
fn unscripted(command: &str) -> ExitCode {
    refused(&format!("fake ssh: no answer scripted for {command}"))
}

fn refused(line: &str) -> ExitCode {
    say(line);
    ExitCode::from(SSH_OWN_FAILURE)
}

/// Copies the connection to stdout, flushing each chunk: std's stdout buffers until a newline.
fn pipe_to_stdout(mut stream: TcpStream) {
    let mut stdout = io::stdout().lock();
    let mut chunk = [0_u8; 16 * 1024];
    while let Ok(read @ 1..) = stream.read(&mut chunk) {
        if stdout
            .write_all(&chunk[..read])
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return;
        }
    }
}

fn say(text: &str) {
    let _ = writeln!(io::stderr().lock(), "{text}");
}

/// Runs askpass prompts during a `-W` route dial (`askpass@`), failing with exit 255 if batch mode is set,
/// `SSH_ASKPASS` is missing, any prompt is refused, or a host-key/confirm answer is not `yes`. Never writes prompt
/// answers to stdout because stdout carries the `-W` stream.
fn ask_tunnel(args: &[String], prompts: &[FakePrompt]) -> Result<(), ExitCode> {
    if args.iter().any(|arg| arg == "BatchMode=yes") {
        return Err(refused(
            "askpass@vps: Permission denied (publickey,password).",
        ));
    }
    let Some(askpass) = env::var_os("SSH_ASKPASS") else {
        return Err(refused("fake ssh: SSH_ASKPASS is not set"));
    };
    if env::var("SSH_ASKPASS_REQUIRE").as_deref() != Ok("force") {
        return Err(refused("fake ssh: SSH_ASKPASS_REQUIRE is not force"));
    }
    for prompt in prompts {
        let mut command = massorca_process::command(&askpass);
        command.arg(&prompt.text);
        match &prompt.prompt_type {
            Some(kind) => command.env("SSH_ASKPASS_PROMPT", kind),
            None => command.env_remove("SSH_ASKPASS_PROMPT"),
        };
        let Ok(output) = command.output() else {
            return Err(refused("fake ssh: the askpass program did not start"));
        };
        let _ = io::stderr().write_all(&output.stderr);
        if prompt.prompt_type.as_deref() == Some("none") {
            if !output.status.success() {
                return Err(refused("fake ssh: notice prompt failed"));
            }
            continue;
        }
        if !output.status.success() {
            return Err(refused(
                "askpass@vps: Permission denied (publickey,password).",
            ));
        }
        let answer = String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .to_owned();
        if prompt.text.contains("continue connecting") && prompt.text.contains("(yes/no") {
            if answer != "yes" {
                return Err(refused("Host key verification failed."));
            }
            continue;
        }
        if prompt.prompt_type.is_some() {
            if answer != "yes" {
                return Err(refused("askpass@vps: Permission denied (confirm refused)."));
            }
            continue;
        }
        if answer.is_empty() {
            return Err(refused("askpass@vps: Permission denied (empty password)."));
        }
    }
    Ok(())
}

/// Asks each prompt through the program in `SSH_ASKPASS`, as OpenSSH does: the prompt is its only argument, its type
/// is in `SSH_ASKPASS_PROMPT`, and its first stdout line is the answer. Each outcome is printed on stdout for the test;
/// a failed askpass is no answer, as for ssh's own yes-or-no questions, and the run goes on.
fn ask(prompts: &[FakePrompt]) -> ExitCode {
    let Some(askpass) = env::var_os("SSH_ASKPASS") else {
        return refused("fake ssh: SSH_ASKPASS is not set");
    };
    for prompt in prompts {
        let mut command = massorca_process::command(&askpass);
        command.arg(&prompt.text);
        match &prompt.prompt_type {
            Some(kind) => command.env("SSH_ASKPASS_PROMPT", kind),
            None => command.env_remove("SSH_ASKPASS_PROMPT"),
        };
        let Ok(output) = command.output() else {
            return refused("fake ssh: the askpass program did not start");
        };
        let _ = io::stderr().write_all(&output.stderr);
        let code = output.status.code().unwrap_or(-1);
        let mut stdout = io::stdout().lock();
        if prompt.prompt_type.as_deref() == Some("none") {
            let _ = writeln!(
                stdout,
                "notice: exit {code}, {} stdout bytes",
                output.stdout.len()
            );
        } else if output.status.success() {
            let answer = String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_owned();
            let _ = writeln!(stdout, "answer: {answer}");
        } else {
            let _ = writeln!(stdout, "refused: exit {code}");
        }
    }
    ExitCode::SUCCESS
}

fn log(args: &[String], path: Option<PathBuf>) {
    let Some(path) = path else {
        return;
    };
    let askpass = env::var("SSH_ASKPASS").ok();
    let env_seen: serde_json::Map<String, serde_json::Value> = LOGGED_ENV
        .iter()
        .filter_map(|name| {
            env::var(name)
                .ok()
                .map(|value| ((*name).to_owned(), serde_json::Value::String(value)))
        })
        .collect();
    let line = serde_json::json!({
        "pid": std::process::id(),
        "args": args,
        "askpass": askpass,
        "env": env_seen,
    });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}
