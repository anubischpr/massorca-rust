//! The core command table: every Phase 1 command, with the request it issues and its argument schema.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

/// The core commands. Ids are the CLI paths. `service.status` and `service.restart` are CLI compositions, so their `method` is the first request they issue; a palette must not run them as a single call.
pub fn core_commands() -> Vec<CommandDescriptor> {
    vec![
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
