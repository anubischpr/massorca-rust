//! Gate M2 black-box CLI integration tests:
//! 1. 3 parallel writing worktrees with zero collisions + path-overlap refusal.
//! 2. Read-only `plan` lock on `explorer`/`auditor` + `agent mode` refusal when switching to a writing mode.
//! 3. Orchestrator rotation (`orchestration rotate`) repeated twice (`rotation-1`, `rotation-2`) while 2 workers stay alive uninterrupted + `handoff` artifacts.
//! 4. 3-strike circuit breaker -> `escalation` gate auto-opened after 3 failed attempts, then unblocked via `gate-resolve --status resolved --decision retry` and re-dispatched.
//! 5. 32 KiB task prompt through a Windows `.cmd`-shimmed `fake_agent` via `< 512` byte pointer prompt + `PROMPT.md`.
//! 6. `dispatch` refusal (`orchestration.invalid_transition`) when the run is `paused` or when the target task is already `dispatched` or `completed`.
//!
//! Also covers `--dry-run`, `--preview-preamble`, and `dispatch-list` (JSON and text output).

mod harness;
mod orchestration_support;

use std::fs;
use std::path::PathBuf;

use harness::{Sandbox, eventually, git_repo, single_document, with_json};
use orchestration_support::*;
use serde_json::{Value, json};

const UNTIL_SECS: &str = "60";
const MAX_POINTER_PROMPT_BYTES: usize = 512;

fn setup_sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.set_env(
        "FAKE_AGENT_SHOW_ENV",
        "MASSORCA_AGENT_SESSION,MASSORCA_AGENT_TOKEN,MASSORCA_RUN_ID,MASSORCA_TASK_ID,MASSORCA_DISPATCH_ID,MASSORCA_ROLE",
    );
    sandbox.prepare_profile("default");
    let kinds_dir = sandbox.profile_dir("default").join("agents").join("kinds");
    fs::create_dir_all(&kinds_dir).expect("create kinds directory");

    let status = json!({
        "mechanism": "env-command",
        "events": {
            "start": "idle",
            "prompt": "working",
            "ask": "waiting",
            "stop": "done",
            "fail": "done:failure"
        },
        "result_field": "result"
    });
    let modes = json!([
        { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] },
        { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] }
    ]);

    let fake_exe = env!("CARGO_BIN_EXE_massorca-fake-agent");
    let fake_kind = json!({
        "id": "fake",
        "name": "Fake Teamwork Agent",
        "program": [fake_exe],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "status": status,
        "permission_modes": modes,
        "default_permission_mode": "auto"
    });
    fs::write(kinds_dir.join("fake.json"), fake_kind.to_string()).expect("write fake kind");

    let shims_dir = sandbox.profile_dir("default").join("shims");
    fs::create_dir_all(&shims_dir).expect("create shims directory");
    let shim_program = if cfg!(windows) {
        let cmd_path = shims_dir.join("fake-teamwork.cmd");
        let body = format!("@echo off\r\n\"{fake_exe}\" %*\r\n");
        fs::write(&cmd_path, body).expect("write .cmd shim");
        cmd_path
    } else {
        let sh_path = shims_dir.join("fake-teamwork.sh");
        let body = format!("#!/bin/sh\nexec \"{fake_exe}\" \"$@\"\n");
        fs::write(&sh_path, body).expect("write .sh shim");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&sh_path).expect("sh meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&sh_path, perms).expect("chmod +x");
        }
        sh_path
    };

    let fake_cmd_kind = json!({
        "id": "fake-cmd",
        "name": "Fake Shimmed Teamwork Agent",
        "program": [shim_program.to_string_lossy()],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "status": status,
        "permission_modes": modes,
        "default_permission_mode": "auto"
    });
    fs::write(kinds_dir.join("fake-cmd.json"), fake_cmd_kind.to_string())
        .expect("write fake-cmd kind");

    sandbox
}

fn setup_git_workspace(sandbox: &Sandbox, name: &str) -> String {
    let repo = sandbox.home().join(name);
    git_repo(&repo);
    let ws_root = sandbox.home().join("ws");
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            repo.to_str().expect("utf8 repo"),
            "--workspaces-root",
            ws_root.to_str().expect("utf8 ws root"),
        ],
    );
    let ws = sandbox.json_ok("default", &["workspace", "create", name, "main"]);
    id_of(&ws)
}

