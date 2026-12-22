//! Orchestration over the wire (decision 0190): the capability, values a CLI cannot send (an unknown status or scope, a
//! blank request id), and that a refused mutation records no receipt.

use std::time::Duration;

use massorca_client::{Client, ClientError};
use massorca_core_store::{OrchestrationChange, OrchestrationDispatchRow, Store, now_ms};
use massorca_protocol::methods::agents::AgentListParams;
use massorca_protocol::methods::agents::RunAuth;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_ORCHESTRATION_CHANGED};
use massorca_protocol::methods::orchestration::{
    self, ArtifactKind, ArtifactList, ArtifactListParams, ArtifactMutation, ArtifactReadParams,
    ArtifactWriteParams, AskParams, AskResult, DispatchList, DispatchListParams, DispatchParams,
    DispatchResult, DispatchStatus, GateCreateParams, GateList, GateListParams, GateMutation,
    GateResolveParams, GateStatus, GateType, IntegrityMode, MAX_POINTER_PROMPT_BYTES,
    MessageAckParams, MessageKind, MessageList, MessageListParams, MessageSendParams,
    MessageSendResult, MilestoneCreateParams, MilestoneList, MilestoneListParams,
    MilestoneMutation, MilestoneStatus, MilestoneUpdateParams, OrchestrationMode,
    OrchestrationRole, OrchestrationRun, RequestReceipt, RequestShowParams, RequestState,
    ResetParams, ResetScope, RotateParams, RotateResult, RunArtifact, RunConfigParams,
    RunCreateParams, RunCurrentParams, RunDetails, RunList, RunMutation, RunPhase, RunPhaseParams,
    RunRef, RunSelector, RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation,
    RunTaskStatus, RunTaskUpdateParams, RunUseParams, WorkerDoneParams, WorkerDoneResult,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::workspaces::{LinkOrigin, WorkspaceRef};
use massorca_protocol::{capabilities, codes};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::common::{
    REPLY_WAIT, client_options, connect, profile, remote_code, start, stop, temp_home,
};
use super::workspaces::create_params;

#[tokio::test]
async fn values_outside_the_contract_are_refused_and_leave_no_receipt() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::ORCHESTRATION));

    let created: Value = client
        .call(orchestration::RUN_CREATE, &json!({ "title": "wire" }))
        .await
        .expect("a run is created without a terminal");
    let run = created["run"]["id"].as_str().expect("run id").to_owned();
    assert_eq!(created["repeated"], false);
    assert!(created.get("terminal").is_none(), "{created}");
    let task: Value = client
        .call(
            orchestration::TASK_CREATE,
            &json!({ "run": run, "title": "lexer" }),
        )
        .await
        .expect("a task is created");
    let task = task["task"]["id"].as_str().expect("task id").to_owned();

    let refused = [
        (
            orchestration::TASK_UPDATE,
            json!({ "task": task, "status": "finished", "request_id": "r1" }),
        ),
        (
            orchestration::TASK_LIST,
            json!({ "run": run, "status": "finished" }),
        ),
        (
            orchestration::RESET,
            json!({ "scope": "everything", "request_id": "r2" }),
        ),
        (orchestration::RUN_CREATE, json!({ "request_id": "  " })),
        (
            orchestration::TASK_CREATE,
            json!({ "run": run, "title": " ", "request_id": "r3" }),
        ),
    ];
    let long_id = "r".repeat(129);
    let long_title = "t".repeat(513);
    let refused = refused.into_iter().chain([
        (orchestration::RUN_CREATE, json!({ "request_id": long_id })),
        (orchestration::RUN_CREATE, json!({ "title": long_title })),
        (
            orchestration::TASK_CREATE,
            json!({ "run": run, "title": long_title }),
        ),
    ]);
    for (method, params) in refused {
        let error = client
            .call::<_, Value>(method, &params)
            .await
            .expect_err("refused");
        assert_eq!(
            remote_code(&error),
            codes::REQUEST_INVALID_PARAMS,
            "{method} {params}"
        );
    }
    for request in ["r1", "r2", "r3"] {
        let receipt: RequestReceipt = client
            .call(
                orchestration::REQUEST_SHOW,
                &json!({ "request_id": request }),
            )
            .await
            .expect("request_show answers");
        assert_eq!(receipt.state, RequestState::Unknown, "{request}");
    }
    let listed: Value = client
        .call(orchestration::TASK_LIST, &json!({ "run": run }))
        .await
        .expect("tasks list");
    assert_eq!(listed["tasks"][0]["status"], "pending", "{listed}");
    assert_eq!(listed["tasks"].as_array().map(Vec::len), Some(1));
    stop(running).await;
}

fn assert_run_scope_refused(error: Result<impl std::fmt::Debug, ClientError>, label: &str) {
    let err = error.expect_err(&format!("{label} should be refused"));
    assert_eq!(
        remote_code(&err),
        codes::PERMISSION_RUN_SCOPE,
        "{label}: {err:?}"
    );
}

#[tokio::test]
async fn g4_run_scope_isolates_orchestration_and_supports_session_binding() {
    let home = temp_home();
    let prof = profile(home.path(), "default");
    let kinds_dir = prof.dir().join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");

    let token_file = prof.dir().join("orch_g4_token.txt");
    let gate_file = prof.dir().join("orch_g4_gate.txt");
    let (program, args) = if cfg!(windows) {
        let ps_token = token_file.to_string_lossy().replace('\'', "''");
        let ps_gate = gate_file.to_string_lossy().replace('\'', "''");
        let script = prof.dir().join("orch_g4_agent.ps1");
        std::fs::write(
            &script,
            format!(
                "Set-Content -NoNewline -LiteralPath '{ps_token}' ($env:MASSORCA_AGENT_SESSION + '|' + $env:MASSORCA_AGENT_TOKEN)\r\n\
                 while (-not (Test-Path -LiteralPath '{ps_gate}')) {{ Start-Sleep -Milliseconds 25 }}\r\n"
            ),
        )
        .expect("ps1 script");
        (
            json!(["powershell"]),
            json!(["-NoProfile", "-File", script.to_string_lossy()]),
        )
    } else {
        let script = prof.dir().join("orch_g4_agent.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s|%s' \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" > \"{}\"\nwhile [ ! -f \"{}\" ]; do sleep 0.025; done\n",
                token_file.to_string_lossy(),
                gate_file.to_string_lossy()
            ),
        )
        .expect("sh script");
        (json!(["sh"]), json!([script.to_string_lossy()]))
    };
    let kind = json!({
        "id": "orch-g4-fake",
        "name": "Orch G4 Fake",
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" }
    });
    std::fs::write(kinds_dir.join("orch-g4-fake.json"), kind.to_string()).expect("kind json");

    let dir_a = home.path().join("proj-a");
    let dir_b = home.path().join("proj-b");
    std::fs::create_dir_all(&dir_a).expect("dir a");
    std::fs::create_dir_all(&dir_b).expect("dir b");

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj_a = owner
        .project_add(&ProjectAddParams {
            path: dir_a.to_string_lossy().into_owned(),
            name: Some("proj-a".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj a");
    let proj_b = owner
        .project_add(&ProjectAddParams {
            path: dir_b.to_string_lossy().into_owned(),
            name: Some("proj-b".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj b");

    let ws_a = owner
        .workspace_create(&create_params(&proj_a.id, "ws-a"))
        .await
        .expect("ws a");
    let ws_b = owner
        .workspace_create(&create_params(&proj_b.id, "ws-b"))
        .await
        .expect("ws b");

    // Owner creates a legacy manual run (no project/workspace), a Project B run + task, and a host-wide reset receipt.
    let legacy_run: RunMutation = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("legacy-manual".to_owned()),
            request_id: Some("req-legacy".to_owned()),
            ..Default::default()
        })
        .await
        .expect("legacy run");
    let legacy_id = legacy_run.run.expect("legacy run").id;

    let reset_res = owner
        .orchestration_reset(&ResetParams {
            scope: ResetScope::Messages,
            request_id: Some("req-host-reset".to_owned()),
        })
        .await
        .expect("owner reset");
    assert_eq!(reset_res.scope, ResetScope::Messages);

    let term_b: Value = owner
        .call("terminal.create", &json!({ "workspace": ws_b.id }))
        .await
        .expect("term b");
    let term_b_id = term_b["id"].as_str().expect("term b id").to_owned();

    let run_b: RunMutation = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("project-b-run".to_owned()),
            workspace: Some(ws_b.id.clone()),
            terminal: Some(term_b_id.clone()),
            request_id: Some("req-run-b".to_owned()),
            ..Default::default()
        })
        .await
        .expect("run b");
    let run_b = run_b.run.expect("run b");
    assert_eq!(run_b.origin_session_id, None, "plain terminal");
    let run_b_id = run_b.id;
    let task_b: RunTaskMutation = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_b_id.clone()),
                ..Default::default()
            },
            title: "secret b task".to_owned(),
            body: None,
            request_id: Some("req-task-b".to_owned()),
            ..Default::default()
        })
        .await
        .expect("task b");
    let task_b_id = task_b.task.expect("task b").id;

    // Start a live agent session in Project A and obtain its RunIdentity credentials.
    let started_a: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-g4-fake", "workspace": ws_a.id }),
        )
        .await
        .expect("agent start a");
    let session_a = started_a["id"].as_str().expect("session a").to_owned();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let (read_sid, token_a) = loop {
        if let Ok(raw) = std::fs::read_to_string(&token_file)
            && let Some((sid, tok)) = raw.split_once('|')
            && !tok.is_empty()
        {
            break (sid.to_owned(), tok.to_owned());
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for fake agent run token"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(read_sid, session_a);

    let mut opts_a = client_options();
    opts_a.auth = Some(RunAuth::new(session_a.clone(), token_a).to_auth());
    let run_a_client = Client::connect(&prof, opts_a)
        .await
        .expect("run a client connects");

    // Session-bound Run creation inside Project A (without terminal) succeeds and records scope.
    let created_a = run_a_client
        .orchestration_run_create(&RunCreateParams {
            title: Some("project-a-coord".to_owned()),
            session_id: Some(session_a.clone()),
            request_id: Some("req-run-a".to_owned()),
            ..Default::default()
        })
        .await
        .expect("run a create by session_id");
    let run_a_obj = created_a.run.clone().expect("run a");
    let run_a_id = run_a_obj.id.clone();
    assert_eq!(run_a_obj.project_id.as_deref(), Some(proj_a.id.as_str()));
    assert_eq!(
        run_a_obj.base_workspace_id.as_deref(),
        Some(ws_a.id.as_str())
    );
    assert!(created_a.terminal.is_none());

    // Session-based run_current, task_create, task_list, task_update, run_use, run_show, request_show all work in Project A.
    let current_a: OrchestrationRun = run_a_client
        .orchestration_run_current(&RunCurrentParams {
            terminal: None,
            session_id: Some(session_a.clone()),
        })
        .await
        .expect("run_current by session_id");
    assert_eq!(current_a.id, run_a_id);

    let task_a = run_a_client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                session_id: Some(session_a.clone()),
                ..Default::default()
            },
            title: "project a task".to_owned(),
            body: None,
            request_id: Some("req-task-a".to_owned()),
            ..Default::default()
        })
        .await
        .expect("task_create by session_id");
    let task_a_id = task_a.task.expect("task a").id;

    let tasks_a: RunTaskList = run_a_client
        .orchestration_task_list(&RunTaskListParams {
            selector: RunSelector {
                session_id: Some(session_a.clone()),
                ..Default::default()
            },
            status: None,
            ..Default::default()
        })
        .await
        .expect("task_list by session_id");
    assert_eq!(tasks_a.tasks.len(), 1);
    assert_eq!(tasks_a.tasks[0].id, task_a_id);

    let updated_a = run_a_client
        .orchestration_task_update(&RunTaskUpdateParams {
            task: task_a_id.clone(),
            status: RunTaskStatus::Completed,
            request_id: None,
        })
        .await
        .expect("task_update in own project");
    assert_eq!(
        updated_a.task.expect("task a updated").status,
        RunTaskStatus::Completed
    );

    let details_a: RunDetails = run_a_client
        .orchestration_run_show(&RunRef {
            run: run_a_id.clone(),
        })
        .await
        .expect("run_show in own project");
    assert_eq!(details_a.run.id, run_a_id);
    assert_eq!(
        details_a.run.origin_session_id.as_deref(),
        Some(session_a.as_str())
    );

    let receipt_a: RequestReceipt = run_a_client
        .orchestration_request_show(&RequestShowParams {
            request_id: "req-run-a".to_owned(),
        })
        .await
        .expect("request_show own receipt");
    assert_eq!(receipt_a.state, RequestState::Applied);

    let unknown_receipt: RequestReceipt = run_a_client
        .orchestration_request_show(&RequestShowParams {
            request_id: "never-existed".to_owned(),
        })
        .await
        .expect("request_show unknown");
    assert_eq!(unknown_receipt.state, RequestState::Unknown);

    // G4 enforcement: run_list returns ONLY Project A runs (excludes Run B and legacy manual run).
    let list_a: RunList = run_a_client
        .orchestration_run_list()
        .await
        .expect("run_list scoped");
    let listed_ids: Vec<&str> = list_a.runs.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(listed_ids, vec![run_a_id.as_str()]);

    // The CLI sends only the terminal for terminal-backed sessions.
    let terminal = started_a["terminal_id"].as_str().expect("agent terminal");
    let from_terminal = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("terminal caller".to_owned()),
            terminal: Some(terminal.to_owned()),
            ..Default::default()
        })
        .await
        .expect("run from agent terminal");
    assert_eq!(from_terminal.session_id, None);
    let terminal_run = from_terminal.run.expect("terminal run");
    assert_eq!(
        terminal_run.origin_session_id.as_deref(),
        Some(session_a.as_str())
    );

    // G4 enforcement: Project A Principal::Run cannot reset, create unscoped/cross-project runs, read, bind, or mutate Project B or legacy runs.
    assert_run_scope_refused(
        run_a_client
            .orchestration_reset(&ResetParams {
                scope: ResetScope::All,
                request_id: None,
            })
            .await,
        "orchestration.reset",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_create(&RunCreateParams {
                title: Some("unscoped".to_owned()),
                ..Default::default()
            })
            .await,
        "run_create unscoped",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_create(&RunCreateParams {
                title: Some("cross-project".to_owned()),
                project: Some(proj_b.id.clone()),
                ..Default::default()
            })
            .await,
        "run_create proj_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_show(&RunRef {
                run: run_b_id.clone(),
            })
            .await,
        "run_show run_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_show(&RunRef {
                run: legacy_id.clone(),
            })
            .await,
        "run_show legacy",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_use(&RunUseParams {
                run: run_b_id.clone(),
                terminal: None,
                session_id: Some(session_a.clone()),
                request_id: None,
            })
            .await,
        "run_use run_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_use(&RunUseParams {
                run: run_a_id.clone(),
                terminal: Some(term_b_id.clone()),
                session_id: None,
                request_id: None,
            })
            .await,
        "run_use term_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_run_current(&RunCurrentParams {
                terminal: Some(term_b_id.clone()),
                session_id: None,
            })
            .await,
        "run_current term_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_task_create(&RunTaskCreateParams {
                selector: RunSelector {
                    run: Some(run_b_id.clone()),
                    ..Default::default()
                },
                title: "hijack".to_owned(),
                body: None,
                request_id: None,
                ..Default::default()
            })
            .await,
        "task_create run_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_task_list(&RunTaskListParams {
                selector: RunSelector {
                    run: Some(run_b_id.clone()),
                    ..Default::default()
                },
                status: None,
                ..Default::default()
            })
            .await,
        "task_list run_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_task_update(&RunTaskUpdateParams {
                task: task_b_id.clone(),
                status: RunTaskStatus::Failed,
                request_id: None,
            })
            .await,
        "task_update task_b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_request_show(&RequestShowParams {
                request_id: "req-run-b".to_owned(),
            })
            .await,
        "request_show req-run-b",
    );
    assert_run_scope_refused(
        run_a_client
            .orchestration_request_show(&RequestShowParams {
                request_id: "req-host-reset".to_owned(),
            })
            .await,
        "request_show host-wide reset",
    );

    // Owner confirms Project B run & task remain completely untouched.
    let owner_b: RunDetails = owner
        .orchestration_run_show(&RunRef { run: run_b_id })
        .await
        .expect("owner sees run b");
    assert_eq!(owner_b.tasks.len(), 1);
    assert_eq!(owner_b.tasks[0].status, RunTaskStatus::Pending);

    std::fs::write(&gate_file, "done").expect("gate file");
    let _ = owner
        .call::<_, Value>(
            "agent.stop",
            &json!({ "session": session_a, "force": true }),
        )
        .await;
    drop(run_a_client);
    drop(owner);
    stop(running).await;
}

