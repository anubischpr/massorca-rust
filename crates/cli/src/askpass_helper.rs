//! The `massorca` binary as SSH_ASKPASS (decision 0139). ssh runs this program with the prompt as its only argument when
//! its run has a prompt broker. The program answers through the broker's endpoint and prints only the answer for ssh.
//! It is entered before any other work, and only when the environment names an endpoint and argv has ssh's shape.

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use massorca_core_remote::ssh_askpass::{ENDPOINT_ENV, NONCE_ENV, PROMPT_TYPE_ENV, Reply, answer};
use zeroize::Zeroizing;

/// Whether this process is an askpass helper: the environment names a broker endpoint and argv is exactly the program
/// and one prompt, as ssh runs it. ssh's own children (ProxyCommand, LocalCommand, KnownHostsCommand, Match exec)
/// inherit the variable, so any other argv runs the normal CLI.
pub fn requested(args: &[OsString]) -> bool {
    askpass_shape(args, std::env::var_os(ENDPOINT_ENV).is_some())
}

fn askpass_shape(args: &[OsString], endpoint_named: bool) -> bool {
    endpoint_named && args.len() == 2
}

/// Answers the prompt in `args[1]` through the broker and prints the answer for ssh. A refusal prints its reason on
/// stderr and exits 1, which ssh reads as no answer. A notice prints nothing and exits 0 at once. The prompt text is
/// data: it is never printed here.
pub fn run(args: &[OsString]) -> ExitCode {
    let Some(prompt) = args.get(1).and_then(|prompt| prompt.to_str()) else {
        return refuse("ssh gave no prompt text");
    };
    let (Ok(endpoint), Ok(nonce)) = (std::env::var(ENDPOINT_ENV), std::env::var(NONCE_ENV)) else {
        return refuse("the run's prompt endpoint is incomplete");
    };
    // A type that is set but unreadable is still set, so it is treated as an unknown type: a confirm question.
    let prompt_type = std::env::var_os(PROMPT_TYPE_ENV).map(|value| {
        value
            .into_string()
            .unwrap_or_else(|_| "unreadable".to_owned())
    });
    match answer(&endpoint, &nonce, prompt, prompt_type.as_deref()) {
        Ok(Reply::Answer(reply)) => print_answer(&reply),
        Ok(Reply::Shown) => ExitCode::SUCCESS,
        Err(error) => refuse(&error.to_string()),
    }
}

/// Writes the answer and its newline in one write from a zeroizing buffer sized up front. std's line-buffered stdout
/// passes a write that ends in a newline straight through while its buffer is empty, which it is here.
fn print_answer(reply: &str) -> ExitCode {
    let mut line = Zeroizing::new(Vec::with_capacity(reply.len() + 1));
    line.extend_from_slice(reply.as_bytes());
    line.push(b'\n');
    let mut stdout = io::stdout().lock();
    if stdout
        .write_all(&line)
        .and_then(|()| stdout.flush())
        .is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn refuse(message: &str) -> ExitCode {
    let _ = writeln!(io::stderr(), "massorca askpass: {message}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_the_program_and_one_prompt_with_an_endpoint_is_the_askpass_shape() {
        assert!(askpass_shape(&argv(&["massorca", "Password: "]), true));
        assert!(!askpass_shape(&argv(&["massorca", "Password: "]), false));
        assert!(!askpass_shape(&argv(&["massorca"]), true));
        assert!(!askpass_shape(
            &argv(&["massorca", "host", "ssh-info"]),
            true
        ));
    }
}