fn cli_error(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure();
    let doc = single_document(&outcome);
    assert_eq!(doc["ok"], false, "{doc}");
    doc["error"].clone()
}

fn screen_text(sandbox: &Sandbox, terminal: &str) -> String {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| lines.iter().filter_map(Value::as_str).collect::<String>())
        .unwrap_or_default()
}

fn shown_value(text: &str, name: &str) -> Option<String> {
    let marker = format!("value {name} [");
    let start = text.find(&marker)? + marker.len();
    let end = text[start..].find(']')? + start;
    Some(text[start..end].to_owned())
}

fn wait_until(sandbox: &Sandbox, session: &str, state: &str) -> Value {
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            session,
            "--until",
            state,
            "--timeout",
            UNTIL_SECS,
        ],
    )
}

#[test]
fn gate_m2_parallel_worktrees_plan_lock_rotation_circuit_breaker_and_cmd_shim() {
    let sandbox = setup_sandbox();
    let base_ws_id = setup_git_workspace(&sandbox, "tw-m2-repo");

    // Start an initial Orchestrator session in the base workspace and create a teamwork Run bound to it.
    let orch_started = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", &base_ws_id],
    );
    let orch_sid = id_of(&orch_started);
    let orch_term = orch_started["terminal_id"]
        .as_str()
        .expect("orch terminal")
        .to_owned();
    let orch_token = eventually("initial orchestrator token", || {
        let text = screen_text(&sandbox, &orch_term);
        shown_value(&text, "MASSORCA_AGENT_TOKEN")
    });
    wait_until(&sandbox, &orch_sid, "idle");

    let mut create_cmd = sandbox.command("default");
    let create_args = with_json(&[
        "orchestration",
        "run-create",
        "--title",
        "gate-m2",
        "--mode",
        "teamwork",
        "--no-auto-dispatch",
        "--workspace",
        &base_ws_id,
    ]);
    create_cmd
        .env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &orch_sid)
        .env("MASSORCA_AGENT_TOKEN", &orch_token)
        .args(&create_args);
    let created_doc = single_document(
        &sandbox
            .run_prepared("default", &create_args, &mut create_cmd)
            .success(),
    );
    let run_id = id_of(&created_doc["result"]["run"]);

    // Move run to `running` phase.
    outside(
        &sandbox,
        &[
            "orchestration",
            "run-phase",
            "--run",
            &run_id,
            "--phase",
            "running",
        ],
    );

    // Create 3 disjoint writing tasks, 1 overlapping task, 2 read-only tasks (explorer + auditor),
    // 1 flaky task for 3-strike circuit breaker, and 1 task with a 32 KiB body.
    let make_task = |title: &str, role: &str, paths: &[&str], body: Option<&str>| -> String {
        let mut args = vec![
            "orchestration",
            "task-create",
            "--run",
            &run_id,
            "--role",
            role,
        ];
        for p in paths {
            args.push("--owned-path");
            args.push(p);
        }
        if let Some(b) = body {
            args.push("--body");
            args.push(b);
        }
        args.push(title);
        let res = outside(&sandbox, &args);
        id_of(&res["task"])
    };

    let t1 = make_task("Module A", "worker", &["crates/a"], Some("Implement A"));
    let t2 = make_task("Module B", "worker", &["crates/b"], Some("Implement B"));
    let t3 = make_task("Module C", "worker", &["crates/c"], Some("Implement C"));
    let t_overlap = make_task(
        "Overlap A",
        "worker",
        &["crates/a/sub.rs"],
        Some("Overlaps crates/a"),
    );
    let t_explorer = make_task(
        "Explore repo",
        "explorer",
        &[],
        Some("Inspect architecture"),
    );
    let t_auditor = make_task("Audit milestone", "auditor", &[], Some("Audit M2"));
    let t_flaky = make_task(
        "Flaky task",
        "worker",
        &["crates/flaky"],
        Some("Simulates 3 failures"),
    );

    let big_body = format!("{}\nMARKER_32K_END", "x".repeat(32 * 1024));
    let t_big = {
        use massorca_client::{Client, ConnectOptions};
        use massorca_profile::Profile;
        use massorca_protocol::PeerInfo;
        use massorca_protocol::methods::orchestration::{
            OrchestrationRole, RunSelector, RunTaskCreateParams,
        };
        let profile = Profile::resolve_with(
            Some(sandbox.home().to_path_buf()),
            Some("default".to_owned()),
            |_| None,
        )
        .expect("resolve profile");
        let created = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime")
            .block_on(async {
                let client = Client::connect(
                    &profile,
                    ConnectOptions::new(PeerInfo {
                        name: "orchestration-workers-test".to_owned(),
                        version: "0.0.0-test".to_owned(),
                    }),
                )
                .await
                .expect("connect to service");
                client
                    .orchestration_task_create(&RunTaskCreateParams {
                        selector: RunSelector {
                            run: Some(run_id.clone()),
                            ..Default::default()
                        },
                        title: "Large 32KiB prompt task".to_owned(),
                        body: Some(big_body.clone()),
                        role: Some(OrchestrationRole::Worker),
                        owned_paths: vec!["crates/big".to_owned()],
                        ..Default::default()
                    })
                    .await
                    .expect("create 32KiB task")
            });
        created.task.expect("32KiB task").id
    };

    // -------------------------------------------------------------------------
    // Check 0: `--dry-run` and `--preview-preamble` (JSON + text) without mutations
    // -------------------------------------------------------------------------
    let preview_json = outside(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_big,
            "--kind",
            "fake-cmd",
            "--dry-run",
            "--preview-preamble",
        ],
    );
    assert_eq!(preview_json["dry_run"], true);
    assert!(preview_json.get("dispatch").is_none(), "{preview_json}");
    let preview = &preview_json["preview"];
    let pointer = preview["pointer_prompt"].as_str().expect("pointer_prompt");
    assert!(
        pointer.len() < MAX_POINTER_PROMPT_BYTES,
        "pointer prompt must be < {MAX_POINTER_PROMPT_BYTES} bytes, got {}",
        pointer.len()
    );
    assert!(!pointer.contains(['\r', '\n', '\0']));
    let full_prompt = preview["full_prompt"].as_str().expect("full_prompt");
    assert!(full_prompt.len() >= 32 * 1024);
    assert!(full_prompt.contains("MARKER_32K_END"));

    let preview_text_assert = text_run(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t1,
            "--kind",
            "fake",
            "--dry-run",
            "--preview-preamble",
        ],
    )
    .success();
    let preview_text = harness::stdout_text(&preview_text_assert);
    assert!(preview_text.contains("dry-run dispatch"), "{preview_text}");
    assert!(preview_text.contains("pointer prompt ("), "{preview_text}");
    assert!(preview_text.contains("--- PROMPT.md ---"), "{preview_text}");
    assert!(preview_text.contains("Implement A"), "{preview_text}");

    let before_dispatches = outside(
        &sandbox,
        &["orchestration", "dispatch-list", "--run", &run_id],
    );
    assert_eq!(count(&before_dispatches, "dispatches"), Some(0));

    // -------------------------------------------------------------------------
    // Check 1: 3 parallel writing worktrees with zero collisions + path-overlap refusal
    // -------------------------------------------------------------------------
    let mut writer_dispatches = Vec::new();
    for (task_id, file_name) in [(&t1, "mod_a.txt"), (&t2, "mod_b.txt"), (&t3, "mod_c.txt")] {
        let res = outside(
            &sandbox,
            &[
                "orchestration",
                "dispatch",
                "--run",
                &run_id,
                "--task",
                task_id,
                "--kind",
                "fake",
            ],
        );
        let disp = res["dispatch"].clone();
        let sid = disp["session_id"].as_str().expect("worker sid").to_owned();
        let ws_id = disp["workspace_id"]
            .as_str()
            .expect("worker workspace")
            .to_owned();
        let branch = disp["branch"].as_str().expect("worker branch").to_owned();
        assert_ne!(ws_id, base_ws_id);
        assert!(
            branch.starts_with("teamwork/"),
            "unexpected branch: {branch}"
        );
        wait_until(&sandbox, &sid, "done");
        // Write and commit one distinct file inside each isolated worktree to prove zero collisions.
        sandbox.json_ok(
            "default",
            &["agent", "prompt", &sid, &format!("write:{file_name}")],
        );
        let session_info = sandbox.json_ok("default", &["agent", "status", &sid]);
        let term_id = session_info["terminal_id"]
            .as_str()
            .expect("worker terminal")
            .to_owned();
        eventually(&format!("committed {file_name}"), || {
            let text = screen_text(&sandbox, &term_id);
            text.contains(&format!("committed {file_name}"))
                .then_some(())
        });
        writer_dispatches.push((disp, sid, ws_id, branch, file_name));
    }

    // All 3 worktrees and branches are distinct, and each file exists ONLY in its own worktree.
    let ws_ids: std::collections::BTreeSet<&str> = writer_dispatches
        .iter()
        .map(|(_, _, ws, _, _)| ws.as_str())
        .collect();
    let branches: std::collections::BTreeSet<&str> = writer_dispatches
        .iter()
        .map(|(_, _, _, br, _)| br.as_str())
        .collect();
    assert_eq!(ws_ids.len(), 3, "expected 3 distinct worktrees");
    assert_eq!(branches.len(), 3, "expected 3 distinct branches");
    for (idx, (_, _, ws_id, _, own_file)) in writer_dispatches.iter().enumerate() {
        let ws_info = sandbox.json_ok("default", &["workspace", "show", ws_id]);
        let ws_path = PathBuf::from(ws_info["path"].as_str().expect("ws path"));
        assert!(ws_path.join(own_file).is_file(), "missing {own_file}");
        for (other_idx, (_, _, _, _, other_file)) in writer_dispatches.iter().enumerate() {
            if idx != other_idx {
                assert!(
                    !ws_path.join(other_file).exists(),
                    "unexpected collision of {other_file} in worktree {ws_id}"
                );
            }
        }
    }

    // Overlapping path against live writer `t1` (`crates/a`) is refused with `orchestration.path_overlap`.
    let overlap_err = cli_error(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_overlap,
            "--kind",
            "fake",
        ],
    );
    assert_eq!(
        overlap_err["code"], "orchestration.path_overlap",
        "{overlap_err}"
    );

    // -------------------------------------------------------------------------
    // Check 2: Read-only `plan` lock on `explorer` & `auditor` + `agent mode` refusal
    // -------------------------------------------------------------------------
    let mut ro_sids = Vec::new();
    for (task_id, role_name) in [(&t_explorer, "explorer"), (&t_auditor, "auditor")] {
        let ro_res = outside(
            &sandbox,
            &[
                "orchestration",
                "dispatch",
                "--run",
                &run_id,
                "--task",
                task_id,
                "--role",
                role_name,
                "--kind",
                "fake",
            ],
        );
        let ro_disp = &ro_res["dispatch"];
        assert!(
            ro_disp.get("branch").is_none() || ro_disp["branch"].is_null(),
            "read-only {role_name} must not allocate a writer branch: {ro_disp}"
        );
        let ro_sid = ro_disp["session_id"].as_str().expect("ro sid").to_owned();
        let ro_status = wait_until(&sandbox, &ro_sid, "done");
        assert_eq!(ro_status["read_only"], true, "{ro_status}");
        assert_eq!(ro_status["permission_mode"], "plan", "{ro_status}");

        let mode_err = cli_error(&sandbox, &["agent", "mode", &ro_sid, "auto"]);
        assert_eq!(
            mode_err["code"], "agent.mode_unavailable",
            "{role_name} mode switch must be refused: {mode_err}"
        );
        ro_sids.push(ro_sid);
    }

    // -------------------------------------------------------------------------
    // Check 3: Orchestrator rotation while 2 workers stay alive + `handoff` artifact persisted
    // -------------------------------------------------------------------------
    let w1_sid = writer_dispatches[0].1.clone();
    let w2_sid = writer_dispatches[1].1.clone();
    let rotated = outside(
        &sandbox,
        &[
            "orchestration",
            "rotate",
            "--run",
            &run_id,
            "--summary",
            "Workers A and B active",
            "--next-steps",
            "Collect worker-done and integrate",
            "--kind",
            "fake",
        ],
    );
    let handoff = &rotated["handoff_artifact"];
    assert_eq!(handoff["kind"], "handoff");
    assert_eq!(handoff["name"], "rotation-1");
    let handoff_content = handoff["content"].as_str().expect("handoff content");
    assert!(handoff_content.contains("Workers A and B active"));
    assert!(handoff_content.contains("Collect worker-done and integrate"));

    let persisted_handoff = outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-read",
            "--run",
            &run_id,
            "--kind",
            "handoff",
            "--name",
            "rotation-1",
        ],
    );
    assert_eq!(persisted_handoff["id"], handoff["id"]);

    let new_orch_sid = rotated["new_dispatch"]["session_id"]
        .as_str()
        .expect("new orch sid")
        .to_owned();
    assert_ne!(new_orch_sid, orch_sid);
    wait_until(&sandbox, &orch_sid, "exited");
    wait_until(&sandbox, &new_orch_sid, "done");

    for alive_sid in [&w1_sid, &w2_sid] {
        let status = sandbox.json_ok("default", &["agent", "status", alive_sid]);
        assert_ne!(
            status["execution"]["state"], "exited",
            "worker {alive_sid} must survive first orchestrator rotation: {status}"
        );
    }

    let rotated2 = outside(
        &sandbox,
        &[
            "orchestration",
            "rotate",
            "--run",
            &run_id,
            "--summary",
            "Second rotation",
            "--next-steps",
            "Continue collecting worker results",
            "--kind",
            "fake",
        ],
    );
    assert_eq!(
        rotated2["previous_dispatch_id"], rotated["new_dispatch"]["id"],
        "{rotated2}"
    );
    let handoff2 = &rotated2["handoff_artifact"];
    assert_eq!(handoff2["kind"], "handoff");
    assert_eq!(handoff2["name"], "rotation-2");
    let handoff2_content = handoff2["content"].as_str().expect("handoff2 content");
    assert!(handoff2_content.contains("Second rotation"));
    assert!(handoff2_content.contains("Continue collecting worker results"));

    let persisted_handoff2 = outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-read",
            "--run",
            &run_id,
            "--kind",
            "handoff",
            "--name",
            "rotation-2",
        ],
    );
    assert_eq!(persisted_handoff2["id"], handoff2["id"]);

    let new_orch_sid_2 = rotated2["new_dispatch"]["session_id"]
        .as_str()
        .expect("second new orch sid")
        .to_owned();
    assert_ne!(new_orch_sid_2, new_orch_sid);
    wait_until(&sandbox, &new_orch_sid, "exited");
    wait_until(&sandbox, &new_orch_sid_2, "done");

    for alive_sid in [&w1_sid, &w2_sid] {
        let status = sandbox.json_ok("default", &["agent", "status", alive_sid]);
        assert_ne!(
            status["execution"]["state"], "exited",
            "worker {alive_sid} must survive second orchestrator rotation: {status}"
        );
    }

    // Settle the 3 writers + 2 read-only dispatches cleanly so they aren't blocking anything.
    for (disp, sid, _, _, _) in &writer_dispatches {
        let disp_id = id_of(disp);
        outside(
            &sandbox,
            &[
                "orchestration",
                "worker-done",
                "--dispatch",
                &disp_id,
                "--summary",
                "committed",
            ],
        );
        sandbox.json_ok("default", &["agent", "stop", sid, "--force"]);
    }
    for sid in &ro_sids {
        sandbox.json_ok("default", &["agent", "stop", sid, "--force"]);
    }

    // -------------------------------------------------------------------------
    // Check 4: 3-strike circuit breaker -> `escalation` gate auto-opened
    // -------------------------------------------------------------------------
    for attempt in 1..=3 {
        let disp_res = outside(
            &sandbox,
            &[
                "orchestration",
                "dispatch",
                "--run",
                &run_id,
                "--task",
                &t_flaky,
                "--kind",
                "fake",
            ],
        );
        let disp_id = id_of(&disp_res["dispatch"]);
        let disp_sid = disp_res["dispatch"]["session_id"]
            .as_str()
            .expect("flaky sid")
            .to_owned();
        let err_msg = format!("attempt {attempt} failed");
        let wd = outside(
            &sandbox,
            &[
                "orchestration",
                "worker-done",
                "--dispatch",
                &disp_id,
                "--failed",
                "--error",
                &err_msg,
            ],
        );
        sandbox.json_ok("default", &["agent", "stop", &disp_sid, "--force"]);
        if attempt < 3 {
            assert_eq!(wd["task"]["status"], "ready");
            assert!(
                !wd["task"]["circuit_broken"].as_bool().unwrap_or(false),
                "{wd}"
            );
            assert!(wd.get("gate").is_none(), "{wd}");
        } else {
            assert_eq!(wd["task"]["status"], "blocked");
            assert_eq!(wd["task"]["attempt_count"], 3);
            assert_eq!(wd["task"]["circuit_broken"], true);
            assert_eq!(wd["gate"]["gate_type"], "escalation");
            assert_eq!(wd["gate"]["status"], "pending");
        }
    }

    let pending_gates = outside(
        &sandbox,
        &[
            "orchestration",
            "gate-list",
            "--run",
            &run_id,
            "--status",
            "pending",
        ],
    );
    assert!(
        pending_gates["gates"]
            .as_array()
            .expect("gates")
            .iter()
            .any(|g| g["gate_type"] == "escalation" && g["task_id"] == t_flaky),
        "{pending_gates}"
    );

    let cb_err = cli_error(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_flaky,
            "--kind",
            "fake",
        ],
    );
    assert_eq!(cb_err["code"], "orchestration.circuit_broken", "{cb_err}");

    // Resolving the escalation gate with `retry` unblocks the task and lets dispatch succeed again.
    let escalation_gate_id = pending_gates["gates"]
        .as_array()
        .expect("gates")
        .iter()
        .find(|g| g["gate_type"] == "escalation" && g["task_id"] == t_flaky)
        .map(id_of)
        .expect("escalation gate id");
    let resolved_gate = outside(
        &sandbox,
        &[
            "orchestration",
            "gate-resolve",
            &escalation_gate_id,
            "--status",
            "resolved",
            "--decision",
            "retry",
            "--resolved-by",
            "user",
        ],
    );
    assert_eq!(resolved_gate["gate"]["status"], "resolved");
    assert_eq!(resolved_gate["gate"]["decision"], "retry");

    let tasks_after_resolve = outside(&sandbox, &["orchestration", "task-list", "--run", &run_id]);
    let flaky_task = tasks_after_resolve["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .find(|t| t["id"] == t_flaky)
        .expect("flaky task");
    assert!(
        !flaky_task["circuit_broken"].as_bool().unwrap_or(false),
        "resolved escalation gate must clear circuit_broken: {flaky_task}"
    );
    assert_eq!(flaky_task["status"], "ready", "{flaky_task}");

    let run_after_resolve = outside(&sandbox, &["orchestration", "run-show", &run_id]);
    assert_eq!(
        run_after_resolve["run"]["phase"], "running",
        "{run_after_resolve}"
    );

    let retry_disp_res = outside(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_flaky,
            "--kind",
            "fake",
        ],
    );
    let retry_disp_id = id_of(&retry_disp_res["dispatch"]);
    let retry_sid = retry_disp_res["dispatch"]["session_id"]
        .as_str()
        .expect("retry flaky sid")
        .to_owned();
    wait_until(&sandbox, &retry_sid, "done");
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &retry_disp_id,
            "--summary",
            "recovered after escalation retry",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &retry_sid, "--force"]);

    // -------------------------------------------------------------------------
    // Check 5: 32 KiB task prompt through `.cmd`-shimmed `fake_agent` succeeds via `< 512` byte pointer + `PROMPT.md`
    // -------------------------------------------------------------------------
    let big_res = outside(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_big,
            "--kind",
            "fake-cmd",
        ],
    );
    let big_disp = &big_res["dispatch"];
    let big_prompt_path = big_disp["prompt_path"].as_str().expect("prompt_path");
    let big_prompt_content = fs::read_to_string(big_prompt_path).expect("read PROMPT.md");
    assert!(big_prompt_content.len() >= 32 * 1024);
    assert!(big_prompt_content.contains("MARKER_32K_END"));

    let big_sid = big_disp["session_id"].as_str().expect("big sid").to_owned();
    let big_status = wait_until(&sandbox, &big_sid, "done");
    let big_term = big_status["terminal_id"]
        .as_str()
        .expect("big terminal")
        .to_owned();
    eventually("shimmed fake_agent completed pointer prompt", || {
        let text = screen_text(&sandbox, &big_term);
        text.contains("done Read").then_some(())
    });

    // Smoke-check `dispatch-list` in both JSON and text modes.
    let listed = outside(
        &sandbox,
        &[
            "orchestration",
            "dispatch-list",
            "--run",
            &run_id,
            "--task",
            &t_big,
        ],
    );
    assert_eq!(count(&listed, "dispatches"), Some(1));

    let list_text = harness::stdout_text(
        &text_run(
            &sandbox,
            &["orchestration", "dispatch-list", "--run", &run_id],
        )
        .success(),
    );
    assert!(list_text.contains("fake-cmd"), "{list_text}");
    assert!(list_text.contains("orchestrator"), "{list_text}");

    // Clean up live sessions.
    sandbox.json_ok("default", &["agent", "stop", &big_sid, "--force"]);
    sandbox.json_ok("default", &["agent", "stop", &new_orch_sid_2, "--force"]);
}

