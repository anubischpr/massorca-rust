//! Gate M3 end-to-end tests exercising real `massorca` CLI + `massorca-server` + `terminal-host` + `fake_agent`:
//! 1. Full 2-milestone DAG: `teamwork start` -> `plan` artifact + `plan_approval` gate -> `teamwork approve` ->
//!    M1 parallel writing worktrees + read-only `auditor` -> merge into `teamwork/<run_slug>`, worktree cleanup,
//!    `refs/massorca/teamwork/<run_id>/m1` checkpoint -> M2 + `teamwork rotate` while workers live ->
//!    final `success_auditor` -> `completed`.
//! 2. `massorca-server` restart survival: live `terminal-host/1` worker survives `service restart` uninterrupted
//!    and reattaches; `paused` run is NOT resurrected (neither ready tasks nor `host_lost` dispatches).
//! 3. Quota pause & hysteresis auto-resume: `usage` >= 90% -> `paused (quota)` -> `usage` drops to 40% (< 85%) ->
//!    automatic resume to `running` and remaining DAG task dispatches and completes.
//! 4. Merge conflict gate (preserving worker worktree, resolving conflict, `teamwork approve` -> clean merge)
//!    and 3-strike circuit breaker (`circuit_broken = true`, `status = blocked`, `escalation` Decision Gate).

mod harness;
mod orchestration_support;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use harness::{Sandbox, eventually, git, git_repo, single_document, stdout_text, with_json};
use massorca_core_agents::paths::valid_account_home;
use massorca_core_store::{AgentAccountRow, Store};
use massorca_core_terminal::host::read_manifest;
use massorca_profile::Profile;
use orchestration_support::*;
use serde_json::{Value, json};

const UNTIL_SECS: &str = "60";

fn git_only_path() -> std::ffi::OsString {
    let git_bin = if cfg!(windows) { "git.exe" } else { "git" };
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var)
        .filter(|dir| dir.join(git_bin).is_file())
        .collect();
    std::env::join_paths(dirs).expect("join git PATH")
}

fn declare_fake_kind(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let kinds_dir = sandbox.profile_dir("default").join("agents").join("kinds");
    fs::create_dir_all(&kinds_dir).expect("create kinds directory");
    let fake_exe = env!("CARGO_BIN_EXE_massorca-fake-agent");
    let fake_kind = json!({
        "id": "fake",
        "name": "Fake Teamwork E2E Agent",
        "program": [fake_exe],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": {
            "mechanism": "env-command",
            "events": {
                "start": "idle",
                "prompt": "working",
                "ask": "waiting",
                "stop": "done",
                "fail": "done:failure"
            },
            "result_field": "result"
        },
        "permission_modes": [
            { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] },
            { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] }
        ],
        "default_permission_mode": "auto"
    });
    fs::write(kinds_dir.join("fake.json"), fake_kind.to_string()).expect("write fake kind");
}

fn setup_fake_sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.set_env("PATH", &git_only_path().to_string_lossy());
    sandbox.set_env(
        "FAKE_AGENT_SHOW_ENV",
        "MASSORCA_AGENT_SESSION,MASSORCA_AGENT_TOKEN,MASSORCA_RUN_ID,MASSORCA_TASK_ID,MASSORCA_DISPATCH_ID,MASSORCA_ROLE",
    );
    declare_fake_kind(&sandbox);
    sandbox
}

fn setup_git_workspace(sandbox: &Sandbox, name: &str) -> (PathBuf, String) {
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
    (repo, id_of(&ws))
}

fn screen_text(sandbox: &Sandbox, terminal: &str) -> String {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| lines.iter().filter_map(Value::as_str).collect::<String>())
        .unwrap_or_default()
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

fn wait_for_task_dispatch(sandbox: &Sandbox, run_id: &str, task_id: &str) -> Value {
    eventually(&format!("dispatch for task {task_id}"), || {
        let list = outside(
            sandbox,
            &[
                "orchestration",
                "dispatch-list",
                "--run",
                run_id,
                "--task",
                task_id,
            ],
        );
        list["dispatches"]
            .as_array()
            .and_then(|arr| {
                arr.iter().rev().find(|d| {
                    matches!(d["status"].as_str(), Some("starting" | "running"))
                        && d["session_id"].as_str().is_some()
                })
            })
            .cloned()
    })
}

