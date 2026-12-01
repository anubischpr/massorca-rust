//! Codex's rollouts: `sessions/YYYY/MM/DD/rollout-*.jsonl`.

use std::path::{Path, PathBuf};

use massorca_protocol::methods::history::Role;
use serde_json::{Value, json};

use super::{SESSION, T0, T1, T2, home, millis, write_lines};
use crate::history;

const ROLLOUT: &str = "rollout-2026-11-27T10-00-00-0195c0de-0000-7000-8000-0000000000b1";

fn rollout(root: &Path) -> PathBuf {
    root.join("sessions/2026/11/27")
        .join(format!("{ROLLOUT}.jsonl"))
}

fn message(at: &str, role: &str, kind: &str, text: &str) -> Value {
    json!({ "timestamp": at, "type": "response_item",
            "payload": { "type": "message", "role": role, "content": [{ "type": kind, "text": text }] } })
}

#[test]
fn codex_lists_rollouts_with_their_working_folder_and_skips_injected_context() {
    let root = tempfile::tempdir().unwrap();
    write_lines(
        &rollout(root.path()),
        &[
            json!({ "timestamp": T0, "type": "session_meta",
                    "payload": { "id": SESSION, "timestamp": T0, "cwd": "/work/api" } }),
            message(
                T0,
                "user",
                "input_text",
                "<environment_context>\n  <cwd>/work/api</cwd>\n</environment_context>",
            ),
            message(T0, "developer", "input_text", "Sandbox rules"),
            message(T1, "user", "input_text", "Fix the retry loop"),
            json!({ "timestamp": T1, "type": "response_item",
                    "payload": { "type": "function_call", "name": "shell", "arguments": "{}" } }),
            json!({ "timestamp": T1, "type": "event_msg", "payload": { "type": "token_count" } }),
            message(T2, "assistant", "output_text", "Fixed it."),
        ],
    );
    let homes = [home("codex", "default", root.path())];

    let listed = history::list(&homes, Some("codex"));

    let conversation = &listed.conversations[0];
    assert_eq!(conversation.id, format!("codex/default/{ROLLOUT}"));
    assert_eq!(conversation.kind, "codex");
    assert_eq!(conversation.title.as_deref(), Some("Fix the retry loop"));
    assert_eq!(conversation.project.as_deref(), Some("/work/api"));
    assert_eq!(conversation.message_count, 2);
    assert_eq!(conversation.started_at_ms, Some(millis(T0)));
    assert_eq!(conversation.updated_at_ms, Some(millis(T2)));
    let shown = history::show(&homes, &conversation.id, 0, 10).unwrap();
    let texts: Vec<&str> = shown
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(texts, ["Fix the retry loop", "Fixed it."]);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[1].role, Role::Assistant);
}
