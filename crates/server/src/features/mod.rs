//! Core features. Each registers its capabilities, methods, commands and settings through the registries, and the service keeps the handles for its lifetime.

mod agent_chat;
mod agent_redaction;
mod agent_restart;
mod agent_routing;
pub(crate) mod agent_settings;
mod agents;
mod automations;
mod browser;
mod calendar;
mod command_schema;
mod config;
pub(crate) use config::default_conversations_root;
mod config_keys;
mod devices;
mod events;
mod extension_points;
pub(crate) mod extension_process;
pub(crate) mod extension_runtime;
mod extensions;
mod files;
pub(crate) mod first_prompt_rename;
mod forwards;
mod git;
mod glab_login;
mod history;
mod host;
mod hosted_review;
mod hosted_services;
mod marketplace_audit;
mod orchestration;
mod port_urls;
pub(crate) mod program_update_check;
mod projects;
mod script_trust;
mod secret_params;
mod secret_refusals;
mod secrets;
pub(crate) mod self_update;
mod service;
mod skill_bundled;
mod skill_delete;
mod skill_placement;
pub(crate) mod skills;
mod teams;
mod terminal_attach;
mod terminals;
mod tools;
mod usage;
mod workspace_archive;
pub(crate) mod workspace_commands;
mod workspace_domain;
mod workspace_setup;
mod workspace_startup_agent;
pub(crate) mod workspace_swarm;
mod workspaces;

pub(crate) use agent_restart::resume_after_restart;
pub(crate) use automations::follow_automations;
pub(crate) use config::{default_workspace_root, stored_terminal_theme};
pub(crate) use hosted_review::follow_review_refresh;
pub(crate) use orchestration::follow_teamwork;
pub(crate) use service::info_of;
pub(crate) use teams::{follow_routines, follow_swarm_monitor, follow_task_outcomes};
pub(crate) use usage::{UsageBook, follow_usage};

use serde::Deserialize;

use crate::commands::CommandDescriptor;
use crate::context::Registries;
use crate::error::ServiceError;
use crate::permission::{Permission, Principal, authorize};
use crate::registry::RegistrationHandle;

/// Params of a method that takes none. Null and `{}` both decode to it.
#[derive(Debug, Deserialize)]
pub(crate) struct NoParams {}

/// Whether `principal` may see an agent account's personal details: the vendor identity it is signed in as, and the
/// working directory of its sign-in terminal (the account's home). The owner and a device holding `workspace` may; a
/// device below `workspace` gets the same answers with those details left out (decision 0059).
pub(crate) fn sees_account_details(principal: &Principal) -> bool {
    authorize(principal, Permission::Workspace).is_ok()
}

/// How a feature registers its capabilities and methods.
type Register = fn(&Registries) -> Result<Vec<RegistrationHandle>, ServiceError>;

/// The command descriptors a feature declares beside it, in `<feature>/commands.rs`.
type Descriptors = fn() -> Vec<CommandDescriptor>;

/// Every core feature in registration order, with its descriptors. A new feature adds one row here.
const FEATURES: &[(Register, Descriptors)] = &[
    (service::register, service::commands::descriptors),
    (events::register, events::commands::descriptors),
    (host::register, host::commands::descriptors),
    (self_update::register, self_update::commands::descriptors),
    (usage::register, usage::commands::descriptors),
    (history::register, history::commands::descriptors),
    (tools::register, tools::commands::descriptors),
    (config::register, config::commands::descriptors),
    (projects::register, projects::commands::descriptors),
    (script_trust::register, script_trust::commands::descriptors),
    (devices::register, devices::commands::descriptors),
    (workspaces::register, workspaces::commands::descriptors),
    (terminals::register, terminals::commands::descriptors),
    (
        terminal_attach::register,
        terminal_attach::commands::descriptors,
    ),
    (agents::register, agents::commands::descriptors),
    (agent_chat::register, agent_chat::commands::descriptors),
    (
        agent_settings::register,
        agent_settings::commands::descriptors,
    ),
    (extensions::register, extensions::commands::descriptors),
    (extension_points::register, no_descriptors),
    (skills::register, skills::commands::descriptors),
    (skill_placement::register, no_descriptors),
    (skill_delete::register, skill_delete::descriptors),
    (skill_bundled::register, no_descriptors),
    (
        hosted_services::register,
        hosted_services::commands::descriptors,
    ),
    (
        marketplace_audit::register,
        marketplace_audit::commands::descriptors,
    ),
    (git::register, git::commands::descriptors),
    (
        hosted_review::register,
        hosted_review::commands::descriptors,
    ),
    (files::register, files::commands::descriptors),
    (secrets::register, secrets::commands::descriptors),
    (teams::register, teams::commands::descriptors),
    (automations::register, automations::commands::descriptors),
    (browser::register, browser::commands::descriptors),
    (calendar::register, calendar::commands::descriptors),
    (
        orchestration::register,
        orchestration::commands::descriptors,
    ),
    (
        workspace_swarm::register,
        workspace_swarm::commands::descriptors,
    ),
    (
        command_schema::register,
        command_schema::commands::descriptors,
    ),
];

/// Registers every core feature, its capabilities and methods and then its descriptors, and returns the handles
/// that keep them offered.
pub(crate) fn register_core(
    registries: &Registries,
) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let mut handles = Vec::new();
    for (register, descriptors) in FEATURES {
        handles.extend(register(registries)?);
        handles.extend(crate::commands::register(
            &registries.commands,
            descriptors(),
        )?);
    }
    Ok(handles)
}

/// The descriptors of a feature whose methods run from another feature's commands.
fn no_descriptors() -> Vec<CommandDescriptor> {
    Vec::new()
}
