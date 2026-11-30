//! The terminal commands that attach: `terminal screen` and `terminal attach`.

use serde_json::json;

use crate::commands::{CommandDescriptor, command};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "terminal.screen",
            "Print a terminal's current screen as text",
            "terminal.attach",
            json!({
                "type": "object",
                "required": ["terminal"],
                "properties": {
                    "terminal": { "type": "string" },
                    "scrollback": { "type": "boolean" }
                }
            }),
        ),
        command(
            "terminal.attach",
            "Attach to a terminal's output",
            "terminal.attach",
            json!({
                "type": "object",
                "required": ["terminal"],
                "properties": {
                    "terminal": { "type": "string" },
                    "since": { "type": "integer" },
                    "cols": { "type": "integer" },
                    "rows": { "type": "integer" }
                }
            }),
        ),
    ]
}
