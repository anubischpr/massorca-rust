//! Agent launch for automation runs (AUTO-06): the stored extra arguments and session reuse, the definition write that
//! leaves the next run alone, and the session a later run reuses.

use massorca_core_store::{AutomationRow, AutomationRunRow, Store, destination, new_id, run_state};

fn store_with_automation(next_run_at: Option<i64>) -> (Store, AutomationRow) {
    let store = Store::open_in_memory().expect("in-memory store opens");
    let row = AutomationRow {
        id: new_id(),
        project_id: None,
        name: "Morning PRs".to_owned(),
        prompt: "Summarise the open pull requests".to_owned(),
        agent_kind: "claude".to_owned(),
        cadence: "daily".to_owned(),
        time: "09:00".to_owned(),
        weekday: None,
        cron: None,
        zone: Some("UTC".to_owned()),
        grace_minutes: None,
        enabled: true,
        creation_key: None,
        next_run_at,
        last_run_at: None,
        destination: destination::EXISTING_WORKSPACE.to_owned(),
        destination_workspace_id: Some("ws-1".to_owned()),
        destination_path: Some("/work/feature".to_owned()),
        base_branch: None,
        extra_args: None,
        reuse_session: false,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_automation(&row).unwrap();
    (store, row)
}

fn dispatched(automation_id: &str, number_hint: i64, session: &str) -> AutomationRunRow {
    AutomationRunRow {
        id: new_id(),
        automation_id: automation_id.to_owned(),
        trigger: "schedule".to_owned(),
        scheduled_for: number_hint,
        occurrences: 1,
        state: run_state::DISPATCHED.to_owned(),
        session_id: Some(session.to_owned()),
        workspace_id: Some("ws-1".to_owned()),
        created_at: number_hint,
        ..AutomationRunRow::default()
    }
}

#[test]
fn extra_arguments_and_reuse_are_read_back() {
    let (store, mut row) = store_with_automation(None);
    row.extra_args = Some(r#"["--model","sonnet"]"#.to_owned());
    row.reuse_session = true;
    assert!(store.update_automation(&row).unwrap());

    let read = store.get_automation(&row.id).unwrap().expect("stored");
    assert_eq!(read.extra_args.as_deref(), Some(r#"["--model","sonnet"]"#));
    assert!(read.reuse_session);
}

#[test]
fn a_definition_write_keeps_the_next_run_a_claim_moved() {
    let (store, mut row) = store_with_automation(Some(100));
    row.extra_args = Some(r#"["--effort","high"]"#.to_owned());
    row.reuse_session = true;
    // The definition the editor sends carries whatever next run it read; the write must not move the stored one.
    row.next_run_at = None;
    assert!(store.update_automation_definition(&row).unwrap());

    let read = store.get_automation(&row.id).unwrap().expect("stored");
    assert_eq!(read.next_run_at, Some(100));
    assert_eq!(read.extra_args.as_deref(), Some(r#"["--effort","high"]"#));
    assert!(read.reuse_session);
}

#[test]
fn the_latest_session_is_the_newest_run_that_has_one() {
    let (store, row) = store_with_automation(None);
    assert_eq!(store.latest_automation_session(&row.id).unwrap(), None);

    let mut first = dispatched(&row.id, 1, "session-1");
    store.insert_automation_run(&mut first, None).unwrap();
    let mut no_session = AutomationRunRow {
        state: run_state::DISPATCH_FAILED.to_owned(),
        ..dispatched(&row.id, 2, "unused")
    };
    no_session.session_id = None;
    store.insert_automation_run(&mut no_session, None).unwrap();
    assert_eq!(
        store.latest_automation_session(&row.id).unwrap().as_deref(),
        Some("session-1")
    );

    let mut third = dispatched(&row.id, 3, "session-3");
    store.insert_automation_run(&mut third, None).unwrap();
    assert_eq!(
        store.latest_automation_session(&row.id).unwrap().as_deref(),
        Some("session-3")
    );
}

#[test]
fn a_run_records_the_previous_session_it_started_fresh_after() {
    let (store, row) = store_with_automation(None);
    let mut first = dispatched(&row.id, 1, "session-1");
    store.insert_automation_run(&mut first, None).unwrap();
    assert_eq!(
        store
            .get_automation_run(&first.id)
            .unwrap()
            .unwrap()
            .fallback_from_session,
        None
    );

    let mut fresh = AutomationRunRow {
        state: run_state::DISPATCHING.to_owned(),
        session_id: None,
        workspace_id: None,
        ..dispatched(&row.id, 2, "unused")
    };
    store.insert_automation_run(&mut fresh, None).unwrap();
    assert!(
        store
            .claim_automation_run(&fresh.id, None, "ws-1", None, Some("session-1"))
            .unwrap()
    );
    assert!(
        store
            .mark_automation_run_dispatched(&fresh.id, "session-2", "ws-1", 3)
            .unwrap()
    );

    let read = store
        .get_automation_run(&fresh.id)
        .unwrap()
        .expect("stored");
    assert_eq!(read.fallback_from_session.as_deref(), Some("session-1"));
    assert_eq!(read.session_id.as_deref(), Some("session-2"));
    assert_eq!(
        store.latest_automation_session(&row.id).unwrap().as_deref(),
        Some("session-2")
    );
}
