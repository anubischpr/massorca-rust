//! The orchestration store (decision 0190): a Run removal cascades to its tasks and bindings, the status CHECK, request
//! receipts that outlive every reset, and the step applying on a store that already has later steps.

use std::path::Path;

use massorca_core_store::{
    AgentSessionRow, OrchestrationArtifactRow, OrchestrationChange, OrchestrationDispatchRow,
    OrchestrationGateRow, OrchestrationMessageRow, OrchestrationMilestoneRow, OrchestrationOutcome,
    OrchestrationResetScope, OrchestrationRunRow, OrchestrationTaskRow, ProjectKind, ProjectRow,
    RunExit, RunExitReason, RunMode, Store, StoreError, WorkspaceKind, WorkspaceRow,
    WorkspaceState,
};

const AT: i64 = 1_000;

fn run_row(id: &str) -> OrchestrationRunRow {
    OrchestrationRunRow::manual(id, "parser", None, None, AT)
}

fn task_row(id: &str, run: &str, status: &str) -> OrchestrationTaskRow {
    OrchestrationTaskRow::simple(id, run, "lexer", "", status, AT, AT)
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
                "DROP TABLE orchestration_artifacts;
                 DROP TABLE orchestration_gates;
                 DROP TABLE orchestration_messages;
                 DROP TABLE orchestration_dispatches;
                 DROP TABLE orchestration_tasks;
                 DROP TABLE orchestration_milestones;
                 DROP TABLE orchestration_requests;
                 DROP TABLE orchestration_bindings;
                 DROP TABLE orchestration_runs;
                 INSERT INTO store_migrations (id, applied_at) VALUES ('9990-209912312359', 0);",
            )
            .expect("strip the step");
        for suffix in [
            "_orchestration_runs.sql",
            "_orchestration_scope_and_sessions.sql",
            "_teamwork_orchestration.sql",
            "_orchestration_run_origin.sql",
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
fn migration_0252_preserves_legacy_runs_and_migrates_terminal_bindings() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("store.sqlite");
    drop(Store::open(&path).expect("a fresh store"));
    {
        // Roll the orchestration schema back to pre-0252 (0190 shape) with existing rows.
        let connection = rusqlite::Connection::open(&path).expect("open");
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 DROP TABLE orchestration_artifacts;
                 DROP TABLE orchestration_gates;
                 DROP TABLE orchestration_messages;
                 DROP TABLE orchestration_dispatches;
                 DROP TABLE orchestration_tasks;
                 DROP TABLE orchestration_milestones;
                 DROP TABLE orchestration_bindings;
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
        for suffix in [
            "_orchestration_scope_and_sessions.sql",
            "_teamwork_orchestration.sql",
            "_orchestration_run_origin.sql",
        ] {
            connection
                .execute(
                    "DELETE FROM store_migrations WHERE id = ?1",
                    [step_id(suffix)],
                )
                .expect("forget step");
        }
    }

    let store = Store::open(&path).expect("reopen and apply 0252");
    let run = store
        .orchestration_run("legacy-run")
        .expect("query")
        .expect("legacy run exists");
    assert_eq!(run.title, "wire");
    assert_eq!(run.origin_session_id, None);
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
    assert_eq!(run.mode, "manual");
    assert_eq!(run.phase, "running");
    assert_eq!(run.integrity_mode, "balanced");
}

