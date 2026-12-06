//! The agent chat commands.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "agent.chat.subscribe",
            "Stream a chat session's transcript from a cursor",
            "agent.chat.subscribe",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string" },
                    "after": {
                        "type": "object",
                        "properties": { "epoch": { "type": "string" }, "seq": { "type": "integer" } }
                    },
                    "limit": { "type": "integer" }
                }
            }),
        ),
        command(
            "agent.chat.start",
            "Start an agent session whose run is a structured chat",
            "agent.chat.start",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string" },
                    "workspace": { "type": "string" },
                    "prompt": { "type": "string" },
                    "title": { "type": "string" },
                    "read_only": { "type": "boolean" },
                    "permission_mode": { "type": "string" },
                    "model": { "type": "string" },
                    "effort": { "type": "string" },
                    "request_id": { "type": "string" },
                    "trust_vendor_home": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.chat.approval.answer",
            "Answer a chat session's permission request",
            "agent.chat.approval.answer",
            json!({
                "type": "object",
                "required": ["session", "request_id", "decision"],
                "properties": {
                    "session": { "type": "string" },
                    "request_id": { "type": "string" },
                    "decision": { "type": "string", "enum": ["allow", "deny"] },
                    "scope": { "type": "string", "enum": ["once", "always"] },
                    "message": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.chat.interrupt",
            "Interrupt a chat session's running turn and keep the session",
            "agent.chat.interrupt",
            selector("session"),
        ),
        command(
            "agent.chat.history",
            "Page back through a chat session's transcript",
            "agent.chat.history",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string" },
                    "before": {
                        "type": "object",
                        "properties": { "epoch": { "type": "string" }, "seq": { "type": "integer" } }
                    },
                    "limit": { "type": "integer" }
                }
            }),
        ),
    ]
}