fn wait_for_task_attempt_dispatch(
    sandbox: &Sandbox,
    run_id: &str,
    task_id: &str,
    attempt: u64,
) -> Value {
    eventually(
        &format!("attempt {attempt} dispatch for task {task_id}"),
        || {
            let list = outside(
                sandbox,
                &[
                    "orchestration",
                    "dispatch-list",
                    "--run",
                    run_id,
                    "--task",
                    task_id,
                ],
            );
            list["dispatches"]
                .as_array()
                .and_then(|arr| {
                    arr.iter().rev().find(|d| {
                        d["attempt"].as_u64() == Some(attempt)
                            && matches!(d["status"].as_str(), Some("starting" | "running"))
                            && d["session_id"].as_str().is_some()
                    })
                })
                .cloned()
        },
    )
}

fn workspace_path(sandbox: &Sandbox, ws_id: &str) -> PathBuf {
    let ws = sandbox.json_ok("default", &["workspace", "show", ws_id]);
    PathBuf::from(ws["path"].as_str().expect("workspace path"))
}

fn wait_workspace_removed(sandbox: &Sandbox, ws_id: &str) {
    eventually(&format!("workspace {ws_id} removed"), || {
        let list = sandbox.json_ok("default", &["workspace", "list"]);
        let present = list["workspaces"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|w| w["id"] == ws_id));
        (!present).then_some(())
    });
}

#[expect(clippy::too_many_arguments, reason = "test helper")]
fn create_task(
    sandbox: &Sandbox,
    run_id: &str,
    milestone_id: &str,
    title: &str,
    role: &str,
    depends_on: &[&str],
    owned_paths: &[&str],
    max_attempts: Option<&str>,
) -> String {
    let mut args = vec![
        "orchestration",
        "task-create",
        "--run",
        run_id,
        "--milestone",
        milestone_id,
        "--role",
        role,
    ];
    for dep in depends_on {
        args.push("--depends-on");
        args.push(dep);
    }
    for path in owned_paths {
        args.push("--owned-path");
        args.push(path);
    }
    if let Some(max) = max_attempts {
        args.push("--max-attempts");
        args.push(max);
    }
    args.push(title);
    id_of(&outside(sandbox, &args)["task"])
}

fn write_codex_rollout(home: &Path, used_percent: f64) {
    let log = home
        .join("sessions")
        .join("2026")
        .join("11")
        .join("26")
        .join("rollout-a.jsonl");
    fs::create_dir_all(log.parent().expect("rollout parent")).expect("create rollout dirs");
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix epoch")
        .as_secs();
    let line = format!(
        r#"{{"timestamp":"2026-01-01T00:00:00Z","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{used_percent},"window_minutes":300,"resets_at":{}}}}}}}}}"#,
        now_secs + 3600
    );
    fs::write(&log, format!("{line}\n")).expect("write codex rollout");
}

