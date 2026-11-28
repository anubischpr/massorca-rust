//! Command descriptors: what each CLI command or palette entry runs (extensions.md section 9, item 5).
//!
//! Each feature declares its descriptors beside it, in `features/<feature>/commands.rs`, and registers them with
//! its methods at startup; nothing here lists the features.

mod automation_table;
mod calendar_table;
mod core_table;
mod extension_table;
mod git_table;
mod hosted_service_table;
mod secret_table;
mod skill_table;
mod team_table;

use serde_json::{Map, Value, json};

use crate::context::Registries;
use crate::owner::Owner;
use crate::registry::{RegistrationError, RegistrationHandle, Registry};

/// One command. Its id is the CLI command path, or a palette-only id for a method no CLI command runs; `method` is the request it issues first.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandDescriptor {
    pub id: String,
    pub title: String,
    pub method: String,
    pub args_schema: Value,
}

/// Every core command in id order: the descriptors the core features register at startup.
pub fn core_commands() -> Vec<CommandDescriptor> {
    let registries = Registries::default();
    // The handles keep the registrations in place until the table is read.
    let _handles = crate::features::register_core(&registries)
        .unwrap_or_else(|error| panic!("the core features do not register: {error}"));
    registries
        .commands
        .list()
        .iter()
        .map(|entry| entry.value.clone())
        .collect()
}

/// The tables not yet declared beside their feature.
fn tables() -> Vec<CommandDescriptor> {
    let mut commands = core_table::core_commands();
    commands.extend(git_table::git_commands());
    commands.extend(secret_table::secret_commands());
    commands.extend(team_table::team_commands());
    commands.extend(automation_table::automation_commands());
    commands.extend(calendar_table::calendar_commands());
    commands.extend(extension_table::extension_commands());
    commands.extend(skill_table::skill_commands());
    commands.extend(hosted_service_table::hosted_service_commands());
    commands
}

/// Command descriptors keyed by id.
pub type CommandRegistry = Registry<CommandDescriptor>;

/// Registers the tables not yet declared beside their feature under the core owner.
pub(crate) fn register_core(
    registry: &CommandRegistry,
) -> Result<Vec<RegistrationHandle>, RegistrationError> {
    register(registry, tables())
}

/// Registers one feature's descriptors under the core owner. An id that is taken is refused with its name.
pub(crate) fn register(
    registry: &CommandRegistry,
    descriptors: Vec<CommandDescriptor>,
) -> Result<Vec<RegistrationHandle>, RegistrationError> {
    descriptors
        .into_iter()
        .map(|descriptor| {
            let id = descriptor.id.clone();
            registry.register(Owner::Core, id, descriptor)
        })
        .collect()
}

pub(crate) fn command(
    id: &str,
    title: &str,
    method: &str,
    args_schema: Value,
) -> CommandDescriptor {
    CommandDescriptor {
        id: id.to_owned(),
        title: title.to_owned(),
        method: method.to_owned(),
        args_schema,
    }
}

pub(crate) fn no_args() -> Value {
    json!({ "type": "object", "properties": {} })
}

/// Arguments that name one project or workspace by selector.
pub(crate) fn selector(name: &str) -> Value {
    let mut properties = Map::new();
    properties.insert(name.to_owned(), json!({ "type": "string" }));
    json!({ "type": "object", "required": [name], "properties": properties })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_core_method_runs_from_a_descriptor_and_every_descriptor_runs_a_core_method() {
        let registries = Registries::default();
        let _handles = crate::features::register_core(&registries).expect("the core registers");
        let methods: BTreeSet<String> = registries
            .methods
            .methods()
            .into_iter()
            .filter(|info| info.owner == Owner::Core)
            .map(|info| info.method)
            .collect();
        let commands = registries.commands.list();
        let run: BTreeSet<&str> = commands
            .iter()
            .map(|entry| entry.value.method.as_str())
            .collect();
        for method in &methods {
            assert!(run.contains(method.as_str()), "no descriptor runs {method}");
        }
        for entry in &commands {
            assert!(
                methods.contains(&entry.value.method),
                "`{}` runs {}, which no core feature registers",
                entry.key,
                entry.value.method
            );
            assert_eq!(entry.key, entry.value.id, "a descriptor is keyed by its id");
        }
    }

    #[test]
    fn core_commands_lists_each_registered_descriptor_once_in_id_order() {
        let commands = core_commands();
        let ids: Vec<&str> = commands.iter().map(|command| command.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn a_descriptor_id_declared_twice_is_refused_with_its_name() {
        let registry = CommandRegistry::default();
        let _first = register(
            &registry,
            vec![command("demo.list", "List", "demo.list", no_args())],
        )
        .expect("the first registers");
        let error = register(
            &registry,
            vec![command("demo.list", "List again", "demo.list", no_args())],
        )
        .expect_err("the second is refused");
        assert!(error.to_string().contains("demo.list"), "got {error}");
    }
}
