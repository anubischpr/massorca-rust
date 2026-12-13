//! The orchestration store (decision 0190): a Run removal cascades to its tasks and bindings, the status CHECK, request
//! receipts that outlive every reset, and the step applying on a store that already has later steps.

use std::path::Path;

use massorca_core_store::{
    OrchestrationChange, OrchestrationOutcome, OrchestrationResetScope, OrchestrationRunRow,
    OrchestrationTaskRow, Store, StoreError,
};

const AT: i64 = 1_000;

fn run_row(id: &str) -> OrchestrationRunRow {
    OrchestrationRunRow {
        id: id.to_owned(),
        title: "parser".to_owned(),
        project_id: None,
        base_workspace_id: None,
        created_at: AT,
    }
}

fn task_row(id: &str, run: &str, status: &str) -> OrchestrationTaskRow {
    OrchestrationTaskRow {
        id: id.to_owned(),
        run_id: run.to_owned(),
        title: "lexer".to_owned(),
        body: String::new(),
        status: status.to_owned(),
        created_at: AT,
        updated_at: AT,
    }
}

fn apply(
    store: &Store,
    request: &str,
    method: &str,
    change: OrchestrationChange,
) -> OrchestrationOutcome {
    store
        .apply_orchestration_change(request, method, "", change, AT)
        .expect("the change is stored")
}

fn create_run(store: &Store, request: &str, run: &str, terminal: Option<&str>) {
    let change = OrchestrationChange::CreateRun {
        run: run_row(run),
        terminal: terminal.map(str::to_owned),
        session_id: None,
    };
    let outcome = apply(store, request, "orchestration.run_create", change);
    assert!(
        matches!(outcome, OrchestrationOutcome::Applied(_)),
        "{outcome:?}"
    );
}

fn reset(store: &Store, request: &str, scope: OrchestrationResetScope) -> OrchestrationOutcome {
    apply(
        store,
        request,
        "orchestration.reset",
        OrchestrationChange::Reset(scope),
    )
}

#[test]
fn removing_every_run_cascades_to_its_tasks_and_bindings() {
    let store = Store::open_in_memory().expect("store");
    create_run(&store, "r1", "run-1", Some("term-1"));
    apply(
        &store,
        "t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(task_row("task-1", "run-1", "pending")),
    );

    reset(&store, "reset-1", OrchestrationResetScope::All);

    assert_eq!(store.orchestration_runs().expect("runs"), []);
    assert_eq!(store.orchestration_task("task-1").expect("task"), None);
    assert_eq!(
        store.orchestration_bound_run("term-1").expect("binding"),
        None
    );
    assert_eq!(
        store
            .orchestration_run_terminals("run-1")
            .expect("terminals"),
        Vec::<String>::new()
    );
}

#[test]
fn a_status_outside_the_six_is_refused_by_the_store() {
    let store = Store::open_in_memory().expect("store");
    create_run(&store, "r1", "run-1", None);
    let refused = store.apply_orchestration_change(
        "t1",
        "orchestration.task_create",
        "",
        OrchestrationChange::CreateTask(task_row("task-1", "run-1", "finished")),
        AT,
    );
    assert!(
        matches!(refused, Err(StoreError::Constraint { .. })),
        "{refused:?}"
    );
    assert_eq!(
        store.orchestration_request("t1").expect("receipt"),
        None,
        "a refused change keeps no receipt"
    );
}

#[test]
fn receipts_outlive_every_reset_so_a_retried_reset_clears_nothing_new() {
    let store = Store::open_in_memory().expect("store");
    create_run(&store, "r1", "run-1", None);
    let first = reset(&store, "reset-tasks", OrchestrationResetScope::Tasks);
    assert!(
        matches!(first, OrchestrationOutcome::Applied(_)),
        "{first:?}"
    );
    reset(&store, "reset-all", OrchestrationResetScope::All);

    // New work after the resets; retrying either earlier reset must not clear it.
    create_run(&store, "r2", "run-2", None);
    apply(
        &store,
        "t2",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(task_row("task-2", "run-2", "pending")),
    );
    for request in ["reset-tasks", "reset-all"] {
        let retried = reset(&store, request, OrchestrationResetScope::All);
        assert!(
            matches!(retried, OrchestrationOutcome::Repeated(_)),
            "{request}: {retried:?}"
        );
    }
    assert!(store.orchestration_task("task-2").expect("task").is_some());
    for request in ["r1", "reset-tasks", "reset-all"] {
        assert!(
            store
                .orchestration_request(request)
                .expect("receipt")
                .is_some(),
            "{request} is kept"
        );
    }
    // The run r1 made is gone, but its retry still changes nothing.
    let retried = apply(
        &store,
        "r1",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run: run_row("run-again"),
            terminal: None,
            session_id: None,
        },
    );
    assert!(
        matches!(retried, OrchestrationOutcome::Repeated(_)),
        "{retried:?}"
    );
    assert_eq!(store.orchestration_run("run-again").expect("run"), None);
}

