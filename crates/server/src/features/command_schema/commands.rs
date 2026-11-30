//! The command-table command: `agent-context`.

use crate::commands::{CommandDescriptor, command, no_args};

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![command(
        "agent-context",
        "List every command with its method, permission and parameters",
        "commands.describe",
        no_args(),
    )]
}
