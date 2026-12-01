//! The `marketplace audit` command (SKL-43): its id is the CLI path, and it runs `marketplace.catalog.audit`.

use massorca_protocol::methods::marketplace_audit::CATALOG_AUDIT;
use serde_json::json;

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![CommandDescriptor {
        id: "marketplace.audit".to_owned(),
        title:
            "Audit every Marketplace row on the host: its page, its parts and what it depends on"
                .to_owned(),
        method: CATALOG_AUDIT.to_owned(),
        args_schema: json!({ "type": "object", "properties": {} }),
    }]
}
