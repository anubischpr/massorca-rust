//! `massorca-fake-ssh`: a stand-in for OpenSSH's stdio forward, `ssh -W host:port <target>`, for the tests of dialing a
//! host through SSH (decision 0133). It is an example, not a shipped binary, and it never contacts the target.
//!
//! - It appends one JSON line `{"pid":..,"args":[..]}` to the file `FAKE_SSH_LOG` names.
//! - A target starting with `denied@` prints an authentication failure and exits 255, as ssh does.
//! - Otherwise it connects to the `-W` address on this computer and pipes its stdin and stdout through that connection.
//! - It then waits up to a minute instead of exiting, so a test sees whether the client killed it.
//! - Without `-W` it answers only the probes that run before an install, and only when a test scripts them (REM-23):
//!   `uname -sm` prints `FAKE_SSH_UNAME`, and a PowerShell probe prints `FAKE_SSH_POWERSHELL` or fails as a missing
//!   program when unset. `FAKE_SSH_GUI_SESSION` (`yes` or `no`) answers the desktop session probe of a macOS install
//!   (decision 0220). Any other command, and `uname -sm` without `FAKE_SSH_UNAME`, fails as a refused login does.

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
    let forward = args
        .iter()
        .position(|arg| arg == "-W")
        .and_then(|at| args.get(at + 1));
    let Some(forward) = forward else {
        return answer_command(&args);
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

/// Answers the remote command of `ssh [options] -- <target> <command>` as the probes of an install expect it.
fn answer_command(args: &[String]) -> ExitCode {
    let Some(at) = args.iter().position(|arg| arg == "--") else {
        say("fake ssh: no destination");
        return ExitCode::from(SSH_OWN_FAILURE);
    };
    let (Some(destination), Some(command)) = (args.get(at + 1), args.get(at + 2)) else {
        say("fake ssh: no command");
        return ExitCode::from(SSH_OWN_FAILURE);
    };
    if destination.starts_with("denied@") {
        say("denied@bastion: Permission denied (publickey).");
        return ExitCode::from(SSH_OWN_FAILURE);
    }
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
    if command.starts_with("launchctl print \"gui/$(id -u)\"") {
        return match env::var("FAKE_SSH_GUI_SESSION").as_deref() {
            Ok("yes") => ExitCode::SUCCESS,
            Ok(_) => ExitCode::from(LAUNCHCTL_NO_DOMAIN),
            Err(_) => unscripted(command),
        };
    }
    unscripted(command)
}

/// What `launchctl print` exits with for a domain that does not exist, such as `gui/<uid>` with no desktop session.
const LAUNCHCTL_NO_DOMAIN: u8 = 113;

/// Prints a scripted reply, as the remote command's output.
fn print_reply(reply: &str) -> ExitCode {
    let _ = writeln!(io::stdout().lock(), "{reply}");
    ExitCode::SUCCESS
}

/// A command no test scripted: it fails as a refused login does, so the caller sees an unreachable host.
fn unscripted(command: &str) -> ExitCode {
    say(&format!("fake ssh: no answer scripted for {command}"));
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
    let line = serde_json::json!({ "pid": std::process::id(), "args": args });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}
