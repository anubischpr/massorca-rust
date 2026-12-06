use massorca_core_store::{
    ProjectKind, ProjectRow, Store, StoreError, WorkspaceKind, WorkspaceRow, WorkspaceState,
};

fn seed_workspaces(store: &Store) {
    store
        .insert_project(&ProjectRow {
            id: "proj-1".to_owned(),
            kind: ProjectKind::Folder,
            path: "/p/proj-1".to_owned(),
            path_key: "/p/proj-1".to_owned(),
            name: "proj-1".to_owned(),
            workspaces_root: "/p/proj-1-ws".to_owned(),
            added_at: 0,
            base_ref: None,
            icon: None,
        })
        .unwrap();
    for id in ["ws-a", "ws-b", "ws-c"] {
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: id.to_owned(),
                project_id: "proj-1".to_owned(),
                kind: WorkspaceKind::Folder,
                name: id.to_owned(),
                path: format!("/w/{id}"),
                path_key: format!("/w/{id}"),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: 0,
                comment: None,
                name_generated: false,
            })
            .unwrap();
    }
}

#[test]
fn add_list_remove_and_idempotency_for_terminal_references() {
    let store = Store::open_in_memory().unwrap();
    seed_workspaces(&store);

    let first = store
        .add_terminal_reference("ws-b", "term-1", "ws-a")
        .unwrap();
    assert_eq!(first.workspace_id, "ws-b");
    assert_eq!(first.terminal_id, "term-1");
    assert_eq!(first.source_workspace_id, "ws-a");

    // Adding the same reference again is idempotent and keeps the original created_at.
    let duplicate = store
        .add_terminal_reference("ws-b", "term-1", "ws-a")
        .unwrap();
    assert_eq!(duplicate, first);

    let second = store
        .add_terminal_reference("ws-b", "term-2", "ws-c")
        .unwrap();
    let listed = store.list_terminal_references("ws-b").unwrap();
    assert_eq!(listed, vec![first.clone(), second.clone()]);
    assert!(store.list_terminal_references("ws-a").unwrap().is_empty());

    assert!(store.remove_terminal_reference("ws-b", "term-1").unwrap());
    assert!(!store.remove_terminal_reference("ws-b", "term-1").unwrap());
    assert_eq!(
        store.list_terminal_references("ws-b").unwrap(),
        vec![second]
    );

    // Removing by terminal id clears references across workspaces.
    store
        .add_terminal_reference("ws-a", "term-2", "ws-c")
        .unwrap();
    assert_eq!(
        store
            .delete_terminal_references_by_terminal("term-2")
            .unwrap(),
        2
    );
    assert!(store.list_terminal_references("ws-b").unwrap().is_empty());
    assert!(store.list_terminal_references("ws-a").unwrap().is_empty());
}

#[test]
fn deleting_target_workspace_cascades_and_missing_workspace_is_refused() {
    let store = Store::open_in_memory().unwrap();
    seed_workspaces(&store);

    let missing = store.add_terminal_reference("ws-missing", "term-1", "ws-a");
    assert!(
        matches!(missing, Err(StoreError::Constraint { .. })),
        "{missing:?}"
    );

    store
        .add_terminal_reference("ws-b", "term-1", "ws-a")
        .unwrap();
    assert_eq!(store.list_terminal_references("ws-b").unwrap().len(), 1);

    // ON DELETE CASCADE drops references owned by ws-b when ws-b is deleted, leaving ws-a intact.
    assert!(store.delete_workspace("ws-b").unwrap());
    assert!(store.list_terminal_references("ws-b").unwrap().is_empty());
    assert!(store.get_workspace("ws-a").unwrap().is_some());
}