#[test]
fn full_two_milestone_dag_plan_approval_merge_checkpoints_rotate_and_success_auditor() {
    let sandbox = setup_fake_sandbox();
    let (repo, base_ws_id) = setup_git_workspace(&sandbox, "tw-e2e-dag");

    // Start an initial Orchestrator session in base workspace, then start Teamwork run.
    let orch = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", &base_ws_id],
    );
    let orch_sid = id_of(&orch);
    wait_until(&sandbox, &orch_sid, "idle");

    let mut start_cmd = sandbox.command("default");
    let start_args = with_json(&[
        "teamwork",
        "start",
        "--title",
        "e2e-2m-dag",
        "--workspace",
        &base_ws_id,
        "--integrity-mode",
        "balanced",
        "--max-parallel",
        "3",
    ]);
    start_cmd
        .env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &orch_sid)
        .args(&start_args);
    let started_doc = single_document(
        &sandbox
            .run_prepared("default", &start_args, &mut start_cmd)
            .success(),
    );
    let run_id = id_of(&started_doc["result"]["run"]);
    assert_eq!(started_doc["result"]["run"]["mode"], "teamwork");
    assert_eq!(started_doc["result"]["run"]["phase"], "planning");
    assert_eq!(started_doc["result"]["run"]["integrity_mode"], "balanced");
    assert_eq!(started_doc["result"]["session_id"], orch_sid);

    // Create 2 milestones (M1 active, M2 pending).
    let m1_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "milestone-create",
                "--run",
                &run_id,
                "--seq",
                "1",
                "--goal",
                "Parallel workers and milestone audit",
                "Milestone 1",
            ],
        )["milestone"],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-update",
            &m1_id,
            "--status",
            "active",
        ],
    );
    let m2_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "milestone-create",
                "--run",
                &run_id,
                "--seq",
                "2",
                "--goal",
                "Second milestone and final success audit",
                "Milestone 2",
            ],
        )["milestone"],
    );

    // M1: 2 parallel writing workers + read-only auditor.
    let m1_w1 = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "M1 Worker A",
        "worker",
        &[],
        &["crates/a"],
        None,
    );
    let m1_w2 = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "M1 Worker B",
        "worker",
        &[],
        &["crates/b"],
        None,
    );
    let m1_aud = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "M1 Auditor",
        "auditor",
        &[&m1_w1, &m1_w2],
        &[],
        None,
    );

    // M2: 1 writing worker + final success_auditor.
    let m2_w1 = create_task(
        &sandbox,
        &run_id,
        &m2_id,
        "M2 Worker C",
        "worker",
        &[&m1_aud],
        &["crates/c"],
        None,
    );
    let m2_sa = create_task(
        &sandbox,
        &run_id,
        &m2_id,
        "Final Success Auditor",
        "success_auditor",
        &[&m2_w1],
        &[],
        None,
    );

    // Phase 1 Sentinel plan artifact + plan_approval gate.
    outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-write",
            "--run",
            &run_id,
            "--kind",
            "plan",
            "--name",
            "plan.md",
            "--content",
            "# Two-Milestone Execution Plan",
        ],
    );
    let plan_gate_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "gate-create",
                "--run",
                &run_id,
                "--type",
                "plan-approval",
                "--pause-run",
                "true",
                "Approve 2-milestone plan",
            ],
        )["gate"],
    );

    let awaiting = outside(&sandbox, &["teamwork", "status", &run_id]);
    assert_eq!(awaiting["run"]["phase"], "awaiting_plan_approval");
    let pending_gates = outside(
        &sandbox,
        &["teamwork", "gates", &run_id, "--status", "pending"],
    );
    assert_eq!(count(&pending_gates, "gates"), Some(1));

    // Approve plan gate via `massorca teamwork approve`.
    let approved = outside(
        &sandbox,
        &[
            "teamwork",
            "approve",
            &plan_gate_id,
            "--decision",
            "approved",
            "--resolved-by",
            "user",
        ],
    );
    assert_eq!(approved["gate"]["status"], "approved");

    // M1 workers dispatch in parallel in isolated worktrees.
    let d1 = wait_for_task_dispatch(&sandbox, &run_id, &m1_w1);
    let d2 = wait_for_task_dispatch(&sandbox, &run_id, &m1_w2);
    let d1_id = id_of(&d1);
    let d2_id = id_of(&d2);
    let s1_id = d1["session_id"].as_str().expect("d1 sid").to_owned();
    let s2_id = d2["session_id"].as_str().expect("d2 sid").to_owned();
    let ws1_id = d1["workspace_id"].as_str().expect("d1 ws").to_owned();
    let ws2_id = d2["workspace_id"].as_str().expect("d2 ws").to_owned();
    assert_ne!(ws1_id, base_ws_id);
    assert_ne!(ws2_id, base_ws_id);
    assert_ne!(ws1_id, ws2_id);

    for (sid, disp_id, file_name) in [(&s1_id, &d1_id, "m1_a.txt"), (&s2_id, &d2_id, "m1_b.txt")] {
        wait_until(&sandbox, sid, "done");
        let term = sandbox.json_ok("default", &["agent", "status", sid])["terminal_id"]
            .as_str()
            .expect("worker terminal")
            .to_owned();
        sandbox.json_ok(
            "default",
            &["agent", "prompt", sid, &format!("write:{file_name}")],
        );
        eventually(&format!("committed {file_name}"), || {
            screen_text(&sandbox, &term)
                .contains(&format!("committed {file_name}"))
                .then_some(())
        });
        outside(
            &sandbox,
            &[
                "orchestration",
                "worker-done",
                "--dispatch",
                disp_id,
                "--summary",
                &format!("committed {file_name}"),
            ],
        );
        sandbox.json_ok("default", &["agent", "stop", sid, "--force"]);
    }

    // M1 worker worktrees are merged and cleaned up automatically.
    wait_workspace_removed(&sandbox, &ws1_id);
    wait_workspace_removed(&sandbox, &ws2_id);

    // Read-only M1 auditor is promoted and dispatched automatically.
    let d_aud = wait_for_task_dispatch(&sandbox, &run_id, &m1_aud);
    let d_aud_id = id_of(&d_aud);
    let s_aud_id = d_aud["session_id"].as_str().expect("aud sid").to_owned();
    let aud_status = wait_until(&sandbox, &s_aud_id, "done");
    assert_eq!(aud_status["read_only"], true, "{aud_status}");
    assert_eq!(aud_status["permission_mode"], "plan", "{aud_status}");

    outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-write",
            "--run",
            &run_id,
            "--milestone",
            &m1_id,
            "--task",
            &m1_aud,
            "--dispatch",
            &d_aud_id,
            "--kind",
            "audit_report",
            "--name",
            "m1-audit.md",
            "--content",
            "M1 verified",
        ],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d_aud_id,
            "--summary",
            "M1 audit passed",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s_aud_id, "--force"]);

    // Verify M1 checkpoint ref created and M2 promoted + m2_w1 dispatched.
    let expected_ref = format!("refs/massorca/teamwork/{run_id}/m1");
    eventually("M1 checkpoint ref and M2 active", || {
        let ms_list = outside(
            &sandbox,
            &["orchestration", "milestone-list", "--run", &run_id],
        );
        let arr = ms_list["milestones"].as_array()?;
        let m1 = arr.iter().find(|m| m["id"] == m1_id)?;
        let m2 = arr.iter().find(|m| m["id"] == m2_id)?;
        (m1["status"] == "completed"
            && m1["checkpoint_ref"] == expected_ref
            && m2["status"] == "active")
            .then_some(())
    });
    let chk_sha = git(&repo, &["rev-parse", &expected_ref]);
    assert!(!chk_sha.trim().is_empty(), "checkpoint ref must resolve");

    let d_m2 = wait_for_task_dispatch(&sandbox, &run_id, &m2_w1);
    let d_m2_id = id_of(&d_m2);
    let s_m2_id = d_m2["session_id"].as_str().expect("m2 sid").to_owned();
    wait_until(&sandbox, &s_m2_id, "done");

    // Rotate Orchestrator while M2 worker is live.
    let rotated = outside(
        &sandbox,
        &[
            "teamwork",
            "rotate",
            &run_id,
            "--summary",
            "M1 complete, M2 active",
            "--next-steps",
            "Finish M2 worker and success_auditor",
            "--kind",
            "fake",
        ],
    );
    assert_eq!(rotated["handoff_artifact"]["kind"], "handoff");
    assert_eq!(rotated["handoff_artifact"]["name"], "rotation-1");
    let new_orch_sid = rotated["new_dispatch"]["session_id"]
        .as_str()
        .expect("new orch sid")
        .to_owned();
    wait_until(&sandbox, &orch_sid, "exited");
    wait_until(&sandbox, &new_orch_sid, "done");

    let m2_live = sandbox.json_ok("default", &["agent", "status", &s_m2_id]);
    assert_ne!(
        m2_live["execution"]["state"], "exited",
        "active worker must survive orchestrator rotation: {m2_live}"
    );

    // Complete M2 worker.
    let m2_term = m2_live["terminal_id"]
        .as_str()
        .expect("m2 terminal")
        .to_owned();
    sandbox.json_ok("default", &["agent", "prompt", &s_m2_id, "write:m2_c.txt"]);
    eventually("committed m2_c.txt", || {
        screen_text(&sandbox, &m2_term)
            .contains("committed m2_c.txt")
            .then_some(())
    });
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d_m2_id,
            "--summary",
            "committed m2_c.txt",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s_m2_id, "--force"]);

    // Final read-only success_auditor dispatches and completes the Run.
    let d_sa = wait_for_task_dispatch(&sandbox, &run_id, &m2_sa);
    let d_sa_id = id_of(&d_sa);
    let s_sa_id = d_sa["session_id"].as_str().expect("sa sid").to_owned();
    let sa_status = wait_until(&sandbox, &s_sa_id, "done");
    assert_eq!(sa_status["read_only"], true, "{sa_status}");
    outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-write",
            "--run",
            &run_id,
            "--milestone",
            &m2_id,
            "--task",
            &m2_sa,
            "--dispatch",
            &d_sa_id,
            "--kind",
            "success_audit",
            "--name",
            "final-audit.md",
            "--content",
            "All deliverables verified",
        ],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d_sa_id,
            "--summary",
            "All deliverables verified",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s_sa_id, "--force"]);

    let final_status = eventually("run completed", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        (st["run"]["phase"] == "completed").then_some(st)
    });
    let int_ws_id = final_status["run"]["integration_workspace_id"]
        .as_str()
        .expect("integration workspace id");
    let int_path = workspace_path(&sandbox, int_ws_id);
    for expected_file in ["m1_a.txt", "m1_b.txt", "m2_c.txt"] {
        assert!(
            int_path.join(expected_file).is_file(),
            "missing merged file {expected_file} in {}",
            int_path.display()
        );
    }

    let board_text = stdout_text(&text_run(&sandbox, &["teamwork", "board", &run_id]).success());
    assert!(board_text.contains("phase: completed"), "{board_text}");
    assert!(board_text.contains("Milestone 1"), "{board_text}");
    assert!(board_text.contains("Milestone 2"), "{board_text}");

    sandbox.json_ok("default", &["agent", "stop", &new_orch_sid, "--force"]);
}

