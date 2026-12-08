//! View model and pure presentation rules for SSH askpass dialogs and notices (REM-03, decision 0139).
//! Free of GPUI types so every escaping, classification, and response rule tests in plain Rust.

use massorca_core_remote::ssh_prompt::{PromptKind, escape_for_display};
use zeroize::Zeroizing;

use crate::service::{SshPromptNotice, SshPromptRequest, SshPromptResponse};

/// Presentation model for a modal SSH askpass dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPromptView {
    pub id: u64,
    pub host: String,
    pub target: String,
    pub kind: PromptKind,
    pub title: String,
    pub subtitle: String,
    /// Escaped prompt text from ssh (never raw control or bidi characters).
    pub prompt_text: String,
    /// Warning lines shown below the prompt (non-empty for host-key confirmation).
    pub loss: Vec<String>,
    pub action_label: &'static str,
    pub cancel_label: &'static str,
    pub needs_secret_input: bool,
}

/// Converts a pending [`SshPromptRequest`] into a modal [`SshPromptView`].
/// Notices return `None` because they never block in a modal dialog.
pub fn view_for_request(request: &SshPromptRequest) -> Option<SshPromptView> {
    if request.kind == PromptKind::Notice {
        return None;
    }
    let host = escape_for_display(&request.host);
    let target = escape_for_display(&request.target);
    let subtitle = if target.is_empty() || target == host {
        format!("Host {host}")
    } else {
        format!("Host {host} ({target})")
    };
    let prompt_text = escape_for_display(&request.text);
    let (title, loss, action_label, cancel_label, needs_secret_input) = match request.kind {
        PromptKind::Secret => (
            "SSH authentication".to_owned(),
            Vec::new(),
            "Authenticate",
            "Cancel",
            true,
        ),
        PromptKind::HostKey => (
            "Verify SSH host key".to_owned(),
            vec!["Only trust this key if the fingerprint matches your server.".to_owned()],
            "Trust host key",
            "Reject",
            false,
        ),
        PromptKind::Confirm => (
            "Confirm SSH prompt".to_owned(),
            Vec::new(),
            "Allow",
            "Decline",
            false,
        ),
        PromptKind::Notice => return None,
    };
    Some(SshPromptView {
        id: request.id,
        host,
        target,
        kind: request.kind,
        title,
        subtitle,
        prompt_text,
        loss,
        action_label,
        cancel_label,
        needs_secret_input,
    })
}

/// Formats a non-blocking [`SshPromptNotice`] for the shell banner, escaping both host and text.
pub fn notice_banner_text(notice: &SshPromptNotice) -> String {
    format!(
        "[{}] {}",
        escape_for_display(&notice.host),
        escape_for_display(&notice.text)
    )
}

/// Whether the primary dialog action may be submitted for `kind` and the current `secret_text`.
pub fn can_submit_prompt(kind: PromptKind, secret_text: &str) -> bool {
    match kind {
        PromptKind::Secret => !secret_text.is_empty(),
        PromptKind::HostKey | PromptKind::Confirm => true,
        PromptKind::Notice => false,
    }
}

/// Builds the broker response when the user confirms or submits the prompt dialog.
pub fn submit_response(kind: PromptKind, secret_text: &str) -> SshPromptResponse {
    match kind {
        PromptKind::Secret => SshPromptResponse::Answer(Zeroizing::new(secret_text.to_owned())),
        PromptKind::HostKey | PromptKind::Confirm => {
            SshPromptResponse::Answer(Zeroizing::new("yes".to_owned()))
        }
        PromptKind::Notice => SshPromptResponse::Declined,
    }
}

/// Builds the broker response when the user cancels, rejects, or presses Escape.
pub fn dismiss_response(kind: PromptKind) -> SshPromptResponse {
    match kind {
        PromptKind::HostKey => SshPromptResponse::Answer(Zeroizing::new("no".to_owned())),
        PromptKind::Secret | PromptKind::Confirm | PromptKind::Notice => {
            SshPromptResponse::Declined
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: PromptKind, text: &str) -> SshPromptRequest {
        SshPromptRequest {
            id: 7,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            kind,
            text: text.to_owned(),
        }
    }

    #[test]
    fn secret_prompt_requires_non_empty_input_and_escapes_control_sequences() {
        let view = view_for_request(&request(
            PromptKind::Secret,
            "deploy@vps\u{1b}[2J's password: ",
        ))
        .expect("secret view");
        assert!(view.needs_secret_input);
        assert_eq!(view.title, "SSH authentication");
        assert_eq!(view.action_label, "Authenticate");
        assert!(!view.prompt_text.contains('\u{1b}'));
        assert!(view.prompt_text.contains("\\u{1b}[2J"));
        assert!(!can_submit_prompt(PromptKind::Secret, ""));
        assert!(can_submit_prompt(PromptKind::Secret, "pass"));
    }

    #[test]
    fn host_key_prompt_warns_and_dismisses_with_explicit_no() {
        let view = view_for_request(&request(
            PromptKind::HostKey,
            "Are you sure you want to continue connecting (yes/no/[fingerprint])?",
        ))
        .expect("host key view");
        assert!(!view.needs_secret_input);
        assert_eq!(view.action_label, "Trust host key");
        assert_eq!(view.cancel_label, "Reject");
        assert_eq!(view.loss.len(), 1);
        assert!(can_submit_prompt(PromptKind::HostKey, ""));

        match submit_response(PromptKind::HostKey, "") {
            SshPromptResponse::Answer(ans) => assert_eq!(ans.as_str(), "yes"),
            SshPromptResponse::Declined => panic!("expected explicit yes"),
        }
        match dismiss_response(PromptKind::HostKey) {
            SshPromptResponse::Answer(ans) => assert_eq!(ans.as_str(), "no"),
            SshPromptResponse::Declined => panic!("expected explicit no"),
        }
    }

    #[test]
    fn confirm_prompt_submits_yes_and_dismisses_as_declined() {
        let view = view_for_request(&request(
            PromptKind::Confirm,
            "Allow use of key deploy@vps?",
        ))
        .expect("confirm view");
        assert!(!view.needs_secret_input);
        assert_eq!(view.action_label, "Allow");
        assert_eq!(view.cancel_label, "Decline");

        match submit_response(PromptKind::Confirm, "") {
            SshPromptResponse::Answer(ans) => assert_eq!(ans.as_str(), "yes"),
            SshPromptResponse::Declined => panic!("expected yes"),
        }
        assert!(matches!(
            dismiss_response(PromptKind::Confirm),
            SshPromptResponse::Declined
        ));
    }

    #[test]
    fn notice_prompt_produces_no_modal_dialog_and_escapes_banner_text() {
        assert_eq!(
            view_for_request(&request(PromptKind::Notice, "Touch key")),
            None
        );
        let text = notice_banner_text(&SshPromptNotice {
            id: 1,
            host: "vps\u{202e}".to_owned(),
            target: "deploy@vps.example".to_owned(),
            text: "Confirm user presence\nnow".to_owned(),
        });
        assert_eq!(text, "[vps\\u{202e}] Confirm user presence\\u{a}now");
    }
}
