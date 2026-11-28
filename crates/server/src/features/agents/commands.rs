//! The agent commands, except the chat ones.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, no_args, selector};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "agent.kinds",
            "List agent kinds: package state (installed), whether a program is detected, and problems",
            "agent.kinds",
            no_args(),
        ),
        command(
            "agent.models",
            "List the models a kind's picker offers for an account: declared choices, then the vendor CLI's listing",
            "agent.models",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string" },
                    "account": { "type": "string" },
                    "refresh": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.start",
            "Start an agent in a workspace, or with no project in the conversations folder",
            "agent.start",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "workspace": { "type": "string" },
                    "kind": { "type": "string" },
                    "prompt": { "type": "string" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "read_only": { "type": "boolean" },
                    "title": { "type": "string" },
                    "request_id": { "type": "string" },
                    "model": { "type": "string" },
                    "effort": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.list",
            "List agent sessions",
            "agent.list",
            json!({
                "type": "object",
                "properties": { "workspace": { "type": "string" }, "archived": { "type": "boolean" } }
            }),
        ),
        command(
            "agent.status",
            "Show an agent session's execution and activity",
            "agent.show",
            json!({ "type": "object", "properties": { "session": { "type": "string" } } }),
        ),
        command(
            "agent.stop",
            "Stop an agent session's run",
            "agent.stop",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": { "session": { "type": "string" }, "force": { "type": "boolean" } }
            }),
        ),
        command(
            "agent.prompt",
            "Type a prompt into an agent session's terminal",
            "agent.prompt",
            json!({
                "type": "object",
                "required": ["session", "text"],
                "properties": {
                    "session": { "type": "string" },
                    "text": { "type": "string" },
                    "force": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.queue.add",
            "Queue a prompt behind a busy agent",
            "agent.queue",
            json!({
                "type": "object",
                "required": ["session", "text"],
                "properties": {
                    "session": { "type": "string" },
                    "text": { "type": "string" },
                    "request_id": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.queue.list",
            "List the queued prompts of a session",
            "agent.queue.list",
            selector("session"),
        ),
        command(
            "agent.queue.edit",
            "Replace the text of a waiting or failed queued prompt",
            "agent.queue.edit",
            json!({
                "type": "object",
                "required": ["id", "text"],
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.queue.remove",
            "Remove a waiting or failed queued prompt",
            "agent.queue.remove",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        ),
        command(
            "agent.queue.send-now",
            "Send a queued prompt at once, ahead of the queue",
            "agent.queue.send_now",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        ),
        command(
            "agent.queue.resume",
            "Lift a session's queue pauses and deliver its head once the agent is ready",
            "agent.queue.resume",
            selector("session"),
        ),
        command(
            "agent.resume",
            "Start a new run of an exited agent session",
            "agent.resume",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string" },
                    "permission_mode": { "type": "string" }
                }
            }),
        ),
    ]
}
