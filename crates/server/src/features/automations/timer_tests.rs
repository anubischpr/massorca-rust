//! The automation timer driven with an injected clock: one claim per occurrence, the grace window, missed occurrences
//! recorded and never replayed, the no-project refusal, and the owner checked again before a recorded run starts.

use std::path::PathBuf;
use std::sync::Arc;

use massorca_core_agents::{Agents, AgentsConfig, BuiltInPackages, SearchEnv, VendorSearch};
use massorca_core_git::Git;
use massorca_core_store::{
    AutomationRow, AutomationRunRow, OwnerHost, ProjectKind, ProjectRow, Store, new_id, run_state,
};
use massorca_core_terminal::shell::EnvSnapshot;
use massorca_core_terminal::{ManagerConfig, TerminalBackend, TerminalManager};
use massorca_core_workspace::Workspaces;
use massorca_protocol::codes;

use super::super::launch::dispatch;
use super::tick;

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
/// 2026-11-25 09:00 UTC, an occurrence of a daily 09:00 automation in UTC.
const DUE: i64 = 1_795_597_200_000;

/// A store with one daily 09:00 UTC automation due at `next_run_at`, in a project when `with_project`.
fn store_with(next_run_at: i64, with_project: bool) -> (Store, String) {
    let store = Store::open_in_memory().expect("in-memory store opens");
    let project_id = with_project.then(|| {
        let project = ProjectRow {
            id: new_id(),
            kind: ProjectKind::Folder,
            path: "/work/app".to_owned(),
            path_key: "/work/app".to_owned(),
            name: "app".to_owned(),
            workspaces_root: "/work/app-workspaces".to_owned(),
            added_at: 1,
            base_ref: None,
            icon: None,
        };
        store.insert_project(&project).unwrap();
        project.id
    });
    let row = AutomationRow {
        id: new_id(),
        project_id,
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
        next_run_at: Some(next_run_at),
        last_run_at: None,
        destination: massorca_core_store::destination::PROJECT_DEFAULT.to_owned(),
        destination_workspace_id: None,
        destination_path: None,
        base_branch: None,
        extra_args: None,
        reuse_session: false,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_automation(&row).unwrap();
    (store, row.id)
}

/// Runs one check whose launch only notes the runs it was given.
fn check(store: &Store, now: i64) -> Vec<AutomationRunRow> {
    let mut launched = Vec::new();
    tick(
        store,
        now,
        &mut |_automation| None,
        &mut |_automation, run, _revision| {
            launched.push(run.clone());
            None
        },
    )
    .unwrap();
    launched
}

fn runs(store: &Store, id: &str) -> Vec<AutomationRunRow> {
    store.list_automation_runs(id, 10, None).unwrap()
}

#[test]
fn a_due_occurrence_is_claimed_once_and_the_schedule_moves_on() {
    let (store, id) = store_with(DUE, true);

    let launched = check(&store, DUE + 30_000);

    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].scheduled_for, DUE);
    assert_eq!(launched[0].state, run_state::DISPATCHING);
    assert!(check(&store, DUE + 30_000).is_empty());
    let automation = store.get_automation(&id).unwrap().unwrap();
    assert_eq!(automation.next_run_at, Some(DUE + DAY));
    assert_eq!(automation.last_run_at, Some(DUE + 30_000));
    assert_eq!(runs(&store, &id).len(), 1);
}

#[test]
fn an_occurrence_late_within_its_grace_still_runs() {
    let (store, _) = store_with(DUE, true);

    let launched = check(&store, DUE + 700 * MINUTE);

    assert_eq!(launched.len(), 1);
}

#[test]
fn an_occurrence_past_its_grace_is_recorded_missed_and_does_not_run() {
    let (store, id) = store_with(DUE, true);

    assert!(check(&store, DUE + 800 * MINUTE).is_empty());

    let recorded = runs(&store, &id);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].state, run_state::SKIPPED_MISSED);
    assert_eq!(
        recorded[0].reason_code.as_deref(),
        Some(codes::AUTOMATION_RUN_MISSED)
    );
    assert!(recorded[0].ended_at.is_some());
    let automation = store.get_automation(&id).unwrap().unwrap();
    assert_eq!(automation.next_run_at, Some(DUE + DAY));
    assert_eq!(automation.last_run_at, None);
}

