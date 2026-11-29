//! Removing a workspace whose delegated team tasks (decision 0128) got worktrees of their own: the children are found
//! through the task links, mixed with agent delegation at any depth, and removed first under `with_children` through
//! the same checks, all read before the first goes. A read-only child, a shared folder, a folder a task last ran in and
//! another task's worktree are left alone. No agent is started.

use std::path::Path;
use std::time::Duration;

use massorca_client::Client;
use massorca_core_store::{
    Store, TASK_WORKTREE_REQUEST_PREFIX, TaskOrigin, TaskRow, TeamRow, new_id, now_ms,
};
use massorca_protocol::codes;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_WORKSPACE_REMOVED, TOPIC_WORKSPACE_REMOVING,
};
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::workspaces::{
    self, Workspace, WorkspaceCreateParams, WorkspaceRef, WorkspaceRemoved, WorkspaceState,
};

use tokio::time::timeout;

use super::common::{connect, profile, remote_code, start, stop, temp_home};
use super::workspace_children::{error_body, names, session, state_of, with_children};
use super::workspaces::{add_repo_project, create_params, git_repo, next_event, remove_params};

fn team(store: &Store) -> String {
    let row = TeamRow {
        id: new_id(),
        name: "Parser".to_owned(),
        purpose: "Ships the parser".to_owned(),
        character: "triangle".to_owned(),
        access: "full".to_owned(),
        workspaces: false,
        created_at: now_ms(),
    };
    store.insert_team(&row).expect("team");
    row.id
}

fn task_row(team: &str, title: &str) -> TaskRow {
    let now = now_ms();
    TaskRow {
        id: new_id(),
        team_id: team.to_owned(),
        project_id: None,
        bot_id: None,
        title: title.to_owned(),
        body: String::new(),
        origin: TaskOrigin::Cli,
        session_id: None,
        outcome: None,
        error: None,
        error_code: None,
        workspace_id: None,
        branch: None,
        created_at: now,
        updated_at: now,
    }
}

/// A task delegated from `parent` (a top-level task when `None`), placed in `workspace` when given.
fn task(
    store: &Store,
    team: &str,
    parent: Option<&str>,
    read_only: bool,
    workspace: Option<&Workspace>,
) -> String {
    let row = task_row(team, "work");
    match parent {
        Some(parent) => {
            store
                .insert_delegated_task(&row, parent, read_only, None, now_ms())
                .expect("delegated task");
        }
        None => store.insert_task(&row).expect("task"),
    }
    if let Some(workspace) = workspace {
        store
            .set_task_place(&row.id, &workspace.id, None, now_ms())
            .expect("place");
    }
    row.id
}

/// A workspace keyed the way `task.start` keys a workspace it makes. A client cannot name a task worktree's key, so
/// the key is written to the store after the workspace is made.
async fn keyed(
    client: &Client,
    store: &Store,
    project: &str,
    name: &str,
    request_id: String,
) -> Workspace {
    let workspace: Workspace = client
        .call(workspaces::CREATE, &create_params(project, name))
        .await
        .expect("create");
    let mut row = store
        .get_workspace(&workspace.id)
        .expect("read")
        .expect("the row");
    row.request_id = Some(request_id);
    assert!(store.delete_workspace(&row.id).expect("forget"));
    store.insert_workspace(&row).expect("rekey");
    workspace
}

/// The worktree `task.start` makes for `task`'s first attempt.
async fn task_worktree(
    client: &Client,
    store: &Store,
    project: &str,
    name: &str,
    task: &str,
) -> Workspace {
    keyed(
        client,
        store,
        project,
        name,
        format!("{TASK_WORKTREE_REQUEST_PREFIX}{task}:a1"),
    )
    .await
}

async fn folder_project(client: &Client, dir: &Path) -> Project {
    std::fs::create_dir_all(dir).expect("create folder");
    client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: dir.to_str().expect("utf-8").to_owned(),
                name: None,
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            },
        )
        .await
        .expect("add folder project")
}

