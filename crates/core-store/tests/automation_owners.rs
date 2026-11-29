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

#[test]
fn a_store_from_before_owners_is_upgraded_and_a_second_open_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    drop(Store::open(&path).unwrap());
    let id = new_id();
    // The schema as it was before step 0120-202611291200: no owner tables, the step not recorded, one automation.
    raw(
        &path,
        &format!(
            "DROP TABLE automation_owners; DROP TABLE ssh_targets; DROP TABLE service_host; \
             DELETE FROM store_migrations WHERE id = '0120-202611291200'; \
             INSERT INTO automations (id, name, prompt, agent_kind, cadence, time, enabled, next_run_at, created_at, updated_at) \
             VALUES ('{id}', 'Morning PRs', 'Summarise', 'claude', 'daily', '09:00', 1, 1000, 10, 10);"
        ),
    );

    let store = Store::open(&path).unwrap();
    let owner = store
        .automation_owner(&id)
        .unwrap()
        .expect("adopted on upgrade");
    assert_eq!(owner.host, OwnerHost::ThisHost);
    assert_eq!(owner.revision, 1);
    assert_eq!(owner.state, automation_owner_state::OWNED);
    let host_id = store.service_host_id().unwrap();
    assert_eq!(host_id.len(), 32);
    assert_eq!(store.due_automations(2_000).unwrap().len(), 1);
    drop(store);

    let watcher = rusqlite::Connection::open(&path).unwrap();
    let version = |connection: &rusqlite::Connection| -> i64 {
        connection
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap()
    };
    let before = version(&watcher);
    let again = Store::open(&path).unwrap();
    assert_eq!(again.service_host_id().unwrap(), host_id);
    drop(again);
    assert_eq!(version(&watcher), before, "a second open writes nothing");
}

#[test]
fn the_load_pass_waits_for_another_writer_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let row = automation(None, "Morning PRs");
    Store::open(&path).unwrap().insert_automation(&row).unwrap();
    raw(&path, "DELETE FROM automation_owners");

    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE service_host SET host_id = host_id;")
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        writer.execute_batch("COMMIT;").unwrap();
    });
    let store = Store::open(&path).unwrap();
    release.join().unwrap();
    let owner = store.automation_owner(&row.id).unwrap();
    assert_eq!(
        owner.map(|owner| owner.state),
        Some(automation_owner_state::OWNED.to_owned()),
        "the load pass ran once the other writer committed"
    );
}

#[test]
fn a_run_record_and_a_claim_are_refused_once_the_automation_is_an_orphan() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    let run = |number: i64| massorca_core_store::AutomationRunRow {
        id: new_id(),
        automation_id: row.id.clone(),
        trigger: "manual".to_owned(),
        scheduled_for: number,
        occurrences: 1,
        state: "skipped_unavailable".to_owned(),
        created_at: number,
        ..Default::default()
    };
    assert!(
        !store
            .insert_automation_run_if_owned(&mut run(1), None, Some(2))
            .unwrap(),
        "stale revision"
    );
    assert!(
        store
            .insert_automation_run_if_owned(&mut run(2), None, Some(1))
            .unwrap()
    );
    assert!(
        store
            .insert_automation_run_if_owned(&mut run(3), None, None)
            .unwrap()
    );

    store
        .set_automation_owner(&row.id, &ssh("build-box", None))
        .unwrap();
    assert!(
        !store
            .insert_automation_run_if_owned(&mut run(4), None, None)
            .unwrap()
    );
    let claimed = store
        .claim_automation_runs(&row.id, 1_000, Some(2_000), Some(1_500), &mut [run(5)])
        .unwrap();
    assert!(!claimed, "an orphan is never claimed");
    assert_eq!(
        store.get_automation(&row.id).unwrap().unwrap().next_run_at,
        Some(1_000)
    );
    assert_eq!(
        store.list_automation_runs(&row.id, 10, None).unwrap().len(),
        2
    );
}

#[test]
fn an_edit_with_a_revision_is_written_only_while_the_revision_holds() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    let renamed = AutomationRow {
        name: "Renamed".to_owned(),
        ..row.clone()
    };
    assert!(
        !store
            .update_automation_definition_at_revision(&renamed, 2)
            .unwrap()
    );
    assert_eq!(
        store.get_automation(&row.id).unwrap().unwrap().name,
        "Morning PRs"
    );
    assert!(
        store
            .update_automation_definition_at_revision(&renamed, 1)
            .unwrap()
    );
    assert_eq!(
        store.get_automation(&row.id).unwrap().unwrap().name,
        "Renamed"
    );
}