fn write_fake_orch_kind(
    prof: &massorca_profile::Profile,
    name: &str,
    token_file: &std::path::Path,
    gate_file: &std::path::Path,
) {
    let kinds_dir = prof.dir().join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let (program, args) = if cfg!(windows) {
        let ps_token = token_file.to_string_lossy().replace('\'', "''");
        let ps_gate = gate_file.to_string_lossy().replace('\'', "''");
        let script = prof.dir().join(format!("{name}.ps1"));
        std::fs::write(
            &script,
            format!(
                "Set-Content -NoNewline -LiteralPath '{ps_token}' ($env:MASSORCA_AGENT_SESSION + '|' + $env:MASSORCA_AGENT_TOKEN)\r\n\
                 while (-not (Test-Path -LiteralPath '{ps_gate}')) {{ Start-Sleep -Milliseconds 25 }}\r\n"
            ),
        )
        .expect("ps1 script");
        (
            json!(["powershell"]),
            json!(["-NoProfile", "-File", script.to_string_lossy()]),
        )
    } else {
        let script = prof.dir().join(format!("{name}.sh"));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s|%s' \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" > \"{}\"\nwhile [ ! -f \"{}\" ]; do sleep 0.025; done\n",
                token_file.to_string_lossy(),
                gate_file.to_string_lossy()
            ),
        )
        .expect("sh script");
        (json!(["sh"]), json!([script.to_string_lossy()]))
    };
    let kind = json!({
        "id": name,
        "name": name,
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" }
    });
    std::fs::write(kinds_dir.join(format!("{name}.json")), kind.to_string()).expect("kind json");
}

