//! The orchestration store (decision 0190): a Run removal cascades to its tasks and bindings, the status CHECK, request
//! receipts that outlive every reset, and the step applying on a store that already has later steps.

use std::path::Path;

use massorca_core_store::{
    OrchestrationArtifactRow, OrchestrationChange, OrchestrationDispatchRow, OrchestrationGateRow,
    OrchestrationMessageRow, OrchestrationMilestoneRow, OrchestrationOutcome,
    OrchestrationResetScope, OrchestrationRunRow, OrchestrationTaskRow, Store, StoreError,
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
        ] {
            connection
                .execute(
                    "DELETE FROM store_migrations WHERE id = ?1",
                    [step_id(suffix)],
                )
                .expect("forget step");
        }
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
