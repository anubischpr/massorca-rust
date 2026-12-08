//! The usage commands: `usage`, `usage refresh`, and `usage codex-reset-credit`.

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
        command(
            "usage.codex-reset-credit",
            "Spend one Codex rate-limit reset credit for the selected or active Codex account",
            "usage.codex_reset_credit",
            codex_reset_credit_args(),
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

/// Parameters for `usage.codex_reset_credit`.
fn codex_reset_credit_args() -> Value {
    json!({
        "type": "object",
        "properties": {
            "account": { "type": "string" },
            "confirm": { "type": "boolean" },
            "dry_run": { "type": "boolean" }
        }
    })
}
