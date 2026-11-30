//! Bot Teams (capability `teams/1`, decision 0072): teams, their bots, projects and memory, and the tasks on their Boards.
//! Store calls run on the blocking pool, and each change publishes its event after it is committed.

pub(super) mod commands;

mod board;
mod bot;
mod memory;
mod room;
mod room_card;
mod room_mention;
mod room_quote;
mod room_reply;
mod room_reply_end;
mod room_route;
mod room_schedule;
mod room_typing;
mod routine_run;
mod routine_timer;
pub(crate) mod routines;
mod selectors;
mod task;
mod task_outcome;
mod task_start;

pub(crate) use routine_timer::follow_routines;
pub(crate) use task_start::start_gate;
pub(crate) use {task_start::worktree_name, task_state::observed_outcome};
mod task_state;
mod team;
mod team_delegate;
mod team_message;
mod team_project;

use massorca_core_agents::Agents;
use massorca_core_store::{Store, StoreError, TaskRow, TeamRow};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::{Principal, require_run_scope};
use crate::registry::RegistrationHandle;

pub(crate) use task_outcome::follow_task_outcomes;

/// Registers the Bot Teams capability and its methods.
pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let mut handles = vec![
        registries
            .capabilities
            .register(capabilities::TEAMS, Owner::Core)?,
    ];
    handles.extend(team::register(registries)?);
    handles.extend(bot::register(registries)?);
    handles.extend(team_project::register(registries)?);
    handles.extend(memory::register(registries)?);
    handles.extend(task::register(registries)?);
    handles.extend(task_start::register(registries)?);
    handles.extend(board::register(registries)?);
    handles.extend(routines::register(registries)?);
    handles.extend(room::register(registries)?);
    handles.extend(team_delegate::register(registries)?);
    handles.extend(team_message::register(registries)?);
    Ok(handles)
}

/// Runs one Bot Teams call on the blocking pool, with the store and the agents domain.
pub(crate) async fn blocking<T, F>(ctx: &RequestCtx, call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Store, &Agents) -> Result<T, ErrorBody> + Send + 'static,
{
    // The caller's own handle: an agent run's starts stay in its scope (decision 0191).
    blocking_with(&ctx.state, crate::features::agents::agents_for(ctx), call).await
}

/// The same for a caller without a request, such as the task outcome listener: the owner's handle.
pub(crate) async fn blocking_state<T, F>(state: &AppState, call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Store, &Agents) -> Result<T, ErrorBody> + Send + 'static,
{
    blocking_with(state, state.agents.clone(), call).await
}

async fn blocking_with<T, F>(state: &AppState, agents: Agents, call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Store, &Agents) -> Result<T, ErrorBody> + Send + 'static,
{
    let store = state.store.clone();
    let work = state.activity.enter();
    match tokio::task::spawn_blocking(move || {
        let _work = work;
        call(&store, &agents)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the teams task failed: {error}"),
        )),
    }
}

/// Refuses an agent run work a team would start later, outside the run's scope (decision 0191): a routed room line or a
/// routine runs in the team's folder or in a project its team projects link, and the timer or the router starts it with
/// the owner's handle. So every such place must lie in the run's scope. A team with no folder yet would get one in the
/// shared Bot teams project, which is outside it. Other principals pass.
pub(crate) fn require_team_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    team: &TeamRow,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let folder = store.team_workspace(&team.id).map_err(store_error)?;
    let folder_project = match folder.as_deref() {
        Some(workspace) => store
            .get_workspace(workspace)
            .map_err(store_error)?
            .map(|row| row.project_id),
        None => None,
    };
    require_run_scope(
        principal,
        method,
        folder.as_deref(),
        folder_project.as_deref(),
    )?;
    for project in store.list_team_projects(&team.id).map_err(store_error)? {
        if let Some(source) = project.source_project_id.as_deref() {
            require_run_scope(principal, method, None, Some(source))?;
        }
    }
    Ok(())
}

/// Refuses an agent run starting `task` outside its scope (decision 0191), before its worktree or the team's folder is
/// made: the task runs in its linked project, else in the team's folder.
pub(crate) fn require_task_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    task: &TaskRow,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let source = match task.project_id.as_deref() {
        Some(id) => store
            .get_team_project(id)
            .map_err(store_error)?
            .and_then(|project| project.source_project_id),
        None => None,
    };
    if let Some(source) = source {
        return require_run_scope(principal, method, None, Some(&source));
    }
    let folder = store.team_workspace(&task.team_id).map_err(store_error)?;
    let project = match folder.as_deref() {
        Some(workspace) => store
            .get_workspace(workspace)
            .map_err(store_error)?
            .map(|row| row.project_id),
        None => None,
    };
    require_run_scope(principal, method, folder.as_deref(), project.as_deref())
}

/// The protocol error for a failed store call. A unique constraint stands for the refusal it names.
pub(crate) fn store_error(error: StoreError) -> ErrorBody {
    match error {
        StoreError::Conflict { constraint } => conflict(&constraint),
        other => ErrorBody::new(codes::INTERNAL, other.to_string()),
    }
}

fn conflict(constraint: &str) -> ErrorBody {
    match constraint {
        "teams.name" => ErrorBody::new(codes::TEAM_NAME_IN_USE, "another team has this name"),
        "team_projects.team_id, team_projects.name" => ErrorBody::new(
            codes::TEAM_PROJECT_NAME_IN_USE,
            "the team already has a project with this name",
        ),
        "bots.team_id, bots.name" => ErrorBody::new(
            codes::BOT_NAME_IN_USE,
            "the team already has a bot with this name",
        ),
        "bots.team_id" => ErrorBody::new(
            codes::BOT_LEAD_TAKEN,
            "the team already has a lead bot; clear its lead first",
        ),
        other => ErrorBody::new(
            codes::INTERNAL,
            format!("the store refused the write ({other})"),
        ),
    }
}

/// A request whose values cannot be used as sent.
pub(crate) fn invalid(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(codes::REQUEST_INVALID_PARAMS, message)
}

/// The value without its surrounding spaces; a blank value is refused.
pub(crate) fn non_blank(value: &str, what: &str) -> Result<String, ErrorBody> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid(format!("{what} must not be empty")));
    }
    Ok(trimmed.to_owned())
}

/// An optional text without its surrounding spaces; a blank text counts as none.
pub(crate) fn optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}
