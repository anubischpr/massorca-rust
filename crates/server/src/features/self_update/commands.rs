//! The self-update commands: `host update`, and the later steps a palette must not run on their own.

use serde_json::json;

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        // A CLI composition: `host.update_begin` is its first request on the host, or `host.update_rollback` with
        // `rollback`.
        command(
            "host.update",
            "Update a paired host's service over its connection: confirm, upload, swap and restart",
            "host.update_begin",
            json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "binary": { "type": "string" },
                    "sha256": { "type": "string" },
                    "expect_version": { "type": "string" },
                    "allow_downgrade": { "type": "boolean" },
                    "force": { "type": "boolean" },
                    "rollback": { "type": "boolean" },
                    "yes": { "type": "boolean" }
                }
            }),
        ),
        // Palette-only: the later steps of `host update`, which a palette must not run on their own.
        command(
            "host.update-chunk",
            "Send one chunk of a host update's binary",
            "host.update_chunk",
            json!({
                "type": "object",
                "required": ["upload_id", "offset", "data"],
                "properties": {
                    "upload_id": { "type": "string" },
                    "offset": { "type": "integer" },
                    "data": { "type": "string" }
                }
            }),
        ),
        command(
            "host.update-finish",
            "Check, install and restart with a host update's uploaded binary",
            "host.update_finish",
            json!({
                "type": "object",
                "required": ["upload_id"],
                "properties": {
                    "upload_id": { "type": "string" },
                    "expected_version": { "type": "string" },
                    "allow_downgrade": { "type": "boolean" },
                    "force": { "type": "boolean" }
                }
            }),
        ),
        command(
            "host.update-rollback",
            "Restore the binary the last host update replaced",
            "host.update_rollback",
            json!({
                "type": "object",
                "properties": {
                    "expected_version": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }
            }),
        ),
    ]
}
