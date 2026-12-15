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
                    "icon": { "type": "object", "description": "A Lucide icon, an emoji or an image; unset takes the icon the repository's files hold" },
                    "account": github_account_schema()
                }
            }),
        ),
        command("project.list", "List projects", "project.list", no_args()),
        command(
            "project.github-account.show",
            "Show the GitHub CLI account a project uses",
            "project.github_account.get",
            selector("project"),
        ),
        command(
            "project.github-account.set",
            "Set the GitHub CLI account a project uses",
            "project.github_account.set",
            json!({
                "type": "object",
                "required": ["project", "account"],
                "properties": {
                    "project": { "type": "string" },
                    "account": github_account_schema()
                }
            }),
        ),
        command(
            "project.github-account.clear",
            "Clear the GitHub CLI account a project uses",
            "project.github_account.set",
            selector("project"),
        ),
        command(
            "project.github-repos",
            "List the repositories one GitHub CLI account can reach",
            "marketplace.service.gh_repos",
            json!({
                "type": "object",
                "required": ["host", "login"],
                "properties": {
                    "host": { "type": "string" },
                    "login": { "type": "string" },
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "page": { "type": "integer", "minimum": 1 }
                }
            }),
        ),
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
            "Rename a project or change its icon",
            "project.update",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": {
                    "project": { "type": "string" },
                    "name": { "type": "string" },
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
        command(
            "project.folders.list",
            "List additional folders attached to a project",
            "project.folders.list",
            selector("project"),
        ),
        command(
            "project.folders.add",
            "Attach an additional local or paired-host folder to a project",
            "project.folders.add",
            json!({
                "type": "object",
                "required": ["project", "path"],
                "properties": {
                    "project": { "type": "string" },
                    "path": { "type": "string" },
                    "host_id": { "type": "string" },
                    "label": { "type": "string" }
                }
            }),
        ),
        command(
            "project.folders.remove",
            "Detach an additional folder from a project",
            "project.folders.remove",
            json!({
                "type": "object",
                "required": ["project", "folder_id"],
                "properties": {
                    "project": { "type": "string" },
                    "folder_id": { "type": "string" }
                }
            }),
        ),
        command(
            "project.components.list",
            "List per-project Marketplace component overrides",
            "project.components.list",
            selector("project"),
        ),
        command(
            "project.components.set",
            "Enable or disable a Marketplace component for a project",
            "project.components.set",
            json!({
                "type": "object",
                "required": ["project", "kind", "component_id", "enabled"],
                "properties": {
                    "project": { "type": "string" },
                    "kind": { "enum": ["plugin", "mcp", "skill", "agent"] },
                    "component_id": { "type": "string" },
                    "enabled": { "type": "boolean" }
                }
            }),
        ),
    ]
}

/// A host `gh` account by host and login (decision 0262); never a token.
fn github_account_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "required": ["host", "login"],
        "properties": {
            "host": { "type": "string", "description": "Such as github.com" },
            "login": { "type": "string" }
        }
    })
}