async fn read_run_auth(token_file: &std::path::Path) -> (String, String) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(raw) = std::fs::read_to_string(token_file)
            && let Some((sid, tok)) = raw.split_once('|')
            && !tok.is_empty()
        {
            return (sid.to_owned(), tok.to_owned());
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for fake agent run token"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn orchestration_changed_events_are_filtered_by_run_scope() {
    let home = temp_home();
    let prof = profile(home.path(), "default");
    let token_file = prof.dir().join("ev_token.txt");
    let gate_file = prof.dir().join("ev_gate.txt");
    write_fake_orch_kind(&prof, "orch-ev-fake", &token_file, &gate_file);

    let dir_a = home.path().join("ev-a");
    let dir_b = home.path().join("ev-b");
    std::fs::create_dir_all(&dir_a).expect("dir a");
    std::fs::create_dir_all(&dir_b).expect("dir b");

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj_a = owner
        .project_add(&ProjectAddParams {
            path: dir_a.to_string_lossy().into_owned(),
            name: Some("ev-a".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj a");
    let proj_b = owner
        .project_add(&ProjectAddParams {
            path: dir_b.to_string_lossy().into_owned(),
            name: Some("ev-b".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj b");
    let ws_a = owner
        .workspace_create(&create_params(&proj_a.id, "ws-a"))
        .await
        .expect("ws a");
    let ws_b = owner
        .workspace_create(&create_params(&proj_b.id, "ws-b"))
        .await
        .expect("ws b");

    let started_a: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-ev-fake", "workspace": ws_a.id }),
        )
        .await
        .expect("agent start a");
    let session_a = started_a["id"].as_str().expect("session a").to_owned();
    let (read_sid, token_a) = read_run_auth(&token_file).await;
    assert_eq!(read_sid, session_a);

    let mut opts_a = client_options();
    opts_a.auth = Some(RunAuth::new(session_a.clone(), token_a).to_auth());
    let run_a_client = Client::connect(&prof, opts_a)
        .await
        .expect("run a client connects");

    let mut owner_sub = owner.subscribe_events().await.expect("owner subscribe");
    let mut run_a_sub = run_a_client
        .subscribe_events()
        .await
        .expect("run a subscribe");

    let run_b = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("run-b".to_owned()),
            workspace: Some(ws_b.id.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            ..Default::default()
        })
        .await
        .expect("run b")
        .run
        .expect("run b row");
    owner
        .orchestration_milestone_create(&MilestoneCreateParams {
            selector: RunSelector {
                run: Some(run_b.id.clone()),
                ..Default::default()
            },
            title: "m-b".to_owned(),
            ..Default::default()
        })
        .await
        .expect("milestone b");

    let run_a = run_a_client
        .orchestration_run_create(&RunCreateParams {
            title: Some("run-a".to_owned()),
            session_id: Some(session_a.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            ..Default::default()
        })
        .await
        .expect("run a")
        .run
        .expect("run a row");

    let mut owner_seen = Vec::new();
    while !owner_seen.contains(&run_b.id) || !owner_seen.contains(&run_a.id) {
        let ev = timeout(REPLY_WAIT, owner_sub.next_as::<ChangeEvent>())
            .await
            .expect("owner event wait")
            .expect("owner stream")
            .expect("decode");
        if ev.topic == TOPIC_ORCHESTRATION_CHANGED {
            owner_seen.push(ev.id);
        }
    }

    let first_run_a_ev = loop {
        let ev = timeout(REPLY_WAIT, run_a_sub.next_as::<ChangeEvent>())
            .await
            .expect("run a event wait")
            .expect("run a stream")
            .expect("decode");
        if ev.topic == TOPIC_ORCHESTRATION_CHANGED {
            assert_ne!(
                ev.id, run_b.id,
                "Principal::Run in Project A must NEVER receive Project B orchestration.changed"
            );
            if ev.id == run_a.id {
                break ev;
            }
        }
    };
    assert_eq!(first_run_a_ev.id, run_a.id);

    std::fs::write(&gate_file, "done").expect("gate file");
    let _ = owner
        .call::<_, Value>(
            "agent.stop",
            &json!({ "session": session_a, "force": true }),
        )
        .await;
    drop(run_a_sub);
    drop(owner_sub);
    drop(run_a_client);
    drop(owner);
    stop(running).await;
}

#[tokio::test]
async fn teamwork_v1_and_orchestration_v2_rpcs_work_and_enforce_g4_and_fencing() {
    let home = temp_home();
    let prof = profile(home.path(), "default");
    let token_file_a = prof.dir().join("m1_token_a.txt");
    let token_file_b = prof.dir().join("m1_token_b.txt");
    let gate_file = prof.dir().join("m1_gate.txt");
    write_fake_orch_kind(&prof, "orch-m1-a", &token_file_a, &gate_file);
    write_fake_orch_kind(&prof, "orch-m1-b", &token_file_b, &gate_file);

    let dir_a = home.path().join("m1-a");
    let dir_b = home.path().join("m1-b");
    std::fs::create_dir_all(&dir_a).expect("dir a");
    std::fs::create_dir_all(&dir_b).expect("dir b");

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;
    assert!(owner.has_capability(capabilities::ORCHESTRATION_V2));
    assert!(owner.has_capability(capabilities::TEAMWORK));

    let proj_a = owner
        .project_add(&ProjectAddParams {
            path: dir_a.to_string_lossy().into_owned(),
            name: Some("m1-a".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj a");
    let proj_b = owner
        .project_add(&ProjectAddParams {
            path: dir_b.to_string_lossy().into_owned(),
            name: Some("m1-b".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj b");
    let ws_a = owner
        .workspace_create(&create_params(&proj_a.id, "ws-a"))
        .await
        .expect("ws a");
    let ws_b = owner
        .workspace_create(&create_params(&proj_b.id, "ws-b"))
        .await
        .expect("ws b");

    let started_a: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-m1-a", "workspace": ws_a.id }),
        )
        .await
        .expect("agent a");
    let session_a = started_a["id"].as_str().expect("session a").to_owned();
    let (_, token_a) = read_run_auth(&token_file_a).await;

    let started_b: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-m1-b", "workspace": ws_b.id }),
        )
        .await
        .expect("agent b");
    let session_b = started_b["id"].as_str().expect("session b").to_owned();
    let (_, token_b) = read_run_auth(&token_file_b).await;

    let mut opts_a = client_options();
    opts_a.auth = Some(RunAuth::new(session_a.clone(), token_a).to_auth());
    let client_a = Client::connect(&prof, opts_a).await.expect("client a");

    let mut opts_b = client_options();
    opts_b.auth = Some(RunAuth::new(session_b.clone(), token_b).to_auth());
    let client_b = Client::connect(&prof, opts_b).await.expect("client b");

    // Create teamwork Run in Project A.
    let run_a: OrchestrationRun = client_a
        .orchestration_run_create(&RunCreateParams {
            title: Some("teamwork-a".to_owned()),
            session_id: Some(session_a.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Strict),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("run a")
        .run
        .expect("run a row");
    assert_eq!(run_a.mode, Some(OrchestrationMode::Teamwork));
    assert_eq!(run_a.phase, Some(RunPhase::Planning));
    assert_eq!(run_a.integrity_mode, Some(IntegrityMode::Strict));

    // Phase transitions.
    let phased = client_a
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: Some("req-phase-1".to_owned()),
        })
        .await
        .expect("phase running");
    assert_eq!(
        phased.run.as_ref().and_then(|r| r.phase),
        Some(RunPhase::Running)
    );

    // Milestones + DAG tasks.
    let m1: MilestoneMutation = client_a
        .orchestration_milestone_create(&MilestoneCreateParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            title: "M1".to_owned(),
            goal: Some("Core wire".to_owned()),
            seq: Some(1),
            request_id: Some("req-ms-1".to_owned()),
        })
        .await
        .expect("milestone create");
    let m1_id = m1.milestone.expect("m1").id;
    let ms_list: MilestoneList = client_a
        .orchestration_milestone_list(&MilestoneListParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            status: None,
        })
        .await
        .expect("milestone list");
    assert_eq!(ms_list.milestones.len(), 1);
    let m1_up = client_a
        .orchestration_milestone_update(&MilestoneUpdateParams {
            milestone: m1_id.clone(),
            status: Some(MilestoneStatus::Active),
            checkpoint_ref: Some("chk-1".to_owned()),
            request_id: Some("req-ms-up".to_owned()),
        })
        .await
        .expect("milestone update");
    assert_eq!(
        m1_up.milestone.expect("m1 up").status,
        MilestoneStatus::Active
    );

    let t1 = client_a
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            title: "worker task".to_owned(),
            milestone_id: Some(m1_id.clone()),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/a.rs".to_owned()],
            max_attempts: Some(3),
            priority: Some(10),
            ..Default::default()
        })
        .await
        .expect("t1")
        .task
        .expect("t1 row");
    let t2 = client_a
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            title: "critic task".to_owned(),
            milestone_id: Some(m1_id.clone()),
            role: Some(OrchestrationRole::Critic),
            depends_on: vec![t1.id.clone()],
            ..Default::default()
        })
        .await
        .expect("t2")
        .task
        .expect("t2 row");
    assert_eq!(t2.depends_on, vec![t1.id.clone()]);

    // Seed two dispatches (one active worker bound to session_a, one running critic) for group addressing + worker_done fencing.
    let store_path = prof.store_path();
    let run_id_for_seed = run_a.id.clone();
    let t1_id_for_seed = t1.id.clone();
    let t2_id_for_seed = t2.id.clone();
    let ws_a_id_for_seed = ws_a.id.clone();
    let session_a_for_seed = session_a.clone();
    tokio::task::spawn_blocking(move || {
        let store = Store::open(store_path).expect("open store");
        let now = now_ms();
        let d1 = OrchestrationDispatchRow {
            id: "disp-worker-1".to_owned(),
            run_id: run_id_for_seed.clone(),
            task_id: Some(t1_id_for_seed),
            role: "worker".to_owned(),
            session_id: Some(session_a_for_seed),
            workspace_id: Some(ws_a_id_for_seed.clone()),
            kind: "orch-m1-a".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt: 1,
            prompt_path: "prompt-1.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(now),
            started_at: now,
            finished_at: None,
        };
        let d2 = OrchestrationDispatchRow {
            id: "disp-critic-1".to_owned(),
            run_id: run_id_for_seed,
            task_id: Some(t2_id_for_seed),
            role: "critic".to_owned(),
            session_id: None,
            workspace_id: Some(ws_a_id_for_seed),
            kind: "codex".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt: 1,
            prompt_path: "prompt-2.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(now),
            started_at: now,
            finished_at: None,
        };
        store
            .apply_orchestration_change(
                "seed-d1",
                "test.seed",
                "seed-d1",
                OrchestrationChange::CreateDispatch(d1),
                now,
            )
            .expect("seed d1");
        store
            .apply_orchestration_change(
                "seed-d2",
                "test.seed",
                "seed-d2",
                OrchestrationChange::CreateDispatch(d2),
                now,
            )
            .expect("seed d2");
    })
    .await
    .expect("seed dispatches");

    // Group addressing: @all, @role:critic, @kind:codex, @worktree:<ws_a.id>.
    let all_send: MessageSendResult = client_a
        .orchestration_message_send(&MessageSendParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            recipient: "@all".to_owned(),
            kind: Some(MessageKind::Chat),
            body: "sync check".to_owned(),
            request_id: Some("req-msg-all".to_owned()),
            ..Default::default()
        })
        .await
        .expect("@all send");
    assert_eq!(all_send.recipients.len(), 3);
    assert!(all_send.recipients.contains(&"orchestrator".to_owned()));
    assert!(all_send.recipients.contains(&"disp-worker-1".to_owned()));
    assert!(all_send.recipients.contains(&"disp-critic-1".to_owned()));

    let kind_send = client_a
        .orchestration_message_send(&MessageSendParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            recipient: "@kind:codex".to_owned(),
            body: "review please".to_owned(),
            ..Default::default()
        })
        .await
        .expect("@kind send");
    assert_eq!(kind_send.recipients, vec!["disp-critic-1".to_owned()]);

    let wt_send = client_a
        .orchestration_message_send(&MessageSendParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            recipient: format!("@worktree:{}", ws_a.id),
            body: "worktree note".to_owned(),
            ..Default::default()
        })
        .await
        .expect("@worktree send");
    assert_eq!(wt_send.recipients.len(), 2);

    let unread: MessageList = client_a
        .orchestration_message_list(&MessageListParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            recipient: Some("disp-critic-1".to_owned()),
            unread_only: true,
            ..Default::default()
        })
        .await
        .expect("unread list");
    assert_eq!(unread.messages.len(), 3);

    let ack = client_a
        .orchestration_message_ack(&MessageAckParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            recipient: Some("disp-critic-1".to_owned()),
            up_to_seq: Some(unread.messages.last().expect("msg").seq),
            ..Default::default()
        })
        .await
        .expect("ack");
    assert_eq!(ack.acked, 3);

    // G4 + dispatch session fencing on worker_done:
    // Project B Principal::Run cannot call worker_done on Project A's dispatch (PERMISSION_RUN_SCOPE).
    assert_run_scope_refused(
        client_b
            .orchestration_worker_done(&WorkerDoneParams {
                dispatch_id: Some("disp-worker-1".to_owned()),
                success: true,
                ..Default::default()
            })
            .await,
        "worker_done cross-project",
    );

    // Legitimate session completes disp-worker-1 once, idempotent retry succeeds, second distinct request is ORCHESTRATION_DISPATCH_STALE.
    let wd1: WorkerDoneResult = client_a
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some("disp-worker-1".to_owned()),
            success: true,
            summary: Some("implemented".to_owned()),
            request_id: Some("req-wd-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("worker_done succeeds");
    assert_eq!(
        wd1.dispatch.as_ref().map(|d| d.status),
        Some(DispatchStatus::Completed)
    );
    assert_eq!(
        wd1.task.as_ref().map(|t| t.status),
        Some(RunTaskStatus::Completed)
    );

    let wd1_retry = client_a
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some("disp-worker-1".to_owned()),
            success: true,
            summary: Some("implemented".to_owned()),
            request_id: Some("req-wd-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("worker_done retry");
    assert!(wd1_retry.repeated);

    let stale_err = client_a
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some("disp-worker-1".to_owned()),
            success: true,
            request_id: Some("req-wd-2".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("duplicate worker_done must be fenced");
    assert_eq!(remote_code(&stale_err), codes::ORCHESTRATION_DISPATCH_STALE);

    // Decision Gates + blocking ask + timeout cancellation.
    let gate_created: GateMutation = client_a
        .orchestration_gate_create(&GateCreateParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            milestone_id: Some(m1_id.clone()),
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve plan".to_owned(),
            body: Some("Check DAG".to_owned()),
            options: vec!["approve".to_owned(), "reject".to_owned()],
            pause_run: Some(true),
            request_id: Some("req-gate-1".to_owned()),
        })
        .await
        .expect("gate create");
    let gate_id = gate_created.gate.expect("gate row").id;
    let details_paused = client_a
        .orchestration_run_show(&RunRef {
            run: run_a.id.clone(),
        })
        .await
        .expect("paused show");
    assert_eq!(
        details_paused.run.phase,
        Some(RunPhase::AwaitingPlanApproval)
    );

    let gate_resolved = client_a
        .orchestration_gate_resolve(&GateResolveParams {
            gate: gate_id.clone(),
            status: GateStatus::Approved,
            decision: Some("approve".to_owned()),
            resolved_by: Some("user".to_owned()),
            request_id: Some("req-gate-resolve".to_owned()),
        })
        .await
        .expect("gate resolve");
    assert_eq!(
        gate_resolved.gate.expect("resolved").status,
        GateStatus::Approved
    );
    let details_resumed = client_a
        .orchestration_run_show(&RunRef {
            run: run_a.id.clone(),
        })
        .await
        .expect("resumed show");
    assert_eq!(details_resumed.run.phase, Some(RunPhase::Running));

    // Blocking ask resolved concurrently by owner.
    let ask_client = client_a.clone();
    let ask_run_id = run_a.id.clone();
    let ask_handle = tokio::spawn(async move {
        ask_client
            .orchestration_ask(&AskParams {
                selector: RunSelector {
                    run: Some(ask_run_id),
                    ..Default::default()
                },
                title: "Which DB?".to_owned(),
                options: vec!["sqlite".to_owned(), "postgres".to_owned()],
                timeout_ms: Some(15_000),
                request_id: Some("req-ask-1".to_owned()),
                ..Default::default()
            })
            .await
    });

    let ask_gate_id = loop {
        let pending: GateList = owner
            .orchestration_gate_list(&GateListParams {
                selector: RunSelector {
                    run: Some(run_a.id.clone()),
                    ..Default::default()
                },
                status: Some(GateStatus::Pending),
            })
            .await
            .expect("gate list");
        if let Some(g) = pending
            .gates
            .into_iter()
            .find(|g| g.gate_type == GateType::Ask)
        {
            break g.id;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    owner
        .orchestration_gate_resolve(&GateResolveParams {
            gate: ask_gate_id,
            status: GateStatus::Resolved,
            decision: Some("sqlite".to_owned()),
            resolved_by: Some("user".to_owned()),
            request_id: Some("req-ask-resolve".to_owned()),
        })
        .await
        .expect("resolve ask");

    let ask_res: AskResult = ask_handle.await.expect("ask join").expect("ask resolves");
    assert_eq!(ask_res.decision.as_deref(), Some("sqlite"));

    // Ask timeout cancels gate and returns ORCHESTRATION_INVALID_TRANSITION.
    let ask_timeout_err = client_a
        .orchestration_ask(&AskParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            title: "Too slow?".to_owned(),
            timeout_ms: Some(120),
            request_id: Some("req-ask-timeout".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("ask timeout must fail");
    assert_eq!(
        remote_code(&ask_timeout_err),
        codes::ORCHESTRATION_INVALID_TRANSITION
    );

    // Artifacts write/read/list + G4 cross-project refusal on client_b.
    let art: ArtifactMutation = client_a
        .orchestration_artifact_write(&ArtifactWriteParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            milestone_id: Some(m1_id.clone()),
            task_id: None,
            dispatch_id: None,
            kind: ArtifactKind::Plan,
            name: "PLAN.md".to_owned(),
            content: "# Plan v1".to_owned(),
            request_id: Some("req-art-1".to_owned()),
        })
        .await
        .expect("artifact write");
    assert!(art.artifact.is_some());

    let read_art: RunArtifact = client_a
        .orchestration_artifact_read(&ArtifactReadParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            artifact: None,
            kind: Some(ArtifactKind::Plan),
            name: Some("PLAN.md".to_owned()),
        })
        .await
        .expect("artifact read");
    assert_eq!(read_art.content, "# Plan v1");

    let listed_art: ArtifactList = client_a
        .orchestration_artifact_list(&ArtifactListParams {
            selector: RunSelector {
                run: Some(run_a.id.clone()),
                ..Default::default()
            },
            kind: Some(ArtifactKind::Plan),
            milestone_id: None,
        })
        .await
        .expect("artifact list");
    assert_eq!(listed_art.artifacts.len(), 1);

    // Cross-project G4 refusals from Project B client onto Project A resources.
    assert_run_scope_refused(
        client_b
            .orchestration_milestone_list(&MilestoneListParams {
                selector: RunSelector {
                    run: Some(run_a.id.clone()),
                    ..Default::default()
                },
                status: None,
            })
            .await,
        "milestone_list cross-project",
    );
    assert_run_scope_refused(
        client_b
            .orchestration_message_send(&MessageSendParams {
                selector: RunSelector {
                    run: Some(run_a.id.clone()),
                    ..Default::default()
                },
                recipient: "orchestrator".to_owned(),
                body: "spoof".to_owned(),
                ..Default::default()
            })
            .await,
        "message_send cross-project",
    );
    assert_run_scope_refused(
        client_b
            .orchestration_gate_resolve(&GateResolveParams {
                gate: gate_id,
                status: GateStatus::Rejected,
                decision: None,
                resolved_by: None,
                request_id: None,
            })
            .await,
        "gate_resolve cross-project",
    );
    assert_run_scope_refused(
        client_b
            .orchestration_artifact_read(&ArtifactReadParams {
                selector: RunSelector {
                    run: Some(run_a.id.clone()),
                    ..Default::default()
                },
                artifact: Some(read_art.id),
                ..Default::default()
            })
            .await,
        "artifact_read cross-project",
    );

    std::fs::write(&gate_file, "done").expect("gate file");
    let _ = owner
        .call::<_, Value>(
            "agent.stop",
            &json!({ "session": session_a, "force": true }),
        )
        .await;
    let _ = owner
        .call::<_, Value>(
            "agent.stop",
            &json!({ "session": session_b, "force": true }),
        )
        .await;
    drop(client_a);
    drop(client_b);
    drop(owner);
    stop(running).await;
}

fn write_m2_kind(
    prof: &massorca_profile::Profile,
    name: &str,
    log_dir: &std::path::Path,
    gate_file: &std::path::Path,
) {
    let kinds_dir = prof.dir().join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    std::fs::create_dir_all(log_dir).expect("log dir");
    let (program, args) = if cfg!(windows) {
        let ps_log = log_dir.to_string_lossy().replace('\'', "''");
        let ps_gate = gate_file.to_string_lossy().replace('\'', "''");
        let script = prof.dir().join(format!("{name}.ps1"));
        std::fs::write(
            &script,
            format!(
                "$sid = $env:MASSORCA_AGENT_SESSION\r\n\
                 $line = $sid + '|' + $env:MASSORCA_AGENT_TOKEN + '|' + $env:MASSORCA_RUN_ID + '|' + $env:MASSORCA_TASK_ID + '|' + $env:MASSORCA_DISPATCH_ID + '|' + $env:MASSORCA_ROLE + '|' + ($args -join ' ')\r\n\
                 Set-Content -NoNewline -LiteralPath (Join-Path '{ps_log}' ($sid + '.txt')) $line\r\n\
                 while (-not (Test-Path -LiteralPath '{ps_gate}')) {{ Start-Sleep -Milliseconds 25 }}\r\n"
            ),
        )
        .expect("ps1 script");
        (
            json!(["powershell"]),
            json!(["-NoProfile", "-File", script.to_string_lossy()]),
        )
    } else {
        let script = prof.dir().join(format!("{name}.sh"));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s|%s|%s|%s|%s|%s|%s' \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" \"$MASSORCA_RUN_ID\" \"$MASSORCA_TASK_ID\" \"$MASSORCA_DISPATCH_ID\" \"$MASSORCA_ROLE\" \"$*\" > \"{}/$MASSORCA_AGENT_SESSION.txt\"\nwhile [ ! -f \"{}\" ]; do sleep 0.025; done\n",
                log_dir.to_string_lossy(),
                gate_file.to_string_lossy()
            ),
        )
        .expect("sh script");
        (json!(["sh"]), json!([script.to_string_lossy()]))
    };
    let kind = json!({
        "id": name,
        "name": name,
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" },
        "permission_modes": [
            { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] },
            { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] }
        ],
        "default_permission_mode": "auto"
    });
    std::fs::write(kinds_dir.join(format!("{name}.json")), kind.to_string()).expect("kind json");
}

