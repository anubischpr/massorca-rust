//! The workspace commands.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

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
                    "request_id": { "type": "string" },
                    "startup_agent": {
                        "type": "object",
                        "required": ["kind"],
                        "properties": {
                            "kind": { "type": "string" },
                            "prompt": { "type": "string" },
                            "chat": { "type": "boolean" },
                            "account": { "type": "string" },
                            "model": { "type": "string" },
                            "permission_mode": { "type": "string" },
                            "effort": { "type": "string" },
                            "fast": { "type": "boolean" }
                        }
                    }
                }
            }),
        ),
        command(
            "workspace.list",
            "List workspaces",
            "workspace.list",
            json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "include_archived": { "type": "boolean" },
                    "parent": { "type": "string" }
                }
            }),
        ),
        command(
            "workspace.show",
            "Show a workspace",
            "workspace.show",
            selector("workspace"),
        ),
        command(
            "workspace.current",
            "Show the workspace that contains a directory",
            "workspace.current",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } }
            }),
        ),
        command(
            "workspace.rm",
            "Remove a workspace",
            "workspace.remove",
            json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string" },
                    "force": { "type": "boolean" },
                    "allow_failed_archive": { "type": "boolean" }
                }
            }),
        ),
        command(
            "workspace.update",
            "Rename a workspace or set its comment or row name",
            "workspace.update",
            json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string" },
                    "name": { "type": "string" },
                    "comment": { "type": "string" },
                    "row_name": { "type": "string" }
                }
            }),
        ),
        command(
            "workspace.rename",
            "Rename a workspace whose name the service chose, and its branch",
            "workspace.rename",
            json!({
                "type": "object",
                "required": ["workspace", "name", "from_generated"],
                "properties": {
                    "workspace": { "type": "string" },
                    "name": { "type": "string" },
                    "from_generated": { "type": "boolean" },
                    "expected_branch": { "type": "string" }
                }
            }),
        ),
        command(
            "workspace.check",
            "Check a workspace's folder and its git registration",
            "workspace.check",
            selector("workspace"),
        ),
        command(
            "workspace.sessions",
            "List a workspace's agent sessions and terminals, or stop them with --stop",
            "agent.list",
            selector("workspace"),
        ),
        command(
            "workspace.stop_runs",
            "Stop every agent run and terminal of a workspace, keeping the workspace",
            "workspace.stop_runs",
            selector("workspace"),
        ),
        command(
            "workspace.archive",
            "Archive a workspace: workspace list leaves it out until --archived asks for it",
            "workspace.archive",
            selector("workspace"),
        ),
        command(
            "workspace.unarchive",
            "Show an archived workspace in workspace list again",
            "workspace.unarchive",
            selector("workspace"),
        ),
        command(
            "workspace.pin",
            "Pin a workspace; a pin is stored and orders no listing",
            "workspace.pin",
            selector("workspace"),
        ),
        command(
            "workspace.unpin",
            "Unpin a workspace",
            "workspace.unpin",
            selector("workspace"),
        ),
        command(
            "workspace.parent.set",
            "Make a workspace the parent of another; workspace list --parent shows its children",
            "workspace.set_parent",
            json!({
                "type": "object",
                "required": ["workspace", "parent"],
                "properties": {
                    "workspace": { "type": "string" },
                    "parent": { "type": "string" }
                }
            }),
        ),
        command(
            "workspace.parent.clear",
            "Clear the parent of a workspace",
            "workspace.set_parent",
            json!({
                "type": "object",
                "required": ["workspace", "no_parent"],
                "properties": {
                    "workspace": { "type": "string" },
                    "no_parent": { "type": "boolean", "const": true }
                }
            }),
        ),
    ]
}
