//! The standing launch settings commands of an agent kind (decision 0174).

use serde_json::json;

use crate::commands::{CommandDescriptor, command, selector};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "agent.settings.show",
            "Show an agent kind's standing program, arguments and environment names",
            "agent.settings.get",
            selector("kind"),
        ),
        command(
            "agent.settings.set",
            "Set an agent kind's standing program, arguments or environment, used by every run of the kind",
            "agent.settings.set",
            json!({
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string" },
                    "program": { "type": "string" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "env": { "type": "object", "additionalProperties": { "type": "string" } },
                    "remove_env": { "type": "array", "items": { "type": "string" } }
                }
            }),
        ),
        command(
            "agent.settings.clear",
            "Remove an agent kind's standing launch settings",
            "agent.settings.clear",
            selector("kind"),
        ),
    ]
}
