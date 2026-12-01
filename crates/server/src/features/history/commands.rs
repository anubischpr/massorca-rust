//! The history commands: `history.list` and `history.show`.

use serde_json::{Value, json};

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "history.list",
            "List the Claude Code and Codex conversations this host kept",
            "history.list",
            history_list_args(),
        ),
        command(
            "history.show",
            "Show one page of a local conversation's messages",
            "history.show",
            history_show_args(),
        ),
    ]
}

/// The selection `history.list` takes.
fn history_list_args() -> Value {
    json!({
        "type": "object",
        "properties": { "kind": { "type": "string" } }
    })
}

/// The conversation and the page `history.show` takes.
fn history_show_args() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "offset": { "type": "integer" },
            "limit": { "type": "integer" }
        },
        "required": ["id"]
    })
}
