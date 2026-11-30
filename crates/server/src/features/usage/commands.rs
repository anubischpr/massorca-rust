//! The usage commands: `usage` and `usage refresh`.

use serde_json::{Value, json};

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "usage",
            "Show each agent account's usage and limits on the service's host",
            "usage.list",
            usage_args(),
        ),
        command(
            "usage.refresh",
            "Read each agent account's usage again, then show it",
            "usage.refresh",
            usage_args(),
        ),
    ]
}

/// The selection `usage.list` and `usage.refresh` take.
fn usage_args() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string" },
            "account": { "type": "string" }
        }
    })
}
