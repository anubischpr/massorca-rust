//! Core features. Each registers its capabilities, methods, commands and settings through the registries, and the service keeps the handles for its lifetime.

mod agent_chat;
mod agent_redaction;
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
mod git;
mod glab_login;
mod host;
mod hosted_services;
mod projects;
mod script_trust;
mod secret_params;
mod secret_refusals;
mod secrets;
mod service;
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
mod workspaces;

pub(crate) use config::{default_workspace_root, stored_terminal_theme};
pub(crate) use service::info_of;
pub(crate) use teams::{follow_routines, follow_task_outcomes};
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

/// Registers every core feature and returns the handles that keep them offered.
pub(crate) fn register_core(
    registries: &Registries,
) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let mut handles = feature(
        registries,
        service::register,
        service::commands::descriptors,
    )?;
    handles.extend(feature(
        registries,
        events::register,
        events::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        host::register,
        host::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        usage::register,
        usage::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        tools::register,
        tools::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        config::register,
        config::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        projects::register,
        projects::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        script_trust::register,
        script_trust::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        devices::register,
        devices::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        workspaces::register,
        workspaces::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        terminals::register,
        terminals::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        terminal_attach::register,
        terminal_attach::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        agents::register,
        agents::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        agent_chat::register,
        agent_chat::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        extensions::register,
        extensions::commands::descriptors,
    )?);
    handles.extend(extension_points::register(registries)?);
    handles.extend(feature(
        registries,
        skills::register,
        skills::commands::descriptors,
    )?);
    handles.extend(skill_placement::register(registries)?);
    handles.extend(feature(
        registries,
        hosted_services::register,
        hosted_services::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        git::register,
        git::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        secrets::register,
        secrets::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        teams::register,
        teams::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        automations::register,
        automations::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        calendar::register,
        calendar::commands::descriptors,
    )?);
    handles.extend(feature(
        registries,
        command_schema::register,
        command_schema::commands::descriptors,
    )?);
    handles.extend(crate::commands::register_core(&registries.commands)?);
    Ok(handles)
}

/// Registers one feature: its capabilities and methods, then the command descriptors declared beside it.
fn feature(
    registries: &Registries,
    register: fn(&Registries) -> Result<Vec<RegistrationHandle>, ServiceError>,
    descriptors: fn() -> Vec<CommandDescriptor>,
) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let mut handles = register(registries)?;
    handles.extend(crate::commands::register(
        &registries.commands,
        descriptors(),
    )?);
    Ok(handles)
}
