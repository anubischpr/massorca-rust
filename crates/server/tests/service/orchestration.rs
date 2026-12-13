//! Orchestration over the wire (decision 0190): the capability, values a CLI cannot send (an unknown status or scope, a
//! blank request id), and that a refused mutation records no receipt.

use std::time::Duration;

use massorca_client::{Client, ClientError};
use massorca_core_store::{OrchestrationChange, OrchestrationDispatchRow, Store, now_ms};
use massorca_protocol::methods::agents::RunAuth;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_ORCHESTRATION_CHANGED};
use massorca_protocol::methods::orchestration::{
    self, ArtifactKind, ArtifactList, ArtifactListParams, ArtifactMutation, ArtifactReadParams,
    ArtifactWriteParams, AskParams, AskResult, DispatchStatus, GateCreateParams, GateList,
    GateListParams, GateMutation, GateResolveParams, GateStatus, GateType, IntegrityMode,
    MessageAckParams, MessageKind, MessageList, MessageListParams, MessageSendParams,
    MessageSendResult, MilestoneCreateParams, MilestoneList, MilestoneListParams,
    MilestoneMutation, MilestoneStatus, MilestoneUpdateParams, OrchestrationMode,
    OrchestrationRole, OrchestrationRun, RequestReceipt, RequestShowParams, RequestState,
    ResetParams, ResetScope, RunArtifact, RunCreateParams, RunCurrentParams, RunDetails, RunList,
    RunMutation, RunPhase, RunPhaseParams, RunRef, RunSelector, RunTaskCreateParams, RunTaskList,
    RunTaskListParams, RunTaskMutation, RunTaskStatus, RunTaskUpdateParams, RunUseParams,
    WorkerDoneParams, WorkerDoneResult,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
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
    let run_b_id = run_b.run.expect("run b").id;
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
