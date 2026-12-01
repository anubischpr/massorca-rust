//! The `massorca` binary as SSH_ASKPASS (decision 0139). ssh runs this program with the prompt as its only argument when
//! its run has a prompt broker. The program answers through the broker's endpoint and prints only the answer for ssh.
//! It is entered before any other work, and only when the run's environment names an endpoint.

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use massorca_core_remote::ssh_askpass::{ENDPOINT_ENV, NONCE_ENV, answer};

/// Whether this process is an askpass helper: the environment names a broker endpoint.
pub fn requested() -> bool {
    std::env::var_os(ENDPOINT_ENV).is_some()
}

/// Answers the prompt in `args[1]` through the broker and prints the answer for ssh. A refusal prints its reason on
/// stderr and exits 1, which ssh reads as no answer. The prompt text is data: it is never printed here.
pub fn run(args: &[OsString]) -> ExitCode {
    let Some(prompt) = args.get(1).and_then(|prompt| prompt.to_str()) else {
        return refuse("ssh gave no prompt text");
    };
    let (Ok(endpoint), Ok(nonce)) = (std::env::var(ENDPOINT_ENV), std::env::var(NONCE_ENV)) else {
        return refuse("the run's prompt endpoint is incomplete");
    };
    match answer(&endpoint, &nonce, prompt) {
        Ok(reply) => {
            let mut stdout = io::stdout().lock();
            let written = writeln!(stdout, "{}", reply.as_str()).and_then(|()| stdout.flush());
            if written.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => refuse(&error.to_string()),
    }
}

fn refuse(message: &str) -> ExitCode {
    let _ = writeln!(io::stderr(), "massorca askpass: {message}");
    ExitCode::FAILURE
}
