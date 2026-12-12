//! Bot delegation links (decision 0128): a child is stored with its link in one step, a repeated request returns the
//! first child, a child cannot be linked back to an ancestor, and the depth counts the links above a task.

use massorca_core_store::{
    AgentSessionRow, ProjectKind, ProjectRow, RunMode, Store, TASK_START_REQUEST_PREFIX,
    TASK_WORKTREE_REQUEST_PREFIX, TaskOrigin, TaskRow, TeamRow, WorkspaceKind, WorkspaceRow,
    WorkspaceState, new_id, now_ms,
};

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

fn task_row(team_id: &str, title: &str) -> TaskRow {
    let now = now_ms();
    TaskRow {
        id: new_id(),
        team_id: team_id.to_owned(),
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

fn task(store: &Store, team_id: &str, title: &str) -> String {
    let row = task_row(team_id, title);
    store.insert_task(&row).expect("task");
    row.id
}

#[test]
fn a_child_names_its_parent_and_the_parent_lists_its_children_oldest_first() {
    let store = Store::open_in_memory().expect("store");
    let team = team(&store);
    let parent = task(&store, &team, "Lead the parser");
    let first = task_row(&team, "Write the lexer");
    let second = task_row(&team, "Write the tests");
    let (first_id, second_id) = (first.id.clone(), second.id.clone());
    store
        .insert_delegated_task(&first, &parent, false, None, now_ms())
        .expect("link");
    store
        .insert_delegated_task(&second, &parent, true, None, now_ms())
        .expect("link");

    assert_eq!(
        store.task_delegation_parent(&first_id).expect("read"),
        Some((parent.clone(), false))
    );
    assert_eq!(
        store.task_delegation_parent(&second_id).expect("read"),
        Some((parent.clone(), true))
    );
    assert_eq!(store.task_delegation_parent(&parent).expect("read"), None);
    assert_eq!(
        store.task_delegation_children(&parent).expect("children"),
        vec![first_id, second_id]
    );
}

#[test]
fn a_removed_child_leaves_the_tree() {
    let store = Store::open_in_memory().expect("store");
    let team = team(&store);
    let parent = task(&store, &team, "Lead the parser");
    let child = task_row(&team, "Write the lexer");
    let child_id = child.id.clone();
    store
        .insert_delegated_task(&child, &parent, false, None, now_ms())
        .expect("link");

    store.delete_task(&child_id).expect("remove");
    assert!(
        store
            .task_delegation_children(&parent)
            .expect("children")
            .is_empty()
    );
}

#[test]
fn a_repeated_request_from_the_same_parent_returns_the_first_child_and_stores_nothing() {
    let store = Store::open_in_memory().expect("store");
    let team = team(&store);
    let parent = task(&store, &team, "Lead the parser");
    let first = task_row(&team, "Write the lexer");
    let first_id = first.id.clone();
    let created = store
        .insert_delegated_task(&first, &parent, false, Some("req-1"), now_ms())
        .expect("first");
    assert_eq!(created, None);

    let again = task_row(&team, "Write the lexer");
    let repeat = store
        .insert_delegated_task(&again, &parent, false, Some("req-1"), now_ms())
        .expect("repeat");
    assert_eq!(repeat, Some(first_id.clone()));
    assert_eq!(store.get_task(&again.id).expect("read"), None);
    assert_eq!(
        store.task_delegation_children(&parent).expect("children"),
        vec![first_id]
    );

    // The same request id under another parent is a different call.
    let other_parent = task(&store, &team, "Lead the tests");
    let other = task_row(&team, "Write the tests");
    assert_eq!(
        store
            .insert_delegated_task(&other, &other_parent, false, Some("req-1"), now_ms())
            .expect("other parent"),
        None
    );
}

#[test]
fn a_child_cannot_be_linked_to_an_ancestor_so_no_cycle_forms() {
    let store = Store::open_in_memory().expect("store");
    let team = team(&store);
    let root = task(&store, &team, "Lead the parser");
    let child = task_row(&team, "Write the lexer");
    let child_id = child.id.clone();
    store
        .insert_delegated_task(&child, &root, false, None, now_ms())
        .expect("link");

    // Linking the root as a child of its own child would re-store an existing task: refused, and nothing is linked.
    let mut as_child = task_row(&team, "unused");
    as_child.id = root.clone();
    assert!(
        store
            .insert_delegated_task(&as_child, &child_id, false, None, now_ms())
            .is_err()
    );
    assert_eq!(store.task_delegation_parent(&root).expect("read"), None);
    assert!(
        store
            .task_delegation_children(&child_id)
            .expect("children")
            .is_empty()
    );
}

#[test]
fn the_depth_counts_the_links_above_a_task() {
    let store = Store::open_in_memory().expect("store");
    let team = team(&store);
    let root = task(&store, &team, "Lead the parser");
    let child = task_row(&team, "Write the lexer");
    let child_id = child.id.clone();
    store
        .insert_delegated_task(&child, &root, false, None, now_ms())
        .expect("link");
    let grandchild = task_row(&team, "Write the tokens");
    let grandchild_id = grandchild.id.clone();
    store
        .insert_delegated_task(&grandchild, &child_id, false, None, now_ms())
        .expect("link");

    assert_eq!(store.task_delegation_depth(&root).expect("depth"), 0);
    assert_eq!(store.task_delegation_depth(&child_id).expect("depth"), 1);
    assert_eq!(
        store.task_delegation_depth(&grandchild_id).expect("depth"),
        2
    );
}

fn project(store: &Store) -> ProjectRow {
    let row = ProjectRow {
        id: new_id(),
        kind: ProjectKind::Git,
        path: "/repos/app".to_owned(),
        path_key: "/repos/app".to_owned(),
        name: "app".to_owned(),
        workspaces_root: "/repos/app-workspaces".to_owned(),
        added_at: now_ms(),
        base_ref: None,
        icon: None,
    };
    store.insert_project(&row).expect("project");
    row
}

/// A workspace of `project` made at `created_at` with `request_id`; returns its id.
fn workspace_at(
    store: &Store,
    project: &str,
    name: &str,
    kind: WorkspaceKind,
    request_id: Option<String>,
    created_at: i64,
) -> String {
    let row = WorkspaceRow {
        id: new_id(),
        project_id: project.to_owned(),
        kind,
        name: name.to_owned(),
        path: format!("/repos/app-workspaces/{name}"),
        path_key: format!("/repos/app-workspaces/{name}"),
        branch: None,
        base_ref: None,
        created_branch: false,
        state: WorkspaceState::Ready,
        request_id,
        created_at,
        comment: None,
        name_generated: false,
        in_place: false,
    };
    store.insert_workspace(&row).expect("workspace");
    row.id
}

/// The session `task.start` spawns for one attempt of `task`, in `workspace`.
fn start_session(store: &Store, workspace: &str, task: &str, attempt: &str, created_at: i64) {
    store
        .insert_agent_session(&AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace.to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: Some(format!("{TASK_START_REQUEST_PREFIX}{task}:{attempt}")),
            created_at,
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        })
        .expect("session");
}

/// A writing child of `parent` delegated at `at`, with a worktree of its own.
fn writer_child(store: &Store, team: &str, project: &str, parent: &str, name: &str, at: i64) {
    let child = task_row(team, name);
    store
        .insert_delegated_task(&child, parent, false, None, at)
        .expect("link");
    workspace_at(
        store,
        project,
        name,
        WorkspaceKind::Worktree,
        Some(format!("{TASK_WORKTREE_REQUEST_PREFIX}{}:c1", child.id)),
        at + 1,
    );
}

fn child_names(store: &Store, workspace: &str) -> Vec<String> {
    store
        .list_delegated_child_workspaces(workspace)
        .expect("children")
        .into_iter()
        .map(|row| row.name)
        .collect()
}

#[test]
fn a_place_a_task_last_ran_in_is_no_team_parent() {
    let store = Store::open_in_memory().expect("store");
    let project = project(&store);
    let team = team(&store);
    let lead = task(&store, &team, "Lead the parser");
    let folder = workspace_at(
        &store,
        &project.id,
        "notes",
        WorkspaceKind::Folder,
        None,
        10,
    );
    let shared = workspace_at(
        &store,
        &project.id,
        "teams",
        WorkspaceKind::Folder,
        Some(format!("team.linked_folder:{}", project.id)),
        10,
    );
    let own = workspace_at(
        &store,
        &project.id,
        "mine",
        WorkspaceKind::Worktree,
        None,
        10,
    );
    writer_child(&store, &team, &project.id, &lead, "lexer", 30);

    for place in [&folder, &shared, &own] {
        store.set_task_place(&lead, place, None, 40).expect("place");
        assert!(child_names(&store, place).is_empty());
    }
}

#[test]
fn a_task_worktree_lists_only_the_children_its_own_attempt_delegated() {
    let store = Store::open_in_memory().expect("store");
    let project = project(&store);
    let team = team(&store);
    let lead = task(&store, &team, "Lead the parser");
    let keyed = |attempt: &str| Some(format!("{TASK_WORKTREE_REQUEST_PREFIX}{lead}:{attempt}"));
    let worktree = WorkspaceKind::Worktree;
    let first = workspace_at(&store, &project.id, "lead-a1", worktree, keyed("a1"), 100);
    start_session(&store, &first, &lead, "a1", 110);
    writer_child(&store, &team, &project.id, &lead, "first-child", 150);
    let second = workspace_at(&store, &project.id, "lead-a2", worktree, keyed("a2"), 200);
    start_session(&store, &second, &lead, "a2", 210);
    writer_child(&store, &team, &project.id, &lead, "second-child", 250);
    // A third attempt in a shared folder has no worktree; its session ends the second attempt.
    let folder = workspace_at(&store, &project.id, "teams", WorkspaceKind::Folder, None, 5);
    start_session(&store, &folder, &lead, "a3", 300);
    writer_child(&store, &team, &project.id, &lead, "third-child", 350);

    assert_eq!(child_names(&store, &first), ["first-child"]);
    assert_eq!(child_names(&store, &second), ["second-child"]);
    assert!(child_names(&store, &folder).is_empty());
}
