//! The browser commands (decision 0254): one per `browser-tabs/1` method, ids are the CLI paths.

use serde_json::json;

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        CommandDescriptor {
            id: "browser.open".to_owned(),
            title: "Open a browser tab in a workspace, or a worktree localhost preview".to_owned(),
            method: "browser.open".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string" },
                    "url": { "type": "string" },
                    "title": { "type": "string" },
                    "preview": { "type": "boolean" },
                    "port": { "type": "integer", "minimum": 1, "maximum": 65535 },
                    "activate": { "type": "boolean" }
                }
            }),
        },
        CommandDescriptor {
            id: "browser.list".to_owned(),
            title: "List open browser tabs, for one workspace or across workspaces".to_owned(),
            method: "browser.list".to_owned(),
            args_schema: json!({
                "type": "object",
                "properties": {
                    "workspace": { "type": "string" }
                }
            }),
        },
        CommandDescriptor {
            id: "browser.switch".to_owned(),
            title: "Switch the active browser tab in its workspace".to_owned(),
            method: "browser.switch".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["tab"],
                "properties": {
                    "tab": { "type": "string" },
                    "workspace": { "type": "string" }
                }
            }),
        },
        CommandDescriptor {
            id: "browser.close".to_owned(),
            title: "Close a browser tab in its workspace".to_owned(),
            method: "browser.close".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["tab"],
                "properties": {
                    "tab": { "type": "string" },
                    "workspace": { "type": "string" }
                }
            }),
        },
    ]
}
