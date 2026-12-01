//! What ssh asks and how a prompt is shown and answered (decision 0139). A host-key question is a yes-or-no question
//! whose answer is always `yes` or `no`, never empty; every other prompt asks for a secret, read without echo.

use std::fmt::{self, Write as _};
use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;
use zeroize::Zeroizing;

/// The most characters of a prompt that are shown or classified. ssh's own prompts are far shorter.
pub const MAX_PROMPT_CHARS: usize = 1024;

/// How a prompt is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// "Are you sure you want to continue connecting (yes/no...)": answered `yes` or `no`.
    HostKey,
    /// A password, a passphrase or a PIN: a secret, typed without echo.
    Secret,
}

/// One prompt ssh asked. `text` is ssh's text as data: it is shown escaped and never interpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub kind: PromptKind,
    pub text: String,
}

impl Prompt {
    /// Classifies ssh's prompt text. A host-key question has both "continue connecting" and "(yes/no" in it; anything
    /// else is a secret, so an unrecognised prompt is never answered as a yes.
    pub fn new(text: &str) -> Self {
        let text: String = text.chars().take(MAX_PROMPT_CHARS).collect();
        let kind = if text.contains("continue connecting") && text.contains("(yes/no") {
            PromptKind::HostKey
        } else {
            PromptKind::Secret
        };
        Self { kind, text }
    }
}

/// Why a prompt was not answered.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AnswerError {
    #[error("the prompt was declined")]
    Declined,
    #[error("there is no terminal to ask on")]
    NoTerminal,
    #[error("{0}")]
    Failed(String),
}

/// Asks the user a prompt. The terminal implementation lives in the CLI; the broker sees only this trait.
pub trait PromptAnswerer: Send + Sync {
    /// The user's answer: the secret for a `Secret` prompt, or what was typed for a `HostKey` one, which the broker
    /// turns into `yes` or `no` with `host_key_reply`.
    fn answer(&self, prompt: &Prompt) -> Result<Zeroizing<String>, AnswerError>;
}

/// What a run needs to ask: the helper program ssh runs as SSH_ASKPASS, and who answers the user's prompts.
#[derive(Clone)]
pub struct PromptSetup {
    pub helper: PathBuf,
    pub answerer: Arc<dyn PromptAnswerer>,
}

impl fmt::Debug for PromptSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptSetup")
            .field("helper", &self.helper)
            .finish_non_exhaustive()
    }
}

/// The answer a host-key question gets: `yes` only when the user typed it. Never empty, never a guess: OpenSSH's own
/// yes-or-no question treats an empty answer as yes, so an empty one is refused here.
pub fn host_key_reply(typed: &str) -> &'static str {
    if typed.trim() == "yes" { "yes" } else { "no" }
}

/// Escapes control characters and invisible direction marks as `\u{..}`, so a prompt cannot move the cursor, repaint
/// the screen or reorder the text around it.
pub fn escape_for_display(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_escaped(c) {
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

fn is_escaped(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST_KEY: &str = "The authenticity of host 'vps (100.64.0.10)' can't be established.\nED25519 key fingerprint is SHA256:placeholder.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";

    #[test]
    fn the_host_key_question_is_recognised_by_its_text() {
        assert_eq!(Prompt::new(HOST_KEY).kind, PromptKind::HostKey);
    }

    #[test]
    fn every_other_prompt_is_a_secret_so_nothing_unknown_is_answered_as_yes() {
        for text in [
            "deploy@vps's password: ",
            "Enter passphrase for key '/home/deploy/.ssh/id': ",
            "Enter PIN for authenticator: ",
            "Do you want to continue (yes/no)?",
            "Are you sure you want to continue connecting?",
        ] {
            assert_eq!(Prompt::new(text).kind, PromptKind::Secret, "{text}");
        }
    }

    #[test]
    fn only_the_typed_word_yes_is_a_yes_and_everything_else_is_no() {
        assert_eq!(host_key_reply("yes\n"), "yes");
        assert_eq!(host_key_reply("  yes "), "yes");
        for typed in ["", "\n", "y", "YES", "no", "fingerprint", "yes please"] {
            assert_eq!(host_key_reply(typed), "no", "{typed:?}");
        }
    }

    #[test]
    fn control_characters_and_direction_marks_are_shown_escaped() {
        assert_eq!(escape_for_display("\u{1b}[2J"), "\\u{1b}[2J");
        assert_eq!(escape_for_display("a\nb\r"), "a\\u{a}b\\u{d}");
        assert_eq!(escape_for_display("x\u{202e}y"), "x\\u{202e}y");
        assert_eq!(escape_for_display("plain ö text"), "plain ö text");
    }

    #[test]
    fn a_long_prompt_is_cut_before_it_is_shown_or_classified() {
        let long = format!(
            "{}continue connecting (yes/no",
            "a".repeat(MAX_PROMPT_CHARS)
        );
        let prompt = Prompt::new(&long);
        assert_eq!(prompt.text.chars().count(), MAX_PROMPT_CHARS);
        assert_eq!(
            prompt.kind,
            PromptKind::Secret,
            "the question is past the cut"
        );
    }
}
