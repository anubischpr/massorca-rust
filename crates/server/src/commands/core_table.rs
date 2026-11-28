//! The core command table: every Phase 1 command, with the request it issues and its argument schema.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

/// The core commands. Ids are the CLI paths. `service.status` and `service.restart` are CLI compositions, so their `method` is the first request they issue; a palette must not run them as a single call.
pub fn core_commands() -> Vec<CommandDescriptor> {
    vec![
        command(
            "agent.fork",
            "Start a new agent session from a copy of an exited session's conversation",
            "agent.fork",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string" },
                    "prompt": { "type": "string" },
                    "permission_mode": { "type": "string" },
                    "title": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.mode",
            "Switch an agent session's permission mode, live or at its next resume",
            "agent.set_mode",
            json!({
                "type": "object",
                "required": ["session", "permission_mode"],
                "properties": {
                    "session": { "type": "string" },
                    "permission_mode": { "type": "string" },
                    "force": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.set-options",
            "Change an agent session's model, effort or fast mode, live where its kind allows or at its next resume",
            "agent.set_options",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string" },
                    "model": { "type": "string" },
                    "effort": { "type": "string" },
                    "fast": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.seen",
            "Mark an agent session's waiting or done state as seen",
            "agent.mark_seen",
            selector("session"),
        ),
        command(
            "agent.forget",
            "Forget an agent session whose run has ended; with remove_workspace, remove its workspace too",
            "agent.forget",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string" },
                    "remove_workspace": { "type": "boolean" },
                    "force": { "type": "boolean" },
                    "discard_ignored": { "type": "boolean" },
                    "expect_dirty": { "type": "boolean" },
                    "allow_failed_archive": { "type": "boolean" }
                }
            }),
        ),
        command(
            "agent.forget_preview",
            "Say what forgetting an agent session would do to it and to its workspace, changing nothing",
            "agent.forget_preview",
            selector("session"),
        ),
        command(
            "agent.rename",
            "Set an agent session's title",
            "agent.rename",
            json!({
                "type": "object",
                "required": ["session", "title"],
                "properties": { "session": { "type": "string" }, "title": { "type": "string" } }
            }),
        ),
        command(
            "agent.hide",
            "Archive (hide) an exited agent session from agent lists, or show it again with archived false",
            "agent.archive_session",
            json!({
                "type": "object",
                "required": ["session", "archived"],
                "properties": { "session": { "type": "string" }, "archived": { "type": "boolean" } }
            }),
        ),
        command(
            "agent.release",
            "Archive an exited agent session's output and free its terminal; the record stays",
            "agent.release",
            selector("session"),
        ),
        command(
            "agent.retain",
            "Keep an agent session's exited terminal from eviction, or clear it with retained false",
            "agent.retain",
            json!({
                "type": "object",
                "required": ["session", "retained"],
                "properties": { "session": { "type": "string" }, "retained": { "type": "boolean" } }
            }),
        ),
        command(
            "agent.archive",
            "Show the archived output of a released agent session",
            "agent.archive",
            selector("session"),
        ),
        command(
            "agent.hook",
            "Report an agent run's status from its hook",
            "agent.hook",
            json!({
                "type": "object",
                "required": ["session", "token", "event"],
                "properties": {
                    "session": { "type": "string" },
                    "token": { "type": "string" },
                    "event": { "type": "string" },
                    "payload": { "type": "string" }
                }
            }),
        ),
        command(
            "agent.watch",
            "Stream agent sessions' execution and activity",
            "agent.watch",
            json!({
                "type": "object",
                "properties": { "workspace": { "type": "string" }, "session": { "type": "string" } }
            }),
        ),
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
