//! The project commands.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, no_args, selector};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "project.add",
            "Register a project",
            "project.add",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "name": { "type": "string" },
                    "kind": { "enum": ["git", "folder"] },
                    "workspaces_root": { "type": "string" },
                    "icon": { "type": "object", "description": "A Lucide icon, an emoji or an image; unset takes the icon the repository's files hold" }
                }
            }),
        ),
        command(
            "project.clone",
            "Clone a repository and register it",
            "project.clone",
            json!({
                "type": "object",
                "required": ["url", "path"],
                "properties": {
                    "url": { "type": "string", "description": "An https, http, ssh, git or file URL, an scp-like address or a local path" },
                    "path": { "type": "string", "description": "The absolute folder to clone into: missing or empty" },
                    "name": { "type": "string" },
                    "workspaces_root": { "type": "string" },
                    "icon": { "type": "object", "description": "A Lucide icon, an emoji or an image; unset takes the icon the repository's files hold" }
                }
            }),
        ),
        command("project.list", "List projects", "project.list", no_args()),
        command(
            "project.show",
            "Show a project",
            "project.show",
            selector("project"),
        ),
        command(
            "project.inspect",
            "Show what adding a path would register",
            "project.inspect",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } }
            }),
        ),
        command(
            "project.init-git",
            "Turn a folder project into a git project",
            "project.init_git",
            selector("project"),
        ),
        command(
            "project.rm",
            "Remove a project",
            "project.remove",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": { "project": { "type": "string" }, "forget_workspaces": { "type": "boolean" } }
            }),
        ),
        command(
            "project.set-base",
            "Set or clear a project's base branch",
            "project.set_base",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": {
                    "project": { "type": "string" },
                    "base": { "type": ["string", "null"] }
                }
            }),
        ),
        command(
            "project.update",
            "Change a project's icon",
            "project.update",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": {
                    "project": { "type": "string" },
                    "icon": {
                        "type": ["object", "null"],
                        "description": "A Lucide icon, an emoji or an image; null clears the icon and an absent field keeps it"
                    },
                    "refresh_icon": {
                        "type": "boolean",
                        "description": "Detects the icon again from the repository's files, then its GitHub owner's avatar; an icon the owner set is kept"
                    }
                }
            }),
        ),
    ]
}
