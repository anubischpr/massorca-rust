//! The host commands: `host memory`, `host ports` and `host self-test`.

use serde_json::json;

use crate::commands::{CommandDescriptor, command, no_args};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "host.memory",
            "Show the memory of the service and its terminals",
            "host.memory",
            no_args(),
        ),
        command(
            "host.ports",
            "Show the listening ports of the terminals' processes",
            "host.ports",
            no_args(),
        ),
        // A CLI composition like `service.status`: its method is the first request, `service.info`, on the host.
        command(
            "host.self-test",
            "Check a paired host step by step, or this computer's own service: address, port, key, protocol, pairing, service and round trip",
            "service.info",
            json!({ "type": "object", "properties": { "name": { "type": "string" } } }),
        ),
    ]
}
