//! Claude Code's conversations: `projects/<folder>/<session>.jsonl`, one JSON object per line (decision 0157).

use massorca_protocol::methods::history::Role;
use serde_json::Value;

use super::{HistoryReader, Line, Turn};
use crate::log_files::timestamp_ms;

pub(super) const KIND: &str = "claude";

/// Claude Code's logs: one folder below `projects`, one file per session.
#[derive(Debug)]
pub(super) struct ClaudeHistory;

impl HistoryReader for ClaudeHistory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn log_root(&self) -> (&'static str, usize) {
        ("projects", 1)
    }

    fn read_line(&self, line: &Value) -> Line {
        // A side chain is a subagent's exchange, not part of the conversation.
        if line.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return Line::default();
        }
        let mut out = Line {
            at_ms: line.get("timestamp").and_then(timestamp_ms),
            project: text_field(line, "cwd"),
            ..Line::default()
        };
        let content = line
            .get("message")
            .and_then(|message| message.get("content"));
        match line.get("type").and_then(Value::as_str) {
            // A meta line is the CLI's own note, not something the person wrote.
            Some("user") if line.get("isMeta").and_then(Value::as_bool) != Some(true) => {
                out.turn = turn(Role::User, content);
            }
            Some("assistant") => out.turn = turn(Role::Assistant, content),
            Some("summary") => out.title = text_field(line, "summary"),
            _ => {}
        }
        out
    }
}

/// A non-empty string field of a log line.
fn text_field(line: &Value, name: &str) -> Option<String> {
    line.get(name)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The text of a message's content: a plain string, or the joined `text` blocks of a list. Tool calls and results hold no
/// text here, so they make no message.
fn turn(role: Role, content: Option<&Value>) -> Option<Turn> {
    let text = match content? {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n")
            .trim()
            .to_owned(),
        _ => return None,
    };
    (!text.is_empty()).then_some(Turn { role, text })
}
