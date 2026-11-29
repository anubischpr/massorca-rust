//! Automation owners (AUTO-08, decision 0125 amendment): the host each automation belongs to, the classification run
//! when the store opens, SSH targets and their generations, and re-adoption when a target is registered again.

use std::path::Path;

use massorca_core_store::{
    AutomationRow, OwnerHost, Store, automation_owner_reason, automation_owner_state, new_id,
};

fn automation(project_id: Option<&str>, name: &str) -> AutomationRow {
    AutomationRow {
        id: new_id(),
        project_id: project_id.map(str::to_owned),
        name: name.to_owned(),
        prompt: "Summarise the open pull requests".to_owned(),
        agent_kind: "claude".to_owned(),
        cadence: "daily".to_owned(),
        time: "09:00".to_owned(),
        enabled: true,
        next_run_at: Some(1_000),
        destination: "project_default".to_owned(),
        created_at: 10,
        updated_at: 10,
        ..AutomationRow::default()
    }
}

fn ssh(target: &str, generation: Option<i64>) -> OwnerHost {
    OwnerHost::Ssh {
        target: target.to_owned(),
        generation,
    }
}

/// Runs raw SQL on a closed store file, as an older build or a damaged import would have left it.
fn raw(path: &Path, sql: &str) {
    let connection = rusqlite::Connection::open(path).expect("open the file");
    connection.execute_batch(sql).expect("raw sql");
}

#[test]
fn a_new_automation_is_owned_by_this_host_at_revision_one() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();

    let owner = store.automation_owner(&row.id).unwrap().expect("an owner");
    assert_eq!(owner.host, OwnerHost::ThisHost);
    assert_eq!(owner.revision, 1);
    assert_eq!(owner.state, automation_owner_state::OWNED);
    assert_eq!(owner.reason, None);
    assert_eq!(store.due_automations(2_000).unwrap(), vec![row]);
}

#[test]
fn the_service_host_id_is_stable_across_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let first = Store::open(&path).unwrap().service_host_id().unwrap();
    let again = Store::open(&path).unwrap().service_host_id().unwrap();
    assert_eq!(first, again);
    assert_eq!(first.len(), 32, "{first}");
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
    let other = Store::open_in_memory().unwrap().service_host_id().unwrap();
    assert_ne!(first, other, "each store has its own host id");
}

#[test]
fn the_load_pass_adopts_an_automation_without_an_owner_and_a_second_pass_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let row = automation(None, "Morning PRs");
    Store::open(&path).unwrap().insert_automation(&row).unwrap();
    raw(&path, "DELETE FROM automation_owners");

    let store = Store::open(&path).unwrap();
    let owner = store
        .automation_owner(&row.id)
        .unwrap()
        .expect("adopted on load");
    assert_eq!(owner.host, OwnerHost::ThisHost);
    assert_eq!(owner.state, automation_owner_state::OWNED);
    assert_eq!(store.classify_automation_owners().unwrap(), 0);
    assert_eq!(
        store.automation_owner(&row.id).unwrap(),
        Some(owner.clone())
    );
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(reopened.automation_owner(&row.id).unwrap(), Some(owner));
}

#[test]
fn an_ssh_owner_whose_target_is_not_registered_is_an_orphan_and_never_due() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Remote PRs");
    store.insert_automation(&row).unwrap();
    assert!(
        store
            .set_automation_owner(&row.id, &ssh("build-box", None))
            .unwrap()
    );

    let owner = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(owner.host, ssh("build-box", None));
    assert_eq!(owner.revision, 2, "a changed owner raises the revision");
    assert_eq!(owner.state, automation_owner_state::ORPHAN);
    assert_eq!(
        owner.reason.as_deref(),
        Some(automation_owner_reason::SSH_TARGET_REMOVED)
    );
    assert!(store.due_automations(2_000).unwrap().is_empty());
}

#[test]
fn inconsistent_owner_fields_are_ambiguous_and_never_due() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let row = automation(None, "Odd");
    Store::open(&path).unwrap().insert_automation(&row).unwrap();
    raw(
        &path,
        "UPDATE automation_owners SET host_kind = 'ssh', ssh_target = NULL",
    );

    let store = Store::open(&path).unwrap();
    let owner = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(owner.state, automation_owner_state::AMBIGUOUS);
    assert_eq!(
        owner.reason.as_deref(),
        Some(automation_owner_reason::OWNER_AMBIGUOUS)
    );
    assert!(store.due_automations(2_000).unwrap().is_empty());
    assert_eq!(store.classify_automation_owners().unwrap(), 0);
}

#[test]
fn removing_an_automation_removes_its_owner() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    assert!(store.delete_automation(&row.id).unwrap());
    assert_eq!(store.automation_owner(&row.id).unwrap(), None);
    assert!(store.automation_owners().unwrap().is_empty());
}
