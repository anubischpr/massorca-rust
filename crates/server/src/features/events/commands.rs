//! The events command: `events subscribe`.

use crate::commands::{CommandDescriptor, command, no_args};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![command(
        "events.subscribe",
        "Stream change events",
        "events.subscribe",
        no_args(),
    )]
}