#[test]
fn teamwork_milestones_tasks_dispatches_messages_gates_artifacts_and_reset_messages() {
    let store = Store::open_in_memory().expect("store");
    let mut run = OrchestrationRunRow::manual("run-tw", "teamwork", None, None, AT);
    run.mode = "teamwork".to_owned();
    run.phase = "planning".to_owned();
    run.integrity_mode = "balanced".to_owned();
    let create = apply(
        &store,
        "r-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run,
            terminal: None,
            session_id: Some("coord-1".to_owned()),
        },
    );
    assert!(matches!(create, OrchestrationOutcome::Applied(_)));

    // Milestones auto-allocate seq per run.
    let m1 = OrchestrationMilestoneRow {
        id: "m1".to_owned(),
        run_id: "run-tw".to_owned(),
        seq: 0,
        title: "Phase 1".to_owned(),
        goal: "Foundation".to_owned(),
        status: "active".to_owned(),
        checkpoint_ref: None,
        created_at: AT,
        updated_at: AT,
    };
    let m2 = OrchestrationMilestoneRow {
        id: "m2".to_owned(),
        run_id: "run-tw".to_owned(),
        seq: 0,
        title: "Phase 2".to_owned(),
        goal: "Polish".to_owned(),
        status: "pending".to_owned(),
        checkpoint_ref: None,
        created_at: AT,
        updated_at: AT,
    };
    assert!(matches!(
        apply(
            &store,
            "r-m1",
            "orchestration.milestone_create",
            OrchestrationChange::CreateMilestone(m1)
        ),
        OrchestrationOutcome::Applied(_)
    ));
    assert!(matches!(
        apply(
            &store,
            "r-m2",
            "orchestration.milestone_create",
            OrchestrationChange::CreateMilestone(m2)
        ),
        OrchestrationOutcome::Applied(_)
    ));
    let milestones = store
        .orchestration_milestones("run-tw", None)
        .expect("milestones");
    assert_eq!(milestones.len(), 2);
    assert_eq!(milestones[0].seq, 1);
    assert_eq!(milestones[1].seq, 2);

    // Gate: plan_approval moves run to awaiting_plan_approval, approved moves to running.
    let plan_gate = OrchestrationGateRow {
        id: "g-plan".to_owned(),
        run_id: "run-tw".to_owned(),
        milestone_id: Some("m1".to_owned()),
        task_id: None,
        gate_type: "plan_approval".to_owned(),
        title: "Approve plan".to_owned(),
        body: "Looks good?".to_owned(),
        options_json: r#"["approve","reject"]"#.to_owned(),
        status: "pending".to_owned(),
        decision: None,
        resolved_by: None,
        created_at: AT,
        resolved_at: None,
    };
    apply(
        &store,
        "r-g1",
        "orchestration.gate_create",
        OrchestrationChange::CreateGate {
            gate: plan_gate,
            pause_run: true,
        },
    );
    assert_eq!(
        store.orchestration_run("run-tw").unwrap().unwrap().phase,
        "awaiting_plan_approval"
    );
    apply(
        &store,
        "r-g1-res",
        "orchestration.gate_resolve",
        OrchestrationChange::ResolveGate {
            gate_id: "g-plan".to_owned(),
            status: "approved".to_owned(),
            decision: Some("go".to_owned()),
            resolved_by: Some("owner".to_owned()),
        },
    );
    assert_eq!(
        store.orchestration_run("run-tw").unwrap().unwrap().phase,
        "running"
    );
    let already_resolved = apply(
        &store,
        "r-g1-res-2",
        "orchestration.gate_resolve",
        OrchestrationChange::ResolveGate {
            gate_id: "g-plan".to_owned(),
            status: "rejected".to_owned(),
            decision: None,
            resolved_by: None,
        },
    );
    assert!(matches!(
        already_resolved,
        OrchestrationOutcome::GateAlreadyResolved(_)
    ));

    // Task + 3-strike circuit breaker + worker_done fencing.
    let mut task = OrchestrationTaskRow::simple("t-1", "run-tw", "Build", "body", "ready", AT, AT);
    task.milestone_id = Some("m1".to_owned());
    task.owned_paths_json = r#"["crates/a"]"#.to_owned();
    task.max_attempts = 3;
    task.priority = 10;
    apply(
        &store,
        "r-t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(task),
    );

    for attempt in 1..=3_i64 {
        let did = format!("d-{attempt}");
        let dispatch = OrchestrationDispatchRow {
            id: did.clone(),
            run_id: "run-tw".to_owned(),
            task_id: Some("t-1".to_owned()),
            role: "worker".to_owned(),
            session_id: None,
            workspace_id: None,
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(AT),
            started_at: AT,
            finished_at: None,
        };
        apply(
            &store,
            &format!("r-disp-{attempt}"),
            "orchestration.dispatch",
            OrchestrationChange::CreateDispatch(dispatch),
        );
        assert_eq!(
            store.orchestration_task("t-1").unwrap().unwrap().status,
            "dispatched"
        );

        let escalation_gate = (attempt == 3).then(|| OrchestrationGateRow {
            id: "g-esc".to_owned(),
            run_id: "run-tw".to_owned(),
            milestone_id: Some("m1".to_owned()),
            task_id: Some("t-1".to_owned()),
            gate_type: "escalation".to_owned(),
            title: "3 failures".to_owned(),
            body: "Needs help".to_owned(),
            options_json: "[]".to_owned(),
            status: "pending".to_owned(),
            decision: None,
            resolved_by: None,
            created_at: AT,
            resolved_at: None,
        });
        let msg = OrchestrationMessageRow {
            id: format!("msg-wd-{attempt}"),
            run_id: "run-tw".to_owned(),
            seq: 0,
            sender_dispatch_id: Some(did.clone()),
            sender_role: "worker".to_owned(),
            recipient: "orchestrator".to_owned(),
            kind: "worker_done".to_owned(),
            task_id: Some("t-1".to_owned()),
            dispatch_id: Some(did.clone()),
            reply_to_id: None,
            body: format!("failed attempt {attempt}"),
            delivered_at: Some(AT),
            read_at: None,
            created_at: AT,
        };
        let wd = apply(
            &store,
            &format!("r-wd-{attempt}"),
            "orchestration.worker_done",
            OrchestrationChange::WorkerDone {
                dispatch_id: did.clone(),
                expected_session_id: Some("wrong-session".to_owned()),
                success: false,
                summary: None,
                error: Some("boom".to_owned()),
                escalation_gate: escalation_gate.clone(),
                message: Some(msg.clone()),
            },
        );
        assert!(matches!(wd, OrchestrationOutcome::DispatchStale(_)));

        let wd_ok = apply(
            &store,
            &format!("r-wd-ok-{attempt}"),
            "orchestration.worker_done",
            OrchestrationChange::WorkerDone {
                dispatch_id: did.clone(),
                expected_session_id: None,
                success: false,
                summary: None,
                error: Some("boom".to_owned()),
                escalation_gate,
                message: Some(msg),
            },
        );
        assert!(matches!(wd_ok, OrchestrationOutcome::Applied(_)));

        let duplicate = apply(
            &store,
            &format!("r-wd-dup-{attempt}"),
            "orchestration.worker_done",
            OrchestrationChange::WorkerDone {
                dispatch_id: did,
                expected_session_id: None,
                success: true,
                summary: None,
                error: None,
                escalation_gate: None,
                message: None,
            },
        );
        assert!(matches!(duplicate, OrchestrationOutcome::DispatchStale(_)));
    }

    let task_after = store.orchestration_task("t-1").unwrap().unwrap();
    assert_eq!(task_after.attempt_count, 3);
    assert!(task_after.circuit_broken);
    assert_eq!(task_after.status, "blocked");
    assert!(store.orchestration_gate("g-esc").unwrap().is_some());

    // Atomic message seq + ack + reset(Messages) keeps receipts intact.
    let msgs = store
        .orchestration_messages("run-tw", None, None, false, None)
        .unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(
        msgs.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(
        store
            .orchestration_unread_count("run-tw", Some("orchestrator"))
            .unwrap(),
        3
    );

    apply(
        &store,
        "r-ack",
        "orchestration.message_ack",
        OrchestrationChange::AckMessages {
            run_id: "run-tw".to_owned(),
            recipient: Some("orchestrator".to_owned()),
            message_ids: vec![msgs[0].id.clone()],
            up_to_seq: None,
        },
    );
    assert_eq!(
        store
            .orchestration_unread_count("run-tw", Some("orchestrator"))
            .unwrap(),
        2
    );

    let reset_msgs = reset(&store, "r-reset-msgs", OrchestrationResetScope::Messages);
    let OrchestrationOutcome::Applied(receipt) = reset_msgs else {
        panic!("expected applied reset");
    };
    assert_eq!(
        receipt.detail,
        r#"{"scope":"messages","runs":0,"tasks":0,"messages":3}"#
    );
    assert!(
        store
            .orchestration_messages("run-tw", None, None, false, None)
            .unwrap()
            .is_empty()
    );
    assert!(store.orchestration_request("r-wd-ok-1").unwrap().is_some());

    // Artifact upsert by (run_id, kind, name).
    let art1 = OrchestrationArtifactRow {
        id: "art-1".to_owned(),
        run_id: "run-tw".to_owned(),
        milestone_id: Some("m1".to_owned()),
        task_id: None,
        dispatch_id: None,
        kind: "plan".to_owned(),
        name: "main-plan".to_owned(),
        content: "v1".to_owned(),
        created_at: AT,
        updated_at: AT,
    };
    apply(
        &store,
        "r-art-1",
        "orchestration.artifact_write",
        OrchestrationChange::UpsertArtifact(art1),
    );
    let art2 = OrchestrationArtifactRow {
        id: "art-2".to_owned(),
        run_id: "run-tw".to_owned(),
        milestone_id: Some("m1".to_owned()),
        task_id: None,
        dispatch_id: None,
        kind: "plan".to_owned(),
        name: "main-plan".to_owned(),
        content: "v2".to_owned(),
        created_at: AT + 1,
        updated_at: AT + 1,
    };
    let OrchestrationOutcome::Applied(art_receipt) = apply(
        &store,
        "r-art-2",
        "orchestration.artifact_write",
        OrchestrationChange::UpsertArtifact(art2),
    ) else {
        panic!("expected applied artifact");
    };
    assert_eq!(art_receipt.subject_id.as_deref(), Some("art-1"));
    assert_eq!(
        store
            .orchestration_artifact_by_name("run-tw", "plan", "main-plan")
            .unwrap()
            .unwrap()
            .content,
        "v2"
    );
}

