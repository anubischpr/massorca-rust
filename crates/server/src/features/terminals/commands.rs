//! The terminal commands, except the ones that attach.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "terminal.create",
            "Start a terminal in a workspace",
            "terminal.create",
            json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string" },
                    "shell": {
                        "type": "object",
                        "required": ["program"],
                        "properties": { "program": { "type": "string" }, "args": { "type": "array", "items": { "type": "string" } } }
                    },
                    "cwd": { "type": "string" },
                    "cols": { "type": "integer" },
                    "rows": { "type": "integer" },
                    "title": { "type": "string" },
                    "request_id": { "type": "string" },
                    "permission_mode": { "type": "string" }
                }
            }),
        ),
        command(
            "terminal.list",
            "List terminals",
            "terminal.list",
            json!({ "type": "object", "properties": { "workspace": { "type": "string" } } }),
        ),
        command(
            "terminal.show",
            "Show a terminal",
            "terminal.show",
            selector("terminal"),
        ),
        command(
            "terminal.send",
            "Type into a terminal",
            "terminal.input",
            json!({
                "type": "object",
                "required": ["terminal", "data"],
                "properties": { "terminal": { "type": "string" }, "data": { "type": "string" } }
            }),
        ),
        command(
            "terminal.resize",
            "Resize a terminal",
            "terminal.resize",
            json!({
                "type": "object",
                "required": ["terminal", "cols", "rows"],
                "properties": { "terminal": { "type": "string" }, "cols": { "type": "integer" }, "rows": { "type": "integer" } }
            }),
        ),
        command(
            "terminal.kill",
            "Stop a terminal's process",
            "terminal.kill",
            json!({
                "type": "object",
                "required": ["terminal"],
                "properties": { "terminal": { "type": "string" }, "force": { "type": "boolean" } }
            }),
        ),
        command(
            "terminal.close",
            "Stop a terminal and forget it",
            "terminal.close",
            selector("terminal"),
        ),
        command(
            "terminal.wait",
            "Wait until a terminal's process exits, up to a timeout",
            "terminal.wait",
            json!({
                "type": "object",
                "required": ["terminal", "condition"],
                "properties": {
                    "terminal": { "type": "string" },
                    "condition": { "type": "string", "enum": ["exit"] },
                    "timeout_ms": { "type": "integer" }
                }
            }),
        ),
        command(
            "terminal.ref.add",
            "Reference a terminal from another workspace",
            "terminal.ref_add",
            json!({
                "type": "object",
                "required": ["workspace", "terminal"],
                "properties": {
                    "workspace": { "type": "string" },
                    "terminal": { "type": "string" }
                }
            }),
        ),
        command(
            "terminal.ref.rm",
            "Remove a terminal reference from a workspace without stopping the terminal",
            "terminal.ref_remove",
            json!({
                "type": "object",
                "required": ["workspace", "terminal"],
                "properties": {
                    "workspace": { "type": "string" },
                    "terminal": { "type": "string" }
                }
            }),
        ),
    ]
}
