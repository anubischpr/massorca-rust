//! Codex's conversations: `sessions/YYYY/MM/DD/rollout-*.jsonl`, one JSON object per line (decision 0157).

use massorca_protocol::methods::history::Role;
use serde_json::Value;

use super::{HistoryReader, Line, Turn};
use crate::log_files::timestamp_ms;

pub(super) const KIND: &str = "codex";

/// User text the CLI injects into a rollout: the environment and the instructions, not the person's prompts.
const INJECTED: [&str; 3] = [
    "<environment_context>",
    "<user_instructions>",
    "# AGENTS.md instructions",
];

/// Codex's rollouts: three folders below `sessions` (year, month, day), one file per session.
#[derive(Debug)]
pub(super) struct CodexHistory;

impl HistoryReader for CodexHistory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn log_root(&self) -> (&'static str, usize) {
        ("sessions", 3)
    }

    fn read_line(&self, line: &Value) -> Line {
        let mut out = Line {
            at_ms: line.get("timestamp").and_then(timestamp_ms),
            ..Line::default()
        };
        let payload = line.get("payload");
        match line.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                out.project = payload
                    .and_then(|payload| payload.get("cwd"))
                    .and_then(Value::as_str)
                    .filter(|cwd| !cwd.is_empty())
                    .map(str::to_owned);
            }
            Some("response_item") => {
                out.turn = payload
                    .filter(|payload| {
                        payload.get("type").and_then(Value::as_str) == Some("message")
                    })
                    .and_then(message_turn);
            }
            _ => {}
        }
        out
    }
}

/// A message item: a prompt or a reply with text. Other roles and the CLI's injected user text make no message.
fn message_turn(payload: &Value) -> Option<Turn> {
    let role = match payload.get("role").and_then(Value::as_str)? {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => return None,
    };
    let text = payload
        .get("content")?
        .as_array()?
        .iter()
        .filter(|item| {
            matches!(
                item.get("type").and_then(Value::as_str),
                Some("input_text" | "output_text" | "text")
            )
        })
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_owned();
    let injected = role == Role::User && INJECTED.iter().any(|prefix| text.starts_with(prefix));
    (!text.is_empty() && !injected).then_some(Turn { role, text })
}
