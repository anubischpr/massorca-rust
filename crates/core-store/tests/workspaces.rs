mod common;

use common::{assert_conflict, project_row, workspace_row};
use massorca_core_store::{
    ProjectRow, Store, StoreError, WorkspaceFlags, WorkspaceKind, WorkspaceParentLink,
    WorkspaceParentOrigin, WorkspaceRow, WorkspaceState,
};

fn store_with_project() -> (Store, ProjectRow) {
    let store = Store::open_in_memory().expect("in-memory store opens");
    let project = project_row("alpha", "key-alpha");
    store.insert_project(&project).unwrap();
    (store, project)
}

fn names(rows: Vec<WorkspaceRow>) -> Vec<String> {
    rows.into_iter().map(|row| row.name).collect()
}

#[test]
fn workspace_round_trips_through_each_lookup() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();

    assert_eq!(store.get_workspace(&row.id).unwrap(), Some(row.clone()));
    assert_eq!(
        store
            .find_workspace_by_name(&project.id, "feature")
            .unwrap(),
        Some(row.clone())
    );
    assert_eq!(
        store.find_workspace_by_path_key("ws-feature").unwrap(),
        Some(row)
    );
    assert_eq!(store.get_workspace("missing").unwrap(), None);
    assert_eq!(
        store
            .find_workspace_by_name(&project.id, "missing")
            .unwrap(),
        None
    );
}

#[test]
fn folder_workspace_keeps_absent_branch_and_base_as_none() {
    let (store, project) = store_with_project();
    let mut row = workspace_row(&project.id, "plain", "ws-plain");
    row.kind = WorkspaceKind::Folder;
    row.branch = None;
    row.base_ref = None;
    row.created_branch = false;
    store.insert_workspace(&row).unwrap();

    let found = store.get_workspace(&row.id).unwrap().unwrap();
    assert_eq!(found.kind, WorkspaceKind::Folder);
    assert_eq!(found.branch, None);
    assert_eq!(found.base_ref, None);
    assert!(!found.created_branch);
}

#[test]
fn names_are_unique_per_project_but_not_across_projects() {
    let (store, alpha) = store_with_project();
    let beta = project_row("beta", "key-beta");
    store.insert_project(&beta).unwrap();

    store
        .insert_workspace(&workspace_row(&alpha.id, "feature", "ws-a-feature"))
        .unwrap();
    let duplicate = workspace_row(&alpha.id, "feature", "ws-a-feature-2");
    assert_conflict(store.insert_workspace(&duplicate), "workspaces.name");

    store
        .insert_workspace(&workspace_row(&beta.id, "feature", "ws-b-feature"))
        .unwrap();
}

#[test]
fn duplicate_path_key_or_request_id_is_a_conflict() {
    let (store, project) = store_with_project();
    let mut first = workspace_row(&project.id, "one", "ws-shared");
    first.request_id = Some("req-1".to_owned());
    store.insert_workspace(&first).unwrap();

    let same_path = workspace_row(&project.id, "two", "ws-shared");
    assert_conflict(store.insert_workspace(&same_path), "workspaces.path_key");

    let mut same_request = workspace_row(&project.id, "three", "ws-three");
    same_request.request_id = Some("req-1".to_owned());
    assert_conflict(
        store.insert_workspace(&same_request),
        "workspaces.request_id",
    );
}

#[test]
fn find_by_request_id_returns_only_the_matching_workspace() {
    let (store, project) = store_with_project();
    let mut with_request = workspace_row(&project.id, "one", "ws-one");
    with_request.request_id = Some("req-42".to_owned());
    store.insert_workspace(&with_request).unwrap();
    store
        .insert_workspace(&workspace_row(&project.id, "two", "ws-two"))
        .unwrap();

    assert_eq!(
        store.find_workspace_by_request_id("req-42").unwrap(),
        Some(with_request)
    );
    assert_eq!(
        store.find_workspace_by_request_id("req-missing").unwrap(),
        None
    );
}

