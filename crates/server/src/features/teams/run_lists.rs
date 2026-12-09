//! What an agent run reads of Bot Teams (decision 0191, G-d): only teams, tasks and team projects whose place lies in its
//! scope, by `RunIdentity::permits`, the run guard's own predicate, and its own team's tasks, Board and team projects
//! (S1). The caller is the run the request's agents handle acts for, so a handler cannot read as the owner by mistake.
//! The owner's and devices' reads are unchanged.

use massorca_core_agents::{Agents, RunIdentity};
use massorca_core_store::{Store, TaskRow, TeamProjectRow, TeamRow};
use massorca_protocol::ErrorBody;

use crate::permission::{BoardPlace, board_place, run_own_team};

use super::{selectors, store_error};

/// Whether `place` lies in the run's scope. A team with no folder yet has no place, which is in no scope, and a folder
/// the store no longer has is in none either (fail closed).
pub(super) fn place_permitted(
    store: &Store,
    run: &RunIdentity,
    place: &BoardPlace,
) -> Result<bool, ErrorBody> {
    if let BoardPlace::Folder(Some(folder)) = place
        && store.get_workspace(folder).map_err(store_error)?.is_none()
    {
        return Ok(false);
    }
    Ok(match place.scope() {
        (None, None) => false,
        (workspace, project) => run.permits(workspace, project),
    })
}

/// Whether workspace `workspace` lies in the run's scope; one the store no longer has lies in none (fail closed).
pub(super) fn workspace_permitted(
    store: &Store,
    run: &RunIdentity,
    workspace: &str,
) -> Result<bool, ErrorBody> {
    Ok(match store.get_workspace(workspace).map_err(store_error)? {
        Some(row) => run.permits(Some(workspace), Some(&row.project_id)),
        None => false,
    })
}

/// Whether `team` has any place in the run's scope: its folder or a project its team projects link. "Any", not
/// "every": a run in its team's folder must see its own team even when the team also links a project it may not touch.
fn team_permitted(store: &Store, run: &RunIdentity, team: &TeamRow) -> Result<bool, ErrorBody> {
    let folder = BoardPlace::Folder(store.team_workspace(&team.id).map_err(store_error)?);
    if place_permitted(store, run, &folder)? {
        return Ok(true);
    }
    for project in store.list_team_projects(&team.id).map_err(store_error)? {
        if let Some(source) = project.source_project_id
            && place_permitted(store, run, &BoardPlace::Linked(source))?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a task's place lies in the run's scope, as the run guard locates a task: where its session runs once
/// started, else where its team runs it ([`board_place`]).
fn task_place_permitted(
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
        return workspace_permitted(store, run, &workspace);
    }
    let place =
        board_place(store, &task.team_id, task.project_id.as_deref()).map_err(store_error)?;
    place_permitted(store, run, &place)
}

/// The run's own team (S1): the team of the Board task whose session it is, by the Board write rule's lookup.
fn own_team(store: &Store, run: &RunIdentity) -> Result<Option<String>, ErrorBody> {
    run_own_team(store, run).map_err(store_error)
}

/// Whether the caller of `agents` may read `task`, by the predicate [`tasks_in_scope`] uses: the owner always, a run its
/// own team's tasks (S1) and any task whose place is in its scope. For a task reached through another, such as a
/// delegated child.
pub(super) fn task_readable(
    store: &Store,
    agents: &Agents,
    task: &TaskRow,
) -> Result<bool, ErrorBody> {
    let Some(run) = agents.caller() else {
        return Ok(true);
    };
    Ok(
        own_team(store, run)?.as_deref() == Some(task.team_id.as_str())
            || task_place_permitted(store, agents, run, task)?,
    )
}

/// Whether the caller of `agents` may read what a team project's linked project is (its name, kind and code source):
/// the owner always, a run only for a project in its scope (S4). A run reads its own team's projects wherever they are
/// linked, so this keeps the linked project's details out of a run's reach.
pub(super) fn linked_project_readable(agents: &Agents, source: &str) -> bool {
    agents
        .caller()
        .is_none_or(|run| run.permits(None, Some(source)))
}

/// The teams the caller's `team.list` shows: a run's teams with a place in its scope ([`team_permitted`]).
pub(super) fn teams_in_scope(
    store: &Store,
    agents: &Agents,
    teams: Vec<TeamRow>,
) -> Result<Vec<TeamRow>, ErrorBody> {
    let Some(run) = agents.caller() else {
        return Ok(teams);
    };
    retain(teams, |team| team_permitted(store, run, team))
}

/// The tasks the caller's `task.list` and `team.board` show: a run's own team's tasks (S1), and any task whose place is
/// in its scope.
pub(super) fn tasks_in_scope(
    store: &Store,
    agents: &Agents,
    tasks: Vec<TaskRow>,
) -> Result<Vec<TaskRow>, ErrorBody> {
    let Some(run) = agents.caller() else {
        return Ok(tasks);
    };
    let own = own_team(store, run)?;
    retain(tasks, |task| {
        Ok(own.as_deref() == Some(task.team_id.as_str())
            || task_place_permitted(store, agents, run, task)?)
    })
}

/// The team projects the caller's `team.project_list` shows: a run's own team's (S1), and any whose place is in its
/// scope, as the run guard reads `team.project_show`.
pub(super) fn team_projects_in_scope(
    store: &Store,
    agents: &Agents,
    projects: Vec<TeamProjectRow>,
) -> Result<Vec<TeamProjectRow>, ErrorBody> {
    let Some(run) = agents.caller() else {
        return Ok(projects);
    };
    let own = own_team(store, run)?;
    retain(projects, |project| {
        if let Some(own_id) = own.as_deref()
            && (own_id == project.team_id
                || store
                    .is_team_linked_to_project(&project.id, own_id)
                    .map_err(store_error)?)
        {
            return Ok(true);
        }
        let place = board_place(store, &project.team_id, Some(&project.id)).map_err(store_error)?;
        place_permitted(store, run, &place)
    })
}

/// The team `selector` names, for a read of that team's records (`team.show`, bots, memory, room, routines,
/// delegations): a run is refused a team with no place in its scope with the run guard's refusal (fail closed).
pub(super) fn visible_team(
    store: &Store,
    agents: &Agents,
    method: &str,
    selector: &str,
) -> Result<TeamRow, ErrorBody> {
    let team = selectors::team(store, selector)?;
    match agents.caller() {
        Some(run) if !team_permitted(store, run, &team)? => {
            Err(ErrorBody::from(run.refusal(method, None)))
        }
        _ => Ok(team),
    }
}

/// Keeps the items `permits` allows.
fn retain<T>(
    items: Vec<T>,
    permits: impl Fn(&T) -> Result<bool, ErrorBody>,
) -> Result<Vec<T>, ErrorBody> {
    let mut kept = Vec::new();
    for item in items {
        if permits(&item)? {
            kept.push(item);
        }
    }
    Ok(kept)
}
