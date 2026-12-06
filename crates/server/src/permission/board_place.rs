//! Where Board work of a team runs, for an agent run's scope (decision 0191): the Board handlers and the run guard read
//! a task's or a team project's place by this one rule.

use massorca_core_agents::RunIdentity;
use massorca_core_store::{Store, StoreError};

/// The team of the Board task whose session `run` is, if any (decision 0191): the one membership lookup the Board write
/// rule ([`require_task_in_scope`]) and a run's Board reads share. Only a task with no outcome yet counts: a finished
/// task grants no membership.
///
/// [`require_task_in_scope`]: crate::features::teams::require_task_in_scope
pub(crate) fn run_own_team(store: &Store, run: &RunIdentity) -> Result<Option<String>, StoreError> {
    Ok(store
        .find_task_by_session(&run.session)?
        .filter(|task| task.outcome.is_none())
        .map(|task| task.team_id))
}

/// The id of team `team`, named by id or exact name as the Teams selectors take it; `None` when it does not resolve.
pub(crate) fn team_id_of(store: &Store, team: &str) -> Result<Option<String>, StoreError> {
    Ok(match store.get_team(team)? {
        Some(row) => Some(row.id),
        None => store.find_team_by_name(team)?.map(|row| row.id),
    })
}

/// Where Board work of a team runs: in the Workspaces project its team project links, or else in the team's folder,
/// `None` while the team has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BoardPlace {
    Linked(String),
    Folder(Option<String>),
}

impl BoardPlace {
    /// The place as a workspace and a project for a run's scope. A folder names no project, so only a run scoped to that
    /// very folder holds it; a linked project names no workspace, so only a run of that project holds it.
    pub(crate) fn scope(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Linked(project) => (None, Some(project)),
            Self::Folder(folder) => (folder.as_deref(), None),
        }
    }
}

/// Where work of team `team_id` in its team project `project_id` runs.
pub(crate) fn board_place(
    store: &Store,
    team_id: &str,
    project_id: Option<&str>,
) -> Result<BoardPlace, StoreError> {
    let source = match project_id {
        Some(id) => store
            .get_team_project(id)?
            .and_then(|project| project.source_project_id),
        None => None,
    };
    linked_place(store, team_id, source)
}

/// Where work of team `team_id` runs in a project linked to `source`, or in no linked project.
pub(crate) fn linked_place(
    store: &Store,
    team_id: &str,
    source: Option<String>,
) -> Result<BoardPlace, StoreError> {
    Ok(match source {
        Some(source) => BoardPlace::Linked(source),
        None => BoardPlace::Folder(store.team_workspace(team_id)?),
    })
}

/// Where team project `project` of team `team` runs, each named by id or exact name as the Teams selectors take them;
/// `None` when either does not resolve.
pub(crate) fn team_project_place(
    store: &Store,
    team: &str,
    project: &str,
) -> Result<Option<BoardPlace>, StoreError> {
    let team = match store.get_team(team)? {
        Some(row) => Some(row),
        None => store.find_team_by_name(team)?,
    };
    let Some(team) = team else {
        return Ok(None);
    };
    let row = match store.get_team_project(project)? {
        Some(row) if row.team_id == team.id => Some(row),
        _ => store.find_team_project_by_name(&team.id, project)?,
    };
    match row {
        Some(row) => board_place(store, &team.id, Some(&row.id)).map(Some),
        None => Ok(None),
    }
}
