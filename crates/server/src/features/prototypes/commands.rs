//! The prototype commands (PROTO-02, WS-41, decision 0255): ids are the CLI paths.

use serde_json::json;

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        CommandDescriptor {
            id: "prototype.list".to_owned(),
            title: "List captured prototype sets across workspaces or filtered by workspace, project or agent"
                .to_owned(),
            method: "prototype.list".to_owned(),
            args_schema: json!({
                "type": "object",
                "properties": {
                    "workspace": { "type": "string" },
                    "project": { "type": "string" },
                    "agent": { "type": "string" },
                    "include_archived": { "type": "boolean" }
                }
            }),
        },
        CommandDescriptor {
            id: "prototype.show".to_owned(),
            title: "Show one captured prototype set, its directions, captured files and annotation pins"
                .to_owned(),
            method: "prototype.get".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "workspace": { "type": "string" },
                    "include_html": { "type": "boolean" }
                }
            }),
        },
        CommandDescriptor {
            id: "prototype.annotate".to_owned(),
            title: "Save, update or delete an element annotation pin on a prototype set".to_owned(),
            method: "prototype.annotate".to_owned(),
            args_schema: json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "workspace": { "type": "string" },
                    "action": { "type": "string", "enum": ["upsert", "delete"] },
                    "pin_id": { "type": "string" },
                    "direction": { "type": "string" },
                    "version": { "type": "integer", "minimum": 1 },
                    "selector": { "type": "string" },
                    "element_kind": { "type": "string" },
                    "label": { "type": "string" },
                    "note": { "type": "string" },
                    "edits": { "type": "object" },
                    "replace_edits": { "type": "boolean" },
                    "viewport": { "type": "string" },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "attachment": { "type": "string" }
                }
            }),
        },
    ]
}