async fn wait_for_session_log(log_dir: &std::path::Path, session_id: &str) -> String {
    let path = log_dir.join(format!("{session_id}.txt"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(raw) = std::fs::read_to_string(&path)
            && raw.contains('|')
        {
            return raw;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for session log {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn m2_dispatch_isolation_routing_circuit_breaker_and_rotation() {
    let home = temp_home();
    let prof = profile(home.path(), "default");
    let log_dir = prof.dir().join("m2_logs");
    let gate_file = prof.dir().join("m2_gate.txt");
    write_m2_kind(&prof, "orch-m2-kind", &log_dir, &gate_file);

    let repo_dir = home.path().join("git-repo");
    let other_dir = home.path().join("other-folder");
    super::workspaces::git_repo(&repo_dir);
    std::fs::create_dir_all(&other_dir).expect("other folder");

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj_git = owner
        .project_add(&ProjectAddParams {
            path: repo_dir.to_string_lossy().into_owned(),
            name: Some("git-repo".to_owned()),
            kind: Some(ProjectKind::Git),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("git project");
    let proj_other = owner
        .project_add(&ProjectAddParams {
            path: other_dir.to_string_lossy().into_owned(),
            name: Some("other-folder".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("other project");

    let ws_base = owner
        .workspace_create(&create_params(&proj_git.id, "base-ws"))
        .await
        .expect("base ws");
    let ws_other = owner
        .workspace_create(&create_params(&proj_other.id, "other-ws"))
        .await
        .expect("other ws");

    // Start initial Orchestrator session in ws_base and connect as Principal::Run.
    let orch_started: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-m2-kind", "workspace": ws_base.id }),
        )
        .await
        .expect("start orch");
    let orch_sid = orch_started["id"].as_str().expect("orch sid").to_owned();
    let orch_log = wait_for_session_log(&log_dir, &orch_sid).await;
    let orch_token = orch_log.split('|').nth(1).expect("token").to_owned();

    let mut opts = client_options();
    opts.auth = Some(RunAuth::new(orch_sid.clone(), orch_token).to_auth());
    let coord_client = Client::connect(&prof, opts).await.expect("coord connects");

    // Start an agent in other_dir to verify G4 cross-project refusal on M2 RPCs.
    let other_started: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-m2-kind", "workspace": ws_other.id }),
        )
        .await
        .expect("start other");
    let other_sid = other_started["id"].as_str().expect("other sid").to_owned();
    let other_log = wait_for_session_log(&log_dir, &other_sid).await;
    let other_token = other_log.split('|').nth(1).expect("token").to_owned();
    let mut other_opts = client_options();
    other_opts.auth = Some(RunAuth::new(other_sid.clone(), other_token).to_auth());
    let other_client = Client::connect(&prof, other_opts)
        .await
        .expect("other connects");

    let run = coord_client
        .orchestration_run_create(&RunCreateParams {
            title: Some("m2-run".to_owned()),
            session_id: Some(orch_sid.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("run create")
        .run
        .expect("run row");

    coord_client
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: Some("req-m2-phase-running".to_owned()),
        })
        .await
        .expect("transition m2 run to running");

    let ms = coord_client
        .orchestration_milestone_create(&MilestoneCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "M2".to_owned(),
            goal: Some("Parallel worktrees + rotation".to_owned()),
            seq: Some(1),
            ..Default::default()
        })
        .await
        .expect("milestone")
        .milestone
        .expect("ms row");

    let t1 = coord_client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Implement module A".to_owned(),
            body: Some("Write src/a.rs".to_owned()),
            milestone_id: Some(ms.id.clone()),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/a.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("t1")
        .task
        .expect("t1 row");

    let t2 = coord_client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Implement module B".to_owned(),
            body: Some("Write src/b.rs".to_owned()),
            milestone_id: Some(ms.id.clone()),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/b.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("t2")
        .task
        .expect("t2 row");

    let t_overlap = coord_client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Overlap A".to_owned(),
            milestone_id: Some(ms.id.clone()),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/a.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("t_overlap")
        .task
        .expect("t_overlap row");

    let t_ro = coord_client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Explore repo".to_owned(),
            milestone_id: Some(ms.id.clone()),
            role: Some(OrchestrationRole::Explorer),
            ..Default::default()
        })
        .await
        .expect("t_ro")
        .task
        .expect("t_ro row");

    let t_cb = coord_client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Flaky task".to_owned(),
            milestone_id: Some(ms.id.clone()),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/flaky.rs".to_owned()],
            max_attempts: Some(3),
            ..Default::default()
        })
        .await
        .expect("t_cb")
        .task
        .expect("t_cb row");

    // 1. Dry-run & preview-preamble return DispatchPreview without creating dispatches or sessions.
    let preview: DispatchResult = coord_client
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t1.id.clone(),
            kind: Some("auto".to_owned()),
            dry_run: true,
            preview_preamble: true,
            ..Default::default()
        })
        .await
        .expect("dry run");
    assert!(preview.dry_run);
    assert!(preview.dispatch.is_none());
    let prev = preview.preview.expect("preview");
    assert_eq!(prev.kind, "orch-m2-kind");
    let pointer = prev.pointer_prompt.expect("pointer");
    assert!(pointer.len() < MAX_POINTER_PROMPT_BYTES);
    assert!(!pointer.contains(['\r', '\n', '\0']));
    assert!(
        prev.full_prompt
            .expect("full")
            .contains("Implement module A")
    );

    let empty_list: DispatchList = coord_client
        .orchestration_dispatch_list(&DispatchListParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            ..Default::default()
        })
        .await
        .expect("empty dispatch list");
    assert!(empty_list.dispatches.is_empty());

    // 2. Dispatch two parallel disjoint writing workers in isolated Git worktrees (`kind = auto`).
    let d1 = coord_client
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t1.id.clone(),
            request_id: Some("req-disp-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("d1")
        .dispatch
        .expect("d1 row");
    let d2 = coord_client
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t2.id.clone(),
            request_id: Some("req-disp-2".to_owned()),
            ..Default::default()
        })
        .await
        .expect("d2")
        .dispatch
        .expect("d2 row");
    assert_ne!(d1.workspace_id, d2.workspace_id);
    assert_ne!(d1.branch, d2.branch);
    assert!(d1.branch.as_deref().unwrap_or("").starts_with("teamwork/"));
    assert!(std::path::Path::new(&d1.prompt_path).exists());

    let d1_sid = d1.session_id.clone().expect("d1 sid");
    let d1_log = wait_for_session_log(&log_dir, &d1_sid).await;
    let parts: Vec<&str> = d1_log.split('|').collect();
    assert_eq!(parts[2], run.id);
    assert_eq!(parts[3], t1.id);
    assert_eq!(parts[4], d1.id);
    assert_eq!(parts[5], "worker");
    assert!(parts[6].len() < MAX_POINTER_PROMPT_BYTES);

    let d1_session: Value = owner
        .call("agent.show", &json!({ "session": d1_sid }))
        .await
        .expect("show d1");
    assert!(
        d1_session.get("parent_id").is_none() || d1_session["parent_id"].is_null(),
        "teamwork worker must be flat: {d1_session}"
    );
    assert!(
        !d1_session["holds_secrets"].as_bool().unwrap_or(false),
        "Principal::Run teamwork worker must not hold vault secrets: {d1_session}"
    );

    // 3. Path overlap against live writer refuses with ORCHESTRATION_PATH_OVERLAP.
    let overlap_err = coord_client
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_overlap.id.clone(),
            ..Default::default()
        })
        .await
        .expect_err("overlap refused");
    assert_eq!(remote_code(&overlap_err), codes::ORCHESTRATION_PATH_OVERLAP);

    // 4. Read-only explorer runs in integration workspace with read_only lock (G-RO).
    let d_ro = coord_client
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_ro.id.clone(),
            role: Some(OrchestrationRole::Explorer),
            ..Default::default()
        })
        .await
        .expect("d_ro")
        .dispatch
        .expect("d_ro row");
    let ro_sid = d_ro.session_id.clone().expect("ro sid");
    let ro_session: Value = owner
        .call("agent.show", &json!({ "session": ro_sid }))
        .await
        .expect("show ro");
    assert_eq!(ro_session["read_only"], true);
    assert_eq!(ro_session["permission_mode"], "plan");

    let mode_err = owner
        .call::<_, Value>(
            "agent.set_mode",
            &json!({ "session": ro_sid, "permission_mode": "auto" }),
        )
        .await
        .expect_err("G-RO refuses mode escalation");
    assert_eq!(remote_code(&mode_err), codes::AGENT_MODE_UNAVAILABLE);

    // 5. Orchestrator rotation writes handoff artifact, starts new Orchestrator, stops ONLY old Orchestrator,
    //    leaving active workers d1, d2, d_ro untouched!
    let rotated: RotateResult = owner
        .orchestration_rotate(&RotateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            summary: Some("M2 workers active".to_owned()),
            next_steps: Some("Wait for workers".to_owned()),
            kind: Some("orch-m2-kind".to_owned()),
            request_id: Some("req-rotate-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("rotate");
    assert_eq!(rotated.new_dispatch.role, OrchestrationRole::Orchestrator);
    let handoff = rotated.handoff_artifact.expect("handoff artifact");
    assert_eq!(handoff.kind, ArtifactKind::Handoff);
    assert_eq!(handoff.name, "rotation-1");
    assert!(handoff.content.contains("M2 workers active"));

    let old_orch_after: Value = owner
        .call("agent.show", &json!({ "session": orch_sid }))
        .await
        .expect("old orch show");
    assert_eq!(old_orch_after["execution"]["state"], "exited");

    let d1_still_live: Value = owner
        .call("agent.show", &json!({ "session": d1_sid }))
        .await
        .expect("d1 still live");
    assert_ne!(
        d1_still_live["execution"]["state"], "exited",
        "rotation must NOT stop flat worker d1"
    );

    // 6. 3-strike circuit breaker + ORCHESTRATION_CIRCUIT_BROKEN refusal on dispatch.
    let new_orch_sid = rotated.new_dispatch.session_id.expect("new orch sid");
    let after_rotation = owner
        .orchestration_run_show(&RunRef {
            run: run.id.clone(),
        })
        .await
        .expect("run_show after rotation");
    assert_eq!(after_rotation.run.origin_session_id, Some(orch_sid.clone()));
    for attempt in 1..=3 {
        let disp = owner
            .orchestration_dispatch(&DispatchParams {
                selector: RunSelector {
                    run: Some(run.id.clone()),
                    ..Default::default()
                },
                task: t_cb.id.clone(),
                kind: Some("orch-m2-kind".to_owned()),
                request_id: Some(format!("req-cb-disp-{attempt}")),
                ..Default::default()
            })
            .await
            .expect("cb dispatch")
            .dispatch
            .expect("cb disp row");
        let wd = owner
            .orchestration_worker_done(&WorkerDoneParams {
                dispatch_id: Some(disp.id.clone()),
                success: false,
                error: Some(format!("boom {attempt}")),
                request_id: Some(format!("req-cb-wd-{attempt}")),
                ..Default::default()
            })
            .await
            .expect("worker done fail");
        if attempt == 3 {
            assert_eq!(wd.task.as_ref().map(|t| t.circuit_broken), Some(true));
            assert!(wd.gate.is_some());
        }
        if let Some(sid) = disp.session_id {
            let _ = owner
                .call::<_, Value>("agent.stop", &json!({ "session": sid, "force": true }))
                .await;
        }
    }
    let cb_err = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_cb.id.clone(),
            kind: Some("orch-m2-kind".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("circuit-broken task must not dispatch");
    assert_eq!(remote_code(&cb_err), codes::ORCHESTRATION_CIRCUIT_BROKEN);

    // 7. G4 cross-project refusal on dispatch, dispatch_list, rotate.
    assert_run_scope_refused(
        other_client
            .orchestration_dispatch(&DispatchParams {
                selector: RunSelector {
                    run: Some(run.id.clone()),
                    ..Default::default()
                },
                task: t_overlap.id.clone(),
                ..Default::default()
            })
            .await,
        "dispatch cross-project",
    );
    assert_run_scope_refused(
        other_client
            .orchestration_dispatch_list(&DispatchListParams {
                selector: RunSelector {
                    run: Some(run.id.clone()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .await,
        "dispatch_list cross-project",
    );
    assert_run_scope_refused(
        other_client
            .orchestration_rotate(&RotateParams {
                selector: RunSelector {
                    run: Some(run.id.clone()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .await,
        "rotate cross-project",
    );

    std::fs::write(&gate_file, "done").expect("gate file");
    for sid in [
        d1_sid,
        d2.session_id.unwrap_or_default(),
        ro_sid,
        new_orch_sid,
        other_sid,
    ] {
        if !sid.is_empty() {
            let _ = owner
                .call::<_, Value>("agent.stop", &json!({ "session": sid, "force": true }))
                .await;
        }
    }
    drop(coord_client);
    drop(other_client);
    drop(owner);
    stop(running).await;
}

#[tokio::test]
async fn m2_gate2_guards_retry_circuit_breaker_and_rotate_binding_replacement() {
    let home = temp_home();
    let prof = profile(home.path(), "default");
    let log_dir = prof.dir().join("m2_gate2_logs");
    let gate_file = prof.dir().join("m2_gate2_gate.txt");
    write_m2_kind(&prof, "orch-m2-g2", &log_dir, &gate_file);

    let proj_dir = home.path().join("g2-folder");
    std::fs::create_dir_all(&proj_dir).expect("proj dir");

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj = owner
        .project_add(&ProjectAddParams {
            path: proj_dir.to_string_lossy().into_owned(),
            name: Some("g2-folder".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj");
    let ws = owner
        .workspace_create(&create_params(&proj.id, "main-ws"))
        .await
        .expect("ws");

    let orch_started: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-m2-g2", "workspace": ws.id }),
        )
        .await
        .expect("start orch");
    let orch_sid = orch_started["id"].as_str().expect("orch sid").to_owned();
    let _ = wait_for_session_log(&log_dir, &orch_sid).await;

    // 1. task_create rejects invalid owned_paths early and normalizes `./.` -> `*`.
    for bad in ["../escape.rs", "", "/abs/path.rs"] {
        let err = owner
            .orchestration_task_create(&RunTaskCreateParams {
                selector: RunSelector {
                    session_id: Some(orch_sid.clone()),
                    ..Default::default()
                },
                title: "bad path".to_owned(),
                owned_paths: vec![bad.to_owned()],
                ..Default::default()
            })
            .await
            .expect_err("task_create must reject invalid owned_paths");
        assert_eq!(remote_code(&err), codes::REQUEST_INVALID_PARAMS, "{bad}");
    }

    // Create a strict Teamwork run (starts in `planning` phase).
    let run = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("g2-strict".to_owned()),
            session_id: Some(orch_sid.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Strict),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("run create")
        .run
        .expect("run row");

    let t_dep = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Task A".to_owned(),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["./.".to_owned()],
            ..Default::default()
        })
        .await
        .expect("t_dep")
        .task
        .expect("t_dep row");
    assert_eq!(t_dep.owned_paths, vec!["*".to_owned()]);

    let t_child = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Task B".to_owned(),
            role: Some(OrchestrationRole::Worker),
            depends_on: vec![t_dep.id.clone()],
            owned_paths: vec!["src/b.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("t_child")
        .task
        .expect("t_child row");

    // 2. Dispatch refused while run is in `planning` (and later `paused`).
    let planning_err = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_dep.id.clone(),
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("dispatch refused in planning");
    assert_eq!(
        remote_code(&planning_err),
        codes::ORCHESTRATION_INVALID_TRANSITION
    );

    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("run running");

    // Dispatch refused on `pending` task with unsatisfied dependency.
    let dep_err = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_child.id.clone(),
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("dispatch refused on unsatisfied dep");
    assert_eq!(
        remote_code(&dep_err),
        codes::ORCHESTRATION_INVALID_TRANSITION
    );

    // 3. Strict 3-strike circuit breaker pauses run immediately + escalation `"retry"` clears circuit breaker.
    let mut active_sids = Vec::new();
    for attempt in 1..=3 {
        let disp = owner
            .orchestration_dispatch(&DispatchParams {
                selector: RunSelector {
                    run: Some(run.id.clone()),
                    ..Default::default()
                },
                task: t_dep.id.clone(),
                kind: Some("orch-m2-g2".to_owned()),
                ..Default::default()
            })
            .await
            .expect("dispatch attempt")
            .dispatch
            .expect("disp row");
        if attempt == 1 {
            // Dispatch refused while task is already `dispatched`.
            let dup_err = owner
                .orchestration_dispatch(&DispatchParams {
                    selector: RunSelector {
                        run: Some(run.id.clone()),
                        ..Default::default()
                    },
                    task: t_dep.id.clone(),
                    kind: Some("orch-m2-g2".to_owned()),
                    ..Default::default()
                })
                .await
                .expect_err("dispatch refused while dispatched");
            assert_eq!(
                remote_code(&dup_err),
                codes::ORCHESTRATION_INVALID_TRANSITION
            );
        }
        let wd = owner
            .orchestration_worker_done(&WorkerDoneParams {
                dispatch_id: Some(disp.id.clone()),
                success: false,
                error: Some(format!("fail {attempt}")),
                ..Default::default()
            })
            .await
            .expect("worker_done fail");
        if let Some(sid) = disp.session_id {
            let _ = owner
                .call::<_, Value>("agent.stop", &json!({ "session": sid, "force": true }))
                .await;
        }
        if attempt == 3 {
            let gate = wd.gate.expect("escalation gate");
            assert_eq!(gate.title, "Task failed 3 consecutive attempts");
        }
    }

    // Strict run is now `paused` (circuit_breaker).
    let paused_details = owner
        .orchestration_run_show(&RunRef {
            run: run.id.clone(),
        })
        .await
        .expect("paused show");
    assert_eq!(paused_details.run.phase, Some(RunPhase::Paused));

    // Dispatch on paused run is refused with ORCHESTRATION_INVALID_TRANSITION.
    let paused_disp_err = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_dep.id.clone(),
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("dispatch refused on paused run");
    assert_eq!(
        remote_code(&paused_disp_err),
        codes::ORCHESTRATION_INVALID_TRANSITION
    );

    // Resolve escalation gate with `"retry"` -> clears circuit_broken and unpauses run.
    let esc_gate_id = paused_details
        .gates
        .iter()
        .find(|g| g.gate_type == GateType::Escalation && g.status == GateStatus::Pending)
        .expect("pending escalation gate")
        .id
        .clone();
    owner
        .orchestration_gate_resolve(&GateResolveParams {
            gate: esc_gate_id,
            status: GateStatus::Resolved,
            decision: Some("retry".to_owned()),
            resolved_by: Some("owner".to_owned()),
            request_id: None,
        })
        .await
        .expect("resolve retry");

    // Task can now re-dispatch and succeed.
    let retry_disp = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_dep.id.clone(),
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect("retry dispatch succeeds")
        .dispatch
        .expect("retry disp row");
    if let Some(ref sid) = retry_disp.session_id {
        active_sids.push(sid.clone());
    }
    owner
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some(retry_disp.id.clone()),
            success: true,
            summary: Some("fixed".to_owned()),
            ..Default::default()
        })
        .await
        .expect("retry worker_done succeeds");

    // Dispatch refused on `completed` task.
    let completed_err = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: t_dep.id.clone(),
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("dispatch refused on completed task");
    assert_eq!(
        remote_code(&completed_err),
        codes::ORCHESTRATION_INVALID_TRANSITION
    );

    // 4. Rotate replaces old orchestrator binding and refuses terminal runs.
    let rotated = owner
        .orchestration_rotate(&RotateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            summary: Some("rotating".to_owned()),
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect("rotate succeeds");
    let new_orch_sid = rotated
        .new_dispatch
        .session_id
        .clone()
        .expect("new orch sid");
    active_sids.push(new_orch_sid.clone());

    let old_bound_err = owner
        .orchestration_run_current(&RunCurrentParams {
            terminal: None,
            session_id: Some(orch_sid.clone()),
        })
        .await
        .expect_err("old orchestrator session binding must be removed");
    assert_eq!(remote_code(&old_bound_err), codes::ORCHESTRATION_NOT_BOUND);

    let new_bound = owner
        .orchestration_run_current(&RunCurrentParams {
            terminal: None,
            session_id: Some(new_orch_sid.clone()),
        })
        .await
        .expect("new orchestrator session must be bound");
    assert_eq!(new_bound.id, run.id);

    // Terminal run refuses rotate.
    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Completed,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("complete run");
    let terminal_rot_err = owner
        .orchestration_rotate(&RotateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            kind: Some("orch-m2-g2".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("rotate refused on completed run");
    assert_eq!(
        remote_code(&terminal_rot_err),
        codes::ORCHESTRATION_INVALID_TRANSITION
    );

    // Also verify balanced mode stays `running` when another ready task remains after 3 failures.
    let bal_run = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("g2-balanced".to_owned()),
            workspace: Some(ws.id.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Balanced),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("bal run")
        .run
        .expect("bal run row");
    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(bal_run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("bal running");
    let bal_flaky = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(bal_run.id.clone()),
                ..Default::default()
            },
            title: "Bal flaky".to_owned(),
            owned_paths: vec!["a.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("bal flaky")
        .task
        .expect("bal flaky row");
    let _bal_other = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(bal_run.id.clone()),
                ..Default::default()
            },
            title: "Bal ready".to_owned(),
            owned_paths: vec!["b.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("bal ready");
    for _ in 1..=3 {
        let disp = owner
            .orchestration_dispatch(&DispatchParams {
                selector: RunSelector {
                    run: Some(bal_run.id.clone()),
                    ..Default::default()
                },
                task: bal_flaky.id.clone(),
                kind: Some("orch-m2-g2".to_owned()),
                ..Default::default()
            })
            .await
            .expect("bal disp")
            .dispatch
            .expect("bal disp row");
        owner
            .orchestration_worker_done(&WorkerDoneParams {
                dispatch_id: Some(disp.id.clone()),
                success: false,
                error: Some("bal fail".to_owned()),
                ..Default::default()
            })
            .await
            .expect("bal wd");
        if let Some(sid) = disp.session_id {
            let _ = owner
                .call::<_, Value>("agent.stop", &json!({ "session": sid, "force": true }))
                .await;
        }
    }
    let bal_after = owner
        .orchestration_run_show(&RunRef { run: bal_run.id })
        .await
        .expect("bal show");
    assert_eq!(bal_after.run.phase, Some(RunPhase::Running));

    std::fs::write(&gate_file, "done").expect("gate file");
    for sid in active_sids {
        let _ = owner
            .call::<_, Value>("agent.stop", &json!({ "session": sid, "force": true }))
            .await;
    }
    drop(owner);
    stop(running).await;
}

#[tokio::test]
async fn teamwork_run_config_hidden_unlisted_workers_session_cleanup_and_worker_wake() {
    use massorca_protocol::methods::orchestration::TeamworkConfig;

    let home = temp_home();
    let prof = profile(home.path(), "default");
    let log_dir = prof.dir().join("tw_v2_logs");
    let gate_file = prof.dir().join("tw_v2_gate.txt");
    write_m2_kind(&prof, "orch-tw-v2", &log_dir, &gate_file);

    let repo_a = home.path().join("tw-v2-repo-a");
    let dir_b = home.path().join("tw-v2-folder-b");
    super::workspaces::git_repo(&repo_a);
    std::fs::create_dir_all(&dir_b).expect("dir b");

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj_a = owner
        .project_add(&ProjectAddParams {
            path: repo_a.to_string_lossy().into_owned(),
            name: Some("tw-v2-a".to_owned()),
            kind: Some(ProjectKind::Git),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj a");
    let ws_a = owner
        .workspace_create(&create_params(&proj_a.id, "ws-a"))
        .await
        .expect("ws a");

    let proj_b = owner
        .project_add(&ProjectAddParams {
            path: dir_b.to_string_lossy().into_owned(),
            name: Some("tw-v2-b".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj b");
    let ws_b = owner
        .workspace_create(&create_params(&proj_b.id, "ws-b"))
        .await
        .expect("ws b");

    let started_b: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-tw-v2", "workspace": ws_b.id }),
        )
        .await
        .expect("start b");
    let session_b = started_b["id"].as_str().expect("sid b").to_owned();
    let log_b = wait_for_session_log(&log_dir, &session_b).await;
    let token_b = log_b.split('|').nth(1).expect("token b").to_owned();
    let mut opts_b = client_options();
    opts_b.auth = Some(RunAuth::new(session_b.clone(), token_b).to_auth());
    let client_b = Client::connect(&prof, opts_b).await.expect("client b");

    // 1. Create a Teamwork Run and update its config in place via `orchestration.run_config`.
    let run = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("config-and-cleanup".to_owned()),
            workspace: Some(ws_a.id.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Balanced),
            config: Some(TeamworkConfig {
                max_parallel: 2,
                verification_command: Some("echo old".to_owned()),
                auto_dispatch: false,
                ..Default::default()
            }),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("run create")
        .run
        .expect("run row");

    // Cross-project Principal::Run is refused with PERMISSION_RUN_SCOPE.
    assert_run_scope_refused(
        client_b
            .orchestration_run_config(&RunConfigParams {
                selector: RunSelector {
                    run: Some(run.id.clone()),
                    ..Default::default()
                },
                verification_command: Some("echo hijacked".to_owned()),
                ..Default::default()
            })
            .await,
        "run_config cross-project",
    );

    // Invalid max_parallel == 0 is refused.
    let zero_err = owner
        .orchestration_run_config(&RunConfigParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            max_parallel: Some(0),
            ..Default::default()
        })
        .await
        .expect_err("max_parallel 0 must be refused");
    assert_eq!(remote_code(&zero_err), codes::REQUEST_INVALID_PARAMS);

    // Valid partial update succeeds and is idempotent under request_id.
    let cfg_res = owner
        .orchestration_run_config(&RunConfigParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            max_parallel: Some(4),
            verification_command: Some("echo updated-check".to_owned()),
            auto_dispatch: Some(false),
            request_id: Some("req-cfg-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("run_config update");
    assert!(!cfg_res.repeated);
    let updated_run = cfg_res.run.expect("updated run");
    let updated_cfg = updated_run.config.expect("updated config");
    assert_eq!(updated_cfg.max_parallel, 4);
    assert_eq!(
        updated_cfg.verification_command.as_deref(),
        Some("echo updated-check")
    );

    let cfg_repeat = owner
        .orchestration_run_config(&RunConfigParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            max_parallel: Some(4),
            verification_command: Some("echo updated-check".to_owned()),
            auto_dispatch: Some(false),
            request_id: Some("req-cfg-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("run_config repeat");
    assert!(cfg_repeat.repeated);

    // Clear verification_command in place while keeping max_parallel == 4.
    let cleared = owner
        .orchestration_run_config(&RunConfigParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            clear_verification_command: true,
            ..Default::default()
        })
        .await
        .expect("clear verification_command")
        .run
        .expect("cleared run")
        .config
        .expect("cleared cfg");
    assert_eq!(cleared.verification_command, None);
    assert_eq!(cleared.max_parallel, 4);

    // Invalid config combinations (quota_resume_pct > quota_pause_pct or non-positive threshold in full config)
    // must be refused cleanly.
    let bad_hysteresis = owner
        .orchestration_run_config(&RunConfigParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            quota_pause_pct: Some(70.0),
            quota_resume_pct: Some(85.0),
            ..Default::default()
        })
        .await
        .expect_err("quota_resume_pct > quota_pause_pct must be refused");
    assert_eq!(remote_code(&bad_hysteresis), codes::REQUEST_INVALID_PARAMS);

    let bad_full = owner
        .orchestration_run_config(&RunConfigParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            config: Some(TeamworkConfig {
                stall_threshold_ms: 0,
                ..TeamworkConfig::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("non-positive stall_threshold_ms in config must be refused");
    assert_eq!(remote_code(&bad_full), codes::REQUEST_INVALID_PARAMS);

    // 2. Move run to running and dispatch two tasks: verify flat + unlisted + orchestration worktree parent.
    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("phase running");

    let task1 = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Task cleanup".to_owned(),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/one.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("task1")
        .task
        .expect("task1 row");
    let task2 = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Task cancel".to_owned(),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/two.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("task2")
        .task
        .expect("task2 row");

    let d1 = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: task1.id.clone(),
            kind: Some("orch-tw-v2".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch 1")
        .dispatch
        .expect("d1");
    let d1_sid = d1.session_id.clone().expect("d1 sid");
    let d1_ws = d1.workspace_id.clone().expect("d1 ws");

    // Flat (`parent_id: None`) AND unlisted (`unlisted: true`) so it does NOT appear in default sidebar list.
    let listed_default = owner
        .agent_list_with(&AgentListParams {
            workspace: None,
            include_archived: true,
            include_unlisted: false,
        })
        .await
        .expect("default agent list");
    assert!(
        !listed_default.sessions.iter().any(|s| s.id == d1_sid),
        "teamwork worker session must be hidden from default agent.list"
    );
    let listed_all = owner
        .agent_list_with(&AgentListParams {
            workspace: None,
            include_archived: true,
            include_unlisted: true,
        })
        .await
        .expect("all agent list");
    let d1_session = listed_all
        .sessions
        .iter()
        .find(|s| s.id == d1_sid)
        .expect("d1 session present when include_unlisted=true");
    assert!(d1_session.unlisted);
    assert!(d1_session.parent_id.is_none());

    // Worker worktree is linked to `ws_a` with `LinkOrigin::Orchestration`.
    let d1_ws_info = owner
        .workspace_show(&WorkspaceRef {
            workspace: d1_ws.clone(),
        })
        .await
        .expect("d1 ws info");
    assert_eq!(
        d1_ws_info
            .parent
            .as_ref()
            .map(|p| (p.id.as_str(), p.origin)),
        Some((ws_a.id.as_str(), LinkOrigin::Orchestration))
    );

    // Sending a message to the live worker dispatch wakes/delivers cleanly without failing.
    let wake_msg = owner
        .orchestration_message_send(&MessageSendParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            recipient: d1.id.clone(),
            body: "Please verify edge case before finishing".to_owned(),
            ..Default::default()
        })
        .await
        .expect("message_send to worker");
    assert_eq!(wake_msg.recipients, vec![d1.id.clone()]);

    // 3. `worker_done` automatically stops the settled worker session.
    owner
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some(d1.id.clone()),
            success: true,
            summary: Some("all done".to_owned()),
            ..Default::default()
        })
        .await
        .expect("worker_done d1");
    let stop_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match owner
            .call::<_, Value>("agent.show", &json!({ "session": d1_sid }))
            .await
        {
            Ok(show) if show["execution"]["state"] == json!("exited") => break,
            Err(err) if remote_code(&err) == codes::AGENT_NOT_FOUND => break,
            Ok(show) => {
                assert!(
                    tokio::time::Instant::now() < stop_deadline,
                    "worker_done must stop worker session: {show}"
                );
            }
            Err(err) => panic!("unexpected show d1 error: {err:?}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 4. Cancelling a run marks active worker dispatches cancelled and stops their sessions.
    let d2 = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: task2.id.clone(),
            kind: Some("orch-tw-v2".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch 2")
        .dispatch
        .expect("d2");
    let d2_sid = d2.session_id.clone().expect("d2 sid");

    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Cancelled,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("cancel run");

    let after_cancel = owner
        .orchestration_run_show(&RunRef {
            run: run.id.clone(),
        })
        .await
        .expect("show after cancel");
    let d2_after = after_cancel
        .dispatches
        .iter()
        .find(|d| d.id == d2.id)
        .expect("d2 row");
    assert_eq!(d2_after.status, DispatchStatus::Cancelled);

    let cancel_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match owner
            .call::<_, Value>("agent.show", &json!({ "session": d2_sid }))
            .await
        {
            Ok(show) if show["execution"]["state"] == json!("exited") => break,
            Err(err) if remote_code(&err) == codes::AGENT_NOT_FOUND => break,
            Ok(show) => {
                assert!(
                    tokio::time::Instant::now() < cancel_deadline,
                    "run cancel must stop active worker session: {show}"
                );
            }
            Err(err) => panic!("unexpected show d2 error: {err:?}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    std::fs::write(&gate_file, "done").expect("gate file");
    let _ = owner
        .call::<_, Value>(
            "agent.stop",
            &json!({ "session": session_b, "force": true }),
        )
        .await;
    drop(client_b);
    drop(owner);
    stop(running).await;
}

#[tokio::test]
async fn teamwork_bypass_auditor_start_failure_circuit_breaker_and_killed_exit() {
    use massorca_protocol::methods::orchestration::{GateType, RunRef, TeamworkConfig};

    let home = temp_home();
    let prof = profile(home.path(), "default");
    let log_dir = prof.dir().join("tw_fix_logs");
    let gate_file = prof.dir().join("tw_fix_gate.txt");
    let kinds_dir = prof.dir().join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    std::fs::create_dir_all(&log_dir).expect("log dir");

    let (program, args) = if cfg!(windows) {
        let ps_log = log_dir.to_string_lossy().replace('\'', "''");
        let ps_gate = gate_file.to_string_lossy().replace('\'', "''");
        let script = prof.dir().join("orch-bypass-tw.ps1");
        std::fs::write(
            &script,
            format!(
                "$sid = $env:MASSORCA_AGENT_SESSION\r\n\
                 $line = $sid + '|' + $env:MASSORCA_AGENT_TOKEN + '|' + ($args -join ' ')\r\n\
                 Set-Content -NoNewline -LiteralPath (Join-Path '{ps_log}' ($sid + '.txt')) $line\r\n\
                 while (-not (Test-Path -LiteralPath '{ps_gate}')) {{ Start-Sleep -Milliseconds 25 }}\r\n"
            ),
        )
        .expect("ps1 script");
        (
            json!(["powershell"]),
            json!(["-NoProfile", "-File", script.to_string_lossy()]),
        )
    } else {
        let script = prof.dir().join("orch-bypass-tw.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s|%s|%s' \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" \"$*\" > \"{}/$MASSORCA_AGENT_SESSION.txt\"\nwhile [ ! -f \"{}\" ]; do sleep 0.025; done\n",
                log_dir.to_string_lossy(),
                gate_file.to_string_lossy()
            ),
        )
        .expect("sh script");
        (json!(["sh"]), json!([script.to_string_lossy()]))
    };
    std::fs::write(
        kinds_dir.join("orch-bypass-tw.json"),
        json!({
            "id": "orch-bypass-tw",
            "name": "orch-bypass-tw",
            "program": program,
            "args": args,
            "prompt": { "mode": "argv" },
            "status": { "mechanism": "none" },
            "permission_modes": [
                { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] },
                { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] },
                { "id": "bypass-all", "label": "Bypass All", "args": ["--dangerously-skip-permissions"], "bypass": true }
            ],
            "default_permission_mode": "auto"
        })
        .to_string(),
    )
    .expect("bypass kind json");

    // A kind whose executable does not exist forces dispatch startup failures deterministically.
    std::fs::write(
        kinds_dir.join("orch-missing-bin.json"),
        json!({
            "id": "orch-missing-bin",
            "name": "orch-missing-bin",
            "program": [prof.dir().join("definitely-missing-agent-bin").to_string_lossy()],
            "prompt": { "mode": "argv" },
            "status": { "mechanism": "none" },
            "permission_modes": [
                { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] }
            ],
            "default_permission_mode": "auto"
        })
        .to_string(),
    )
    .expect("missing bin kind json");

    let repo = home.path().join("tw-fix-repo");
    super::workspaces::git_repo(&repo);
    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj = owner
        .project_add(&ProjectAddParams {
            path: repo.to_string_lossy().into_owned(),
            name: Some("tw-fix".to_owned()),
            kind: Some(ProjectKind::Git),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("proj");
    let ws = owner
        .workspace_create(&create_params(&proj.id, "ws-fix"))
        .await
        .expect("ws");

    // 1. Under an `auto` orchestrator, read-only `auditor` starts in `plan`.
    let orch_auto: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-bypass-tw", "workspace": ws.id, "permission_mode": "auto" }),
        )
        .await
        .expect("start auto orch");
    let orch_auto_sid = orch_auto["id"].as_str().expect("auto orch sid").to_owned();
    let run_auto = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("auto-auditor".to_owned()),
            workspace: Some(ws.id.clone()),
            session_id: Some(orch_auto_sid.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Balanced),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("run auto")
        .run
        .expect("run auto row");
    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run_auto.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("run auto running");
    let task_auto_audit = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_auto.id.clone()),
                ..Default::default()
            },
            title: "Audit auto".to_owned(),
            role: Some(OrchestrationRole::Auditor),
            ..Default::default()
        })
        .await
        .expect("task auto audit")
        .task
        .expect("task auto audit row");
    let disp_auto = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run_auto.id.clone()),
                ..Default::default()
            },
            task: task_auto_audit.id,
            kind: Some("orch-bypass-tw".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch auto auditor")
        .dispatch
        .expect("disp auto");
    let auto_auditor_sid = disp_auto.session_id.expect("auto auditor sid");
    let auto_auditor_show: Value = owner
        .call("agent.show", &json!({ "session": auto_auditor_sid }))
        .await
        .expect("show auto auditor");
    assert_eq!(auto_auditor_show["permission_mode"], json!("plan"));

    // 2. Under a `bypass-all` orchestrator, read-only `auditor` inherits bypass mode with the read-only banner.
    let ws_bypass = owner
        .workspace_create(&create_params(&proj.id, "ws-bypass"))
        .await
        .expect("ws bypass");
    let orch_bypass: Value = owner
        .call(
            "agent.start",
            &json!({ "kind": "orch-bypass-tw", "workspace": ws_bypass.id, "permission_mode": "bypass-all" }),
        )
        .await
        .expect("start bypass orch");
    let orch_bypass_sid = orch_bypass["id"]
        .as_str()
        .expect("bypass orch sid")
        .to_owned();
    let run_bypass = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("bypass-auditor".to_owned()),
            workspace: Some(ws_bypass.id.clone()),
            session_id: Some(orch_bypass_sid.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Balanced),
            config: Some(TeamworkConfig {
                auto_dispatch: false,
                ..Default::default()
            }),
            auto_dispatch: Some(false),
            ..Default::default()
        })
        .await
        .expect("run bypass")
        .run
        .expect("run bypass row");
    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run_bypass.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("run bypass running");
    let task_bypass_audit = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_bypass.id.clone()),
                ..Default::default()
            },
            title: "Audit bypass".to_owned(),
            role: Some(OrchestrationRole::Auditor),
            ..Default::default()
        })
        .await
        .expect("task bypass audit")
        .task
        .expect("task bypass audit row");
    let disp_bypass = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run_bypass.id.clone()),
                ..Default::default()
            },
            task: task_bypass_audit.id,
            kind: Some("orch-bypass-tw".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch bypass auditor")
        .dispatch
        .expect("disp bypass");
    let bypass_auditor_sid = disp_bypass.session_id.expect("bypass auditor sid");
    let bypass_auditor_show: Value = owner
        .call("agent.show", &json!({ "session": bypass_auditor_sid }))
        .await
        .expect("show bypass auditor");
    assert_eq!(bypass_auditor_show["read_only"], json!(true));
    assert_eq!(bypass_auditor_show["permission_mode"], json!("bypass-all"));
    let prompt_text =
        std::fs::read_to_string(&disp_bypass.prompt_path).expect("read auditor PROMPT.md");
    assert!(
        prompt_text.contains(massorca_core_agents::sessions::READ_ONLY_DELEGATION_INSTRUCTION),
        "expected read-only banner in PROMPT.md: {prompt_text}"
    );

    // 3. Three consecutive startup failures trip the circuit breaker and open an escalation gate.
    let task_fail = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_bypass.id.clone()),
                ..Default::default()
            },
            title: "Missing bin worker".to_owned(),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/missing.rs".to_owned()],
            max_attempts: Some(3),
            ..Default::default()
        })
        .await
        .expect("task fail")
        .task
        .expect("task fail row");
    for expected_attempt in 1..=3_u32 {
        let _ = owner
            .orchestration_dispatch(&DispatchParams {
                selector: RunSelector {
                    run: Some(run_bypass.id.clone()),
                    ..Default::default()
                },
                task: task_fail.id.clone(),
                kind: Some("orch-missing-bin".to_owned()),
                ..Default::default()
            })
            .await
            .expect_err("missing binary must fail dispatch");
        let show = owner
            .orchestration_run_show(&RunRef {
                run: run_bypass.id.clone(),
            })
            .await
            .expect("show after failure");
        let row = show
            .tasks
            .iter()
            .find(|t| t.id == task_fail.id)
            .expect("task fail in show");
        assert_eq!(row.attempt_count, expected_attempt);
        if expected_attempt == 3 {
            assert!(row.circuit_broken);
            assert_eq!(row.status, RunTaskStatus::Blocked);
            assert!(
                show.gates
                    .iter()
                    .any(|g| g.gate_type == GateType::Escalation
                        && g.task_id.as_deref() == Some(task_fail.id.as_str())),
                "expected escalation gate after 3 startup failures: {:?}",
                show.gates
            );
        }
    }

    // 4. Stopping/killing a live worker dispatch settles it as `failed`, never `completed`.
    let task_kill = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run_bypass.id.clone()),
                ..Default::default()
            },
            title: "Killed worker".to_owned(),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["src/killed.rs".to_owned()],
            ..Default::default()
        })
        .await
        .expect("task kill")
        .task
        .expect("task kill row");
    let disp_kill = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run_bypass.id.clone()),
                ..Default::default()
            },
            task: task_kill.id.clone(),
            kind: Some("orch-bypass-tw".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch kill worker")
        .dispatch
        .expect("disp kill");
    let kill_sid = disp_kill.session_id.expect("kill worker sid");
    let _ = owner
        .call::<_, Value>("agent.stop", &json!({ "session": kill_sid, "force": true }))
        .await
        .expect("stop worker");
    let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let show = owner
            .orchestration_run_show(&RunRef {
                run: run_bypass.id.clone(),
            })
            .await
            .expect("show after kill");
        let row = show
            .dispatches
            .iter()
            .find(|d| d.id == disp_kill.id)
            .expect("disp kill row");
        if matches!(
            row.status,
            DispatchStatus::Failed | DispatchStatus::Completed
        ) {
            assert_eq!(
                row.status,
                DispatchStatus::Failed,
                "killed worker must never settle as completed"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < kill_deadline,
            "supervisor did not settle killed worker dispatch in time: {row:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    std::fs::write(&gate_file, "done").expect("gate file");
    for sid in [
        orch_auto_sid,
        orch_bypass_sid,
        auto_auditor_sid,
        bypass_auditor_sid,
    ] {
        let _ = owner
            .call::<_, Value>("agent.stop", &json!({ "session": sid, "force": true }))
            .await;
    }
    drop(owner);
    stop(running).await;
}

#[tokio::test]
async fn teamwork_obs2_and_run1_incidents_regression() {
    use massorca_protocol::methods::orchestration::{
        IntegrityMode, MessageListParams, MessageSendParams, OrchestrationMode, RunPhase,
        RunPhaseParams, RunRef, TeamworkConfig,
    };

    let home = temp_home();
    let prof = profile(home.path(), "default");
    let gate_file = prof.dir().join("tw_m2_gate.txt");
    let kinds_dir = prof.dir().join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");

    let (program, args) = if cfg!(windows) {
        let ps_gate = gate_file.to_string_lossy().replace('\'', "''");
        let script = prof.dir().join("orch-m2-agent.ps1");
        std::fs::write(
            &script,
            format!("while (-not (Test-Path -LiteralPath '{ps_gate}')) {{ Start-Sleep -Milliseconds 25 }}\r\n"),
        )
        .expect("ps1 script");
        (
            json!(["powershell"]),
            json!(["-NoProfile", "-File", script.to_string_lossy()]),
        )
    } else {
        let script = prof.dir().join("orch-m2-agent.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nwhile [ ! -f \"{}\" ]; do sleep 0.025; done\n",
                gate_file.to_string_lossy()
            ),
        )
        .expect("sh script");
        (json!(["sh"]), json!([script.to_string_lossy()]))
    };

    // Queue-capable kind (`env_command`) so orchestrator wakeups land in `queued_prompts`.
    std::fs::write(
        kinds_dir.join("orch-m2-queue.json"),
        json!({
            "id": "orch-m2-queue",
            "name": "orch-m2-queue",
            "program": program,
            "args": args,
            "prompt": { "mode": "argv" },
            "status": { "mechanism": "env-command" }
        })
        .to_string(),
    )
    .expect("queue kind json");

    let repo_dir = home.path().join("m2-repo");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    let run_git = |dir: &std::path::Path, git_args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(git_args)
            .current_dir(dir)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed in {}: {}",
            git_args,
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    run_git(&repo_dir, &["init", "-b", "main"]);
    run_git(&repo_dir, &["config", "user.email", "test@example.com"]);
    run_git(&repo_dir, &["config", "user.name", "Test"]);
    std::fs::write(repo_dir.join("README.md"), "initial\n").expect("readme");
    run_git(&repo_dir, &["add", "README.md"]);
    run_git(&repo_dir, &["commit", "-m", "initial commit"]);

    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let project = owner
        .project_add(&ProjectAddParams {
            path: repo_dir.to_string_lossy().into_owned(),
            name: Some("m2-repo".to_owned()),
            kind: Some(ProjectKind::Git),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("project add");
    let base_ws = owner
        .workspace_create(&create_params(&project.id, "base"))
        .await
        .expect("base ws");

    // Start a live queue-capable orchestrator session bound to the run.
    let orch_started: Value = owner
        .call(
            "agent.start",
            &json!({
                "workspace": base_ws.id,
                "kind": "orch-m2-queue",
                "prompt": "orchestrator"
            }),
        )
        .await
        .expect("start orchestrator");
    let orch_sid = orch_started["id"].as_str().expect("orch sid").to_owned();

    // Verification command succeeds ONLY when `verified.flag` exists in the integration worktree.
    #[cfg(windows)]
    let verify_cmd =
        "if exist verified.flag (exit /B 0) else (echo MISSING_VERIFIED_FLAG 1>&2 & exit /B 3)";
    #[cfg(not(windows))]
    let verify_cmd = "test -f verified.flag || { echo MISSING_VERIFIED_FLAG >&2; exit 3; }";

    let run = owner
        .orchestration_run_create(&RunCreateParams {
            title: Some("M2 regression run".to_owned()),
            terminal: None,
            session_id: Some(orch_sid.clone()),
            project: Some(project.id.clone()),
            workspace: Some(base_ws.id.clone()),
            mode: Some(OrchestrationMode::Teamwork),
            integrity_mode: Some(IntegrityMode::Fast),
            config: Some(TeamworkConfig {
                max_parallel: 2,
                verification_command: Some(verify_cmd.to_owned()),
                auto_dispatch: false,
                ..Default::default()
            }),
            auto_dispatch: Some(false),
            request_id: None,
        })
        .await
        .expect("create run")
        .run
        .expect("run row");
    owner
        .orchestration_run_phase(&RunPhaseParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            phase: RunPhase::Running,
            pause_reason: None,
            request_id: None,
        })
        .await
        .expect("set running");

    let task = owner
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            title: "Implement feature with verification".to_owned(),
            body: Some("Add work.txt and verified.flag".to_owned()),
            role: Some(OrchestrationRole::Worker),
            owned_paths: vec!["work.txt".to_owned(), "verified.flag".to_owned()],
            max_attempts: Some(3),
            ..Default::default()
        })
        .await
        .expect("create task")
        .task
        .expect("task row");

    // --- Attempt 1: commit WITHOUT verified.flag so verification fails ---
    let d1 = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: task.id.clone(),
            kind: Some("orch-m2-queue".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch attempt 1")
        .dispatch
        .expect("d1");
    let d1_sid = d1.session_id.clone().expect("d1 sid");
    let d1_ws_id = d1.workspace_id.clone().expect("d1 ws");
    let d1_branch = d1.branch.clone().expect("d1 branch");
    let d1_ws = owner
        .workspace_show(&WorkspaceRef {
            workspace: d1_ws_id.clone(),
        })
        .await
        .expect("d1 ws show");
    let d1_dir = std::path::PathBuf::from(&d1_ws.path);
    std::fs::write(d1_dir.join("work.txt"), "attempt 1\n").expect("write work.txt");
    run_git(&d1_dir, &["add", "work.txt"]);
    run_git(&d1_dir, &["commit", "-m", "feat: attempt 1"]);

    // Send a directive message to d1 so we can verify auto-ack on worker_done + internal queue delivery.
    owner
        .orchestration_message_send(&MessageSendParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            recipient: d1.id.clone(),
            body: "Check verification flag".to_owned(),
            ..Default::default()
        })
        .await
        .expect("send directive to d1");

    // Report worker_done(success = true) on d1. Because d1 is a writing worker requiring integration,
    // worker_done must NOT emit a premature `completed` wakeup before integration/verification settles.
    owner
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some(d1.id.clone()),
            success: true,
            summary: Some("attempt 1 finished".to_owned()),
            ..Default::default()
        })
        .await
        .expect("worker_done d1");

    // Wait for supervisor to attempt merge + fail verification and settle d1 as Failed (attempt 1).
    let fail_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let show = owner
            .orchestration_run_show(&RunRef {
                run: run.id.clone(),
            })
            .await
            .expect("show after d1");
        let d1_row = show
            .dispatches
            .iter()
            .find(|d| d.id == d1.id)
            .expect("d1 in show");
        if d1_row.status == DispatchStatus::Failed {
            assert!(
                d1_row
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("MISSING_VERIFIED_FLAG")),
                "expected verification stderr in d1 error: {:?}",
                d1_row.error
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < fail_deadline,
            "supervisor did not fail d1 verification in time: phase={:?} tasks={:?} d1={d1_row:?}",
            show.run.phase,
            show.tasks
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Verify Obs 5B: d1's unread message was auto-acked.
    let d1_unread = owner
        .orchestration_message_list(&MessageListParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            recipient: Some(d1.id.clone()),
            unread_only: true,
            ..Default::default()
        })
        .await
        .expect("list d1 unread");
    assert!(
        d1_unread.messages.is_empty(),
        "expected d1 unread messages to be auto-acked, got: {:?}",
        d1_unread.messages
    );

    // Verify Obs 2 & Obs 5A: orchestrator queued prompt has `internal == true`, is hidden from
    // `agent.queue.list`, and contains ONLY the authoritative `failed (attempt 1)` wakeup (never `completed`).
    let visible_queue: Value = owner
        .call("agent.queue.list", &json!({ "session": orch_sid }))
        .await
        .expect("queue list");
    assert_eq!(
        visible_queue["items"].as_array().map(Vec::len),
        Some(0),
        "Teamwork internal wakeups must stay hidden from user-visible agent.queue.list: {visible_queue}"
    );
    {
        let store = Store::open(prof.store_path()).expect("open store");
        let queued = store
            .list_queued_prompts(&orch_sid)
            .expect("list queued prompts");
        assert!(
            !queued.is_empty(),
            "expected internal wakeup queued on orchestrator session"
        );
        assert!(
            queued.iter().all(|row| row.internal),
            "all Teamwork wakeups must have internal == true: {queued:?}"
        );
        let combined: String = queued
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            combined.contains("failed (attempt 1)"),
            "expected authoritative failed (attempt 1) wakeup: {combined}"
        );
        assert!(
            !combined.contains("worker_done (completed)"),
            "must NOT emit contradictory premature completed wakeup before verification: {combined}"
        );
    }

    // --- Attempt 2: verify Obs 5C retry context in PROMPT.md, commit fix, verify Obs 5D + 5E ---
    let d2 = owner
        .orchestration_dispatch(&DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: task.id.clone(),
            kind: Some("orch-m2-queue".to_owned()),
            ..Default::default()
        })
        .await
        .expect("dispatch attempt 2")
        .dispatch
        .expect("d2");
    let d2_sid = d2.session_id.clone().expect("d2 sid");
    let d2_ws_id = d2.workspace_id.clone().expect("d2 ws");
    let d2_branch = d2.branch.clone().expect("d2 branch");

    let d2_prompt = std::fs::read_to_string(&d2.prompt_path).expect("read d2 PROMPT.md");
    assert!(
        d2_prompt.contains("## Prior Attempt Failure Context"),
        "retry PROMPT.md must include prior attempt failure section: {d2_prompt}"
    );
    assert!(
        d2_prompt.contains("MISSING_VERIFIED_FLAG"),
        "retry PROMPT.md must include prior failure error excerpt: {d2_prompt}"
    );
    assert!(
        d2_prompt.contains(&d1_branch),
        "retry PROMPT.md must include prior preserved branch `{d1_branch}`: {d2_prompt}"
    );

    let d2_ws = owner
        .workspace_show(&WorkspaceRef {
            workspace: d2_ws_id.clone(),
        })
        .await
        .expect("d2 ws show");
    let d2_dir = std::path::PathBuf::from(&d2_ws.path);
    std::fs::write(d2_dir.join("work.txt"), "attempt 2 fixed\n").expect("write work.txt");
    std::fs::write(d2_dir.join("verified.flag"), "ok\n").expect("write verified.flag");
    run_git(&d2_dir, &["add", "work.txt", "verified.flag"]);
    run_git(
        &d2_dir,
        &["commit", "-m", "feat: attempt 2 with verified flag"],
    );

    owner
        .orchestration_worker_done(&WorkerDoneParams {
            dispatch_id: Some(d2.id.clone()),
            success: true,
            summary: Some("attempt 2 fixed".to_owned()),
            ..Default::default()
        })
        .await
        .expect("worker_done d2");

    // Wait for supervisor to merge d2, pass verification, sweep d2 + d1 worktrees/branches, and complete the run.
    let done_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let integration_ws_id = loop {
        let show = owner
            .orchestration_run_show(&RunRef {
                run: run.id.clone(),
            })
            .await
            .expect("show after d2");
        if show.run.phase == Some(RunPhase::Completed) {
            break show
                .run
                .integration_workspace_id
                .clone()
                .expect("integration ws id");
        }
        assert!(
            tokio::time::Instant::now() < done_deadline,
            "run did not complete after d2 merge: {:?}",
            show.run.phase
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    // Verify Obs 5D: both merged worker branch (d2) and failed-attempt branch (d1) are deleted,
    // both temporary worker workspaces are removed, while integration worktree & branch remain intact.
    let branches = run_git(&repo_dir, &["branch", "--list"]);
    assert!(
        !branches.contains(&d2_branch),
        "merged worker branch `{d2_branch}` must be deleted against integration_dir: {branches}"
    );
    assert!(
        !branches.contains(&d1_branch),
        "failed-attempt branch `{d1_branch}` must be swept on clean retry merge: {branches}"
    );
    let integration_branch = owner
        .orchestration_run_show(&RunRef {
            run: run.id.clone(),
        })
        .await
        .expect("final show")
        .run
        .integration_branch
        .expect("integration branch");
    assert!(
        branches.contains(&integration_branch),
        "integration branch `{integration_branch}` must be preserved: {branches}"
    );
    assert!(
        owner
            .workspace_show(&WorkspaceRef {
                workspace: d2_ws_id,
            })
            .await
            .is_err(),
        "d2 worker workspace must be removed"
    );
    assert!(
        owner
            .workspace_show(&WorkspaceRef {
                workspace: d1_ws_id,
            })
            .await
            .is_err(),
        "d1 failed-attempt worktree must be swept"
    );
    assert!(
        owner
            .workspace_show(&WorkspaceRef {
                workspace: integration_ws_id.clone(),
            })
            .await
            .is_ok(),
        "integration workspace must be preserved"
    );

    // Verify Obs 5E: exited worker sessions were reparented before workspace deletion so `agent.show` succeeds.
    for (label, sid) in [("d1", &d1_sid), ("d2", &d2_sid)] {
        let shown: Value = owner
            .call("agent.show", &json!({ "session": sid }))
            .await
            .unwrap_or_else(|e| panic!("agent.show must succeed for {label} after cleanup: {e:?}"));
        assert_eq!(
            shown["workspace_id"].as_str(),
            Some(integration_ws_id.as_str()),
            "{label} session should be reparented to integration workspace"
        );
    }

    // Verify Obs 5B & Obs 2 terminal cleanup: unread_messages == 0 and internal Teamwork wakeups purged.
    let final_show = owner
        .orchestration_run_show(&RunRef {
            run: run.id.clone(),
        })
        .await
        .expect("final run_show");
    assert_eq!(
        final_show.unread_messages, 0,
        "completed run must report 0 unread_messages"
    );
    {
        let store = Store::open(prof.store_path()).expect("open store");
        let remaining_queued = store
            .list_queued_prompts(&orch_sid)
            .expect("list queued after completion");
        assert!(
            remaining_queued.is_empty(),
            "queued internal [Teamwork notices must be purged when run completes: {remaining_queued:?}"
        );
        assert_eq!(
            store
                .orchestration_unread_count(&run.id, None)
                .expect("db unread count"),
            0,
            "all run messages must be auto-acked when run completes"
        );
    }

    std::fs::write(&gate_file, "done").expect("gate file");
    let _ = owner
        .call::<_, Value>("agent.stop", &json!({ "session": orch_sid, "force": true }))
        .await;
    drop(owner);
    stop(running).await;
}
