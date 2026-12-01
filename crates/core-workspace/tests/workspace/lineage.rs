//! Parent links between workspaces (decision 0202): set and cleared by selector, refused for a self-parent, a loop or an
//! unknown workspace, cleared when the parent is removed, and listed as the children of one workspace.

use massorca_protocol::codes;
use massorca_protocol::methods::workspaces::{LinkOrigin, WorkspaceKind, WorkspaceParent};

use crate::fixture::{Fixture, expect_code};

fn parent_of(fx: &Fixture, selector: &str) -> Option<WorkspaceParent> {
    fx.workspaces.show_workspace(selector).expect("show").parent
}

fn manual(parent_id: &str) -> WorkspaceParent {
    WorkspaceParent {
        id: parent_id.to_owned(),
        origin: LinkOrigin::Manual,
    }
}

#[test]
fn a_new_workspace_has_no_parent() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    fx.create(&project.name, "solo");

    assert_eq!(parent_of(&fx, "solo"), None);
}

#[test]
fn setting_a_parent_links_the_child_and_clearing_it_removes_the_link() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    let base = fx.create(&project.name, "base");
    fx.create(&project.name, "child");

    let linked = fx
        .workspaces
        .set_workspace_parent("child", Some("base"))
        .expect("link");

    assert_eq!(linked.parent, Some(manual(&base.id)));
    assert_eq!(parent_of(&fx, "child"), Some(manual(&base.id)));
    assert_eq!(parent_of(&fx, "base"), None, "only the child changes");

    let cleared = fx
        .workspaces
        .set_workspace_parent("child", None)
        .expect("clear");

    assert_eq!(cleared.parent, None);
    assert_eq!(parent_of(&fx, "child"), None);
}

#[test]
fn a_workspace_cannot_be_its_own_parent() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    fx.create(&project.name, "solo");

    expect_code(
        fx.workspaces.set_workspace_parent("solo", Some("solo")),
        codes::WORKSPACE_PARENT_CYCLE,
    );
    assert_eq!(parent_of(&fx, "solo"), None);
}

#[test]
fn a_loop_of_parents_is_refused_at_any_depth() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    let a = fx.create(&project.name, "a");
    let b = fx.create(&project.name, "b");
    fx.create(&project.name, "c");
    fx.workspaces
        .set_workspace_parent("b", Some("a"))
        .expect("b under a");
    fx.workspaces
        .set_workspace_parent("c", Some("b"))
        .expect("c under b");

    // a under b closes the direct loop; a under c closes it through b.
    expect_code(
        fx.workspaces.set_workspace_parent("a", Some("b")),
        codes::WORKSPACE_PARENT_CYCLE,
    );
    expect_code(
        fx.workspaces.set_workspace_parent("a", Some("c")),
        codes::WORKSPACE_PARENT_CYCLE,
    );
    assert_eq!(parent_of(&fx, "a"), None);
    assert_eq!(parent_of(&fx, "b"), Some(manual(&a.id)));
    assert_eq!(parent_of(&fx, "c"), Some(manual(&b.id)));
}

#[test]
fn an_unknown_parent_or_child_is_refused_as_not_found() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    fx.create(&project.name, "child");

    expect_code(
        fx.workspaces.set_workspace_parent("child", Some("nowhere")),
        codes::WORKSPACE_NOT_FOUND,
    );
    expect_code(
        fx.workspaces.set_workspace_parent("nowhere", None),
        codes::WORKSPACE_NOT_FOUND,
    );
    assert_eq!(parent_of(&fx, "child"), None);
}

#[test]
fn removing_a_parent_leaves_its_child_without_a_link() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    fx.create(&project.name, "base");
    fx.create(&project.name, "child");
    fx.workspaces
        .set_workspace_parent("child", Some("base"))
        .expect("link");

    fx.remove("base");

    assert_eq!(parent_of(&fx, "child"), None);
    assert_eq!(
        fx.workspaces
            .show_workspace("child")
            .expect("the child stays")
            .name,
        "child"
    );
}

#[test]
fn a_workspace_made_at_a_removed_parents_path_is_not_its_childs_parent() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    let base = fx.create(&project.name, "base");
    fx.create(&project.name, "child");
    fx.workspaces
        .set_workspace_parent("child", Some("base"))
        .expect("link");
    fx.remove("base");

    // The same name gives the same path, but the new workspace has a new id, so the old link does not come back.
    let again = fx.create(&project.name, "base");

    assert_ne!(again.id, base.id);
    assert_eq!(parent_of(&fx, "child"), None);
}

#[test]
fn a_folder_workspace_can_be_a_parent_and_a_child() {
    let fx = Fixture::new();
    let repo = fx.repo_project();
    let folder = fx.folder_project("notes");
    let lead = fx.create(&repo.name, "lead");
    fx.create(&repo.name, "feature");
    let notes = fx.create(&folder.name, "main");
    assert_eq!(notes.kind, WorkspaceKind::Folder);

    fx.workspaces
        .set_workspace_parent("feature", Some("main"))
        .expect("a folder is a parent");
    fx.workspaces
        .set_workspace_parent("main", Some("lead"))
        .expect("a folder is a child");

    assert_eq!(parent_of(&fx, "feature"), Some(manual(&notes.id)));
    assert_eq!(parent_of(&fx, "main"), Some(manual(&lead.id)));
}

#[test]
fn the_parent_filter_lists_the_children_of_one_workspace_under_the_archive_rule() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    fx.create(&project.name, "base");
    fx.create(&project.name, "kid");
    fx.create(&project.name, "grandkid");
    fx.create(&project.name, "loner");
    fx.workspaces
        .set_workspace_parent("kid", Some("base"))
        .expect("kid");
    fx.workspaces
        .set_workspace_parent("grandkid", Some("base"))
        .expect("grandkid");
    fx.workspaces
        .set_workspace_archived("grandkid", true)
        .expect("archive");
    let children = |include_archived: bool| -> Vec<String> {
        let mut names: Vec<String> = fx
            .workspaces
            .list_visible_workspaces(None, include_archived, Some("base"))
            .expect("list children")
            .into_iter()
            .map(|workspace| workspace.name)
            .collect();
        names.sort();
        names
    };

    assert_eq!(children(false), vec!["kid"]);
    assert_eq!(children(true), vec!["grandkid", "kid"]);
    expect_code(
        fx.workspaces
            .list_visible_workspaces(None, false, Some("nowhere")),
        codes::WORKSPACE_NOT_FOUND,
    );
}
