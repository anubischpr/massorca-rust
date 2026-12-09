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
mod run_lists;
mod selectors;
mod swarm;
mod swarm_dispatch;
mod swarm_monitor;
mod swarm_route;
mod task;
mod task_outcome;
mod task_start;

pub(crate) use routine_timer::follow_routines;
pub(crate) use swarm_monitor::follow_swarm_monitor;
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
use crate::permission::{BoardPlace, Principal, board_place, require_run_scope, run_own_team};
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
    handles.extend(swarm::register(registries)?);
    handles.extend(swarm_dispatch::register(registries)?);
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

/// Refuses an agent run managing Board `task` outside its scope (decision 0191): `task.done`, `reopen`, `rm` and
/// `update`. A run may manage a task of its own team (it is itself the session of a task of that team, as a coordinator
/// bot is), or a task whose place is in its scope ([`require_task_place_in_scope`]). A task that never started counts
/// too. `task.start` follows the place rule alone and `task.stop` [`require_task_run_in_scope`] (G-f): membership never
/// starts or stops a teammate's run outside the run's scope.
pub(crate) fn require_task_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    task: &TaskRow,
) -> Result<(), ErrorBody> {
    let Some(run) = principal.run() else {
        return Ok(());
    };
    if !PLACE_RULE_ONLY.contains(&method) {
        let own_team = run_own_team(store, run).map_err(store_error)?;
        if own_team.as_deref() == Some(task.team_id.as_str()) {
            return Ok(());
        }
    }
    require_task_place_in_scope(store, principal, method, task)
}

/// Board methods a run may call only where the task runs in its scope, whatever team it is in (decision 0191, G-f).
const PLACE_RULE_ONLY: &[&str] = &[
    massorca_protocol::methods::tasks::START,
    massorca_protocol::methods::tasks::STOP,
];

/// Refuses an agent run a task whose place lies outside its scope (decision 0191): the task runs in its linked project,
/// which must be the run's project, or else in its team's folder, which must be the run's own workspace. `task.start`
/// and `task.stop` use this rule alone, so team membership never starts or stops work in another project.
pub(crate) fn require_task_place_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    task: &TaskRow,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let place =
        board_place(store, &task.team_id, task.project_id.as_deref()).map_err(store_error)?;
    require_board_place_in_scope(principal, method, &place)
}

/// Refuses an agent run stopping `task` outside its scope (decision 0191, G-f): where its session runs, `running_in`,
/// as the run guard locates a started task, else where the task would run ([`require_task_place_in_scope`]). A link
/// repointed after the start does not move the run.
pub(crate) fn require_task_run_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    task: &TaskRow,
    running_in: Option<&str>,
) -> Result<(), ErrorBody> {
    let Some(workspace) = running_in else {
        return require_task_place_in_scope(store, principal, method, task);
    };
    if principal.run().is_none() {
        return Ok(());
    }
    let project = store
        .get_workspace(workspace)
        .map_err(store_error)?
        .map(|row| row.project_id);
    require_run_scope(principal, method, Some(workspace), project.as_deref())
}

/// Refuses an agent run Board work at `place` outside its scope (decision 0191). Other principals pass.
pub(crate) fn require_board_place_in_scope(
    principal: &Principal,
    method: &str,
    place: &BoardPlace,
) -> Result<(), ErrorBody> {
    let (workspace, project) = place.scope();
    require_run_scope(principal, method, workspace, project)
}

/// [`require_task_in_scope`] for the task `selector` names.
pub(crate) fn require_task_selector_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    selector: &str,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let task = selectors::task(store, selector)?;
    require_task_in_scope(store, principal, method, &task)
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

#[cfg(test)]
mod record_scope_tests;

#[cfg(test)]
mod run_list_tests;

#[cfg(test)]
mod scope_tests {
    use std::sync::Arc;