#[test]
fn cross_run_and_missing_foreign_keys_return_typed_not_found_outcomes() {
    let store = Store::open_in_memory().expect("store");
    let run_a = OrchestrationRunRow {
        id: "run-fk-a".to_owned(),
        origin_session_id: None,
        title: "A".to_owned(),
        project_id: None,
        base_workspace_id: None,
        mode: "teamwork".to_owned(),
        phase: "running".to_owned(),
        pause_reason: None,
        integrity_mode: "balanced".to_owned(),
        integration_branch: None,
        integration_workspace_id: None,
        config_json: "{}".to_owned(),
        created_at: AT,
    };
    let run_b = OrchestrationRunRow {
        id: "run-fk-b".to_owned(),
        ..run_a.clone()
    };
    apply(
        &store,
        "fk-run-a",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run: run_a,
            terminal: None,
            session_id: None,
        },
    );
    apply(
        &store,
        "fk-run-b",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run: run_b,
            terminal: None,
            session_id: None,
        },
    );
    let m_a = OrchestrationMilestoneRow {
        id: "m-fk-a".to_owned(),
        run_id: "run-fk-a".to_owned(),
        seq: 1,
        title: "M".to_owned(),
        goal: String::new(),
        status: "pending".to_owned(),
        checkpoint_ref: None,
        created_at: AT,
        updated_at: AT,
    };
    apply(
        &store,
        "fk-m-a",
        "orchestration.milestone_create",
        OrchestrationChange::CreateMilestone(m_a),
    );
    let t_a = OrchestrationTaskRow {
        id: "t-fk-a".to_owned(),
        run_id: "run-fk-a".to_owned(),
        milestone_id: Some("m-fk-a".to_owned()),
        role: "worker".to_owned(),
        title: "T".to_owned(),
        body: String::new(),
        status: "pending".to_owned(),
        depends_on_json: "[]".to_owned(),
        owned_paths_json: "[]".to_owned(),
        attempt_count: 0,
        max_attempts: 3,
        circuit_broken: false,
        priority: 0,
        created_at: AT,
        updated_at: AT,
    };
    apply(
        &store,
        "fk-t-a",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(t_a),
    );
    let msg_a = OrchestrationMessageRow {
        id: "msg-fk-a".to_owned(),
        run_id: "run-fk-a".to_owned(),
        seq: 0,
        sender_dispatch_id: None,
        sender_role: "orchestrator".to_owned(),
        recipient: "user".to_owned(),
        kind: "chat".to_owned(),
        task_id: None,
        dispatch_id: None,
        reply_to_id: None,
        body: "hi".to_owned(),
        delivered_at: None,
        read_at: None,
        created_at: AT,
    };
    apply(
        &store,
        "fk-msg-a",
        "orchestration.message_send",
        OrchestrationChange::SendMessage(msg_a.clone()),
    );

    // Cross-run milestone_id on gate returns MilestoneNotFound.
    let gate_res = apply(
        &store,
        "fk-g-cross",
        "orchestration.gate_create",
        OrchestrationChange::CreateGate {
            gate: OrchestrationGateRow {
                id: "g-cross".to_owned(),
                run_id: "run-fk-b".to_owned(),
                milestone_id: Some("m-fk-a".to_owned()),
                task_id: None,
                gate_type: "ask".to_owned(),
                title: "?".to_owned(),
                body: String::new(),
                options_json: "[]".to_owned(),
                status: "pending".to_owned(),
                decision: None,
                resolved_by: None,
                created_at: AT,
                resolved_at: None,
            },
            pause_run: false,
        },
    );
    assert_eq!(
        gate_res,
        OrchestrationOutcome::MilestoneNotFound("m-fk-a".to_owned())
    );

    // Cross-run task_id on artifact returns TaskNotFound.
    let art_res = apply(
        &store,
        "fk-art-cross",
        "orchestration.artifact_write",
        OrchestrationChange::UpsertArtifact(OrchestrationArtifactRow {
            id: "art-cross".to_owned(),
            run_id: "run-fk-b".to_owned(),
            milestone_id: None,
            task_id: Some("t-fk-a".to_owned()),
            dispatch_id: None,
            kind: "note".to_owned(),
            name: "n".to_owned(),
            content: "c".to_owned(),
            created_at: AT,
            updated_at: AT,
        }),
    );
    assert_eq!(
        art_res,
        OrchestrationOutcome::TaskNotFound("t-fk-a".to_owned())
    );

    // Cross-run reply_to_id on message returns MessageNotFound.
    let msg_res = apply(
        &store,
        "fk-msg-cross",
        "orchestration.message_send",
        OrchestrationChange::SendMessage(OrchestrationMessageRow {
            id: "msg-cross".to_owned(),
            run_id: "run-fk-b".to_owned(),
            reply_to_id: Some("msg-fk-a".to_owned()),
            ..msg_a
        }),
    );
    assert_eq!(
        msg_res,
        OrchestrationOutcome::MessageNotFound("msg-fk-a".to_owned())
    );
}