#[test]
fn list_orders_by_creation_time_and_filters_by_project() {
    let (store, alpha) = store_with_project();
    let beta = project_row("beta", "key-beta");
    store.insert_project(&beta).unwrap();

    let mut late = workspace_row(&alpha.id, "late", "ws-late");
    late.created_at = 300;
    let mut early = workspace_row(&alpha.id, "early", "ws-early");
    early.created_at = 100;
    let mut middle = workspace_row(&alpha.id, "middle", "ws-middle");
    middle.created_at = 200;
    let mut other = workspace_row(&beta.id, "other", "ws-other");
    other.created_at = 50;
    for row in [&late, &early, &middle, &other] {
        store.insert_workspace(row).unwrap();
    }

    assert_eq!(
        names(store.list_workspaces(Some(&alpha.id)).unwrap()),
        ["early", "middle", "late"]
    );
    assert_eq!(
        names(store.list_workspaces(None).unwrap()),
        ["other", "early", "middle", "late"]
    );
}

#[test]
fn set_state_and_delete_report_whether_a_row_changed() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();

    assert!(
        store
            .set_workspace_state(&row.id, WorkspaceState::Removing)
            .unwrap()
    );
    let found = store.get_workspace(&row.id).unwrap().unwrap();
    assert_eq!(found.state, WorkspaceState::Removing);
    assert!(
        !store
            .set_workspace_state("missing", WorkspaceState::Ready)
            .unwrap()
    );

    assert!(store.delete_workspace(&row.id).unwrap());
    assert_eq!(store.get_workspace(&row.id).unwrap(), None);
    assert!(!store.delete_workspace(&row.id).unwrap());
}

#[test]
fn count_workspaces_counts_one_project_only() {
    let (store, alpha) = store_with_project();
    let beta = project_row("beta", "key-beta");
    store.insert_project(&beta).unwrap();
    assert_eq!(store.count_workspaces(&alpha.id).unwrap(), 0);

    store
        .insert_workspace(&workspace_row(&alpha.id, "one", "ws-one"))
        .unwrap();
    store
        .insert_workspace(&workspace_row(&alpha.id, "two", "ws-two"))
        .unwrap();
    store
        .insert_workspace(&workspace_row(&beta.id, "three", "ws-three"))
        .unwrap();
    assert_eq!(store.count_workspaces(&alpha.id).unwrap(), 2);
    assert_eq!(store.count_workspaces(&beta.id).unwrap(), 1);
}

#[test]
fn workspace_for_a_missing_project_is_a_constraint_error() {
    let store = Store::open_in_memory().unwrap();
    let orphan = workspace_row("no-such-project", "feature", "ws-feature");
    let error = store.insert_workspace(&orphan).unwrap_err();
    assert!(matches!(error, StoreError::Constraint { .. }), "{error:?}");
}

#[test]
fn only_a_folder_workspace_can_share_its_writers() {
    let (store, project) = store_with_project();
    let mut folder = workspace_row(&project.id, "team", "ws-team");
    folder.kind = WorkspaceKind::Folder;
    folder.branch = None;
    folder.base_ref = None;
    folder.created_branch = false;
    store.insert_workspace(&folder).unwrap();
    let worktree = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&worktree).unwrap();

    assert!(!store.workspace_shares_writers(&folder.id).unwrap());
    assert!(store.share_workspace_writers(&folder.id).unwrap());
    assert!(store.workspace_shares_writers(&folder.id).unwrap());

    assert!(!store.share_workspace_writers(&worktree.id).unwrap());
    assert!(!store.workspace_shares_writers(&worktree.id).unwrap());
    assert!(!store.share_workspace_writers("missing").unwrap());
    assert!(!store.workspace_shares_writers("missing").unwrap());
}

#[test]
fn update_renames_and_comments_one_workspace_and_keeps_its_directory_and_branch() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();
    let other = workspace_row(&project.id, "other", "ws-other");
    store.insert_workspace(&other).unwrap();

    assert!(
        store
            .update_workspace(&row.id, "renamed", Some("waiting on review"), false)
            .unwrap()
    );
    let found = store.get_workspace(&row.id).unwrap().unwrap();
    assert_eq!(found.name, "renamed");
    assert_eq!(found.comment.as_deref(), Some("waiting on review"));
    assert_eq!(found.path, row.path);
    assert_eq!(found.branch, row.branch);
    assert_eq!(
        store.get_workspace(&other.id).unwrap().unwrap().comment,
        None
    );

    assert!(
        store
            .update_workspace(&row.id, "renamed", None, false)
            .unwrap()
    );
    assert_eq!(store.get_workspace(&row.id).unwrap().unwrap().comment, None);
    assert!(
        !store
            .update_workspace("missing", "renamed", None, false)
            .unwrap()
    );
}

