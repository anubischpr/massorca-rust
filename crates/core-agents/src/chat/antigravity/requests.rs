//! ACP `session/request_permission` handling and cancellation.

use massorca_protocol::methods::chat::{
    Approval, ApprovalDecision, ApprovalScope, ApprovalState, ApprovalSuggestion, ChatItemBody,
    NoticeLevel,
};
use serde_json::{Value, json};

use super::{AntigravityAdapter, Request, line_of, notice, text_of};
use crate::chat::adapter::{ApprovalAnswer, JournalOp, approval_key};
use crate::chat::claude::{bounded, bounded_name};

const REQUEST_PERMISSION: &str = "session/request_permission";

fn result_line(id: &Value, result: Value) -> Vec<u8> {
    line_of(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error_line(id: &Value, code: i64, message: &str) -> Vec<u8> {
    line_of(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
}

fn cancelled_line(id: &Value) -> Vec<u8> {
    result_line(id, json!({ "outcome": { "outcome": "cancelled" } }))
}

fn selected_line(id: &Value, option_id: &str) -> Vec<u8> {
    result_line(
        id,
        json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
    )
}

fn id_text(id: &Value) -> Option<String> {
    match id {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

impl AntigravityAdapter {
    fn request_id_of(&self, id: &Value) -> Option<String> {
        id_text(id).map(|text| format!("{}:{text}", self.run))
    }

    /// Handles an incoming JSON-RPC request from Antigravity ACP.
    pub(super) fn server_request(&mut self, method: &str, message: &Value) -> Vec<JournalOp> {
        let id = &message["id"];
        let params = &message["params"];
        if method == REQUEST_PERMISSION {
            return self.permission_request(id, params);
        }
        let name = bounded_name(method);
        vec![
            notice(
                NoticeLevel::Warning,
                format!(
                    "The agent asked for something MassOrca does not serve ({name}); it was refused."
                ),
            ),
            JournalOp::Send {
                bytes: error_line(
                    id,
                    -32601,
                    &format!("MassOrca does not serve {name} requests"),
                ),
            },
        ]
    }

    fn permission_request(&mut self, id: &Value, params: &Value) -> Vec<JournalOp> {
        if self.other_session(params) {
            return vec![JournalOp::Send {
                bytes: cancelled_line(id),
            }];
        }
        let Some(request_id) = self.request_id_of(id) else {
            return vec![
                notice(
                    NoticeLevel::Warning,
                    "A permission request from the agent could not be read; it was denied.",
                ),
                JournalOp::Send {
                    bytes: cancelled_line(id),
                },
            ];
        };
        let tool_call = &params["toolCall"];
        let tool_use_id = text_of(&tool_call["toolCallId"]).map(str::to_owned);
        let tool_name = text_of(&tool_call["title"])
            .or_else(|| text_of(&tool_call["kind"]))
            .unwrap_or("tool");
        let raw_input = if tool_call["rawInput"].is_null() {
            tool_name.to_owned()
        } else if let Some(s) = tool_call["rawInput"].as_str() {
            s.to_owned()
        } else {
            tool_call["rawInput"].to_string()
        };
        let (input_summary, truncated) = bounded(&raw_input);

        let mut allow_once = None;
        let mut allow_always = None;
        let mut reject_once = None;
        let mut reject_always = None;
        for option in params["options"].as_array().into_iter().flatten() {
            let Some(option_id) = text_of(&option["optionId"]) else {
                continue;
            };
            match option["kind"].as_str() {
                Some("allow_once") if allow_once.is_none() => {
                    allow_once = Some(option_id.to_owned());
                }
                Some("allow_always") if allow_always.is_none() => {
                    allow_always = Some(option_id.to_owned());
                }
                Some("reject_once") if reject_once.is_none() => {
                    reject_once = Some(option_id.to_owned());
                }
                Some("reject_always") if reject_always.is_none() => {
                    reject_always = Some(option_id.to_owned());
                }
                _ => {}
            }
        }

        if self.is_bypass_mode()
            && let Some(option_id) = allow_always.as_deref().or(allow_once.as_deref())
        {
            self.requests.remove(&request_id);
            return vec![JournalOp::Send {
                bytes: selected_line(id, option_id),
            }];
        }

        let suggestions = allow_always
            .as_ref()
            .map(|_| {
                vec![ApprovalSuggestion {
                    kind: "allow_always".to_owned(),
                    rules: vec![input_summary.clone()],
                    destination: "session".to_owned(),
                }]
            })
            .unwrap_or_default();

        let approval = Approval {
            request_id: request_id.clone(),
            tool: bounded_name(tool_name),
            input_summary,
            truncated,
            tool_use_id,
            can_always: allow_always.is_some(),
            suggestions,
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        };
        let body = ChatItemBody::Approval(approval.clone());
        self.requests.insert(
            request_id.clone(),
            Request {
                id: id.clone(),
                allow_once,
                allow_always,
                reject_once,
                reject_always,
            },
        );
        vec![JournalOp::Add {
            key: Some(approval_key(&request_id)),
            parent: None,
            body,
        }]
    }

    /// Encodes a user approval decision for a pending ACP permission request.
    pub(super) fn answer_line(
        &mut self,
        request_id: &str,
        answer: &ApprovalAnswer,
    ) -> Option<Vec<u8>> {
        let req = self.requests.get(request_id)?;
        let option = match (answer.decision, answer.scope) {
            (ApprovalDecision::Allow, ApprovalScope::Always) => {
                req.allow_always.as_deref().or(req.allow_once.as_deref())
            }
            (ApprovalDecision::Allow, ApprovalScope::Once | ApprovalScope::Unknown) => {
                req.allow_once.as_deref().or(req.allow_always.as_deref())
            }
            (ApprovalDecision::Deny, ApprovalScope::Always) => {
                req.reject_always.as_deref().or(req.reject_once.as_deref())
            }
            (ApprovalDecision::Deny, ApprovalScope::Once | ApprovalScope::Unknown) => {
                req.reject_once.as_deref().or(req.reject_always.as_deref())
            }
        };
        Some(match option {
            Some(option_id) => selected_line(&req.id, option_id),
            None => cancelled_line(&req.id),
        })
    }

    /// Cancels all pending permission requests when a turn is interrupted.
    pub(super) fn cancel_requests(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (_, req) in self.requests.drain() {
            bytes.extend(cancelled_line(&req.id));
        }
        bytes
    }
}
