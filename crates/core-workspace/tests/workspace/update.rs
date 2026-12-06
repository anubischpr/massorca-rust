//! `workspace.update`: manual one-line `row_name` alongside `name` and `comment` (decision 0230).

use massorca_protocol::codes;
use massorca_protocol::methods::workspaces::WorkspaceUpdateParams;

use crate::fixture::{Fixture, expect_code};

fn update_row_name(workspace: &str, row_name: Option<&str>) -> WorkspaceUpdateParams {
    WorkspaceUpdateParams {
        workspace: workspace.to_owned(),
        name: None,
        comment: None,
        row_name: row_name.map(str::to_owned),
    }
}

#[test]
fn row_name_sets_trims_persists_and_clears_for_worktrees_and_folders() {
    let fx = Fixture::new();
    let repo = fx.repo_project();
    let folder = fx.folder_project("notes");
    let wt = fx.create(&repo.name, "feature");
    let fld = fx.create(&folder.name, "main");
    assert_eq!(wt.row_name, None);
    assert_eq!(fld.row_name, None);

    let updated = fx
        .workspaces
        .update_workspace(update_row_name(&wt.id, Some("  Billing fix  ")))
        .expect("set worktree row_name");
    assert_eq!(updated.row_name.as_deref(), Some("Billing fix"));
    assert_eq!(updated.name, "feature");
    assert_eq!(updated.branch.as_deref(), Some("feature"));
    assert_eq!(updated.path, wt.path);

    let folder_updated = fx
        .workspaces
        .update_workspace(update_row_name(&fld.id, Some("Docs inbox")))
        .expect("set folder row_name");
    assert_eq!(folder_updated.row_name.as_deref(), Some("Docs inbox"));

    // Updating only comment preserves row_name; listing and show both carry it.
    let commented = fx
        .workspaces
        .update_workspace(WorkspaceUpdateParams {
            workspace: wt.id.clone(),
            name: None,
            comment: Some("ready".to_owned()),
            row_name: None,
        })
        .expect("set comment");
    assert_eq!(commented.row_name.as_deref(), Some("Billing fix"));
    assert_eq!(commented.comment.as_deref(), Some("ready"));

    let listed = fx
        .workspaces
        .list_visible_workspaces(None, false, None)
        .expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].row_name.as_deref(), Some("Billing fix"));
    assert_eq!(listed[1].row_name.as_deref(), Some("Docs inbox"));

    let cleared = fx
        .workspaces
        .update_workspace(update_row_name(&wt.id, Some("")))
        .expect("clear with empty string");
    assert_eq!(cleared.row_name, None);
    assert_eq!(
        fx.workspaces.show_workspace(&wt.id).expect("show").row_name,
        None
    );

    let cleared_ws = fx
        .workspaces
        .update_workspace(update_row_name(&fld.id, Some("   \t  ")))
        .expect("clear with whitespace");
    assert_eq!(cleared_ws.row_name, None);
}

#[test]
fn row_name_rejects_control_characters_and_failed_name_keeps_existing_row_name() {
    let fx = Fixture::new();
    let repo = fx.repo_project();
    let first = fx.create(&repo.name, "first");
    let second = fx.create(&repo.name, "second");

    fx.workspaces
        .update_workspace(update_row_name(&second.id, Some("Kept row")))
        .expect("seed row_name");

    for bad in ["line1\nline2", "line1\rline2", "tab\there", "null\0char"] {
        expect_code(
            fx.workspaces
                .update_workspace(update_row_name(&second.id, Some(bad))),
            codes::REQUEST_INVALID_PARAMS,
        );
    }
    assert_eq!(
        fx.workspaces
            .show_workspace(&second.id)
            .expect("show")
            .row_name
            .as_deref(),
        Some("Kept row")
    );

    // If name conflicts, row_name must not be mutated either.
    expect_code(
        fx.workspaces.update_workspace(WorkspaceUpdateParams {
            workspace: second.id.clone(),
            name: Some(first.name),
            comment: None,
            row_name: Some("Should not apply".to_owned()),
        }),
        codes::WORKSPACE_NAME_TAKEN,
    );
    assert_eq!(
        fx.workspaces
            .show_workspace(&second.id)
            .expect("show")
            .row_name
            .as_deref(),
        Some("Kept row")
    );
}