#[test]
fn update_to_a_name_another_workspace_of_the_project_holds_changes_nothing() {
    let (store, project) = store_with_project();
    store
        .insert_workspace(&workspace_row(&project.id, "feature", "ws-feature"))
        .unwrap();
    let other = workspace_row(&project.id, "other", "ws-other");
    store.insert_workspace(&other).unwrap();

    let result = store
        .update_workspace(&other.id, "feature", Some("note"), false)
        .map(|_| ());
    assert_conflict(result, "workspaces.name");
    let kept = store.get_workspace(&other.id).unwrap().unwrap();
    assert_eq!(kept.name, "other");
    assert_eq!(kept.comment, None);
}

#[test]
fn the_generated_name_flag_round_trips_and_an_update_sets_it() {
    let (store, project) = store_with_project();
    let row = WorkspaceRow {
        name_generated: true,
        ..workspace_row(&project.id, "otter", "ws-otter")
    };
    store.insert_workspace(&row).unwrap();
    assert!(
        store
            .get_workspace(&row.id)
            .unwrap()
            .unwrap()
            .name_generated
    );

    assert!(
        store
            .update_workspace(&row.id, "typed", None, false)
            .unwrap()
    );
    assert!(
        !store
            .get_workspace(&row.id)
            .unwrap()
            .unwrap()
            .name_generated
    );
}

#[test]
fn renaming_sets_the_name_and_branch_and_keeps_the_path() {
    let (store, project) = store_with_project();
    let row = WorkspaceRow {
        name_generated: true,
        ..workspace_row(&project.id, "otter", "ws-otter")
    };
    store.insert_workspace(&row).unwrap();

    assert!(
        store
            .rename_workspace(&row.id, "fix-login", Some("fix-login"), false)
            .unwrap()
    );
    let found = store.get_workspace(&row.id).unwrap().unwrap();
    assert_eq!(found.name, "fix-login");
    assert_eq!(found.branch.as_deref(), Some("fix-login"));
    assert_eq!(found.path, row.path);
    assert!(!found.name_generated, "the flag is written with the name");
    assert!(!store.rename_workspace("missing", "x", None, false).unwrap());
}

#[test]
fn a_new_workspace_is_neither_archived_nor_pinned() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();

    assert_eq!(
        store.workspace_flags(&row.id).unwrap(),
        Some(WorkspaceFlags::default())
    );
}

#[test]
fn archive_and_pin_set_their_own_flag_and_report_a_missing_row() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();

    assert!(store.set_workspace_archived(&row.id, true).unwrap());
    assert_eq!(
        store.workspace_flags(&row.id).unwrap(),
        Some(WorkspaceFlags {
            archived: true,
            pinned: false,
        })
    );
    assert!(store.set_workspace_pinned(&row.id, true).unwrap());
    assert!(store.set_workspace_archived(&row.id, false).unwrap());
    assert_eq!(
        store.workspace_flags(&row.id).unwrap(),
        Some(WorkspaceFlags {
            archived: false,
            pinned: true,
        })
    );

    assert!(!store.set_workspace_archived("missing", true).unwrap());
    assert!(!store.set_workspace_pinned("missing", true).unwrap());
    assert_eq!(store.workspace_flags("missing").unwrap(), None);
}

#[test]
fn archiving_and_pinning_leave_the_rest_of_the_row_alone() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();
    let before = store.get_workspace(&row.id).unwrap();

    assert!(store.set_workspace_archived(&row.id, true).unwrap());
    assert!(store.set_workspace_pinned(&row.id, true).unwrap());
    assert_eq!(store.get_workspace(&row.id).unwrap(), before);
}

#[test]
fn a_new_workspace_has_no_parent() {
    let (store, project) = store_with_project();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();

    assert_eq!(store.workspace_parent(&row.id).unwrap(), None);
}

#[test]
fn a_parent_link_is_set_read_and_cleared() {
    let (store, project) = store_with_project();
    let parent = workspace_row(&project.id, "parent", "ws-parent");
    let child = workspace_row(&project.id, "child", "ws-child");
    store.insert_workspace(&parent).unwrap();
    store.insert_workspace(&child).unwrap();
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Manual,
    };

    assert!(store.set_workspace_parent(&child.id, Some(&link)).unwrap());
    assert_eq!(
        store.workspace_parent(&child.id).unwrap(),
        Some(link.clone())
    );
    assert!(store.set_workspace_parent(&child.id, None).unwrap());
    assert_eq!(store.workspace_parent(&child.id).unwrap(), None);
    assert!(!store.set_workspace_parent("missing", Some(&link)).unwrap());
}