fn fail_task_to_trip_circuit_breaker(
    store: &Store,
    prefix: &str,
    run_id: &str,
    task_id: &str,
    attempts: i64,
) {
    for attempt in 1..=attempts {
        let did = format!("{prefix}-d-{attempt}");
        let dispatch = OrchestrationDispatchRow {
            id: did.clone(),
            run_id: run_id.to_owned(),
            task_id: Some(task_id.to_owned()),
            role: "worker".to_owned(),
            session_id: None,
            workspace_id: None,
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(AT),
            started_at: AT,
            finished_at: None,
        };
        apply(
            store,
            &format!("{prefix}-create-{attempt}"),
            "orchestration.dispatch",
            OrchestrationChange::CreateDispatch(dispatch),
        );
        let escalation_gate = (attempt == attempts).then(|| OrchestrationGateRow {
            id: format!("{prefix}-esc"),
            run_id: run_id.to_owned(),
            milestone_id: None,
            task_id: Some(task_id.to_owned()),
            gate_type: "escalation".to_owned(),
            title: "Task failed 3 consecutive attempts".to_owned(),
            body: "boom".to_owned(),
            options_json: r#"["retry","skip","abort"]"#.to_owned(),
            status: "pending".to_owned(),
            decision: None,
            resolved_by: None,
            created_at: AT,
            resolved_at: None,
        });
        let outcome = apply(
            store,
            &format!("{prefix}-wd-{attempt}"),
            "orchestration.worker_done",
            OrchestrationChange::WorkerDone {
                dispatch_id: did,
                expected_session_id: None,
                success: false,
                summary: None,
                error: Some("boom".to_owned()),
                escalation_gate,
                message: None,
            },
        );
        assert!(matches!(outcome, OrchestrationOutcome::Applied(_)));
    }
}

#[test]
fn circuit_breaker_auto_pauses_run_on_strict_or_when_no_ready_tasks_remain() {
    let store = Store::open_in_memory().expect("store");

    // 1. Balanced run with another ready task stays running when one task trips.
    let mut run_bal = OrchestrationRunRow::manual("run-bal", "balanced", None, None, AT);
    run_bal.mode = "teamwork".to_owned();
    run_bal.phase = "running".to_owned();
    run_bal.integrity_mode = "balanced".to_owned();
    apply(
        &store,
        "cb-bal-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run: run_bal,
            terminal: None,
            session_id: None,
        },
    );
    apply(
        &store,
        "cb-bal-t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(OrchestrationTaskRow::simple(
            "t-bal-1", "run-bal", "Flaky", "", "ready", AT, AT,
        )),
    );
    apply(
        &store,
        "cb-bal-t2",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(OrchestrationTaskRow::simple(
            "t-bal-2", "run-bal", "Healthy", "", "ready", AT, AT,
        )),
    );
    fail_task_to_trip_circuit_breaker(&store, "bal-1", "run-bal", "t-bal-1", 3);
    let bal_after_first = store.orchestration_run("run-bal").unwrap().unwrap();
    assert_eq!(bal_after_first.phase, "running");
    assert_eq!(bal_after_first.pause_reason, None);
    assert!(
        store
            .orchestration_task("t-bal-1")
            .unwrap()
            .unwrap()
            .circuit_broken
    );
    assert!(store.orchestration_gate("bal-1-esc").unwrap().is_some());

    // 2. When the last ready task also trips in balanced mode, run pauses with pause_reason='circuit_breaker'.
    fail_task_to_trip_circuit_breaker(&store, "bal-2", "run-bal", "t-bal-2", 3);
    let bal_after_last = store.orchestration_run("run-bal").unwrap().unwrap();
    assert_eq!(bal_after_last.phase, "paused");
    assert_eq!(
        bal_after_last.pause_reason.as_deref(),
        Some("circuit_breaker")
    );

    // Resolving the escalation gate resumes the paused run.
    apply(
        &store,
        "cb-bal-res",
        "orchestration.gate_resolve",
        OrchestrationChange::ResolveGate {
            gate_id: "bal-2-esc".to_owned(),
            status: "resolved".to_owned(),
            decision: Some("skip".to_owned()),
            resolved_by: Some("owner".to_owned()),
        },
    );
    let bal_resumed = store.orchestration_run("run-bal").unwrap().unwrap();
    assert_eq!(bal_resumed.phase, "running");
    assert_eq!(bal_resumed.pause_reason, None);

    // 3. Strict run pauses immediately on circuit breaker even when another ready task remains.
    let mut run_strict = OrchestrationRunRow::manual("run-strict", "strict", None, None, AT);
    run_strict.mode = "teamwork".to_owned();
    run_strict.phase = "running".to_owned();
    run_strict.integrity_mode = "strict".to_owned();
    apply(
        &store,
        "cb-str-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run: run_strict,
            terminal: None,
            session_id: None,
        },
    );
    apply(
        &store,
        "cb-str-t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(OrchestrationTaskRow::simple(
            "t-str-1",
            "run-strict",
            "Flaky",
            "",
            "ready",
            AT,
            AT,
        )),
    );
    apply(
        &store,
        "cb-str-t2",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(OrchestrationTaskRow::simple(
            "t-str-2",
            "run-strict",
            "Still ready",
            "",
            "ready",
            AT,
            AT,
        )),
    );
    fail_task_to_trip_circuit_breaker(&store, "str-1", "run-strict", "t-str-1", 3);
    let strict_after = store.orchestration_run("run-strict").unwrap().unwrap();
    assert_eq!(strict_after.phase, "paused");
    assert_eq!(
        strict_after.pause_reason.as_deref(),
        Some("circuit_breaker")
    );
    assert_eq!(
        store.orchestration_task("t-str-2").unwrap().unwrap().status,
        "ready"
    );
}

