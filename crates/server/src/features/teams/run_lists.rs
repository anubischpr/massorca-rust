//! What an agent run's Teams lists show (decision 0191, G-d): only teams, tasks and team projects whose place lies in its
//! scope, by `RunIdentity::permits`, the run guard's own predicate. The owner's and devices' lists are unchanged.

use massorca_core_agents::{Agents, RunIdentity};
use massorca_core_store::{Store, TaskRow, TeamProjectRow, TeamRow};
use massorca_protocol::ErrorBody;

use crate::permission::{BoardPlace, Principal, board_place};

use super::store_error;

/// Whether `place` lies in the run's scope. A team with no folder yet has no place, which is in no scope.
fn place_permitted(run: &RunIdentity, place: &BoardPlace) -> bool {
    match place.scope() {
        (None, None) => false,
        (workspace, project) => run.permits(workspace, project),
    }
}

/// Whether `team` has any place in the run's scope: its folder or a project its team projects link. "Any", not
/// "every": a run in its team's folder must see its own team even when the team also links a project it may not touch.
pub(super) fn team_permitted(
    store: &Store,
    run: &RunIdentity,
    team: &TeamRow,
) -> Result<bool, ErrorBody> {
    let folder = BoardPlace::Folder(store.team_workspace(&team.id).map_err(store_error)?);
    if place_permitted(run, &folder) {
        return Ok(true);
    }
    for project in store.list_team_projects(&team.id).map_err(store_error)? {
        if let Some(source) = project.source_project_id
            && place_permitted(run, &BoardPlace::Linked(source))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a task's place lies in the run's scope, as the run guard locates a task: where its session runs once
/// started, else where its team runs it ([`board_place`]).
fn task_permitted(
    store: &Store,
    agents: &Agents,
    run: &RunIdentity,
    task: &TaskRow,
) -> Result<bool, ErrorBody> {
    let running_in = task
        .session_id
        .as_deref()
        .and_then(|session| agents.show(session).ok())
        .map(|session| session.workspace_id);
    if let Some(workspace) = running_in {
        let project = store
            .get_workspace(&workspace)
            .map_err(store_error)?
            .map(|row| row.project_id);
        return Ok(run.permits(Some(&workspace), project.as_deref()));
    }
    let place =
        board_place(store, &task.team_id, task.project_id.as_deref()).map_err(store_error)?;
    Ok(place_permitted(run, &place))
}

/// The teams a principal's `team.list` shows: a run's teams with a place in its scope ([`team_permitted`]).
pub(super) fn teams_in_scope(
    store: &Store,
    principal: &Principal,
    teams: Vec<TeamRow>,
) -> Result<Vec<TeamRow>, ErrorBody> {
    retain_in_scope(principal, teams, |run, team| {
        team_permitted(store, run, team)
    })
}

/// The tasks a principal's `task.list` and `team.board` show: a run's tasks whose place is in its scope.
pub(super) fn tasks_in_scope(
    store: &Store,
    agents: &Agents,
    principal: &Principal,
    tasks: Vec<TaskRow>,
) -> Result<Vec<TaskRow>, ErrorBody> {
    retain_in_scope(principal, tasks, |run, task| {
        task_permitted(store, agents, run, task)
    })
}

/// The team projects a principal's `team.project_list` shows: a run's team projects whose place is in its scope, as
/// the run guard reads `team.project_show`.
pub(super) fn team_projects_in_scope(
    store: &Store,
    principal: &Principal,
    projects: Vec<TeamProjectRow>,
) -> Result<Vec<TeamProjectRow>, ErrorBody> {
    retain_in_scope(principal, projects, |run, project| {
        let place = board_place(store, &project.team_id, Some(&project.id)).map_err(store_error)?;
        Ok(place_permitted(run, &place))
    })
}

/// Refuses a run `team` when none of its places is in its scope (`team.show`, fail closed), with the run guard's
/// refusal. Other principals pass.
pub(super) fn require_team_visible(
    store: &Store,
    principal: &Principal,
    method: &str,
    team: &TeamRow,
) -> Result<(), ErrorBody> {
    match principal.run() {
        Some(run) if !team_permitted(store, run, team)? => {
            Err(ErrorBody::from(run.refusal(method, None)))
        }
        _ => Ok(()),
    }
}

/// Keeps the items `permits` allows the principal's run; the owner's and devices' lists pass untouched.
fn retain_in_scope<T>(
    principal: &Principal,
    items: Vec<T>,
    permits: impl Fn(&RunIdentity, &T) -> Result<bool, ErrorBody>,
) -> Result<Vec<T>, ErrorBody> {
    let Some(run) = principal.run() else {
        return Ok(items);
    };
    let mut kept = Vec::new();
    for item in items {
        if permits(run.as_ref(), &item)? {
            kept.push(item);
        }
    }
    Ok(kept)
}