#[test]
fn server_restart_preserves_live_terminal_host_workers_and_does_not_resurrect_paused_run() {
    let sandbox = setup_fake_sandbox();
    let (_repo, base_ws_id) = setup_git_workspace(&sandbox, "tw-e2e-restart");

    // Run 1 (`running`): dispatch a live terminal-host worker.
    let r1_id = id_of(
        &outside(
            &sandbox,
            &[
                "teamwork",
                "start",
                "--title",
                "restart-running",
                "--workspace",
                &base_ws_id,
                "--integrity-mode",
                "fast",
            ],
        )["run"],
    );
    let m1_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "milestone-create",
                "--run",
                &r1_id,
                "--seq",
                "1",
                "M1",
            ],
        )["milestone"],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-update",
            &m1_id,
            "--status",
            "active",
        ],
    );
    let t1 = create_task(
        &sandbox,
        &r1_id,
        &m1_id,
        "Live Running Worker",
        "worker",
        &[],
        &["crates/r1"],
        None,
    );
    outside(&sandbox, &["teamwork", "resume", &r1_id]);

    let d1 = wait_for_task_dispatch(&sandbox, &r1_id, &t1);
    let d1_id = id_of(&d1);
    let s1_id = d1["session_id"].as_str().expect("s1").to_owned();
    let s1_before = wait_until(&sandbox, &s1_id, "done");
    assert_eq!(s1_before["execution"]["state"], "live");
    let term1 = s1_before["terminal_id"].as_str().expect("term1").to_owned();

    // Run 2 (`paused`): dispatch a worker, add a second ready task, then pause Run 2.
    let r2_id = id_of(
        &outside(
            &sandbox,
            &[
                "teamwork",
                "start",
                "--title",
                "restart-paused",
                "--workspace",
                &base_ws_id,
                "--integrity-mode",
                "fast",
            ],
        )["run"],
    );
    let m2_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "milestone-create",
                "--run",
                &r2_id,
                "--seq",
                "1",
                "M2",
            ],
        )["milestone"],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-update",
            &m2_id,
            "--status",
            "active",
        ],
    );
    let t2 = create_task(
        &sandbox,
        &r2_id,
        &m2_id,
        "Paused Worker",
        "worker",
        &[],
        &["crates/r2"],
        None,
    );
    outside(&sandbox, &["teamwork", "resume", &r2_id]);
    let d2 = wait_for_task_dispatch(&sandbox, &r2_id, &t2);
    let s2_id = d2["session_id"].as_str().expect("s2").to_owned();
    wait_until(&sandbox, &s2_id, "done");

    let paused = outside(&sandbox, &["teamwork", "pause", &r2_id, "--reason", "user"]);
    assert_eq!(paused["run"]["phase"], "paused");
    assert_eq!(paused["run"]["pause_reason"], "user");

    let t2_ready = create_task(
        &sandbox,
        &r2_id,
        &m2_id,
        "Paused Ready Task",
        "worker",
        &[],
        &["crates/r2_ready"],
        None,
    );

    let profile = Profile::resolve_with(
        Some(sandbox.home().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("resolve profile");
    let service_before = sandbox.json_ok("default", &["service", "info"]);
    let manifest_before = read_manifest(&profile).expect("terminal-host manifest before");

    // Restart service: Run 1's live terminal-host worker survives uninterrupted.
    let service_after = sandbox.json_ok("default", &["service", "restart"]);
    assert_ne!(service_after["pid"], service_before["pid"]);

    let manifest_after = read_manifest(&profile).expect("terminal-host manifest after");
    assert_eq!(manifest_after.pid, manifest_before.pid);
    assert_eq!(manifest_after.instance_id, manifest_before.instance_id);

    let s1_after = sandbox.json_ok("default", &["agent", "status", &s1_id]);
    assert_eq!(s1_after["execution"]["state"], "live", "{s1_after}");
    assert_eq!(s1_after["terminal_id"], term1, "{s1_after}");

    sandbox.json_ok(
        "default",
        &["agent", "prompt", &s1_id, "write:survived.txt"],
    );
    eventually("worker survived restart and committed", || {
        screen_text(&sandbox, &term1)
            .contains("committed survived.txt")
            .then_some(())
    });

    // Run 2 remains paused and its ready task is not dispatched.
    let r2_after_restart = outside(&sandbox, &["teamwork", "status", &r2_id]);
    assert_eq!(r2_after_restart["run"]["phase"], "paused");
    let t2_ready_row = r2_after_restart["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .find(|t| t["id"] == t2_ready)
        .expect("t2_ready");
    assert_eq!(t2_ready_row["status"], "ready");

    // Clean up Run 1 worker before testing HostLost non-resurrection on paused Run 2.
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d1_id,
            "--summary",
            "done",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s1_id, "--force"]);

    // Stop service and kill terminal-host so Run 2's dispatch experiences HostLost while service is down.
    sandbox.run("default", &["service", "stop"]).success();
    sandbox.wait_for_running("default", false);
    harness::kill(manifest_after.pid);

    sandbox.json_ok("default", &["service", "info"]);
    eventually(
        "paused run dispatch settled as lost/failed without resurrection",
        || {
            let list = outside(
                &sandbox,
                &["orchestration", "dispatch-list", "--run", &r2_id],
            );
            let arr = list["dispatches"].as_array()?;
            (arr.len() == 1 && matches!(arr[0]["status"].as_str(), Some("lost" | "failed")))
                .then_some(())
        },
    );
    let r2_final = outside(&sandbox, &["teamwork", "status", &r2_id]);
    assert_eq!(r2_final["run"]["phase"], "paused");
    assert_eq!(count(&r2_final, "dispatches"), Some(1));
}