#[test]
fn an_owned_write_is_refused_on_an_orphan_even_at_its_revision() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    store
        .set_automation_owner(&row.id, &ssh("build-box", None))
        .unwrap();
    let revision = store.automation_owner(&row.id).unwrap().unwrap().revision;
    let disabled = AutomationRow {
        enabled: false,
        ..row.clone()
    };
    assert!(
        !store
            .update_automation_definition_owned_at(&row, revision)
            .unwrap(),
        "an orphan is never written as owned"
    );
    assert!(
        store
            .update_automation_definition_at_revision(&disabled, revision)
            .unwrap(),
        "a write that needs only the revision still goes through"
    );
    store
        .set_automation_owner(&row.id, &OwnerHost::ThisHost)
        .unwrap();
    let owned = store.automation_owner(&row.id).unwrap().unwrap().revision;
    assert!(
        !store
            .update_automation_definition_owned_at(&row, revision)
            .unwrap()
    );
    assert!(
        store
            .update_automation_definition_owned_at(&row, owned)
            .unwrap()
    );
    assert!(store.get_automation(&row.id).unwrap().unwrap().enabled);
}

#[test]
fn a_delete_with_a_revision_removes_only_while_the_revision_holds() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    assert!(!store.delete_automation_at_revision(&row.id, 2).unwrap());
    assert!(store.get_automation(&row.id).unwrap().is_some());
    assert!(store.delete_automation_at_revision(&row.id, 1).unwrap());
    assert!(store.get_automation(&row.id).unwrap().is_none());
    assert!(store.automation_owner(&row.id).unwrap().is_none());
}

#[test]
fn a_claim_at_a_revision_holds_only_while_the_revision_does() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    let run = || massorca_core_store::AutomationRunRow {
        id: new_id(),
        automation_id: row.id.clone(),
        trigger: "schedule".to_owned(),
        scheduled_for: 1_000,
        occurrences: 1,
        state: "dispatching".to_owned(),
        created_at: 1_000,
        ..Default::default()
    };
    assert!(
        !store
            .claim_automation_runs_at_revision(&row.id, 1_000, Some(2_000), None, &mut [run()], 2)
            .unwrap(),
        "stale revision"
    );
    assert_eq!(
        store.get_automation(&row.id).unwrap().unwrap().next_run_at,
        Some(1_000)
    );
    assert!(
        store
            .claim_automation_runs_at_revision(&row.id, 1_000, Some(2_000), None, &mut [run()], 1)
            .unwrap()
    );
    assert_eq!(
        store.list_automation_runs(&row.id, 10, None).unwrap().len(),
        1
    );
}

#[test]
fn a_run_claim_at_a_revision_records_no_intent_once_the_owner_moved() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    let mut run = massorca_core_store::AutomationRunRow {
        id: new_id(),
        automation_id: row.id.clone(),
        trigger: "manual".to_owned(),
        scheduled_for: 1_000,
        occurrences: 1,
        state: "dispatching".to_owned(),
        created_at: 1_000,
        ..Default::default()
    };
    store.insert_automation_run(&mut run, None).unwrap();
    store
        .set_automation_owner(&row.id, &ssh("build-box", None))
        .unwrap();
    store
        .set_automation_owner(&row.id, &OwnerHost::ThisHost)
        .unwrap();

    assert!(
        !store
            .claim_automation_run_at_revision(&run.id, None, "w1", None, Some("s0"), 1)
            .unwrap(),
        "the owner moved from revision 1"
    );
    let stored = store.get_automation_run(&run.id).unwrap().unwrap();
    assert_eq!(stored.workspace_id, None, "no intent was recorded");
    assert_eq!(stored.fallback_from_session, None);
    assert!(
        store
            .claim_automation_run_at_revision(&run.id, None, "w1", None, None, 3)
            .unwrap()
    );
}

#[test]
fn a_failed_run_keeps_the_workspace_it_was_placed_in() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Morning PRs");
    store.insert_automation(&row).unwrap();
    let mut run = massorca_core_store::AutomationRunRow {
        id: new_id(),
        automation_id: row.id.clone(),
        trigger: "manual".to_owned(),
        scheduled_for: 1_000,
        occurrences: 1,
        state: "dispatching".to_owned(),
        created_at: 1_000,
        ..Default::default()
    };
    store.insert_automation_run(&mut run, None).unwrap();
    assert!(
        store
            .fail_automation_run_in(
                &run.id,
                "automation.owner_changed",
                "moved",
                Some("ws-9"),
                2_000
            )
            .unwrap()
    );
    let stored = store.get_automation_run(&run.id).unwrap().unwrap();
    assert_eq!(stored.state, "dispatch_failed");
    assert_eq!(stored.workspace_id.as_deref(), Some("ws-9"));
}
