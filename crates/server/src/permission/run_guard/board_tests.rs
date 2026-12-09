//! A run's Board reads name a task that never started, or a team's project; the guard finds where the team runs them
//! (decision 0191, G-g).

use massorca_core_store::{
    ProjectKind, ProjectRow, TaskOrigin, TaskRow, TeamProjectRow, TeamRow, WorkspaceKind,
    WorkspaceRow, WorkspaceState, new_id, now_ms,
};

use super::*;
use crate::permission::tests::run_principal;

/// Projects `bot-teams` (team folders `folder-a`, `folder-b`), `proj-1` and `proj-2`. Team `a` has project `mine`
/// linked to `proj-1` and project `notes` with no link; team `b` has project `far` linked to `proj-2`.
fn board() -> Store {
    let store = Store::open_in_memory().unwrap();
    for id in ["bot-teams", "proj-1", "proj-2"] {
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
    for (team, folder, project, source) in [
        ("a", "folder-a", "mine", Some("proj-1")),
        ("a", "folder-a", "notes", None),
        ("b", "folder-b", "far", Some("proj-2")),
    ] {
        if store.get_team(team).unwrap().is_none() {
            store
                .insert_workspace(&WorkspaceRow {
                    in_place: false,
                    id: folder.to_owned(),
                    project_id: "bot-teams".to_owned(),
                    kind: WorkspaceKind::Folder,
                    name: folder.to_owned(),
                    path: format!("/w/{folder}"),
                    path_key: format!("/w/{folder}"),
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
            store
                .insert_team(&TeamRow {
                    id: team.to_owned(),
                    name: format!("team-{team}"),
                    purpose: String::new(),
                    character: String::new(),
                    access: "default".to_owned(),
                    workspaces: true,
                    created_at: now_ms(),
                })
                .unwrap();
            store.set_team_workspace(team, folder).unwrap();
        }
        store
            .insert_team_project(&TeamProjectRow {
                id: project.to_owned(),
                team_id: team.to_owned(),
                name: format!("{project}-name"),
                goal: String::new(),
                brief: String::new(),
                created_at: now_ms(),
                source_project_id: source.map(str::to_owned),
                code_source: None,
                archived_at: None,
            })
            .unwrap();
    }
    store
}

/// A task of `team` in its `project` that never started.
fn unstarted(store: &Store, team: &str, project: Option<&str>) -> String {
    let row = TaskRow {
        id: new_id(),
        team_id: team.to_owned(),
        project_id: project.map(str::to_owned),
        bot_id: None,
        title: "work".to_owned(),
        body: String::new(),
        origin: TaskOrigin::Cli,
        session_id: None,
        outcome: None,
        error: None,
        error_code: None,
        workspace_id: None,
        branch: None,
        created_at: now_ms(),
        updated_at: now_ms(),
    };
    store.insert_task(&row).unwrap();
    row.id
}

fn folder_run() -> Principal {
    Principal::Run(Arc::new(RunIdentity {
        session: "lead".to_owned(),
        workspace: "folder-a".to_owned(),
        project: "bot-teams".to_owned(),
        workspace_only: true,
    }))
}

fn read(
    store: &Store,
    principal: &Principal,
    method: &str,
    params: Value,
) -> Result<(), ErrorBody> {
    guard_with_member(
        principal,
        method,
        Permission::Read,
        &params,
        |place| board_located(store, place),
        |place| own_team_place(store, principal, place),
    )
}

/// `task.show` of a task that never started reads where its team runs it: its linked project, else its team's folder.
/// Another team's task, or one linked to a project the run does not hold, stays refused.
#[test]
fn a_run_shows_an_unstarted_task_where_its_team_runs_it() {
    let store = board();
    let in_folder = unstarted(&store, "a", Some("notes"));
    let in_project = unstarted(&store, "a", Some("mine"));
    let other_team = unstarted(&store, "b", None);
    let show = |principal: &Principal, task: &str| {
        read(
            &store,
            principal,
            "task.show",
            serde_json::json!({ "task": task }),
        )
    };

    // A run in team a's folder reads the folder's task; a run of proj-1 (run_principal) reads the linked one.
    assert!(show(&folder_run(), &in_folder).is_ok());
    assert!(show(&run_principal(), &in_project).is_ok());
    for (principal, task) in [
        (folder_run(), &in_project),
        (folder_run(), &other_team),
        (run_principal(), &in_folder),
        (run_principal(), &other_team),
    ] {
        assert_eq!(
            show(&principal, task).unwrap_err().code,
            codes::PERMISSION_RUN_SCOPE,
            "{task}"
        );
    }
    assert!(show(&folder_run(), "no-such-task").is_err());
}

/// `task.list --project` names a project of the team it lists, by id or name, not a Workspaces project; it is read where
/// that project runs. Another team's project, or one linked elsewhere, stays refused.
#[test]
fn a_run_lists_a_team_projects_tasks_where_that_project_runs() {
    let store = board();
    let list = |principal: &Principal, team: &str, project: &str| {
        read(
            &store,
            principal,
            "task.list",
            serde_json::json!({ "team": team, "project": project }),
        )
    };
    assert_eq!(
        places_of(
            "task.list",
            &serde_json::json!({ "team": "a", "project": "mine" })
        ),
        [Place::TeamProject {
            team: "a".to_owned(),
            project: "mine".to_owned()
        }]
    );

    assert!(list(&run_principal(), "a", "mine").is_ok());
    assert!(list(&run_principal(), "team-a", "mine-name").is_ok());
    assert!(list(&folder_run(), "a", "notes").is_ok());
    for (principal, team, project) in [
        (run_principal(), "b", "far"),
        (run_principal(), "a", "notes"),
        (folder_run(), "a", "mine"),
        (folder_run(), "b", "far"),
        // Another team's project is not found under this team.
        (run_principal(), "a", "far"),
        (run_principal(), "a", "proj-1"),
    ] {
        assert_eq!(
            list(&principal, team, project).unwrap_err().code,
            codes::PERMISSION_RUN_SCOPE,
            "{team} {project}"
        );
    }
    // A list that names no project still passes, as any read that names no place.
    assert!(
        read(
            &store,
            &folder_run(),
            "task.list",
            serde_json::json!({ "team": "b" })
        )
        .is_ok()
    );
}

/// S1: a coordinator in team a's folder, itself the session of a task of team a, reads team a's task and project linked
/// to proj-1 (outside its scope) through every Board read; team b's task and project in that same proj-1 stay refused,
/// and a run in the same folder that is no task's session keeps place-only reads.
#[test]
fn a_coordinator_reads_its_own_teams_board_wherever_it_runs_and_no_other_teams() {
    let store = board();
    store
        .insert_team_project(&TeamProjectRow {
            id: "near".to_owned(),
            team_id: "b".to_owned(),
            name: "near-name".to_owned(),
            goal: String::new(),
            brief: String::new(),
            created_at: now_ms(),
            source_project_id: Some("proj-1".to_owned()),
            code_source: None,
            archived_at: None,
        })
        .unwrap();
    let own = TaskRow {
        id: new_id(),
        team_id: "a".to_owned(),
        project_id: None,
        bot_id: None,
        title: "lead".to_owned(),
        body: String::new(),
        origin: TaskOrigin::Cli,
        session_id: Some("lead".to_owned()),
        outcome: None,
        error: None,
        error_code: None,
        workspace_id: None,
        branch: None,
        created_at: now_ms(),
        updated_at: now_ms(),
    };
    store.insert_task(&own).unwrap();
    let in_project = unstarted(&store, "a", Some("mine"));
    let other_team = unstarted(&store, "b", Some("near"));
    let coordinator = folder_run();
    let stranger = Principal::Run(Arc::new(RunIdentity {
        session: "stranger".to_owned(),
        workspace: "folder-a".to_owned(),
        project: "bot-teams".to_owned(),
        workspace_only: true,
    }));
    let show = |principal: &Principal, task: &str| {
        read(
            &store,
            principal,
            "task.show",
            serde_json::json!({ "task": task }),
        )
    };
    let by_project = |principal: &Principal, method: &str, team: &str, project: &str| {
        read(
            &store,
            principal,
            method,
            serde_json::json!({ "team": team, "project": project }),
        )
    };

    assert!(show(&coordinator, &in_project).is_ok());
    for method in ["task.list", "team.board", "team.project_show"] {
        assert!(
            by_project(&coordinator, method, "a", "mine").is_ok(),
            "{method}"
        );
        assert!(
            by_project(&coordinator, method, "team-a", "mine-name").is_ok(),
            "{method}"
        );
        assert_eq!(
            by_project(&coordinator, method, "b", "near")
                .unwrap_err()
                .code,
            codes::PERMISSION_RUN_SCOPE,
            "{method}"
        );
        assert_eq!(
            by_project(&stranger, method, "a", "mine").unwrap_err().code,
            codes::PERMISSION_RUN_SCOPE,
            "{method}"
        );
    }
    assert_eq!(
        show(&coordinator, &other_team).unwrap_err().code,
        codes::PERMISSION_RUN_SCOPE
    );
    assert_eq!(
        show(&stranger, &in_project).unwrap_err().code,
        codes::PERMISSION_RUN_SCOPE
    );
}