#[test]
fn dispatch_refuses_paused_run_and_completed_or_dispatched_task() {
    let sandbox = setup_sandbox();
    let base_ws_id = setup_git_workspace(&sandbox, "tw-m2-dispatch-guards");

    let created = outside(
        &sandbox,
        &[
            "orchestration",
            "run-create",
            "--title",
            "dispatch-guards",
            "--mode",
            "teamwork",
            "--no-auto-dispatch",
            "--workspace",
            &base_ws_id,
        ],
    );
    let run_id = id_of(&created["run"]);
    outside(
        &sandbox,
        &[
            "orchestration",
            "run-phase",
            "--run",
            &run_id,
            "--phase",
            "running",
        ],
    );

    let t_active = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "task-create",
                "--run",
                &run_id,
                "--role",
                "worker",
                "--owned-path",
                "crates/active",
                "--body",
                "Active task",
                "Active",
            ],
        )["task"],
    );
    let t_paused = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "task-create",
                "--run",
                &run_id,
                "--role",
                "worker",
                "--owned-path",
                "crates/paused",
                "--body",
                "Paused target task",
                "Paused target",
            ],
        )["task"],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "task-update",
            &t_paused,
            "--status",
            "ready",
        ],
    );

    let disp_res = outside(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_active,
            "--kind",
            "fake",
        ],
    );
    let active_disp_id = id_of(&disp_res["dispatch"]);
    let active_sid = disp_res["dispatch"]["session_id"]
        .as_str()
        .expect("active sid")
        .to_owned();
    wait_until(&sandbox, &active_sid, "done");

    let dispatched_err = cli_error(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_active,
            "--kind",
            "fake",
        ],
    );
    assert_eq!(
        dispatched_err["code"], "orchestration.invalid_transition",
        "{dispatched_err}"
    );

    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &active_disp_id,
            "--summary",
            "completed active task",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &active_sid, "--force"]);

    let completed_err = cli_error(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_active,
            "--kind",
            "fake",
        ],
    );
    assert_eq!(
        completed_err["code"], "orchestration.invalid_transition",
        "{completed_err}"
    );

    outside(
        &sandbox,
        &[
            "orchestration",
            "run-phase",
            "--run",
            &run_id,
            "--phase",
            "paused",
            "--pause-reason",
            "user",
        ],
    );
    let paused_err = cli_error(
        &sandbox,
        &[
            "orchestration",
            "dispatch",
            "--run",
            &run_id,
            "--task",
            &t_paused,
            "--kind",
            "fake",
        ],
    );
    assert_eq!(
        paused_err["code"], "orchestration.invalid_transition",
        "{paused_err}"
    );
}
