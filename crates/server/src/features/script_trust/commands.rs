//! The project script commands: `project scripts` and `project trust-scripts`.

use serde_json::json;

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "project.scripts",
            "Show a project's massorca.yaml scripts with their hashes and trust",
            "project.scripts",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": { "project": { "type": "string" }, "workspace": { "type": "string" } }
            }),
        ),
        command(
            "project.trust-scripts",
            "Show a project's massorca.yaml scripts and trust one by its hash",
            "project.trust_script",
            json!({
                "type": "object",
                "required": ["project"],
                "properties": {
                    "project": { "type": "string" },
                    "workspace": { "type": "string" },
                    "hash": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Hashes of shown scripts to trust; each is sent to project.trust_script"
                    }
                }
            }),
        ),
    ]
}
