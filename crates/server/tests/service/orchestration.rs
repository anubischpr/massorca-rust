//! Orchestration over the wire (decision 0190): the capability, values a CLI cannot send (an unknown status or scope, a
//! blank request id), and that a refused mutation records no receipt.

use std::time::Duration;

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::agents::RunAuth;
use massorca_protocol::methods::orchestration::{
    self, OrchestrationRun, RequestReceipt, RequestShowParams, RequestState, ResetParams,
    ResetScope, RunCreateParams, RunCurrentParams, RunDetails, RunList, RunMutation, RunRef,
    RunSelector, RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation,
    RunTaskStatus, RunTaskUpdateParams, RunUseParams,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::{capabilities, codes};
use serde_json::{Value, json};

use super::common::{client_options, connect, profile, remote_code, start, stop, temp_home};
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
