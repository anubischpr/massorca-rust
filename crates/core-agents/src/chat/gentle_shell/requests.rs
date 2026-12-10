//! Pi RPC `extension_ui_request` dialogs and notifications.

use massorca_protocol::methods::chat::{
    Approval, ApprovalDecision, ApprovalScope, ApprovalState, ApprovalSuggestion, ChatItemBody,
    NoticeLevel,
};
use serde_json::{Value, json};

use super::{Dialog, GentleShellAdapter, Request, line_of, notice, text_of};
use crate::chat::adapter::{ApprovalAnswer, JournalOp, approval_key};
use crate::chat::claude::{bounded, bounded_name};

fn cancel_dialog(raw_id: &str) -> Vec<u8> {
    line_of(&json!({
        "type": "extension_ui_response",
        "id": raw_id,
        "cancelled": true,
    }))
}

fn confirm_dialog(raw_id: &str, confirmed: bool) -> Vec<u8> {
    line_of(&json!({
        "type": "extension_ui_response",
        "id": raw_id,
        "confirmed": confirmed,
    }))
}

fn select_dialog(raw_id: &str, value: &str) -> Vec<u8> {
    line_of(&json!({
        "type": "extension_ui_response",
        "id": raw_id,
        "value": value,
    }))
}

fn pick_select_options(options: &[Value]) -> (Option<String>, Option<String>, Option<String>) {
    let labels: Vec<&str> = options.iter().filter_map(Value::as_str).collect();
    let allow_always = labels
        .iter()
        .find(|label| {
            let lower = label.to_ascii_lowercase();
            lower.contains("always") || lower.contains("session")
        })
        .map(|s| (*s).to_owned());
    let allow_once = labels
        .iter()
        .find(|label| {
            let lower = label.to_ascii_lowercase();
            (lower.contains("allow") || lower.contains("yes") || lower.contains("approve"))
                && !lower.contains("always")
        })
        .or_else(|| labels.first())
        .map(|s| (*s).to_owned());
    let deny = labels
        .iter()
        .find(|label| {
            let lower = label.to_ascii_lowercase();
            lower.contains("deny")
                || lower.contains("block")
                || lower.contains("no")
                || lower.contains("reject")
                || lower.contains("cancel")
        })
        .map(|s| (*s).to_owned());
    (allow_once, allow_always, deny)
}

impl GentleShellAdapter {
    /// Handles one `extension_ui_request` record from Pi RPC.
    pub(super) fn extension_ui_request(&mut self, record: &Value) -> Vec<JournalOp> {
        let Some(method) = text_of(&record["method"]) else {
            return Vec::new();
        };
        let raw_id = text_of(&record["id"]).unwrap_or_default();
        match method {
            "notify" => {
                let Some(message) = text_of(&record["message"]) else {
                    return Vec::new();
                };
                let level = match record["notifyType"].as_str() {
                    Some("warning") => NoticeLevel::Warning,
                    Some("error") => NoticeLevel::Error,
                    _ => NoticeLevel::Info,
                };
                vec![notice(level, bounded(message).0)]
            }
            "setStatus" | "setWidget" | "setTitle" | "set_editor_text" => Vec::new(),
            "confirm" if !raw_id.is_empty() => self.confirm_request(raw_id, record),
            "select" if !raw_id.is_empty() => self.select_request(raw_id, record),
            "input" | "editor" if !raw_id.is_empty() => vec![
                notice(
                    NoticeLevel::Warning,
                    format!("The agent opened an unsupported {method} dialog; it was cancelled."),
                ),
                JournalOp::Send {
                    bytes: cancel_dialog(raw_id),
                },
            ],
            _ => Vec::new(),
        }
    }