#[test]
fn escalation_retry_clears_circuit_breaker_and_create_dispatch_enforces_state_guards() {
    let store = Store::open_in_memory().expect("store");
    let mut run = OrchestrationRunRow::manual("run-retry", "retry", None, None, AT);
    run.mode = "teamwork".to_owned();
    run.phase = "running".to_owned();
    run.integrity_mode = "strict".to_owned();
    apply(
        &store,
        "ret-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run,
            terminal: None,
            session_id: None,
        },
    );
    apply(
        &store,
        "ret-t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(OrchestrationTaskRow::simple(
            "t-ret-1",
            "run-retry",
            "Retryable",
            "",
            "ready",
            AT,
            AT,
        )),
    );

    // 3 failures with empty escalation_gate.title -> store fills `"Task failed 3 consecutive attempts"`.
    for attempt in 1..=3_i64 {
        let did = format!("ret-d-{attempt}");
        let dispatch = OrchestrationDispatchRow {
            id: did.clone(),
            run_id: "run-retry".to_owned(),
            task_id: Some("t-ret-1".to_owned()),
            role: "worker".to_owned(),
            session_id: None,
            workspace_id: None,
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt: 1, // deliberately stale vs task attempt_count
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(AT),
            started_at: AT,
            finished_at: None,
        };
        apply(
            &store,
            &format!("ret-disp-{attempt}"),
            "orchestration.dispatch",
            OrchestrationChange::CreateDispatch(dispatch),
        );

        // Racing a second dispatch while task is already `dispatched` is refused inside transaction.
        let raced = apply(
            &store,
            &format!("ret-disp-race-{attempt}"),
            "orchestration.dispatch",
            OrchestrationChange::CreateDispatch(OrchestrationDispatchRow {
                id: format!("ret-d-race-{attempt}"),
                run_id: "run-retry".to_owned(),
                task_id: Some("t-ret-1".to_owned()),
                role: "worker".to_owned(),
                session_id: None,
                workspace_id: None,
                kind: "fake".to_owned(),
                model: None,
                effort: None,
                branch: None,
                status: "starting".to_owned(),
                attempt: 1,
                prompt_path: "/tmp/PROMPT.md".to_owned(),
                summary: None,
                error: None,
                last_activity_at: Some(AT),
                started_at: AT,
                finished_at: None,
            }),
        );
        assert!(matches!(raced, OrchestrationOutcome::InvalidTransition(_)));

        let gate = (attempt == 3).then(|| OrchestrationGateRow {
            id: "g-ret-esc".to_owned(),
            run_id: "run-retry".to_owned(),
            milestone_id: None,
            task_id: Some("t-ret-1".to_owned()),
            gate_type: "escalation".to_owned(),
            title: String::new(),
            body: "boom".to_owned(),
            options_json: r#"["retry","skip","abort"]"#.to_owned(),
            status: "pending".to_owned(),
            decision: None,
            resolved_by: None,
            created_at: AT,
            resolved_at: None,
        });
        let wd = apply(
            &store,
            &format!("ret-wd-{attempt}"),
            "orchestration.worker_done",
            OrchestrationChange::WorkerDone {
                dispatch_id: did,
                expected_session_id: None,
                success: false,
                summary: None,
                error: Some("boom".to_owned()),
                escalation_gate: gate,
                message: None,
            },
        );
        let OrchestrationOutcome::Applied(receipt) = wd else {
            panic!("expected applied worker_done: {wd:?}");
        };
        assert!(
            receipt
                .detail
                .contains(&format!(r#""attempt_count":{attempt}"#)),
            "{}",
            receipt.detail
        );
    }

    let esc_gate = store.orchestration_gate("g-ret-esc").unwrap().unwrap();
    assert_eq!(esc_gate.title, "Task failed 3 consecutive attempts");

    // CreateDispatch on circuit-broken task returns CircuitBroken.
    let cb_outcome = apply(
        &store,
        "ret-disp-cb",
        "orchestration.dispatch",
        OrchestrationChange::CreateDispatch(OrchestrationDispatchRow {
            id: "ret-d-cb".to_owned(),
            run_id: "run-retry".to_owned(),
            task_id: Some("t-ret-1".to_owned()),
            role: "worker".to_owned(),
            session_id: None,
            workspace_id: None,
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "starting".to_owned(),
            attempt: 4,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(AT),
            started_at: AT,
            finished_at: None,
        }),
    );
    assert_eq!(
        cb_outcome,
        OrchestrationOutcome::CircuitBroken("t-ret-1".to_owned())
    );

    // Resolving escalation gate with `"retry"` resets circuit_broken, attempt_count, and status='ready' + unpauses run.
    apply(
        &store,
        "ret-gate-resolve",
        "orchestration.gate_resolve",
        OrchestrationChange::ResolveGate {
            gate_id: "g-ret-esc".to_owned(),
            status: "resolved".to_owned(),
            decision: Some("retry".to_owned()),
            resolved_by: Some("owner".to_owned()),
        },
    );
    let task_reset = store.orchestration_task("t-ret-1").unwrap().unwrap();
    assert!(!task_reset.circuit_broken);
    assert_eq!(task_reset.attempt_count, 0);
    assert_eq!(task_reset.status, "ready");
    let run_resumed = store.orchestration_run("run-retry").unwrap().unwrap();
    assert_eq!(run_resumed.phase, "running");
    assert_eq!(run_resumed.pause_reason, None);

    // Task can now be re-dispatched cleanly.
    let redisp = apply(
        &store,
        "ret-disp-after",
        "orchestration.dispatch",
        OrchestrationChange::CreateDispatch(OrchestrationDispatchRow {
            id: "ret-d-after".to_owned(),
            run_id: "run-retry".to_owned(),
            task_id: Some("t-ret-1".to_owned()),
            role: "worker".to_owned(),
            session_id: None,
            workspace_id: None,
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt: 1,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(AT),
            started_at: AT,
            finished_at: None,
        }),
    );
    assert!(matches!(redisp, OrchestrationOutcome::Applied(_)));
}

#[test]
fn escalation_abort_leaves_run_paused_and_task_blocked() {
    let store = Store::open_in_memory().expect("store");
    let mut run = OrchestrationRunRow::manual("run-abort", "abort", None, None, AT);
    run.mode = "teamwork".to_owned();
    run.phase = "running".to_owned();
    run.integrity_mode = "strict".to_owned();
    apply(
        &store,
        "ab-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run,
            terminal: None,
            session_id: None,
        },
    );
    apply(
        &store,
        "ab-t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(OrchestrationTaskRow::simple(
            "t-ab-1",
            "run-abort",
            "Abortable",
            "",
            "ready",
            AT,
            AT,
        )),
    );
    fail_task_to_trip_circuit_breaker(&store, "ab", "run-abort", "t-ab-1", 3);

    let paused_run = store.orchestration_run("run-abort").unwrap().unwrap();
    assert_eq!(paused_run.phase, "paused");
    assert_eq!(paused_run.pause_reason.as_deref(), Some("circuit_breaker"));

    apply(
        &store,
        "ab-gate-res",
        "orchestration.gate_resolve",
        OrchestrationChange::ResolveGate {
            gate_id: "ab-esc".to_owned(),
            status: "resolved".to_owned(),
            decision: Some("abort".to_owned()),
            resolved_by: Some("owner".to_owned()),
        },
    );

    let after_run = store.orchestration_run("run-abort").unwrap().unwrap();
    assert_eq!(after_run.phase, "paused");
    assert_eq!(after_run.pause_reason.as_deref(), Some("circuit_breaker"));
    let after_task = store.orchestration_task("t-ab-1").unwrap().unwrap();
    assert!(after_task.circuit_broken);
    assert_eq!(after_task.status, "blocked");
}

