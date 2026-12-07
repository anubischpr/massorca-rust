//! The history commands: `history.list`, `history.show`, and `history.import`.

use serde_json::{Value, json};

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "history.list",
            "List the Claude Code, Codex, and Antigravity conversations this host kept",
            "history.list",
            history_list_args(),
        ),
        command(
            "history.show",
            "Show one page of a local conversation's messages",
            "history.show",
            history_show_args(),
        ),
        command(
            "history.import",
            "Import a local Claude Code, Codex, or Antigravity conversation into a workspace",
            "history.import",
            history_import_args(),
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

/// The conversation and workspace `history.import` takes.
fn history_import_args() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "workspace": { "type": "string" },
            "title": { "type": "string" }
        },
        "required": ["id", "workspace"]
    })
}
