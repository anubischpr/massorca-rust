//! Core features. Each registers its capabilities, methods, commands and settings through the registries, and the service keeps the handles for its lifetime.

mod agent_chat;
mod agent_redaction;
pub(crate) mod agent_settings;
mod agents;
mod automations;
mod calendar;
mod command_schema;
mod config;
pub(crate) use config::default_conversations_root;
mod config_keys;
mod devices;
mod events;
mod extension_points;
pub(crate) mod extension_process;
mod extensions;
pub(crate) mod first_prompt_rename;
mod forwards;
mod git;
mod glab_login;
mod host;
mod hosted_services;
mod orchestration;
mod port_urls;
mod projects;
mod script_trust;
mod secret_params;
mod secret_refusals;
mod secrets;
pub(crate) mod self_update;
mod service;
mod skill_bundled;
mod skill_placement;
pub(crate) mod skills;
mod teams;
mod terminal_attach;
mod terminals;
mod tools;
mod usage;
mod workspace_archive;
mod workspace_domain;
mod workspace_setup;
mod workspace_startup_agent;
mod workspaces;

pub(crate) use automations::follow_automations;
pub(crate) use config::{default_workspace_root, stored_terminal_theme, stored_usage_enabled};
pub(crate) use service::info_of;
pub(crate) use teams::{follow_routines, follow_task_outcomes};
pub(crate) use usage::{UsageBook, follow_usage};

use serde::Deserialize;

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

/// Registers every core feature and returns the handles that keep them offered.
pub(crate) fn register_core(
    registries: &Registries,
) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let mut handles = service::register(registries)?;
    handles.extend(events::register(registries)?);
    handles.extend(host::register(registries)?);
    handles.extend(self_update::register(registries)?);
    handles.extend(usage::register(registries)?);
    handles.extend(tools::register(registries)?);
    handles.extend(config::register(registries)?);
    handles.extend(projects::register(registries)?);
    handles.extend(script_trust::register(registries)?);
    handles.extend(devices::register(registries)?);
    handles.extend(workspaces::register(registries)?);
    handles.extend(terminals::register(registries)?);
    handles.extend(terminal_attach::register(registries)?);
    handles.extend(agents::register(registries)?);
    handles.extend(agent_chat::register(registries)?);
    handles.extend(agent_settings::register(registries)?);
    handles.extend(extensions::register(registries)?);
    handles.extend(extension_points::register(registries)?);
    handles.extend(skills::register(registries)?);
    handles.extend(skill_placement::register(registries)?);
    handles.extend(skill_bundled::register(registries)?);
    handles.extend(hosted_services::register(registries)?);
    handles.extend(git::register(registries)?);
    handles.extend(secrets::register(registries)?);
    handles.extend(teams::register(registries)?);
    handles.extend(automations::register(registries)?);
    handles.extend(calendar::register(registries)?);
    handles.extend(orchestration::register(registries)?);
    handles.extend(command_schema::register(registries)?);
    handles.extend(crate::commands::register_core(&registries.commands)?);
    Ok(handles)
}
