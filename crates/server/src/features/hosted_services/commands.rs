//! The hosted-service commands (SKL-35): `marketplace services list`, `connect` and `disconnect`. The token is not
//! an argument: the CLI reads it from stdin or a named environment variable.

use serde_json::{Value, json};

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    let service = json!({ "enum": massorca_protocol::methods::hosted_services::SERVICE_IDS });
    vec![
        command(
            "marketplace.services.list",
            "List the hosted services and their connection state on this host",
            "marketplace.service.status",
            json!({ "type": "object", "properties": { "service": service } }),
        ),
        command(
            "marketplace.services.connect",
            "Connect a hosted service with a token",
            "marketplace.service.connect",
            json!({
                "type": "object",
                "required": ["service", "token"],
                "properties": {
                    "service": service,
                    "token": { "type": "string", "writeOnly": true },
                    "base_url": { "type": "string" },
                    "email": { "type": "string" }
                }
            }),
        ),
        command(
            "marketplace.services.disconnect",
            "Disconnect a hosted service",
            "marketplace.service.disconnect",
            json!({ "type": "object", "required": ["service"], "properties": { "service": service } }),
        ),
        command(
            "marketplace.services.gh_accounts",
            "List authenticated GitHub CLI accounts on this host",
            "marketplace.service.gh_accounts",
            json!({
                "type": "object",
                "properties": { "refresh": { "type": "boolean" } }
            }),
        ),
        command(
            "marketplace.services.gh_switch",
            "Switch the active GitHub CLI account on this host",
            "marketplace.service.gh_switch",
            json!({
                "type": "object",
                "required": ["host", "login"],
                "properties": {
                    "host": { "type": "string" },
                    "login": { "type": "string" }
                }
            }),
        ),
    ]
}

fn command(id: &str, title: &str, method: &str, args_schema: Value) -> CommandDescriptor {
    CommandDescriptor {
        id: id.to_owned(),
        title: title.to_owned(),
        method: method.to_owned(),
        args_schema,
    }
}