#[test]
fn a_parent_link_must_name_a_stored_workspace() {
    let (store, project) = store_with_project();
    let child = workspace_row(&project.id, "child", "ws-child");
    store.insert_workspace(&child).unwrap();
    let link = WorkspaceParentLink {
        parent_id: "no-such-workspace".to_owned(),
        origin: WorkspaceParentOrigin::Manual,
    };

    assert!(store.set_workspace_parent(&child.id, Some(&link)).is_err());
    assert_eq!(store.workspace_parent(&child.id).unwrap(), None);
}

#[test]
fn removing_a_parent_clears_its_children_links_and_a_reused_path_inherits_nothing() {
    let (store, project) = store_with_project();
    let parent = workspace_row(&project.id, "parent", "ws-parent");
    let child = workspace_row(&project.id, "child", "ws-child");
    store.insert_workspace(&parent).unwrap();
    store.insert_workspace(&child).unwrap();
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Manual,
    };
    store.set_workspace_parent(&child.id, Some(&link)).unwrap();

    assert!(store.delete_workspace(&parent.id).unwrap());
    assert_eq!(store.workspace_parent(&child.id).unwrap(), None);
    assert!(store.get_workspace(&child.id).unwrap().is_some());

    // A new workspace at the removed parent's path has a new id, so the cleared child does not point at it.
    let mut reused = workspace_row(&project.id, "reused", "ws-parent");
    reused.path = parent.path.clone();
    store.insert_workspace(&reused).unwrap();
    assert_eq!(store.workspace_parent(&child.id).unwrap(), None);
}

#[test]
fn an_origin_this_build_does_not_know_reads_as_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let store = Store::open(&path).unwrap();
    let project = project_row("alpha", "key-alpha");
    store.insert_project(&project).unwrap();
    let parent = workspace_row(&project.id, "parent", "ws-parent");
    let child = workspace_row(&project.id, "child", "ws-child");
    store.insert_workspace(&parent).unwrap();
    store.insert_workspace(&child).unwrap();
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Orchestration,
    };
    store.set_workspace_parent(&child.id, Some(&link)).unwrap();
    assert_eq!(store.workspace_parent(&child.id).unwrap(), Some(link));

    // A newer build wrote an origin this build does not know.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE workspaces SET parent_origin = 'from_a_newer_build' WHERE id = ?1",
            [&child.id],
        )
        .unwrap();

    let read = store.workspace_parent(&child.id).unwrap().unwrap();
    assert_eq!(read.parent_id, parent.id);
    assert_eq!(read.origin, WorkspaceParentOrigin::Unknown);
}

#[test]
fn the_children_of_a_workspace_are_the_workspaces_linked_to_it() {
    let (store, project) = store_with_project();
    let parent = workspace_row(&project.id, "parent", "ws-parent");
    let first = workspace_row(&project.id, "first", "ws-first");
    let second = workspace_row(&project.id, "second", "ws-second");
    let loner = workspace_row(&project.id, "loner", "ws-loner");
    for row in [&parent, &first, &second, &loner] {
        store.insert_workspace(row).unwrap();
    }
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Manual,
    };
    store.set_workspace_parent(&first.id, Some(&link)).unwrap();
    store.set_workspace_parent(&second.id, Some(&link)).unwrap();

    let mut children = store.workspace_child_ids(&parent.id).unwrap();
    children.sort();
    let mut expected = vec![first.id.clone(), second.id.clone()];
    expected.sort();
    assert_eq!(children, expected);
    assert!(store.workspace_child_ids(&loner.id).unwrap().is_empty());
}

