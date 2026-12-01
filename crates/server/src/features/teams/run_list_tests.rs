//! An agent run's Teams lists keep only what lies in its scope (decision 0191, G-d), through the functions the handlers
//! call: `team.list`, `team.show`, `task.list`, `team.board` and `team.project_list`.

use massorca_core_store::{AgentSessionRow, RunMode, TeamProjectRow, new_id, now_ms};
use massorca_protocol::codes;
use massorca_protocol::methods::tasks::TaskListParams;
use massorca_protocol::methods::teams::BoardParams;

use super::scope_tests::{board, run, task};
use super::*;
use crate::features::teams::task_start::run_scope_tests::agents_over;

/// A session of the agents core running in `workspace`.
fn session_in(store: &Store, workspace: &str) -> String {
    let session = AgentSessionRow {
        id: new_id(),
        kind: "fake".to_owned(),
        workspace_id: workspace.to_owned(),
        parent_id: None,
        title: None,
        read_only: false,
        agent_ref: None,
        terminal_id: None,
        request_id: None,
        created_at: 1,
        exit: None,
        activity: None,
        result: None,
        brought_back_at: None,
        holds_secrets: false,
        mode: RunMode::default(),
        pending_permission_mode: None,
        retained: false,
        released_at: None,
    };
    store.insert_agent_session(&session).unwrap();
    session.id
}

/// A run of project `app` (team a links it), and a run in team a's folder, scoped to that workspace alone.
fn app_run() -> Principal {
    run("app-run", "app-wt", "app", false)
}

fn folder_run() -> Principal {
    run("folder-run", "folder-a", "bot-teams", true)
}

/// Team a's project `notes` links no project, so it runs in team a's folder; `linked` runs in project `app`.
fn with_notes(store: &Store) {
    store
        .insert_team_project(&TeamProjectRow {
            id: "notes".to_owned(),
            team_id: "a".to_owned(),
            name: "notes".to_owned(),
            goal: String::new(),
            brief: String::new(),
            created_at: now_ms(),
            source_project_id: None,
            code_source: None,
        })
        .unwrap();
}

fn team_ids(store: &Store, principal: &Principal) -> Vec<String> {
    let mut ids: Vec<String> = team::list_teams(store, principal)
        .unwrap()
        .into_iter()
        .map(|team| team.id)
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_run_lists_only_the_teams_with_a_place_in_its_scope() {
    let store = board();
    assert_eq!(team_ids(&store, &app_run()), vec!["a"]);
    assert_eq!(team_ids(&store, &folder_run()), vec!["a"]);
    // A run of another project sees no team.
    assert!(team_ids(&store, &run("x", "x-wt", "x", false)).is_empty());
    assert_eq!(team_ids(&store, &Principal::Owner), vec!["a", "b"]);
}

#[test]
fn a_run_is_refused_a_team_with_no_place_in_its_scope() {
    let store = board();
    for principal in [app_run(), folder_run()] {
        assert!(team::show_team(&store, &principal, "a").is_ok());
        let refused = team::show_team(&store, &principal, "b").unwrap_err();
        assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
    }
    assert!(team::show_team(&store, &Principal::Owner, "b").is_ok());
}

/// Tasks: `linked` runs in project app, `folder` in team a's folder, `moved` was started in app's worktree though it
/// names no project, and `other` belongs to team b.
#[test]
fn a_run_lists_only_the_tasks_whose_place_is_in_its_scope() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let agents = agents_over(&store, root.path());
    let linked = task(&store, "a", Some("linked"), None).id;
    let folder = task(&store, "a", None, None).id;
    let moved = task(&store, "a", None, Some(&session_in(&store, "app-wt"))).id;
    let other = task(&store, "b", None, None).id;
    let listed = |principal: &Principal, team: Option<&str>| {
        let mut ids: Vec<String> = task::list_tasks(
            &store,
            &agents,
            principal,
            TaskListParams {
                team: team.map(str::to_owned),
                project: None,
                bot: None,
                column: None,
            },
        )
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.id)
        .collect();
        ids.sort();
        ids
    };
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };

    assert_eq!(
        listed(&app_run(), None),
        sorted(vec![linked.clone(), moved.clone()])
    );
    assert_eq!(listed(&folder_run(), None), vec![folder.clone()]);
    assert!(listed(&app_run(), Some("b")).is_empty());
    assert_eq!(
        listed(&Principal::Owner, None),
        sorted(vec![linked, folder, moved, other])
    );
}

#[test]
fn a_run_sees_only_the_board_cards_whose_place_is_in_its_scope() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let agents = agents_over(&store, root.path());
    let linked = task(&store, "a", Some("linked"), None).id;
    let folder = task(&store, "a", None, None).id;
    let cards = |principal: &Principal, team: &str| {
        let mut ids: Vec<String> = board::board_of(
            &store,
            &agents,
            principal,
            BoardParams {
                team: team.to_owned(),
                project: None,
            },
        )
        .unwrap()
        .columns
        .into_iter()
        .flat_map(|column| column.cards)
        .map(|card| card.id)
        .collect();
        ids.sort();
        ids
    };

    assert_eq!(cards(&app_run(), "a"), vec![linked.clone()]);
    assert_eq!(cards(&folder_run(), "a"), vec![folder.clone()]);
    let other = task(&store, "b", None, None).id;
    assert!(cards(&folder_run(), "b").is_empty());
    assert_eq!(cards(&Principal::Owner, "b"), vec![other]);
    let mut all = vec![linked, folder];
    all.sort();
    assert_eq!(cards(&Principal::Owner, "a"), all);
}

#[test]
fn a_run_lists_only_the_team_projects_whose_place_is_in_its_scope() {
    let store = board();
    with_notes(&store);
    let listed = |principal: &Principal| {
        let mut ids: Vec<String> = team_project::list_projects(&store, principal, "a", &[])
            .unwrap()
            .projects
            .into_iter()
            .map(|project| project.id)
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(listed(&app_run()), vec!["linked"]);
    assert_eq!(listed(&folder_run()), vec!["notes"]);
    assert_eq!(listed(&Principal::Owner), vec!["linked", "notes"]);
}