    use massorca_core_agents::RunIdentity;
    use massorca_core_store::{
        ProjectKind, ProjectRow, TaskOrigin, TeamProjectRow, WorkspaceKind, WorkspaceRow,
        WorkspaceState, new_id, now_ms,
    };

    use super::*;

    pub(super) fn project(store: &Store, id: &str) {
        store
            .insert_project(&ProjectRow {
                id: id.to_owned(),
                kind: ProjectKind::Folder,
                path: format!("/p/{id}"),
                path_key: format!("/p/{id}"),
                name: id.to_owned(),
                workspaces_root: format!("/p/{id}-ws"),
                added_at: now_ms(),
                base_ref: None,
                icon: None,
            })
            .unwrap();
    }

    pub(super) fn workspace(store: &Store, id: &str, project: &str) {
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: id.to_owned(),
                project_id: project.to_owned(),
                kind: WorkspaceKind::Folder,
                name: id.to_owned(),
                path: format!("/w/{id}"),
                path_key: format!("/w/{id}"),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now_ms(),
                comment: None,
                name_generated: false,
            })
            .unwrap();
    }

    pub(super) fn team(store: &Store, id: &str, folder: &str) {
        store
            .insert_team(&TeamRow {
                id: id.to_owned(),
                name: id.to_owned(),
                purpose: String::new(),
                character: String::new(),
                access: "default".to_owned(),
                workspaces: true,
                created_at: now_ms(),
            })
            .unwrap();
        store.set_team_workspace(id, folder).unwrap();
    }

    pub(super) fn task(
        store: &Store,
        team: &str,
        project: Option<&str>,
        session: Option<&str>,
    ) -> TaskRow {
        let row = TaskRow {
            id: new_id(),
            team_id: team.to_owned(),
            project_id: project.map(str::to_owned),
            bot_id: None,
            title: "work".to_owned(),
            body: String::new(),
            origin: TaskOrigin::Cli,
            session_id: session.map(str::to_owned),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        };
        store.insert_task(&row).unwrap();
        row
    }

    pub(super) fn run(
        session: &str,
        workspace: &str,
        project: &str,
        workspace_only: bool,
    ) -> Principal {
        Principal::Run(Arc::new(RunIdentity {
            session: session.to_owned(),
            workspace: workspace.to_owned(),
            project: project.to_owned(),
            workspace_only,
        }))
    }

    /// Teams `a` and `b` have folders `folder-a` and `folder-b` in the shared Bot teams project; team `a`'s project
    /// `linked` takes its code from project `app`, where worktree `app-wt` lives.
    pub(super) fn board() -> Store {
        let store = Store::open_in_memory().unwrap();
        project(&store, "bot-teams");
        project(&store, "app");
        workspace(&store, "folder-a", "bot-teams");
        workspace(&store, "folder-b", "bot-teams");
        workspace(&store, "app-wt", "app");
        team(&store, "a", "folder-a");
        team(&store, "b", "folder-b");
        store
            .insert_team_project(&TeamProjectRow {
                id: "linked".to_owned(),
                team_id: "a".to_owned(),
                name: "app".to_owned(),
                goal: String::new(),
                brief: String::new(),
                created_at: now_ms(),
                source_project_id: Some("app".to_owned()),
                code_source: None,
                archived_at: None,
            })
            .unwrap();
        store
    }

    #[test]
    fn a_coordinator_bot_manages_its_own_teams_board_and_no_other() {
        let store = board();
        let check = |principal: &Principal, task: &TaskRow| {
            require_task_in_scope(&store, principal, "task.done", task)
        };
        // A coordinator running in team a's folder, as task `lead` of team a.
        task(&store, "a", None, Some("coordinator"));
        let in_folder = run("coordinator", "folder-a", "bot-teams", true);
        let never_started = task(&store, "a", None, None);
        let started_elsewhere = task(&store, "a", Some("linked"), Some("worker"));
        assert!(check(&in_folder, &never_started).is_ok());
        assert!(check(&in_folder, &started_elsewhere).is_ok());

        // The same coordinator when its own task runs in the linked project's worktree.
        task(&store, "a", Some("linked"), Some("linked-lead"));
        let in_worktree = run("linked-lead", "app-wt", "app", false);
        assert!(check(&in_worktree, &never_started).is_ok());
        assert!(check(&in_worktree, &started_elsewhere).is_ok());

        // Another team's task, even one that never started, is refused, with what to do instead.
        let other_team = task(&store, "b", None, None);
        for principal in [&in_folder, &in_worktree] {
            let refused = check(principal, &other_team).unwrap_err();
            assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
            assert!(refused.message.contains("owner"), "{}", refused.message);
        }
        // A run that is no task's session, outside the linked project, gets no task of the team.
        let stranger = run("stranger", "elsewhere", "other", false);
        assert!(check(&stranger, &never_started).is_err());
        // The owner is never checked.
        assert!(check(&Principal::Owner, &other_team).is_ok());
    }

    /// `task.stop` follows the place rule, as `task.start` does (decision 0191, G-f): a coordinator bot stops no
    /// teammate's run outside its scope, while `done`, `reopen`, `rm` and `update` keep team membership.
    #[test]
    fn a_bot_stops_only_a_teammates_task_that_runs_in_its_scope() {
        let store = board();
        task(&store, "a", None, Some("coordinator"));
        let in_folder = run("coordinator", "folder-a", "bot-teams", true);
        let in_linked = task(&store, "a", Some("linked"), Some("worker"));
        let in_its_folder = task(&store, "a", None, Some("helper"));
        let stop = |principal: &Principal, task: &TaskRow| {
            require_task_in_scope(&store, principal, "task.stop", task)
        };

        let refused = stop(&in_folder, &in_linked).unwrap_err();
        assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
        assert!(refused.message.contains("task.stop"), "{}", refused.message);
        assert!(stop(&in_folder, &in_its_folder).is_ok());
        for method in ["task.done", "task.reopen", "task.rm", "task.update"] {
            assert!(
                require_task_in_scope(&store, &in_folder, method, &in_linked).is_ok(),
                "{method}"
            );
        }
        // A run of the linked project stops the task that runs there; the owner stops any.
        let in_app = run("stranger", "app-wt", "app", false);
        assert!(stop(&in_app, &in_linked).is_ok());
        assert!(stop(&in_app, &in_its_folder).is_err());
        assert!(stop(&Principal::Owner, &in_linked).is_ok());
    }

    /// `task.stop` reads where the task's session runs, so a link repointed after the start neither hides the run from a
    /// run of its project nor hands it to a run of the new one; with no session it reads the task's place (G-f, N1).
    #[test]
    fn a_run_stops_a_task_where_its_session_runs() {
        let store = board();
        project(&store, "other");
        workspace(&store, "other-wt", "other");
        let started = task(&store, "a", Some("linked"), Some("worker"));
        let mut linked = store.get_team_project("linked").unwrap().unwrap();
        linked.source_project_id = Some("other".to_owned());
        assert!(store.update_team_project(&linked).unwrap());
        let in_app = run("app-run", "app-wt", "app", false);
        let in_other = run("other-run", "other-wt", "other", false);
        let stop = |principal: &Principal, running_in: Option<&str>| {
            require_task_run_in_scope(&store, principal, "task.stop", &started, running_in)
        };

        assert!(stop(&in_app, Some("app-wt")).is_ok());
        assert_eq!(
            stop(&in_other, Some("app-wt")).unwrap_err().code,
            codes::PERMISSION_RUN_SCOPE
        );
        // With no session found, the task's place decides: now project other.
        assert!(stop(&in_other, None).is_ok());
        assert!(stop(&in_app, None).is_err());
        assert!(stop(&Principal::Owner, Some("app-wt")).is_ok());
    }
}
