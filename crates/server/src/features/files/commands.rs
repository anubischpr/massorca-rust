//! The file commands (decision 0136): one per `files/1` method, ids are the CLI paths.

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
    ]
}
