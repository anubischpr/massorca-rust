//! SSH targets of automation owners (AUTO-08, decision 0125 amendment): generations stamped on load, an owner captured
//! at an older generation, re-adoption when a removed target is registered again, and an owner spanning two hosts.

use std::path::Path;

use massorca_core_store::{
    AutomationRow, OwnerHost, ProjectKind, ProjectRow, Store, automation_owner_reason,
    automation_owner_state, new_id, now_ms,
};

fn project_row(name: &str) -> ProjectRow {
    ProjectRow {
        id: new_id(),
        kind: ProjectKind::Folder,
        path: format!("/repos/{name}"),
        path_key: format!("/repos/{name}"),
        name: name.to_owned(),
        workspaces_root: format!("/repos/{name}-workspaces"),
        added_at: now_ms(),
        base_ref: None,
        icon: None,
    }
}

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
fn an_ssh_owner_captured_before_generations_is_stamped_on_load_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite3");
    let row = automation(None, "Remote PRs");
    {
        let store = Store::open(&path).unwrap();
        assert_eq!(store.register_ssh_target("build-box", now_ms()).unwrap(), 1);
        store.insert_automation(&row).unwrap();
    }
    raw(
        &path,
        "UPDATE automation_owners SET host_kind = 'ssh', ssh_target = 'build-box', ssh_generation = NULL",
    );

    let store = Store::open(&path).unwrap();
    let owner = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(owner.host, ssh("build-box", Some(1)));
    assert_eq!(owner.revision, 2);
    assert_eq!(owner.state, automation_owner_state::ORPHAN);
    assert_eq!(
        owner.reason.as_deref(),
        Some(automation_owner_reason::SSH_RUNS_UNAVAILABLE)
    );
    assert_eq!(store.classify_automation_owners().unwrap(), 0);
    assert_eq!(store.automation_owner(&row.id).unwrap(), Some(owner));
}

#[test]
fn an_owner_captured_at_an_older_generation_is_an_orphan() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Remote PRs");
    store.insert_automation(&row).unwrap();
    store.register_ssh_target("build-box", 1).unwrap();
    assert!(store.remove_ssh_target("build-box", 2).unwrap());
    assert_eq!(store.register_ssh_target("build-box", 3).unwrap(), 2);

    store
        .set_automation_owner(&row.id, &ssh("build-box", Some(1)))
        .unwrap();
    let owner = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(owner.state, automation_owner_state::ORPHAN);
    assert_eq!(
        owner.reason.as_deref(),
        Some(automation_owner_reason::SSH_GENERATION_CHANGED)
    );
}

#[test]
fn re_registering_a_removed_target_re_adopts_its_automations_and_keeps_their_runs() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Remote PRs");
    store.insert_automation(&row).unwrap();
    store.register_ssh_target("build-box", 1).unwrap();
    store
        .set_automation_owner(&row.id, &ssh("build-box", Some(1)))
        .unwrap();
    let owned = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(
        owned.reason.as_deref(),
        Some(automation_owner_reason::SSH_RUNS_UNAVAILABLE)
    );
    let mut run = massorca_core_store::AutomationRunRow {
        id: new_id(),
        automation_id: row.id.clone(),
        trigger: "manual".to_owned(),
        scheduled_for: 5,
        occurrences: 1,
        state: "skipped_unavailable".to_owned(),
        created_at: 5,
        ..Default::default()
    };
    store.insert_automation_run(&mut run, None).unwrap();

    assert!(store.remove_ssh_target("build-box", 2).unwrap());
    let removed = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(removed.state, automation_owner_state::ORPHAN);
    assert_eq!(
        removed.reason.as_deref(),
        Some(automation_owner_reason::SSH_TARGET_REMOVED)
    );
    assert!(
        !store.remove_ssh_target("build-box", 3).unwrap(),
        "already removed"
    );

    assert_eq!(store.register_ssh_target("build-box", 4).unwrap(), 2);
    let adopted = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(adopted.host, ssh("build-box", Some(2)));
    assert_eq!(adopted.revision, owned.revision + 1);
    assert_eq!(adopted.state, automation_owner_state::ORPHAN);
    assert_eq!(
        adopted.reason.as_deref(),
        Some(automation_owner_reason::SSH_RUNS_UNAVAILABLE),
        "re-adopted, and still not runnable here until AUTO-09"
    );
    assert_eq!(
        store.list_automation_runs(&row.id, 10, None).unwrap().len(),
        1
    );
    assert_eq!(
        store.register_ssh_target("build-box", 5).unwrap(),
        2,
        "a target registered again while live keeps its generation"
    );
    assert_eq!(store.automation_owner(&row.id).unwrap(), Some(adopted));
}

#[test]
fn an_ssh_owner_whose_project_lives_on_this_host_spans_two_hosts() {
    let store = Store::open_in_memory().unwrap();
    let project = project_row("app");
    store.insert_project(&project).unwrap();
    let row = automation(Some(&project.id), "Remote PRs");
    store.insert_automation(&row).unwrap();
    store.register_ssh_target("build-box", 1).unwrap();
    store
        .set_automation_owner(&row.id, &ssh("build-box", Some(1)))
        .unwrap();

    let owner = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(owner.state, automation_owner_state::ORPHAN);
    assert_eq!(
        owner.reason.as_deref(),
        Some(automation_owner_reason::WORKSPACE_SPANS_HOSTS)
    );
    assert!(store.due_automations(2_000).unwrap().is_empty());
}

#[test]
fn a_repeated_register_of_a_live_target_does_not_re_adopt_a_stale_owner() {
    let store = Store::open_in_memory().unwrap();
    let row = automation(None, "Remote PRs");
    store.insert_automation(&row).unwrap();
    store.register_ssh_target("build-box", 1).unwrap();
    store.remove_ssh_target("build-box", 2).unwrap();
    assert_eq!(store.register_ssh_target("build-box", 3).unwrap(), 2);
    store
        .set_automation_owner(&row.id, &ssh("build-box", Some(1)))
        .unwrap();
    let stale = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(
        stale.reason.as_deref(),
        Some(automation_owner_reason::SSH_GENERATION_CHANGED)
    );

    assert_eq!(store.register_ssh_target("build-box", 4).unwrap(), 2);
    assert_eq!(
        store.automation_owner(&row.id).unwrap(),
        Some(stale),
        "a register that moved no generation adopts nothing"
    );
}

#[test]
fn an_ssh_owner_is_never_runnable_here_even_without_a_project() {
    let store = Store::open_in_memory().unwrap();
    let project = project_row("app");
    store.insert_project(&project).unwrap();
    let row = automation(Some(&project.id), "Remote PRs");
    store.insert_automation(&row).unwrap();
    store.register_ssh_target("build-box", 1).unwrap();
    store
        .set_automation_owner(&row.id, &ssh("build-box", Some(1)))
        .unwrap();
    assert_eq!(
        store
            .automation_owner(&row.id)
            .unwrap()
            .unwrap()
            .reason
            .as_deref(),
        Some(automation_owner_reason::WORKSPACE_SPANS_HOSTS)
    );

    // Removing the project leaves the automation without one (ON DELETE SET NULL); it must still not run here.
    assert!(store.delete_project(&project.id).unwrap());
    store.classify_automation_owners().unwrap();
    let owner = store.automation_owner(&row.id).unwrap().unwrap();
    assert_eq!(owner.state, automation_owner_state::ORPHAN);
    assert_eq!(
        owner.reason.as_deref(),
        Some(automation_owner_reason::SSH_RUNS_UNAVAILABLE)
    );
    assert!(store.due_automations(2_000).unwrap().is_empty());
}