async fn is_gone(client: &Client, workspace: &Workspace) -> bool {
    let shown = client
        .call::<_, Workspace>(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: workspace.id.clone(),
            },
        )
        .await;
    match shown {
        Ok(_) => false,
        Err(error) => {
            assert_eq!(remote_code(&error), codes::WORKSPACE_NOT_FOUND);
            !Path::new(&workspace.path).exists()
        }
    }
}

/// The lead task in its worktree `lead`, a writer child in `lead-task`, its writer child in another project's `deep-task`, and an
/// agent delegated from the child's workspace into `lead-task-1`. Beside them: a read-only child in `lead`, a child in
/// a shared folder, and an unrelated task's worktree.
struct Teams {
    lead_task: String,
    lead: Workspace,
    child: Workspace,
    grandchild: Workspace,
    agent_child: Workspace,
    shared_folder: Workspace,
    unrelated: Workspace,
}

async fn teams(client: &Client, home: &Path, store: &Store) -> Teams {
    let repo = home.join("repo");
    git_repo(&repo);
    let project = add_repo_project(client, home, &repo).await;
    let other_repo = home.join("other");
    git_repo(&other_repo);
    let other = add_repo_project(client, home, &other_repo).await;
    let folder = folder_project(client, &home.join("notes")).await;
    let team = team(store);

    let lead_task = task(store, &team, None, false, None);
    let lead = task_worktree(client, store, &project.name, "lead", &lead_task).await;
    store
        .set_task_place(&lead_task, &lead.id, None, now_ms())
        .expect("place");
    task(store, &team, Some(&lead_task), true, Some(&lead));
    let child_task = task(store, &team, Some(&lead_task), false, None);
    let child = task_worktree(client, store, &project.name, "lead-task", &child_task).await;
    store
        .set_task_place(&child_task, &child.id, None, now_ms())
        .expect("place");
    let grandchild_task = task(store, &team, Some(&child_task), false, None);
    let grandchild = task_worktree(client, store, &other.name, "deep-task", &grandchild_task).await;
    let agent_child = client
        .call::<_, Workspace>(
            workspaces::CREATE,
            &create_params(&project.name, "lead-task-1"),
        )
        .await
        .expect("create agent child");
    let parent_session = session(store, &child, None, false);
    session(store, &agent_child, Some(&parent_session), false);

    let shared_folder = keyed(
        client,
        store,
        &folder.name,
        "teams",
        format!("team.linked_folder:{}", folder.id),
    )
    .await;
    task(store, &team, Some(&lead_task), false, Some(&shared_folder));
    let unrelated_task = task(store, &team, None, false, None);
    let unrelated = task_worktree(client, store, &project.name, "unrelated", &unrelated_task).await;
    Teams {
        lead_task,
        lead,
        child,
        grandchild,
        agent_child,
        shared_folder,
        unrelated,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn delegated_team_task_worktrees_are_removed_first_and_others_are_left() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let store = Store::open(profile(home.path(), "default").store_path()).expect("the store");
    let teams = teams(&client, home.path(), &store).await;

    let refused = client
        .call::<_, WorkspaceRemoved>(workspaces::REMOVE, &remove_params("lead", false))
        .await
        .expect_err("a workspace with team children");
    let (code, _, data) = error_body(&refused);
    assert_eq!(code, codes::WORKSPACE_HAS_CHILDREN);
    assert_eq!(
        data,
        serde_json::json!({ "children": ["deep-task", "lead-task-1", "lead-task"] })
    );

    let mut events = client.subscribe_events().await.expect("subscribe");
    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &with_children("lead", false))
        .await
        .expect("removal with team children");
    assert_eq!(
        names(&removed.removed_children),
        ["deep-task", "lead-task-1", "lead-task"]
    );
    for workspace in [
        &teams.grandchild,
        &teams.agent_child,
        &teams.child,
        &teams.lead,
    ] {
        for topic in [TOPIC_WORKSPACE_REMOVING, TOPIC_WORKSPACE_REMOVED] {
            let event = next_event(&mut events).await;
            assert_eq!(
                (event.topic.as_str(), event.id),
                (topic, workspace.id.clone())
            );
        }
        assert!(
            is_gone(&client, workspace).await,
            "{} is gone",
            workspace.name
        );
    }
    for workspace in [&teams.shared_folder, &teams.unrelated] {
        assert_eq!(state_of(&client, workspace).await, WorkspaceState::Ready);
        assert!(Path::new(&workspace.path).is_dir());
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dirty_team_child_removes_nothing_until_force_and_every_dirty_one_is_named() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let store = Store::open(profile(home.path(), "default").store_path()).expect("the store");
    let teams = teams(&client, home.path(), &store).await;
    // The last child removed and the lead are dirty; the children before them are clean.
    for workspace in [&teams.child, &teams.lead] {
        std::fs::write(Path::new(&workspace.path).join("scratch.txt"), "work")
            .expect("write change");
    }
    let mut events = client.subscribe_events().await.expect("subscribe");

    let refused = client
        .call::<_, WorkspaceRemoved>(workspaces::REMOVE, &with_children("lead", false))
        .await
        .expect_err("a dirty team child");
    let (code, message, data) = error_body(&refused);
    assert_eq!(code, codes::WORKSPACE_DIRTY);
    assert!(message.contains("lead-task, lead"), "{message}");
    assert_eq!(data["child"], "lead-task");
    assert_eq!(data["dirty"], serde_json::json!(["lead-task", "lead"]));
    assert_eq!(data["removed_children"], serde_json::json!([]));
    assert!(
        timeout(Duration::from_millis(500), events.next_as::<ChangeEvent>())
            .await
            .is_err(),
        "no workspace began a removal"
    );
    for workspace in [
        &teams.grandchild,
        &teams.agent_child,
        &teams.child,
        &teams.lead,
    ] {
        assert!(
            Path::new(&workspace.path).is_dir(),
            "{} is kept",
            workspace.name
        );
        assert_eq!(state_of(&client, workspace).await, WorkspaceState::Ready);
    }

    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &with_children("lead", true))
        .await
        .expect("forced removal");
    assert_eq!(
        names(&removed.removed_children),
        ["deep-task", "lead-task-1", "lead-task"]
    );
    for workspace in [&teams.grandchild, &teams.child, &teams.lead] {
        assert!(
            is_gone(&client, workspace).await,
            "{} is gone",
            workspace.name
        );
    }
    assert!(Path::new(&teams.unrelated.path).is_dir());
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_a_team_task_last_ran_in_is_removed_plainly_and_no_task_worktree_is_touched() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let store = Store::open(profile(home.path(), "default").store_path()).expect("the store");
    let teams = teams(&client, home.path(), &store).await;
    let mine = folder_project(&client, &home.path().join("mine")).await;
    let own: Workspace = client
        .call(workspaces::CREATE, &create_params(&mine.name, "mine"))
        .await
        .expect("the person's folder workspace");
    // The lead task's latest start ran in the person's own folder, found by its path.
    store
        .set_task_place(&teams.lead_task, &own.id, None, now_ms())
        .expect("place");

    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params("mine", false))
        .await
        .expect("a plain removal");
    assert!(removed.removed_children.is_empty());
    for workspace in [
        &teams.lead,
        &teams.child,
        &teams.grandchild,
        &teams.agent_child,
    ] {
        assert_eq!(state_of(&client, workspace).await, WorkspaceState::Ready);
        assert!(
            Path::new(&workspace.path).is_dir(),
            "{} is kept",
            workspace.name
        );
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_cannot_name_a_task_worktree_request_id() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;

    let refused = client
        .call::<_, Workspace>(
            workspaces::CREATE,
            &WorkspaceCreateParams {
                request_id: Some(format!("{TASK_WORKTREE_REQUEST_PREFIX}x:1")),
                ..create_params(&project.name, "posing")
            },
        )
        .await
        .expect_err("a reserved request id");
    assert_eq!(remote_code(&refused), codes::WORKSPACE_REQUEST_ID_RESERVED);
    let listed: serde_json::Value = client
        .call(workspaces::LIST, &serde_json::json!({}))
        .await
        .expect("list");
    assert!(!listed.to_string().contains("posing"), "{listed}");
    stop(running).await;
}