#[test]
fn rotate_orchestrator_replaces_old_bindings_without_accumulation() {
    let store = Store::open_in_memory().expect("store");
    let mut run = OrchestrationRunRow::manual("run-rot", "rotate", None, None, AT);
    run.mode = "teamwork".to_owned();
    run.phase = "running".to_owned();
    apply(
        &store,
        "rot-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run,
            terminal: Some("term-human".to_owned()),
            session_id: Some("orch-sess-1".to_owned()),
        },
    );

    let handoff_1 = OrchestrationArtifactRow {
        id: "art-rot-1".to_owned(),
        run_id: "run-rot".to_owned(),
        milestone_id: None,
        task_id: None,
        dispatch_id: None,
        kind: "handoff".to_owned(),
        name: "rotation-1".to_owned(),
        content: "handoff 1".to_owned(),
        created_at: AT,
        updated_at: AT,
    };
    let disp_1 = OrchestrationDispatchRow {
        id: "disp-orch-1".to_owned(),
        run_id: "run-rot".to_owned(),
        task_id: None,
        role: "orchestrator".to_owned(),
        session_id: None,
        workspace_id: None,
        kind: "fake".to_owned(),
        model: None,
        effort: None,
        branch: None,
        status: "running".to_owned(),
        attempt: 1,
        prompt_path: "/tmp/PROMPT.md".to_owned(),
        summary: None,
        error: None,
        last_activity_at: Some(AT),
        started_at: AT,
        finished_at: None,
    };
    apply(
        &store,
        "rot-1",
        "orchestration.rotate",
        OrchestrationChange::RotateOrchestrator {
            run_id: "run-rot".to_owned(),
            handoff: handoff_1,
            old_dispatch_id: None,
            old_session_id: Some("orch-sess-1".to_owned()),
            old_terminal_id: None,
            new_dispatch: disp_1,
            new_session_id: "orch-sess-2".to_owned(),
            new_terminal_id: Some("orch-term-2".to_owned()),
        },
    );

    assert_eq!(
        store
            .orchestration_bound_run_by_session("orch-sess-1")
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .orchestration_bound_run_by_session("orch-sess-2")
            .unwrap()
            .map(|r| r.id),
        Some("run-rot".to_owned())
    );
    assert_eq!(
        store
            .orchestration_bound_run("term-human")
            .unwrap()
            .map(|r| r.id),
        Some("run-rot".to_owned())
    );

    // Second rotation retires orch-sess-2 & orch-term-2 and replaces with orch-sess-3 & orch-term-3.
    let handoff_2 = OrchestrationArtifactRow {
        id: "art-rot-2".to_owned(),
        run_id: "run-rot".to_owned(),
        milestone_id: None,
        task_id: None,
        dispatch_id: Some("disp-orch-1".to_owned()),
        kind: "handoff".to_owned(),
        name: "rotation-2".to_owned(),
        content: "handoff 2".to_owned(),
        created_at: AT + 1,
        updated_at: AT + 1,
    };
    let disp_2 = OrchestrationDispatchRow {
        id: "disp-orch-2".to_owned(),
        run_id: "run-rot".to_owned(),
        task_id: None,
        role: "orchestrator".to_owned(),
        session_id: None,
        workspace_id: None,
        kind: "fake".to_owned(),
        model: None,
        effort: None,
        branch: None,
        status: "running".to_owned(),
        attempt: 1,
        prompt_path: "/tmp/PROMPT.md".to_owned(),
        summary: None,
        error: None,
        last_activity_at: Some(AT + 1),
        started_at: AT + 1,
        finished_at: None,
    };
    apply(
        &store,
        "rot-2",
        "orchestration.rotate",
        OrchestrationChange::RotateOrchestrator {
            run_id: "run-rot".to_owned(),
            handoff: handoff_2,
            old_dispatch_id: Some("disp-orch-1".to_owned()),
            old_session_id: Some("orch-sess-2".to_owned()),
            old_terminal_id: Some("orch-term-2".to_owned()),
            new_dispatch: disp_2,
            new_session_id: "orch-sess-3".to_owned(),
            new_terminal_id: Some("orch-term-3".to_owned()),
        },
    );

    assert_eq!(
        store
            .orchestration_bound_run_by_session("orch-sess-2")
            .unwrap(),
        None
    );
    assert_eq!(store.orchestration_bound_run("orch-term-2").unwrap(), None);
    let rotated = store
        .orchestration_bound_run_by_session("orch-sess-3")
        .unwrap()
        .unwrap();
    assert_eq!(rotated.origin_session_id.as_deref(), Some("orch-sess-1"));
    let bindings = store.orchestration_run_bindings("run-rot").unwrap();
    // Only term-human + orch-sess-3 + orch-term-3 remain (no stale orch-1 or orch-2 bindings).
    assert_eq!(bindings.len(), 3, "{bindings:?}");
    assert_eq!(
        store
            .orchestration_dispatch("disp-orch-1")
            .unwrap()
            .unwrap()
            .status,
        "completed"
    );
}

