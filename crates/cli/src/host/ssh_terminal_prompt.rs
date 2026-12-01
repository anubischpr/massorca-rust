//! The terminal side of ssh's prompts (decision 0139). The user answers at this computer's terminal: a secret without
//! echo, and a host-key question as an explicit yes or no whose default is no.

use std::io::{self, IsTerminal, Write};

use massorca_core_remote::ssh_prompt::{
    AnswerError, Prompt, PromptAnswerer, PromptKind, escape_for_display,
};
use zeroize::Zeroizing;

use crate::secret_input::prompt_hidden;

/// Asks ssh's prompts on this process's terminal. It refuses when stdin is not a terminal, since nothing can be asked.
#[derive(Debug)]
pub struct TerminalPrompts;

impl PromptAnswerer for TerminalPrompts {
    fn answer(&self, prompt: &Prompt) -> Result<Zeroizing<String>, AnswerError> {
        if !io::stdin().is_terminal() {
            return Err(AnswerError::NoTerminal);
        }
        let shown = escape_for_display(&prompt.text);
        match prompt.kind {
            PromptKind::HostKey => host_key_answer(&shown),
            PromptKind::Secret => secret_answer(&shown),
        }
    }
}

/// The question as ssh asked it, then an explicit choice. Only the word `yes` accepts; Enter refuses.
fn host_key_answer(shown: &str) -> Result<Zeroizing<String>, AnswerError> {
    let mut stderr = io::stderr();
    writeln!(stderr, "{shown}").map_err(failed)?;
    write!(
        stderr,
        "Trust this host key? Type yes to trust it; anything else, including Enter, refuses [yes/N]: "
    )
    .map_err(failed)?;
    stderr.flush().map_err(failed)?;
    let mut typed = Zeroizing::new(String::new());
    io::stdin().read_line(&mut typed).map_err(failed)?;
    Ok(typed)
}

/// The prompt as ssh asked it, then a secret typed without echo. The value is held zeroed once it is answered.
fn secret_answer(shown: &str) -> Result<Zeroizing<String>, AnswerError> {
    writeln!(io::stderr(), "{shown}").map_err(failed)?;
    prompt_hidden("Answer: ")
        .map(Zeroizing::new)
        .map_err(|error| AnswerError::Failed(error.message))
}

fn failed(error: io::Error) -> AnswerError {
    AnswerError::Failed(error.to_string())
}