#[test]
fn earlier_missed_occurrences_are_folded_into_one_row_and_never_replayed() {
    let (store, id) = store_with(DUE - 2 * DAY, true);

    let launched = check(&store, DUE + 10 * MINUTE);

    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].scheduled_for, DUE);
    let recorded = runs(&store, &id);
    assert_eq!(recorded.len(), 2);
    let missed = &recorded[1];
    assert_eq!(missed.state, run_state::SKIPPED_MISSED);
    assert_eq!(missed.scheduled_for, DUE - 2 * DAY);
    assert_eq!(missed.occurrences, 2);
    assert!(check(&store, DUE + 20 * MINUTE).is_empty());
    assert_eq!(runs(&store, &id).len(), 2);
}

#[test]
fn an_automation_without_a_project_records_why_and_starts_nothing() {
    let (store, id) = store_with(DUE, false);

    assert!(check(&store, DUE).is_empty());

    let recorded = runs(&store, &id);
    assert_eq!(recorded[0].state, run_state::SKIPPED_UNAVAILABLE);
    assert_eq!(
        recorded[0].reason_code.as_deref(),
        Some(codes::AUTOMATION_NO_PROJECT)
    );
    assert_eq!(
        store.get_automation(&id).unwrap().unwrap().next_run_at,
        Some(DUE + DAY)
    );
}

#[test]
fn a_disabled_automation_is_never_claimed() {
    let (store, id) = store_with(DUE, true);
    let mut row = store.get_automation(&id).unwrap().unwrap();
    row.enabled = false;
    store.update_automation(&row).unwrap();

    assert!(check(&store, DUE).is_empty());
    assert!(runs(&store, &id).is_empty());
}

#[test]
fn an_automation_that_becomes_an_orphan_after_it_was_read_is_never_claimed() {
    let (store, id) = store_with(DUE, true);
    let mut launched = Vec::new();
    // The owner changes between the due read and the claim, as another writer could make it.
    tick(
        &store,
        DUE,
        &mut |automation| {
            store
                .set_automation_owner(
                    &automation.id,
                    &massorca_core_store::OwnerHost::Ssh {
                        target: "build-box".to_owned(),
                        generation: None,
                    },
                )
                .unwrap();
            None
        },
        &mut |_automation, run, _revision| {
            launched.push(run.clone());
            None
        },
    )
    .unwrap();

    assert!(launched.is_empty());
    assert!(runs(&store, &id).is_empty());
    assert_eq!(
        store.get_automation(&id).unwrap().unwrap().next_run_at,
        Some(DUE),
        "the schedule did not move"
    );
    assert!(
        check(&store, DUE).is_empty(),
        "a later check skips the orphan"
    );
}

/// An agent service over `store` that has never started anything.
fn idle_agents(store: &Store, workspaces: &Arc<Workspaces>, profile: &std::path::Path) -> Agents {
    Agents::new(AgentsConfig {
        store: store.clone(),
        terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "test",
        ))),
        workspaces: Arc::clone(workspaces),
        profile_dir: profile.to_path_buf(),
        massorca_bin: PathBuf::from("massorca"),
        conversations_default: profile.join("Conversations"),
        env_provider: None,
        kind_packages: Arc::new(BuiltInPackages),
        vendor_env: None,
        vendor_search: VendorSearch::fixed(SearchEnv::current()),
        kind_settings: None,
    })
}

#[test]
fn a_run_whose_owner_changes_after_its_claim_is_failed_and_starts_nothing() {
    let (store, id) = store_with(DUE, true);
    let profile = tempfile::tempdir().unwrap();
    let workspaces = Arc::new(Workspaces::new(
        store.clone(),
        Git::with_binary("git"),
        profile.path().join("workspaces"),
    ));
    let agents = idle_agents(&store, &workspaces, profile.path());
    let mut launched = 0;

    tick(
        &store,
        DUE + 30_000,
        &mut |_automation| None,
        &mut |automation, run, revision| {
            // The owner moves away and back after the claim recorded the run: same host, a later revision.
            let ssh = OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: None,
            };
            store.set_automation_owner(&automation.id, &ssh).unwrap();
            store
                .set_automation_owner(&automation.id, &OwnerHost::ThisHost)
                .unwrap();
            launched += 1;
            dispatch(
                &store,
                &agents,
                &workspaces,
                &massorca_core_agents::history::UsualHomes::default(),
                automation,
                run,
                revision,
            )
        },
    )
    .unwrap();

    assert_eq!(launched, 1);
    let recorded = runs(&store, &id);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].state, run_state::DISPATCH_FAILED);
    assert_eq!(
        recorded[0].reason_code.as_deref(),
        Some(codes::AUTOMATION_OWNER_CHANGED)
    );
    assert_eq!(recorded[0].session_id, None, "no agent started");
    assert!(agents.list(None).unwrap().is_empty(), "no agent started");
    assert!(
        store.list_workspaces(None).unwrap().is_empty(),
        "no workspace was made"
    );
}
