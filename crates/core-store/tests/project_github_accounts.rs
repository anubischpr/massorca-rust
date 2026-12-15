//! The GitHub CLI account a project uses (decision 0262): one per project, replaced on a second set, forgotten on a
//! clear, and gone with the project.

use massorca_core_store::{ProjectKind, ProjectRow, Store, StoreError, new_id, now_ms};

fn project_row(name: &str) -> ProjectRow {
    ProjectRow {
        id: new_id(),
        kind: ProjectKind::Git,
        path: format!("/repos/{name}"),
        path_key: format!("/repos/{name}"),
        name: name.to_owned(),
        workspaces_root: format!("/repos/{name}-workspaces"),
        added_at: now_ms(),
        base_ref: None,
        icon: None,
    }
}

#[test]
fn a_project_has_no_account_until_one_is_set_and_a_second_set_replaces_it() {
    let store = Store::open_in_memory().unwrap();
    let app = project_row("app");
    let other = project_row("other");
    store.insert_project(&app).unwrap();
    store.insert_project(&other).unwrap();
    assert_eq!(store.get_project_github_account(&app.id).unwrap(), None);

    store
        .set_project_github_account(&app.id, "github.com", "work-user", 1)
        .unwrap();
    store
        .set_project_github_account(&app.id, "ghe.example.invalid", "oss-user", 2)
        .unwrap();

    assert_eq!(
        store.get_project_github_account(&app.id).unwrap(),
        Some(("ghe.example.invalid".to_owned(), "oss-user".to_owned()))
    );
    assert_eq!(store.get_project_github_account(&other.id).unwrap(), None);
}

#[test]
fn a_clear_forgets_the_account_and_says_whether_one_was_set() {
    let store = Store::open_in_memory().unwrap();
    let app = project_row("app");
    store.insert_project(&app).unwrap();
    store
        .set_project_github_account(&app.id, "github.com", "work-user", 1)
        .unwrap();

    assert!(store.clear_project_github_account(&app.id).unwrap());
    assert!(!store.clear_project_github_account(&app.id).unwrap());
    assert_eq!(store.get_project_github_account(&app.id).unwrap(), None);
}

#[test]
fn an_unknown_project_is_refused_and_a_forgotten_project_takes_its_account_along() {
    let store = Store::open_in_memory().unwrap();
    let refused = store
        .set_project_github_account("no-such-project", "github.com", "work-user", 1)
        .unwrap_err();
    assert!(
        matches!(refused, StoreError::Constraint { .. }),
        "{refused:?}"
    );

    let app = project_row("app");
    store.insert_project(&app).unwrap();
    store
        .set_project_github_account(&app.id, "github.com", "work-user", 1)
        .unwrap();
    store.forget_project(&app.id).unwrap();

    let again = project_row("app");
    let again = ProjectRow {
        id: app.id.clone(),
        ..again
    };
    store.insert_project(&again).unwrap();
    assert_eq!(store.get_project_github_account(&app.id).unwrap(), None);
}
