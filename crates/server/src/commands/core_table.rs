//! The core command table: every Phase 1 command, with the request it issues and its argument schema.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

/// The core commands. Ids are the CLI paths. `service.status` and `service.restart` are CLI compositions, so their `method` is the first request they issue; a palette must not run them as a single call.
pub fn core_commands() -> Vec<CommandDescriptor> {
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
                    "request_id": { "type": "string" }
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
        command(
            "agent.delegate",
            "Start a child session for a parent session",
            "agent.delegate",
            json!({
                "type": "object",
                "required": ["parent", "prompt"],
                "properties": {
                    "parent": { "type": "string" },
                    "prompt": { "type": "string" },
                    "kind": { "type": "string" },
                    "name": { "type": "string" },
                    "read_only": { "type": "boolean" },
                    "request_id": { "type": "string" },
                    "permission_mode": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.tree",
            "Show an agent session's delegation tree",
            "agent.tree",
            selector("session"),
        ),
        command(
            "agent.bring-back",
            "Merge a finished child session back into its parent",
            "agent.bring_back",
            json!({
                "type": "object",
                "required": ["child"],
                "properties": {
                    "child": { "type": "string" },
                    "merge": { "type": "boolean" },
                    "prompt": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.attach",
            "Attach to an agent session's terminal",
            "agent.show",
            selector("session"),
        ),
        command(
            "agent.credentials.import",
            "Copy an agent kind's login files into this profile",
            "agent.credentials.import",
            json!({
                "type": "object",
                "required": ["kind", "from"],
                "properties": {
                    "kind": { "type": "string" },
                    "from": { "type": "string" },
                    "replace": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.credentials.show",
            "Show an agent kind's credential home in this profile",
            "agent.credentials.show",
            selector("kind"),
        ),
        command(
            "agent.credentials.remove",
            "Delete an agent kind's credential home in this profile",
            "agent.credentials.remove",
            selector("kind"),
        ),
        command(
            "agent.accounts.list",
            "List an agent kind's accounts and their states",
            "agent.accounts.list",
            selector("kind"),
        ),
        command(
            "agent.accounts.add",
            "Sign a new account of an agent kind in",
            "agent.accounts.add",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string" },
                    "label": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.accounts.sign-in",
            "Sign an existing account of an agent kind in again",
            "agent.accounts.sign_in",
            json!({
                "type": "object",
                "required": ["kind", "account"],
                "properties": {
                    "kind": { "type": "string" },
                    "account": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.accounts.import",
            "Import an agent kind's login files into a new account",
            "agent.accounts.import",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string" },
                    "from": { "type": "string" },
                    "label": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.accounts.candidates",
            "Show where an import without a folder would copy each agent kind's login files from",
            "agent.accounts.import_candidates",
            json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.accounts.activate",
            "Make an agent account the active one, or a project's choice",
            "agent.accounts.activate",
            json!({
                "type": "object",
                "required": ["kind", "account"],
                "properties": {
                    "kind": { "type": "string" },
                    "account": { "type": "string" },
                    "project": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.accounts.remove",
            "Delete an agent account",
            "agent.accounts.remove",
            json!({
                "type": "object",
                "required": ["kind", "account"],
                "properties": {
                    "kind": { "type": "string" },
                    "account": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.accounts.check",
            "Check an agent account's sign-in now",
            "agent.accounts.check",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string" },
                    "account": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.title",
            "Name a chat from its first prompt and reply",
            "agent.generate_title",
            json!({
                "type": "object",
                "required": ["kind", "prompt"],
                "properties": {
                    "kind": { "type": "string" },
                    "prompt": { "type": "string" },
                    "reply": { "type": "string" },
                    "model": { "type": "string" },
                    "account": { "type": "string" }
                }
            }),
        ),
    ]
}