/// A step's id, from the migrations folder.
fn step_id(suffix: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let name = std::fs::read_dir(dir)
        .expect("the migrations folder")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| name.ends_with(suffix))
        .unwrap_or_else(|| panic!("missing migration ending with {suffix}"));
    name.split('_').next().expect("the id").to_owned()
}

#[test]
fn the_step_applies_on_a_store_that_already_has_a_later_step() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("store.sqlite");
    drop(Store::open(&path).expect("a fresh store"));
    {
        // A store from a build that had a later step but not the orchestration steps.
        let connection = rusqlite::Connection::open(&path).expect("open");
        connection
            .execute_batch(
                "DROP TABLE orchestration_requests; DROP TABLE orchestration_bindings; DROP TABLE orchestration_tasks; DROP TABLE orchestration_runs; INSERT INTO store_migrations (id, applied_at) VALUES ('9990-209912312359', 0);",
            )
            .expect("strip the step");
        for suffix in [
            "_orchestration_runs.sql",
            "_orchestration_scope_and_sessions.sql",
        ] {
            connection
                .execute(
                    "DELETE FROM store_migrations WHERE id = ?1",
                    [step_id(suffix)],
                )
                .expect("forget the step");
        }
    }

    let store = Store::open(&path).expect("the store reopens");
    create_run(&store, "r1", "run-1", None);
    assert_eq!(store.orchestration_runs().expect("runs").len(), 1);
}

#[test]
fn migration_0250_preserves_legacy_runs_and_migrates_terminal_bindings() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("store.sqlite");
    drop(Store::open(&path).expect("a fresh store"));
    {
        // Roll the orchestration schema back to pre-0250 (0190 shape) with existing rows.
        let connection = rusqlite::Connection::open(&path).expect("open");
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 DROP TABLE orchestration_bindings;
                 DROP TABLE orchestration_tasks;
                 DROP TABLE orchestration_runs;
                 CREATE TABLE orchestration_runs (
                     id TEXT PRIMARY KEY,
                     title TEXT NOT NULL,
                     created_at INTEGER NOT NULL
                 );
                 CREATE TABLE orchestration_tasks (
                     id TEXT PRIMARY KEY,
                     run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
                     title TEXT NOT NULL,
                     body TEXT NOT NULL DEFAULT '',
                     status TEXT NOT NULL DEFAULT 'pending'
                         CHECK(status IN ('pending','ready','dispatched','completed','failed','blocked')),
                     created_at INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE orchestration_bindings (
                     terminal_id TEXT PRIMARY KEY,
                     run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
                     bound_at INTEGER NOT NULL
                 );
                 INSERT INTO orchestration_runs (id, title, created_at) VALUES ('legacy-run', 'wire', 42);
                 INSERT INTO orchestration_bindings (terminal_id, run_id, bound_at) VALUES ('term-legacy', 'legacy-run', 43);",
            )
            .expect("downgrade to 0190");
        connection
            .execute(
                "DELETE FROM store_migrations WHERE id = ?1",
                [step_id("_orchestration_scope_and_sessions.sql")],
            )
            .expect("forget 0250");
    }

    let store = Store::open(&path).expect("reopen and apply 0250");
    let run = store
        .orchestration_run("legacy-run")
        .expect("query")
        .expect("legacy run exists");
    assert_eq!(run.title, "wire");
    assert_eq!(run.project_id, None);
    assert_eq!(run.base_workspace_id, None);
    assert_eq!(
        store
            .orchestration_bound_run("term-legacy")
            .expect("bound run")
            .map(|r| r.id),
        Some("legacy-run".to_owned())
    );
    let bindings = store
        .orchestration_run_bindings("legacy-run")
        .expect("bindings");
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].id, "term:term-legacy");
    assert_eq!(bindings[0].terminal_id.as_deref(), Some("term-legacy"));
    assert_eq!(bindings[0].session_id, None);
}