#[test]
fn quota_pause_and_hysteresis_auto_resume() {
    let sandbox = Sandbox::new();
    let shim_bin = sandbox.home().join("codex-bin");
    fs::create_dir_all(&shim_bin).expect("create codex shim dir");
    let fake_exe = env!("CARGO_BIN_EXE_massorca-fake-agent");
    if cfg!(windows) {
        fs::copy(fake_exe, shim_bin.join("codex.exe")).expect("copy fake_agent to codex.exe");
    } else {
        let codex_sh = shim_bin.join("codex");
        let body = format!("#!/bin/sh\nexec \"{fake_exe}\" \"$@\"\n");
        massorca_process::test_executable::write_executable(&codex_sh, &body);
    }
    let mut path_dirs = vec![shim_bin];
    path_dirs.extend(std::env::split_paths(&git_only_path()));
    let isolated_path = std::env::join_paths(path_dirs).expect("join codex+git PATH");
    sandbox.set_env("PATH", &isolated_path.to_string_lossy());

    // Enable the built-in `massorca.codex` extension (uses the fake `codex` CLI on PATH),
    // initialize profile store, register a signed-in `codex` account, and seed 40% usage.
    sandbox.json_ok(
        "default",
        &["extension", "install", "catalogue:massorca.codex", "--yes"],
    );
    sandbox.json_ok("default", &["usage"]);
    let account_id = "0195c0de-0000-7000-8000-0000000000e3";
    let profile_dir = sandbox.profile_dir("default");
    let store = Store::open(profile_dir.join("store.sqlite3")).expect("open profile store");
    store
        .insert_agent_account(&AgentAccountRow {
            id: account_id.to_owned(),
            kind: "codex".to_owned(),
            label: "teamwork-quota".to_owned(),
            created_at: 1,
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .expect("insert codex account");
    store
        .set_active_agent_account("codex", account_id)
        .expect("activate codex account");
    drop(store);

    let account_home =
        valid_account_home(&profile_dir, "codex", account_id).expect("valid codex home");
    fs::create_dir_all(&account_home).expect("create codex account home");
    fs::write(account_home.join("auth.json"), r#"{"fake":true}"#).expect("write auth.json");
    write_codex_rollout(&account_home, 40.0);

    let initial_usage = sandbox.json_ok("default", &["usage", "--refresh"]);
    assert_eq!(
        initial_usage["accounts"][0]["windows"][0]["used_percent"], 40.0,
        "{initial_usage}"
    );

    let (_repo, base_ws_id) = setup_git_workspace(&sandbox, "tw-e2e-quota");
    let run_id = id_of(
        &outside(
            &sandbox,
            &[
                "teamwork",
                "start",
                "--title",
                "e2e-quota",
                "--workspace",
                &base_ws_id,
                "--integrity-mode",
                "fast",
                "--max-parallel",
                "1",
            ],
        )["run"],
    );
    let m1_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "milestone-create",
                "--run",
                &run_id,
                "--seq",
                "1",
                "M1",
            ],
        )["milestone"],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-update",
            &m1_id,
            "--status",
            "active",
        ],
    );
    let t1 = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "Quota Task 1",
        "worker",
        &[],
        &["crates/q1"],
        None,
    );
    let t2 = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "Quota Task 2",
        "worker",
        &[&t1],
        &["crates/q2"],
        None,
    );
    outside(&sandbox, &["teamwork", "resume", &run_id]);

    let d1 = wait_for_task_dispatch(&sandbox, &run_id, &t1);
    let d1_id = id_of(&d1);
    let s1_id = d1["session_id"].as_str().expect("d1 sid").to_owned();

    // Clear UsageBook MIN_GAP_MS (5s), push codex utilization >= 90%, and refresh usage.
    std::thread::sleep(Duration::from_millis(5200));
    write_codex_rollout(&account_home, 95.0);
    let high_usage = sandbox.json_ok("default", &["usage", "--refresh"]);
    assert_eq!(
        high_usage["accounts"][0]["windows"][0]["used_percent"], 95.0,
        "{high_usage}"
    );

    // `follow_teamwork` pauses the running run with `pause_reason = quota`.
    eventually("quota pause", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        (st["run"]["phase"] == "paused" && st["run"]["pause_reason"] == "quota").then_some(())
    });

    // Complete t1 while paused; t2 must wait while quota-paused.
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d1_id,
            "--summary",
            "q1 complete",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s1_id, "--force"]);
    let paused_board = outside(&sandbox, &["teamwork", "status", &run_id]);
    assert_eq!(paused_board["run"]["phase"], "paused");
    assert_eq!(count(&paused_board, "dispatches"), Some(1));

    // Drop usage below hysteresis threshold (< 85%) and refresh -> automatic resume + t2 dispatch.
    std::thread::sleep(Duration::from_millis(5200));
    write_codex_rollout(&account_home, 40.0);
    let low_usage = sandbox.json_ok("default", &["usage", "--refresh"]);
    assert_eq!(
        low_usage["accounts"][0]["windows"][0]["used_percent"], 40.0,
        "{low_usage}"
    );

    eventually("hysteresis auto-resume", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        (st["run"]["phase"] == "running" && st["run"].get("pause_reason").is_none()).then_some(())
    });

    let d2 = wait_for_task_dispatch(&sandbox, &run_id, &t2);
    let d2_id = id_of(&d2);
    let s2_id = d2["session_id"].as_str().expect("d2 sid").to_owned();
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d2_id,
            "--summary",
            "q2 complete",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s2_id, "--force"]);

    eventually("quota run completed", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        (st["run"]["phase"] == "completed").then_some(())
    });
}

