//! The device, pairing and network commands.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, no_args, selector};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "device.list",
            "List the devices paired with the service",
            "device.list",
            no_args(),
        ),
        command(
            "device.revoke",
            "Revoke a paired device",
            "device.revoke",
            selector("device"),
        ),
        command(
            "device.forget",
            "Remove a revoked device from the list",
            "device.forget",
            selector("device"),
        ),
        command(
            "device.grant",
            "Give a paired device full access",
            "device.grant",
            selector("device"),
        ),
        command(
            "device.whoami",
            "Show who this connection acts as",
            "device.whoami",
            no_args(),
        ),
        command(
            "pair.offer",
            "Create a one-time pairing offer for a new device",
            "pairing.create",
            json!({
                "type": "object",
                "properties": {
                    "ttl_secs": { "type": "integer", "minimum": 1, "maximum": 3600 },
                    "admin": { "type": "boolean" },
                    "addresses": { "type": "array", "items": { "type": "string" }, "maxItems": 8 }
                }
            }),
        ),
        command(
            "pair.cancel",
            "Retire a pending pairing offer before it expires",
            "pairing.cancel",
            json!({
                "type": "object",
                "properties": {
                    "offer_id": { "type": "string" },
                    "all": { "type": "boolean" }
                }
            }),
        ),
        command(
            "server.status",
            "Show the service's network listeners and devices",
            "network.status",
            no_args(),
        ),
    ]
}
