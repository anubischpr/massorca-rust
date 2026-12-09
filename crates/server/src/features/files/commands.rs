//! The file commands (decisions 0136, 0185, 0254): one per `files/1`, `file-search/1`, `files-recorded/1`, and
//! `file-tabs/1` method, ids are the CLI paths.

use serde_json::json;

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        CommandDescriptor {
            id: "file.ls".to_owned(),
            title: "List a directory of a workspace, sorted by name".to_owned(),
            method: "file.list".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string" },
                    "path": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        CommandDescriptor {
            id: "file.cat".to_owned(),
            title: "Show the bytes of a workspace file, whole or a range".to_owned(),
            method: "file.read".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["workspace", "path"],
                "properties": {
                    "workspace": { "type": "string" },
                    "path": { "type": "string" },
                    "offset": { "type": "integer", "minimum": 0 },
                    "length": { "type": "integer", "minimum": 0 }
                }
            }),
        },
        CommandDescriptor {
            id: "file.recorded".to_owned(),
            title: "Show a file a chat's journal records as written".to_owned(),
            method: "file.read_recorded".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["session", "path"],
                "properties": {
                    "session": { "type": "string" },
                    "path": { "type": "string" }
                }
            }),
        },
        CommandDescriptor {
            id: "file.search".to_owned(),
            title: "Find files and folders of a workspace by name or path, best first".to_owned(),
            method: "file.search".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["workspace", "query"],
                "properties": {
                    "workspace": { "type": "string" },
                    "query": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        CommandDescriptor {
            id: "file.open".to_owned(),
            title: "Open a workspace file tab, or preview HTML in the browser pane".to_owned(),
            method: "file.open".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["workspace", "path"],
                "properties": {
                    "workspace": { "type": "string" },
                    "path": { "type": "string" },
                    "preview": { "type": "boolean" },
                    "focus": { "type": "boolean" }
                }
            }),
        },
        CommandDescriptor {
            id: "file.diff".to_owned(),
            title: "Open a workspace file diff tab, optionally in preview mode".to_owned(),
            method: "file.diff".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["workspace", "path"],
                "properties": {
                    "workspace": { "type": "string" },
                    "path": { "type": "string" },
                    "staged": { "type": "boolean" },
                    "head": { "type": "boolean" },
                    "from": { "type": "string" },
                    "to": { "type": "string" },
                    "preview": { "type": "boolean" },
                    "focus": { "type": "boolean" }
                }
            }),
        },
        CommandDescriptor {
            id: "file.tabs".to_owned(),
            title: "List open file and diff tabs for a workspace or across workspaces".to_owned(),
            method: "file.tabs".to_owned(),
            args_schema: json!({
                "type": "object",
                "properties": {
                    "workspace": { "type": "string" }
                }
            }),
        },
    ]
}
