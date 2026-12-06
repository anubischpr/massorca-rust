//! What ssh asks and how a prompt is shown and answered (decision 0139). ssh names the kind of prompt in
//! `SSH_ASKPASS_PROMPT`: unset for a secret, `confirm` for a yes-or-no question, `none` for a notice. A host-key
//! question is recognised by its text and answered `yes` or `no`; a confirm question is answered yes only by an explicit
//! yes; a notice is shown and reads nothing; a secret is read without echo.

use std::fmt::{self, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use thiserror::Error;
use zeroize::Zeroizing;

/// The most characters of a prompt that are shown. Classification reads the whole text; ssh's own prompts are far
/// shorter.
pub const MAX_PROMPT_CHARS: usize = 1024;

/// The `SSH_ASKPASS_PROMPT` value of a yes-or-no question.
pub const PROMPT_TYPE_CONFIRM: &str = "confirm";
/// The `SSH_ASKPASS_PROMPT` value of a notice, such as a security-key touch.
pub const PROMPT_TYPE_NOTICE: &str = "none";

/// How a prompt is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// "Are you sure you want to continue connecting (yes/no...)": answered `yes` or `no`, default no.
    HostKey,
    /// A yes-or-no question (`confirm`, or a prompt type this code does not know): yes only on an explicit yes, and
    /// anything else is refused, so ssh reads no.
    Confirm,
    /// A notice (`none`): shown at once, nothing is read, nothing is answered.
    Notice,
    /// A password, a passphrase or a PIN (no prompt type): a secret, typed without echo.
    Secret,
}

/// One prompt ssh asked. `text` is ssh's text as data, cut to `MAX_PROMPT_CHARS` for display: it is shown escaped and
/// never interpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub kind: PromptKind,
    pub text: String,
}

impl Prompt {
    /// Classifies ssh's prompt from its whole text and `SSH_ASKPASS_PROMPT`, then cuts the text for display only.
    pub fn new(text: &str, prompt_type: Option<&str>) -> Self {
        let kind = classify(text, prompt_type);
        let text = text.chars().take(MAX_PROMPT_CHARS).collect();
        Self { kind, text }
    }
}

/// `none` is a notice whatever its text. Otherwise the host-key question is recognised by its text, whether the type
/// is unset or `confirm`; any other typed prompt, known or not, is a confirm question, so an unknown type fails closed.
fn classify(text: &str, prompt_type: Option<&str>) -> PromptKind {
    if prompt_type == Some(PROMPT_TYPE_NOTICE) {
        return PromptKind::Notice;
    }
    if text.contains("continue connecting") && text.contains("(yes/no") {
        return PromptKind::HostKey;
    }
    match prompt_type {
        None => PromptKind::Secret,
        Some(_) => PromptKind::Confirm,
    }
}

/// Why a prompt was not answered.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AnswerError {
    #[error("the prompt was declined")]
    Declined,
    #[error("there is no terminal to ask on")]
    NoTerminal,
    #[error("no answer came in time")]
    TimedOut,
    #[error("{0}")]
    Failed(String),
}

/// Ends a wait for the user: at its deadline, or when the broker gives up first. A reader polls it and stops, giving
/// the terminal back, so it never takes a line meant for a later prompt.
#[derive(Debug, Clone)]
pub struct AnswerCancel {
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
}

impl AnswerCancel {
    pub fn new(wait: Duration) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + wait,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether the reader must stop now.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst) || Instant::now() >= self.deadline
    }
}

/// Asks the user a prompt. The terminal implementation lives in the CLI; the broker sees only this trait.
pub trait PromptAnswerer: Send + Sync {
    /// The user's answer: the secret for a `Secret` prompt, or what was typed for a `HostKey` or `Confirm` one, which
    /// the broker turns into a reply. The reader stops with `TimedOut` once `cancel` says so.
    fn answer(
        &self,
        prompt: &Prompt,
        cancel: &AnswerCancel,
    ) -> Result<Zeroizing<String>, AnswerError>;