#[test]
fn reparenting_exited_worker_sessions_preserves_sessions_and_dispatch_links_on_workspace_delete() {
    let store = Store::open_in_memory().expect("store");
    let project = ProjectRow {
        id: "proj-tw".to_owned(),
        kind: ProjectKind::Git,
        path: "/repos/app".to_owned(),
        path_key: "/repos/app".to_owned(),
        name: "app".to_owned(),
        workspaces_root: "/repos/app-ws".to_owned(),
        added_at: AT,
        base_ref: Some("main".to_owned()),
        icon: None,
    };
    store.insert_project(&project).expect("project");

    let make_ws = |id: &str, name: &str| WorkspaceRow {
        in_place: false,
        id: id.to_owned(),
        project_id: project.id.clone(),
        kind: WorkspaceKind::Worktree,
        name: name.to_owned(),
        path: format!("/repos/app-ws/{name}"),
        path_key: format!("/repos/app-ws/{name}"),
        branch: Some(format!("teamwork/{name}")),
        base_ref: Some("main".to_owned()),
        created_branch: true,
        state: WorkspaceState::Ready,
        request_id: None,
        created_at: AT,
        comment: None,
        name_generated: false,
    };
    store
        .insert_workspace(&make_ws("ws-integration", "int"))
        .expect("integration workspace");
    store
        .insert_workspace(&make_ws("ws-worker", "worker-1"))
        .expect("worker workspace");

    let make_session = |id: &str, exit: Option<RunExit>| AgentSessionRow {
        id: id.to_owned(),
        kind: "fake".to_owned(),
        workspace_id: "ws-worker".to_owned(),
        parent_id: None,
        title: None,
        read_only: false,
        agent_ref: None,
        terminal_id: None,
        request_id: None,
        created_at: AT,
        exit,
        activity: None,
        result: None,
        brought_back_at: None,
        holds_secrets: false,
        mode: RunMode::default(),
        pending_permission_mode: None,
        retained: false,
        released_at: None,
        unlisted: false,
        side_question_of: None,
    };
    store
        .insert_agent_session(&make_session(
            "sess-exited",
            Some(RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Exited,
                at: AT + 10,
            }),
        ))
        .expect("exited session");
    store
        .insert_agent_session(&make_session("sess-running", None))
        .expect("running session");

    let mut run = OrchestrationRunRow::manual("run-reparent", "reparent", None, None, AT);
    run.mode = "teamwork".to_owned();
    run.phase = "running".to_owned();
    apply(
        &store,
        "rep-run",
        "orchestration.run_create",
        OrchestrationChange::CreateRun {
            run,
            terminal: None,
            session_id: None,
        },
    );
    apply(
        &store,
        "rep-disp",
        "orchestration.dispatch",
        OrchestrationChange::CreateDispatch(OrchestrationDispatchRow {
            id: "disp-exited".to_owned(),
            run_id: "run-reparent".to_owned(),
            task_id: None,
            role: "worker".to_owned(),
            session_id: Some("sess-exited".to_owned()),
            workspace_id: Some("ws-worker".to_owned()),
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: Some("teamwork/worker-1".to_owned()),
            status: "completed".to_owned(),
            attempt: 1,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: Some("done".to_owned()),
            error: None,
            last_activity_at: Some(AT + 10),
            started_at: AT,
            finished_at: Some(AT + 10),
        }),
    );

    // Same-workspace call is a no-op.
    assert_eq!(
        store
            .reparent_exited_sessions_workspace("ws-worker", "ws-worker")
            .expect("same workspace"),
        0
    );

    // Only the exited session is reparented; the live session remains in ws-worker.
    let moved = store
        .reparent_exited_sessions_workspace("ws-worker", "ws-integration")
        .expect("reparent exited sessions");
    assert_eq!(moved, 1);
    assert_eq!(
        store
            .get_agent_session("sess-exited")
            .unwrap()
            .unwrap()
            .workspace_id,
        "ws-integration"
    );
    assert_eq!(
        store
            .get_agent_session("sess-running")
            .unwrap()
            .unwrap()
            .workspace_id,
        "ws-worker"
    );

    // Deleting ws-worker leaves sess-exited and orchestration_dispatches.session_id intact.
    assert!(store.delete_workspace("ws-worker").expect("delete worker"));
    let kept = store
        .get_agent_session("sess-exited")
        .expect("query kept session")
        .expect("exited session survives delete_workspace");
    assert_eq!(kept.workspace_id, "ws-integration");
    let dispatch = store
        .orchestration_dispatch("disp-exited")
        .expect("query dispatch")
        .expect("dispatch exists");
    assert_eq!(dispatch.session_id.as_deref(), Some("sess-exited"));
    assert_eq!(dispatch.workspace_id, None);
    // Live session that was not reparented cascaded with ws-worker.
    assert_eq!(store.get_agent_session("sess-running").unwrap(), None);
}

