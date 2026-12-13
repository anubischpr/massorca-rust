//! Gate M1 black-box CLI integration tests: teamwork Runs, milestones, DAG tasks, group messages,
//! Coordinator inbox wake/persistence, blocking `ask` + decision gates, artifacts, and `reset --scope messages`.

mod harness;
mod orchestration_support;

use std::time::Duration;

use harness::{Sandbox, with_json};
use orchestration_support::*;
use serde_json::Value;

fn teamwork_workspace(sandbox: &Sandbox) -> String {
    let dir = sandbox.home().join("tw-repo");
    std::fs::create_dir_all(&dir).expect("create project folder");
    let dir_text = dir.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", dir_text.as_str(), "--folder"],
    );
    let ws = sandbox.json_ok("default", &["workspace", "create", "tw-repo", "main"]);
    ws["id"].as_str().expect("workspace id").to_owned()
}

#[test]
fn teamwork_milestones_messages_gates_ask_and_artifacts_work_end_to_end() {
    let sandbox = Sandbox::new();
    let workspace_id = teamwork_workspace(&sandbox);

    // Create a teamwork Run scoped to the workspace.
    let created = outside(
        &sandbox,
        &[
            "orchestration",
            "run-create",
            "--title",
            "teamwork-cli",
            "--mode",
            "teamwork",
            "--integrity-mode",
            "strict",
            "--workspace",
            &workspace_id,
            "--request-id",
            "req-cli-run",
        ],
    );
    let run_id = id_of(&created["run"]);
    assert_eq!(created["run"]["mode"], "teamwork");
    assert_eq!(created["run"]["phase"], "planning");
    assert_eq!(created["run"]["integrity_mode"], "strict");

    // Create and update a milestone, then attach DAG tasks.
    let ms = outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-create",
            "--run",
            &run_id,
            "--goal",
            "Ship M1",
            "--seq",
            "1",
            "--request-id",
            "req-cli-ms",
            "Foundation",
        ],
    );
    let ms_id = id_of(&ms["milestone"]);
    assert_eq!(ms["milestone"]["seq"], 1);
    assert_eq!(ms["milestone"]["status"], "pending");

    let ms_updated = outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-update",
            &ms_id,
            "--status",
            "active",
            "--checkpoint-ref",
            "chk-m1",
        ],
    );
    assert_eq!(ms_updated["milestone"]["status"], "active");
    assert_eq!(ms_updated["milestone"]["checkpoint_ref"], "chk-m1");

    let ms_list = outside(
        &sandbox,
        &[
            "orchestration",
            "milestone-list",
            "--run",
            &run_id,
            "--status",
            "active",
        ],
    );
    assert_eq!(count(&ms_list, "milestones"), Some(1));

    let t1 = outside(
        &sandbox,
        &[
            "orchestration",
            "task-create",
            "--run",
            &run_id,
            "--milestone",
            &ms_id,
            "--role",
            "worker",
            "--owned-path",
            "src/lib.rs",
            "--max-attempts",
            "2",
            "--priority",
            "5",
            "Implement parser",
        ],
    );
    let t1_id = id_of(&t1["task"]);
    assert_eq!(t1["task"]["role"], "worker");
    assert_eq!(t1["task"]["milestone_id"], ms_id);

    let t2 = outside(
        &sandbox,
        &[
            "orchestration",
            "task-create",
            "--run",
            &run_id,
            "--milestone",
            &ms_id,
            "--role",
            "critic",
            "--depends-on",
            &t1_id,
            "Audit parser",
        ],
    );
    assert_eq!(t2["task"]["depends_on"][0], t1_id);

    let filtered_tasks = outside(
        &sandbox,
        &[
            "orchestration",
            "task-list",
            "--run",
            &run_id,
            "--milestone",
            &ms_id,
        ],
    );
    assert_eq!(count(&filtered_tasks, "tasks"), Some(2));

    // Message send to orchestrator + @all, list unread, ack, and reset --scope messages (receipt stays!).
    let sent = outside(
        &sandbox,
        &[
            "orchestration",
            "message-send",
            "--run",
            &run_id,
            "--to",
            "orchestrator",
            "--kind",
            "chat",
            "--body",
            "Ready for review",
            "--request-id",
            "req-cli-msg",
        ],
    );
    assert_eq!(count(&sent, "messages"), Some(1));
    let msg_seq = sent["messages"][0]["seq"].as_i64().expect("seq");

    let unread = outside(
        &sandbox,
        &[
            "orchestration",
            "message-list",
            "--run",
            &run_id,
            "--recipient",
            "orchestrator",
            "--unread-only",
        ],
    );
    assert_eq!(count(&unread, "messages"), Some(1));

    let acked = outside(
        &sandbox,
        &[
            "orchestration",
            "message-ack",
            "--run",
            &run_id,
            "--recipient",
            "orchestrator",
            "--up-to-seq",
            &msg_seq.to_string(),
        ],
    );
    assert_eq!(acked["acked"], 1);

    let after_ack = outside(
        &sandbox,
        &[
            "orchestration",
            "message-list",
            "--run",
            &run_id,
            "--recipient",
            "orchestrator",
            "--unread-only",
        ],
    );
    assert_eq!(count(&after_ack, "messages"), Some(0));

    let reset_msgs = outside(&sandbox, &["orchestration", "reset", "--scope", "messages"]);
    assert_eq!(reset_msgs["cleared"]["messages"], 1);
    let receipt = outside(&sandbox, &["orchestration", "request-show", "req-cli-msg"]);
    assert_eq!(receipt["state"], "applied");

    // Decision gate plan_approval pauses run, then gate-resolve resumes run to running.
    let gate = outside(
        &sandbox,
        &[
            "orchestration",
            "gate-create",
            "--run",
            &run_id,
            "--milestone",
            &ms_id,
            "--type",
            "plan-approval",
            "--option",
            "approve",
            "--option",
            "reject",
            "--pause-run",
            "true",
            "Approve plan",
        ],
    );
    let gate_id = id_of(&gate["gate"]);
    let paused_show = outside(&sandbox, &["orchestration", "run-show", &run_id]);
    assert_eq!(paused_show["run"]["phase"], "awaiting_plan_approval");

    let resolved = outside(
        &sandbox,
        &[
            "orchestration",
            "gate-resolve",
            &gate_id,
            "--status",
            "approved",
            "--decision",
            "approve",
            "--resolved-by",
            "user",
        ],
    );
    assert_eq!(resolved["gate"]["status"], "approved");

    let resumed_show = outside(&sandbox, &["orchestration", "run-show", &run_id]);
    assert_eq!(resumed_show["run"]["phase"], "running");

    // Phase update via CLI.
    let phased = outside(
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
    assert_eq!(phased["run"]["phase"], "paused");
    assert_eq!(phased["run"]["pause_reason"], "user");

    // Blocking `ask`: spawn CLI child running `ask`, resolve via `gate-resolve`, and assert answer.
    let ask_args = with_json(&[
        "orchestration",
        "ask",
        "--run",
        &run_id,
        "--option",
        "yes",
        "--option",
        "no",
        "--timeout-ms",
        "15000",
        "Proceed with deploy?",
    ]);
    let mut ask_cmd = sandbox.command("default");
    ask_cmd.args(&ask_args).env_remove(TERMINAL_ENV);
    let ask_thread = std::thread::spawn(move || {
        let out = ask_cmd.output().expect("run ask command");
        assert!(
            out.status.success(),
            "ask exited {:?}: stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).expect("ask json")
    });

    let ask_gate_id = loop {
        let pending = outside(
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
        if let Some(found) = pending["gates"]
            .as_array()
            .and_then(|arr| arr.iter().find(|g| g["gate_type"] == "ask"))
        {
            break id_of(found);
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    outside(
        &sandbox,
        &[
            "orchestration",
            "gate-resolve",
            &ask_gate_id,
            "--status",
            "resolved",
            "--decision",
            "yes",
            "--resolved-by",
            "user",
        ],
    );

    let ask_doc = ask_thread.join().expect("ask thread");
    assert_eq!(ask_doc["result"]["decision"], "yes");

    // `ask` timeout fails cleanly with `orchestration.invalid_transition`.
    let timed_out = error_in(
        &sandbox,
        None,
        &[
            "orchestration",
            "ask",
            "--run",
            &run_id,
            "--timeout-ms",
            "100",
            "Timeout check?",
        ],
    );
    assert_eq!(timed_out["code"], "orchestration.invalid_transition");

    // Artifacts write / read / list.
    let written = outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-write",
            "--run",
            &run_id,
            "--milestone",
            &ms_id,
            "--kind",
            "spec",
            "--name",
            "SPEC.md",
            "--content",
            "# Spec body",
        ],
    );
    let art_id = id_of(&written["artifact"]);

    let read_by_name = outside(
        &sandbox,
        &[
            "orchestration",
            "artifact-read",
            "--run",
            &run_id,
            "--kind",
            "spec",
            "--name",
            "SPEC.md",
        ],
    );
    assert_eq!(read_by_name["id"], art_id);
    assert_eq!(read_by_name["content"], "# Spec body");

    let art_list = outside(
        &sandbox,
        &["orchestration", "artifact-list", "--run", &run_id],
    );
    assert_eq!(count(&art_list, "artifacts"), Some(1));

    // `worker-done` with an unknown dispatch fails cleanly with `orchestration.dispatch_not_found`.
    let wd_err = error_in(
        &sandbox,
        None,
        &[
            "orchestration",
            "worker-done",
            "--dispatch",
            "missing-dispatch",
        ],
    );
    assert_eq!(wd_err["code"], "orchestration.dispatch_not_found");

    // Text mode smoke check on `milestone-list` & `artifact-list`.
    let text_out = text_run(
        &sandbox,
        &["orchestration", "milestone-list", "--run", &run_id],
    )
    .success()
    .get_output()
    .stdout
    .clone();
    assert!(
        String::from_utf8_lossy(&text_out).contains("Foundation"),
        "{}",
        String::from_utf8_lossy(&text_out)
    );
}
