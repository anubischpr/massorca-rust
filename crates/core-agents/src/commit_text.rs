//! Commit messages by a one-shot run: the prompt a run receives and the message read back from its reply. The run itself
//! is the chat title's one-shot form ([`crate::oneshot`]): no session, no transcript, a scratch folder outside the
//! workspace, so the agent sees only the change text this prompt carries.

use std::time::Duration;

/// How long a commit message run may take: reading a diff takes longer than naming a chat.
pub const COMMIT_MESSAGE_TIMEOUT: Duration = Duration::from_secs(90);
/// The most change text a prompt carries. The prompt is one command-line argument, and a Windows `.cmd` launcher
/// refuses a command line past 8191 characters, so the whole prompt stays well below that.
pub const CHANGES_BUDGET: usize = 6 * 1024;
/// The most recent commit subjects a prompt quotes, so the message follows the repository's style.
pub const RECENT_SUBJECTS: usize = 8;
/// The longest message kept from a reply; the message is one line, as the commit box is.
const MESSAGE_MAX_CHARS: usize = 200;
/// Said in place of the change text past [`CHANGES_BUDGET`].
const CUT_NOTE: &str = " [the rest of the changes is cut]";

const INSTRUCTION: &str = "Write a one-line git commit message for the changes below: a subject of at most 72 characters in the imperative mood, following the style and language of the recent commit subjects when they are given (for example Conventional Commits such as feat(scope): ...). Output ONLY that one line, with no quotes, markdown, labels or commentary. Line breaks inside the changes below are written as \\n.";

/// The one line a commit message run receives: the instruction, the recent subjects and the change text with each line
/// break written as `\n`, cut to [`CHANGES_BUDGET`]. A Windows `.cmd` launcher refuses an argument that holds a line
/// break, and control characters never reach a run.
pub fn commit_message_prompt(changes: &str, recent_subjects: &[String]) -> String {
    let mut text = INSTRUCTION.to_owned();
    let subjects: Vec<String> = recent_subjects
        .iter()
        .map(|subject| one_line(subject))
        .filter(|subject| !subject.is_empty())
        .take(RECENT_SUBJECTS)
        .collect();
    if !subjects.is_empty() {
        text.push_str(" Recent commit subjects: ");
        text.push_str(&subjects.join(" | "));
        text.push('.');
    }
    text.push_str(" Changes: ");
    let escaped = escaped_changes(changes);
    if escaped.chars().count() > CHANGES_BUDGET {
        text.extend(escaped.chars().take(CHANGES_BUDGET));
        text.push_str(CUT_NOTE);
    } else {
        text.push_str(&escaped);
    }
    text
}

/// The change text on one line: `\r\n` and `\n` become the two characters `\n`, a tab becomes a space, and every other
/// control character is dropped.
fn escaped_changes(changes: &str) -> String {
    let mut text = String::with_capacity(changes.len());
    for ch in changes.trim().replace("\r\n", "\n").chars() {
        match ch {
            '\n' => text.push_str("\\n"),
            '\t' => text.push(' '),
            ch if ch.is_control() => {}
            ch => text.push(ch),
        }
    }
    text
}

/// A subject on one line, with runs of whitespace as one space and no control characters.
fn one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect()
}

/// The one-line commit message a reply holds: its first line that is not blank or a markdown fence, with control
/// characters dropped, a leading label and wrapping quotes removed, cut to [`MESSAGE_MAX_CHARS`]. `None` when nothing
/// usable is left. A reply that copied the prompt's escaping, writing its line breaks as `\n`, is read the same way.
pub fn commit_message(reply: &str) -> Option<String> {
    let text = reply.replace("\\n", "\n");
    let mut message = text
        .lines()
        .map(|line| {
            line.chars()
                .map(|ch| if ch == '\t' { ' ' } else { ch })
                .filter(|ch| !ch.is_control())
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .find(|line| !line.is_empty() && !line.starts_with("```"))?;
    let lowered = message.to_lowercase();
    for label in ["commit message:", "commit:", "message:", "subject:"] {
        if lowered.starts_with(label) {
            message = message[label.len()..].trim_start().to_owned();
            break;
        }
    }
    for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`'), ('“', '”')] {
        if message.chars().count() > 1 && message.starts_with(open) && message.ends_with(close) {
            message = message[open.len_utf8()..message.len() - close.len_utf8()]
                .trim()
                .to_owned();
        }
    }
    if message.chars().count() > MESSAGE_MAX_CHARS {
        message = message.chars().take(MESSAGE_MAX_CHARS).collect();
        message = message.trim_end().to_owned();
    }
    (!message.is_empty()).then_some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_is_one_line_with_the_changes_escaped() {
        let prompt = commit_message_prompt(
            "diff --git a/x b/x\r\n+\tadded\n-removed\u{7}\n",
            &[
                "feat(ui): add a button".to_owned(),
                "  fix:\n the parser ".to_owned(),
            ],
        );
        assert!(!prompt.contains('\n') && !prompt.contains('\r'), "{prompt}");
        assert!(
            prompt.contains("Recent commit subjects: feat(ui): add a button | fix: the parser.")
        );
        assert!(prompt.ends_with("Changes: diff --git a/x b/x\\n+ added\\n-removed"));
        assert!(!prompt.chars().any(|ch| ch.is_control()));
    }

    #[test]
    fn the_changes_are_cut_to_the_budget() {
        let changes = "a".repeat(CHANGES_BUDGET * 2);
        let prompt = commit_message_prompt(&changes, &[]);
        assert!(prompt.ends_with(CUT_NOTE));
        assert!(!prompt.contains("Recent commit subjects"));
        assert!(prompt.chars().count() < INSTRUCTION.len() + CHANGES_BUDGET + 64);
    }

    #[test]
    fn the_first_line_of_a_reply_is_the_message() {
        assert_eq!(
            commit_message("\nfeat(ui): generate commit messages\n\nAdds a button.\n").as_deref(),
            Some("feat(ui): generate commit messages")
        );
        assert_eq!(
            commit_message("fix: a\\n\\nbody").as_deref(),
            Some("fix: a")
        );
    }

    #[test]
    fn fences_labels_and_quotes_are_removed() {
        assert_eq!(
            commit_message("```text\nfix: trim the parser input\n```").as_deref(),
            Some("fix: trim the parser input")
        );
        assert_eq!(
            commit_message("Commit message: \"fix: trim input\"").as_deref(),
            Some("fix: trim input")
        );
        assert_eq!(
            commit_message("`fix:\ttrim input`\u{7}").as_deref(),
            Some("fix: trim input")
        );
    }

    #[test]
    fn an_empty_reply_is_no_message() {
        assert_eq!(commit_message("  \n```\n```\n"), None);
        assert_eq!(commit_message(""), None);
    }

    #[test]
    fn a_long_reply_is_cut() {
        let long = "x".repeat(MESSAGE_MAX_CHARS + 10);
        assert_eq!(
            commit_message(&long).map(|message| message.chars().count()),
            Some(MESSAGE_MAX_CHARS)
        );
    }
}