#[test]
fn a_child_listing_filters_by_project_and_archive_in_one_query() {
    let (store, project) = store_with_project();
    let beta = project_row("beta", "key-beta");
    store.insert_project(&beta).unwrap();
    let parent = workspace_row(&project.id, "parent", "ws-parent");
    let kept = workspace_row(&project.id, "kept", "ws-kept");
    let archived = workspace_row(&project.id, "archived", "ws-archived");
    let elsewhere = workspace_row(&beta.id, "elsewhere", "ws-elsewhere");
    for row in [&parent, &kept, &archived, &elsewhere] {
        store.insert_workspace(row).unwrap();
    }
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Manual,
    };
    for child in [&kept, &archived, &elsewhere] {
        store.set_workspace_parent(&child.id, Some(&link)).unwrap();
    }
    store.set_workspace_archived(&archived.id, true).unwrap();

    let names = |rows: Vec<WorkspaceRow>| {
        let mut names: Vec<String> = rows.into_iter().map(|row| row.name).collect();
        names.sort();
        names
    };
    assert_eq!(
        names(
            store
                .list_child_workspaces(&parent.id, Some(&project.id), false)
                .unwrap()
        ),
        ["kept"]
    );
    assert_eq!(
        names(
            store
                .list_child_workspaces(&parent.id, Some(&project.id), true)
                .unwrap()
        ),
        ["archived", "kept"]
    );
    assert_eq!(
        names(
            store
                .list_child_workspaces(&parent.id, None, false)
                .unwrap()
        ),
        ["elsewhere", "kept"]
    );
}

#[test]
fn deleting_a_parent_clears_its_children_origin_with_their_link() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let store = Store::open(&path).unwrap();
    let project = project_row("alpha", "key-alpha");
    store.insert_project(&project).unwrap();
    let parent = workspace_row(&project.id, "parent", "ws-parent");
    let child = workspace_row(&project.id, "child", "ws-child");
    store.insert_workspace(&parent).unwrap();
    store.insert_workspace(&child).unwrap();
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Manual,
    };
    store.set_workspace_parent(&child.id, Some(&link)).unwrap();

    assert!(store.delete_workspace(&parent.id).unwrap());

    assert_eq!(store.workspace_parent(&child.id).unwrap(), None);
    assert_eq!(
        origin_column(&path, &child.id),
        None,
        "the origin goes with the link"
    );
}

#[test]
fn forgetting_a_project_clears_the_origin_of_children_in_other_projects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let store = Store::open(&path).unwrap();
    let app = project_row("app", "key-app");
    let notes = project_row("notes", "key-notes");
    store.insert_project(&app).unwrap();
    store.insert_project(&notes).unwrap();
    let parent = workspace_row(&app.id, "parent", "ws-parent");
    let child = workspace_row(&notes.id, "child", "ws-child");
    store.insert_workspace(&parent).unwrap();
    store.insert_workspace(&child).unwrap();
    let link = WorkspaceParentLink {
        parent_id: parent.id.clone(),
        origin: WorkspaceParentOrigin::Manual,
    };
    store.set_workspace_parent(&child.id, Some(&link)).unwrap();

    assert!(store.forget_project(&app.id).unwrap().is_some());

    assert_eq!(store.workspace_parent(&child.id).unwrap(), None);
    assert_eq!(
        origin_column(&path, &child.id),
        None,
        "the origin goes with the link"
    );
}

/// The raw `parent_origin` column of workspace `id`, which the store reads only together with a parent.
fn origin_column(path: &std::path::Path, id: &str) -> Option<String> {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT parent_origin FROM workspaces WHERE id = ?1",
            [id],
            |row| row.get::<_, Option<String>>(0),
        )
        .unwrap()
}

#[test]
fn row_name_defaults_to_none_persists_and_clears() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let store = Store::open(&path).unwrap();
    let project = project_row("alpha", "key-alpha");
    store.insert_project(&project).unwrap();
    let row = workspace_row(&project.id, "feature", "ws-feature");
    store.insert_workspace(&row).unwrap();
    let other = workspace_row(&project.id, "other", "ws-other");
    store.insert_workspace(&other).unwrap();

    assert_eq!(store.workspace_row_name(&row.id).unwrap(), None);
    assert_eq!(store.workspace_row_name("missing").unwrap(), None);
    assert!(!store.set_workspace_row_name("missing", Some("x")).unwrap());

    assert!(
        store
            .set_workspace_row_name(&row.id, Some("Billing fix"))
            .unwrap()
    );
    assert_eq!(
        store.workspace_row_name(&row.id).unwrap().as_deref(),
        Some("Billing fix")
    );
    assert_eq!(store.workspace_row_name(&other.id).unwrap(), None);

    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.workspace_row_name(&row.id).unwrap().as_deref(),
        Some("Billing fix")
    );

    assert!(reopened.set_workspace_row_name(&row.id, None).unwrap());
    assert_eq!(reopened.workspace_row_name(&row.id).unwrap(), None);
}