#[test]
fn merge_conflict_gate_resolution_and_three_strike_circuit_breaker() {
    let sandbox = setup_fake_sandbox();
    let (_repo, base_ws_id) = setup_git_workspace(&sandbox, "tw-e2e-conflict");

    let run_id = id_of(
        &outside(
            &sandbox,
            &[
                "teamwork",
                "start",
                "--title",
                "e2e-conflict-and-cb",
                "--workspace",
                &base_ws_id,
                "--integrity-mode",
                "balanced",
                "--max-parallel",
                "2",
            ],
        )["run"],
    );
    let m1_id = id_of(
        &outside(
            &sandbox,
            &[
                "orchestration",
                "milestone-create",
                "--run",
                &run_id,
                "--seq",
                "1",
                "M1",
            ],
        )["milestone"],
    );
    outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-update",
            &m1_id,
            "--status",
            "active",
        ],
    );

    // Two workers with disjoint declared owned_paths that both modify `README.md` from the same base commit.
    let t1 = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "Branch 1",
        "worker",
        &[],
        &["crates/c1"],
        None,
    );
    let t2 = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "Branch 2",
        "worker",
        &[],
        &["crates/c2"],
        None,
    );
    let t_flaky = create_task(
        &sandbox,
        &run_id,
        &m1_id,
        "Flaky 3-strike task",
        "worker",
        &[&t1, &t2],
        &["crates/flaky"],
        Some("3"),
    );
    outside(&sandbox, &["teamwork", "resume", &run_id]);

    let d1 = wait_for_task_dispatch(&sandbox, &run_id, &t1);
    let d2 = wait_for_task_dispatch(&sandbox, &run_id, &t2);
    let d1_id = id_of(&d1);
    let d2_id = id_of(&d2);
    let s1_id = d1["session_id"].as_str().expect("s1").to_owned();
    let s2_id = d2["session_id"].as_str().expect("s2").to_owned();
    let ws1_id = d1["workspace_id"].as_str().expect("ws1").to_owned();
    let ws2_id = d2["workspace_id"].as_str().expect("ws2").to_owned();
    let ws1_path = workspace_path(&sandbox, &ws1_id);
    let ws2_path = workspace_path(&sandbox, &ws2_id);
    wait_until(&sandbox, &s1_id, "done");
    wait_until(&sandbox, &s2_id, "done");

    fs::write(ws1_path.join("README.md"), "worker 1 change\n").expect("write ws1 README");
    git(&ws1_path, &["add", "README.md"]);
    git(&ws1_path, &["commit", "-q", "-m", "worker 1 edit"]);

    fs::write(ws2_path.join("README.md"), "worker 2 conflicting change\n")
        .expect("write ws2 README");
    git(&ws2_path, &["add", "README.md"]);
    git(&ws2_path, &["commit", "-q", "-m", "worker 2 edit"]);

    // First branch merges cleanly.
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d1_id,
            "--summary",
            "worker 1 done",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s1_id, "--force"]);
    wait_workspace_removed(&sandbox, &ws1_id);

    // Second branch triggers `merge_conflict` gate and preserves `ws2_path` on disk.
    outside(
        &sandbox,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            &d2_id,
            "--summary",
            "worker 2 done",
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &s2_id, "--force"]);

    let (merge_gate_id, integration_branch) = eventually("merge_conflict gate", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        if st["run"]["phase"] != "paused" || st["run"]["pause_reason"] != "gate" {
            return None;
        }
        let branch = st["run"]["integration_branch"].as_str()?.to_owned();
        let gates = outside(
            &sandbox,
            &["teamwork", "gates", &run_id, "--status", "pending"],
        );
        let gate_id = gates["gates"]
            .as_array()?
            .iter()
            .find(|g| g["gate_type"] == "merge_conflict" && g["task_id"] == t2)
            .map(id_of)?;
        Some((gate_id, branch))
    });
    assert!(
        ws2_path.is_dir(),
        "conflicted worker worktree must be preserved at {}",
        ws2_path.display()
    );

    // Resolve conflict in preserved worker worktree against integration branch and approve gate.
    let merge_out = massorca_process::command("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "merge",
            "--no-commit",
            &integration_branch,
        ])
        .current_dir(&ws2_path)
        .output()
        .expect("spawn git merge");
    assert!(
        !merge_out.status.success(),
        "expected conflict when merging {integration_branch} into ws2"
    );
    fs::write(ws2_path.join("README.md"), "merged worker 1 and 2\n")
        .expect("write resolved README");
    git(&ws2_path, &["add", "README.md"]);
    git(&ws2_path, &["commit", "-q", "-m", "resolve conflict"]);

    outside(
        &sandbox,
        &[
            "teamwork",
            "approve",
            &merge_gate_id,
            "--decision",
            "resolved",
            "--resolved-by",
            "user",
        ],
    );

    wait_workspace_removed(&sandbox, &ws2_id);
    eventually("t2 completed and run resumed", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        let t2_row = st["tasks"].as_array()?.iter().find(|t| t["id"] == t2)?;
        (st["run"]["phase"] == "running" && t2_row["status"] == "completed").then_some(())
    });

    // 3-strike circuit breaker on `t_flaky`.
    let mut seen_dispatches = BTreeSet::new();
    for attempt in 1_u64..=3 {
        let disp = wait_for_task_attempt_dispatch(&sandbox, &run_id, &t_flaky, attempt);
        let disp_id = id_of(&disp);
        assert!(seen_dispatches.insert(disp_id.clone()));
        let sid = disp["session_id"].as_str().expect("flaky sid").to_owned();
        wait_until(&sandbox, &sid, "done");
        outside(
            &sandbox,
            &[
                "orchestration",
                "worker-done",
                "--dispatch",
                &disp_id,
                "--failed",
                "--error",
                &format!("strike {attempt}"),
            ],
        );
        sandbox.json_ok("default", &["agent", "stop", &sid, "--force"]);
    }

    eventually("3-strike circuit breaker escalation gate", || {
        let st = outside(&sandbox, &["teamwork", "status", &run_id]);
        let flaky = st["tasks"]
            .as_array()?
            .iter()
            .find(|t| t["id"] == t_flaky)?;
        let gates = outside(
            &sandbox,
            &["teamwork", "gates", &run_id, "--status", "pending"],
        );
        let has_esc = gates["gates"]
            .as_array()?
            .iter()
            .any(|g| g["gate_type"] == "escalation" && g["task_id"] == t_flaky);
        (flaky["circuit_broken"] == true
            && flaky["status"] == "blocked"
            && flaky["attempt_count"] == 3
            && has_esc)
            .then_some(())
    });
}
