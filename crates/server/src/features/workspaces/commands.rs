//! The workspace commands.

use serde_json::json;

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "workspace.create",
            "Create a workspace",
            "workspace.create",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": {
                    "project": { "type": "string" },
                    "name": { "type": "string" },
                    "branch": { "type": "string" },
                    "base": { "type": "string" },
                    "existing_branch": { "type": "boolean" },
                    "refresh_base": { "type": "boolean" },
                    "path": { "type": "string" },
                    "request_id": { "type": "string" }
                }
            }),
        ),
        command(
            "workspace.list",
            "List workspaces",
            "workspace.list",
            json!({ "type": "object", "properties": { "project": { "type": "string" } } }),
        ),
    ]
}
