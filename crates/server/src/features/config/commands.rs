//! The settings commands: `settings get|set|list|reset`.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, no_args};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "settings.get",
            "Read a setting",
            "config.get",
            json!({
                "type": "object",
                "required": ["key"],
                "properties": { "owner": { "type": "string" }, "key": { "type": "string" } }
            }),
        ),
        command(
            "settings.set",
            "Change a setting",
            "config.set",
            json!({
                "type": "object",
                "required": ["key", "value"],
                "properties": { "owner": { "type": "string" }, "key": { "type": "string" }, "value": {} }
            }),
        ),
        command("settings.list", "List settings", "config.list", no_args()),
        command(
            "settings.reset",
            "Restore a setting's default",
            "config.reset",
            json!({
                "type": "object",
                "required": ["key"],
                "properties": { "owner": { "type": "string" }, "key": { "type": "string" } }
            }),
        ),
    ]
}
