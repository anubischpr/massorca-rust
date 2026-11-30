//! The tools command: `service tools`, the git, forge CLI and shell tools on the service's host.

use serde_json::json;

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![command(
        "service.tools",
        "Show the git, forge CLI and shell tools on the service's host",
        "service.tools",
        json!({
            "type": "object",
            "properties": { "refresh": { "type": "boolean" } }
        }),
    )]
}
