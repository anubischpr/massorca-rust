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
//!   - anyone else: `no -W forward`, exit 255.
//! - The only remote command it answers is `uname -sm`, with `Darwin arm64`.
//! - `-V` prints its banner to stderr, as OpenSSH does: `FAKE_SSH_VERSION`, else OpenSSH 9.6.

use std::env;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

/// OpenSSH exits with 255 when its own connection or authentication fails.
const SSH_OWN_FAILURE: u8 = 255;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    log(&args);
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
        return remote_command(&args);
    };
    if args
        .last()
        .is_some_and(|target| target.starts_with("denied@"))
    {
        say("denied@bastion: Permission denied (publickey).");
        return ExitCode::from(SSH_OWN_FAILURE);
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
fn remote_command(args: &[String]) -> ExitCode {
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
            answer(command)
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
        _ => refused("fake ssh: no -W forward"),
    }
}

/// A logged-in run of `command`.
fn answer(command: &str) -> ExitCode {
    if command == "uname -sm" {
        let _ = writeln!(io::stdout().lock(), "Darwin arm64");
        return ExitCode::SUCCESS;
    }
    refused("fake ssh: no such remote command")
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

fn log(args: &[String]) {
    let Some(path) = env::var_os("FAKE_SSH_LOG") else {
        return;
    };
    let askpass = env::var("SSH_ASKPASS").ok();
    let line = serde_json::json!({ "pid": std::process::id(), "args": args, "askpass": askpass });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}