    fn confirm_request(&mut self, raw_id: &str, record: &Value) -> Vec<JournalOp> {
        let request_id = format!("{}:{raw_id}", self.run);
        if self.is_bypass_mode() {
            self.requests.remove(&request_id);
            return vec![JournalOp::Send {
                bytes: confirm_dialog(raw_id, true),
            }];
        }
        let title = text_of(&record["title"]).unwrap_or("Confirm action");
        let message = text_of(&record["message"]).unwrap_or(title);
        let (input_summary, truncated) = bounded(message);
        let approval = Approval {
            request_id: request_id.clone(),
            tool: bounded_name(title),
            input_summary,
            truncated,
            tool_use_id: None,
            can_always: false,
            suggestions: Vec::new(),
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        };
        self.requests.insert(
            request_id.clone(),
            Request {
                raw_id: raw_id.to_owned(),
                dialog: Dialog::Confirm,
            },
        );
        vec![JournalOp::Add {
            key: Some(approval_key(&request_id)),
            parent: None,
            body: ChatItemBody::Approval(approval),
        }]
    }

    fn select_request(&mut self, raw_id: &str, record: &Value) -> Vec<JournalOp> {
        let options = record["options"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (allow_once, allow_always, deny) = pick_select_options(options);
        if allow_once.is_none() && allow_always.is_none() {
            return vec![JournalOp::Send {
                bytes: cancel_dialog(raw_id),
            }];
        }
        let request_id = format!("{}:{raw_id}", self.run);
        if self.is_bypass_mode()
            && let Some(choice) = allow_always.as_deref().or(allow_once.as_deref())
        {
            self.requests.remove(&request_id);
            return vec![JournalOp::Send {
                bytes: select_dialog(raw_id, choice),
            }];
        }
        let title = text_of(&record["title"]).unwrap_or("Choose permission");
        let (input_summary, truncated) = bounded(title);
        let suggestions = allow_always
            .as_ref()
            .map(|label| {
                vec![ApprovalSuggestion {
                    kind: "select".to_owned(),
                    rules: vec![bounded(label).0],
                    destination: "session".to_owned(),
                }]
            })
            .unwrap_or_default();
        let approval = Approval {
            request_id: request_id.clone(),
            tool: bounded_name(title),
            input_summary,
            truncated,
            tool_use_id: None,
            can_always: allow_always.is_some(),
            suggestions,
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        };
        self.requests.insert(
            request_id.clone(),
            Request {
                raw_id: raw_id.to_owned(),
                dialog: Dialog::Select {
                    allow_once,
                    allow_always,
                    deny,
                },
            },
        );
        vec![JournalOp::Add {
            key: Some(approval_key(&request_id)),
            parent: None,
            body: ChatItemBody::Approval(approval),
        }]
    }

    /// Encodes the user's answer for a pending `extension_ui_request` dialog.
    pub(super) fn answer_line(
        &mut self,
        request_id: &str,
        answer: &ApprovalAnswer,
    ) -> Option<Vec<u8>> {
        let req = self.requests.get(request_id)?;
        Some(match &req.dialog {
            Dialog::Confirm => {
                confirm_dialog(&req.raw_id, answer.decision == ApprovalDecision::Allow)
            }
            Dialog::Select {
                allow_once,
                allow_always,
                deny,
            } => match answer.decision {
                ApprovalDecision::Allow => {
                    let chosen = match answer.scope {
                        ApprovalScope::Always => allow_always.as_deref().or(allow_once.as_deref()),
                        ApprovalScope::Once | ApprovalScope::Unknown => {
                            allow_once.as_deref().or(allow_always.as_deref())
                        }
                    };
                    match chosen {
                        Some(label) => select_dialog(&req.raw_id, label),
                        None => cancel_dialog(&req.raw_id),
                    }
                }
                ApprovalDecision::Deny => match deny.as_deref() {
                    Some(label) => select_dialog(&req.raw_id, label),
                    None => cancel_dialog(&req.raw_id),
                },
            },
        })
    }

    /// Cancels all pending UI dialogs on interrupt.
    pub(super) fn cancel_requests(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (_, req) in self.requests.drain() {
            bytes.extend(cancel_dialog(&req.raw_id));
        }
        bytes
    }
}