#[test]
fn recipient_and_run_wide_message_ack_update_unread_counts_accurately() {
    let store = Store::open_in_memory().expect("store");

    let project = ProjectRow {
        id: "proj-ack".to_owned(),
        kind: ProjectKind::Folder,
        path: "/repos/ack".to_owned(),
        path_key: "/repos/ack".to_owned(),
        name: "ack".to_owned(),
        workspaces_root: "/repos/ack-ws".to_owned(),
        added_at: AT,
        base_ref: None,
        icon: None,
    };
    store.insert_project(&project).expect("project");
    store
        .insert_workspace(&WorkspaceRow {
            in_place: false,
            id: "ws-ack".to_owned(),
            project_id: project.id,
            kind: WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: "/repos/ack".to_owned(),
            path_key: "/repos/ack".to_owned(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: AT,
            comment: None,
            name_generated: false,
        })
        .expect("workspace");
    for sid in ["sess-w1", "sess-w2"] {
        store
            .insert_agent_session(&AgentSessionRow {
                id: sid.to_owned(),
                kind: "fake".to_owned(),
                workspace_id: "ws-ack".to_owned(),
                parent_id: None,
                title: None,
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: AT,
                exit: None,
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .expect("session");
    }

    create_run(&store, "ack-run-a", "run-a", None);
    create_run(&store, "ack-run-b", "run-b", None);

    for (req, id, sid) in [
        ("ack-d1", "disp-w1", "sess-w1"),
        ("ack-d2", "disp-w2", "sess-w2"),
    ] {
        apply(
            &store,
            req,
            "orchestration.dispatch",
            OrchestrationChange::CreateDispatch(OrchestrationDispatchRow {
                id: id.to_owned(),
                run_id: "run-a".to_owned(),
                task_id: None,
                role: "worker".to_owned(),
                session_id: Some(sid.to_owned()),
                workspace_id: Some("ws-ack".to_owned()),
                kind: "fake".to_owned(),
                model: None,
                effort: None,
                branch: None,
                status: "running".to_owned(),
                attempt: 1,
                prompt_path: "/tmp/PROMPT.md".to_owned(),
                summary: None,
                error: None,
                last_activity_at: Some(AT),
                started_at: AT,
                finished_at: None,
            }),
        );
    }

    let send = |req: &str, id: &str, run_id: &str, recipient: &str, read_at: Option<i64>| {
        apply(
            &store,
            req,
            "orchestration.message_send",
            OrchestrationChange::SendMessage(OrchestrationMessageRow {
                id: id.to_owned(),
                run_id: run_id.to_owned(),
                seq: 0,
                sender_dispatch_id: None,
                sender_role: "orchestrator".to_owned(),
                recipient: recipient.to_owned(),
                kind: "chat".to_owned(),
                task_id: None,
                dispatch_id: None,
                reply_to_id: None,
                body: format!("msg {id}"),
                delivered_at: Some(AT),
                read_at,
                created_at: AT,
            }),
        );
    };

    send("ack-m1", "m-w1-disp", "run-a", "disp-w1", None);
    send("ack-m2", "m-w1-sess", "run-a", "sess-w1", None);
    send("ack-m3", "m-w1-already", "run-a", "disp-w1", Some(AT));
    send("ack-m4", "m-w2-disp", "run-a", "disp-w2", None);
    send("ack-m5", "m-orch", "run-a", "orchestrator", None);
    send("ack-m6", "m-other-run", "run-b", "disp-w1", None);

    assert_eq!(store.orchestration_unread_count("run-a", None).unwrap(), 4);
    assert_eq!(store.orchestration_unread_count("run-b", None).unwrap(), 1);

    // Ack recipient messages for disp-w1 clears both dispatch-id and session-id targeted unread rows.
    let acked = store
        .orchestration_ack_recipient_messages("run-a", "disp-w1")
        .expect("ack recipient");
    assert_eq!(acked, 2);
    assert_eq!(
        store
            .orchestration_unread_count("run-a", Some("disp-w1"))
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .orchestration_unread_count("run-a", Some("sess-w1"))
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .orchestration_message("m-w1-already")
            .unwrap()
            .unwrap()
            .read_at,
        Some(AT),
        "already-read timestamp is preserved"
    );
    assert_eq!(store.orchestration_unread_count("run-a", None).unwrap(), 2);
    assert_eq!(store.orchestration_unread_count("run-b", None).unwrap(), 1);

    // Idempotent second call changes nothing.
    assert_eq!(
        store
            .orchestration_ack_recipient_messages("run-a", "disp-w1")
            .unwrap(),
        0
    );

    // Run-wide ack clears remaining unread messages in run-a without touching run-b.
    let run_acked = store
        .orchestration_ack_all_run_messages("run-a")
        .expect("ack all run messages");
    assert_eq!(run_acked, 2);
    assert_eq!(store.orchestration_unread_count("run-a", None).unwrap(), 0);
    assert_eq!(store.orchestration_unread_count("run-b", None).unwrap(), 1);
    assert_eq!(
        store.orchestration_ack_all_run_messages("run-a").unwrap(),
        0
    );
}

#[test]
fn task_failed_dispatches_returns_failed_and_lost_attempts_in_order() {
    let store = Store::open_in_memory().expect("store");
    create_run(&store, "fd-run", "run-fd", None);
    apply(
        &store,
        "fd-t1",
        "orchestration.task_create",
        OrchestrationChange::CreateTask(task_row("t-fd-1", "run-fd", "ready")),
    );

    for (req, id, attempt, status, branch, error) in [
        (
            "fd-d1",
            "d-failed",
            1,
            "failed",
            Some("tw/a1"),
            Some("clippy failed"),
        ),
        (
            "fd-d2",
            "d-lost",
            2,
            "lost",
            Some("tw/a2"),
            Some("worker exited without worker-done"),
        ),
        ("fd-d3", "d-cancelled", 3, "cancelled", Some("tw/a3"), None),
        ("fd-d4", "d-completed", 4, "completed", Some("tw/a4"), None),
    ] {
        apply(
            &store,
            &format!("{req}-ready"),
            "orchestration.task_update",
            OrchestrationChange::UpdateTaskStatus {
                task_id: "t-fd-1".to_owned(),
                status: "ready".to_owned(),
            },
        );
        apply(
            &store,
            req,
            "orchestration.dispatch",
            OrchestrationChange::CreateDispatch(OrchestrationDispatchRow {
                id: id.to_owned(),
                run_id: "run-fd".to_owned(),
                task_id: Some("t-fd-1".to_owned()),
                role: "worker".to_owned(),
                session_id: None,
                workspace_id: None,
                kind: "fake".to_owned(),
                model: None,
                effort: None,
                branch: branch.map(str::to_owned),
                status: status.to_owned(),
                attempt,
                prompt_path: "/tmp/PROMPT.md".to_owned(),
                summary: None,
                error: error.map(str::to_owned),
                last_activity_at: Some(AT + attempt),
                started_at: AT + attempt,
                finished_at: Some(AT + attempt),
            }),
        );
    }

    let failed = store
        .orchestration_task_failed_dispatches("run-fd", "t-fd-1")
        .expect("query failed dispatches");
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0].id, "d-failed");
    assert_eq!(failed[0].error.as_deref(), Some("clippy failed"));
    assert_eq!(failed[0].branch.as_deref(), Some("tw/a1"));
    assert_eq!(failed[1].id, "d-lost");
    assert_eq!(
        failed[1].error.as_deref(),
        Some("worker exited without worker-done")
    );
    assert_eq!(failed[1].branch.as_deref(), Some("tw/a2"));
}