    /// Shows a `Notice`. It must return at once and read nothing.
    fn notify(&self, prompt: &Prompt);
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

/// The answer a host-key question gets: `yes` only when the user typed it, else `no`. Never empty: ssh's host-key
/// `confirm()` reads an empty answer as no, but `ask_permission()` reads it as yes, so an empty one is never sent.
pub fn host_key_reply(typed: &str) -> &'static str {
    if is_explicit_yes(typed) { "yes" } else { "no" }
}

/// Whether the user explicitly answered yes: the word `yes`, after trimming. Enter, an empty answer or anything else
/// is not a yes.
pub fn is_explicit_yes(typed: &str) -> bool {
    typed.trim() == "yes"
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
    fn the_host_key_question_is_recognised_by_its_text_with_the_type_unset_or_confirm() {
        assert_eq!(Prompt::new(HOST_KEY, None).kind, PromptKind::HostKey);
        assert_eq!(
            Prompt::new(HOST_KEY, Some("confirm")).kind,
            PromptKind::HostKey
        );
    }

    #[test]
    fn an_unset_type_is_a_secret_so_nothing_unknown_is_answered_as_yes() {
        for text in [
            "deploy@vps's password: ",
            "Enter passphrase for key '/home/deploy/.ssh/id': ",
            "Enter PIN for authenticator: ",
            "Do you want to continue (yes/no)?",
            "Are you sure you want to continue connecting?",
        ] {
            assert_eq!(Prompt::new(text, None).kind, PromptKind::Secret, "{text}");
        }
    }

    #[test]
    fn confirm_is_a_yes_or_no_question() {
        let prompt = Prompt::new("Allow use of key deploy@vps?", Some("confirm"));
        assert_eq!(prompt.kind, PromptKind::Confirm);
    }

    #[test]
    fn none_is_a_notice_even_when_its_text_looks_like_a_question() {
        let touch = "Confirm user presence for key ED25519-SK SHA256:placeholder";
        assert_eq!(Prompt::new(touch, Some("none")).kind, PromptKind::Notice);
        assert_eq!(Prompt::new(HOST_KEY, Some("none")).kind, PromptKind::Notice);
    }

    #[test]
    fn an_unknown_type_is_a_confirm_question_so_it_fails_closed() {
        for prompt_type in ["", "CONFIRM", "None", "future-kind"] {
            assert_eq!(
                Prompt::new("Proceed?", Some(prompt_type)).kind,
                PromptKind::Confirm,
                "{prompt_type:?}"
            );
        }
    }

    #[test]
    fn only_the_typed_word_yes_is_a_yes_and_everything_else_is_no() {
        assert_eq!(host_key_reply("yes\n"), "yes");
        assert_eq!(host_key_reply("  yes "), "yes");
        for typed in ["", "\n", "y", "YES", "no", "fingerprint", "yes please"] {
            assert_eq!(host_key_reply(typed), "no", "{typed:?}");
            assert!(!is_explicit_yes(typed), "{typed:?}");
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
    fn a_long_host_key_prompt_is_classified_on_its_whole_text_and_cut_only_for_display() {
        let long = format!("{}{HOST_KEY}", "a".repeat(MAX_PROMPT_CHARS + 100));
        let prompt = Prompt::new(&long, None);
        assert_eq!(
            prompt.kind,
            PromptKind::HostKey,
            "the question past the cut still counts"
        );
        assert_eq!(prompt.text.chars().count(), MAX_PROMPT_CHARS);
    }

    #[test]
    fn a_cancel_ends_the_wait_at_its_deadline_or_when_called() {
        let called = AnswerCancel::new(Duration::from_secs(60));
        assert!(!called.is_cancelled());
        called.clone().cancel();
        assert!(called.is_cancelled(), "a clone shares the flag");
        assert!(AnswerCancel::new(Duration::ZERO).is_cancelled());
    }
}
