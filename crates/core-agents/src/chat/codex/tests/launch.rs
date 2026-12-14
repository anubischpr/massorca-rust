use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{ChatItemBody, NoticeLevel, TurnState};
use serde_json::json;

use super::super::CodexAdapter;
use super::{feed, lines, sent};
use crate::chat::adapter::{ChatAdapter, JournalOp};

fn expected_app_server_args(base: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = base.iter().map(|&arg| arg.to_owned()).collect();
    if cfg!(windows) {
        args.push("--disable".to_owned());
        args.push("unified_exec".to_owned());
        args.push("--disable".to_owned());
        args.push("unified_exec_tty".to_owned());
    }
    args
}

#[test]
fn the_instructions_override_reaches_app_server_beside_the_effort() {
    let mut adapter = CodexAdapter::new();
    let args = adapter.launch_args(
        [
            "-c",
            "developer_instructions=\"be brief\"",
            "-c",
            "model_reasoning_effort=high",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    assert_eq!(
        args,
        expected_app_server_args(&[
            "app-server",
            "-c",
            "developer_instructions=\"be brief\"",
            "-c",
            "model_reasoning_effort=high",
        ])
    );
}

#[test]
fn the_launch_plan_becomes_app_server_with_its_overrides_and_the_threads_settings() {
    let mut adapter = CodexAdapter::new();
    let args = adapter.launch_args(
        [
            "resume",
            "thr-9",
            "--sandbox",
            "workspace-write",
            "--ask-for-approval",
            "on-request",
            "-m",
            "gpt-5.5",
            "-c",
            "model_reasoning_effort=high",
            "-c",
            "notify=[\"x\"]",
            "-c",
            "approval_policy=never",
            "--search",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    assert_eq!(
        args,
        expected_app_server_args(&["app-server", "-c", "model_reasoning_effort=high"])
    );
    let opening = lines(&adapter.opening());
    let ops = feed(
        &mut adapter,
        json!({ "id": opening[0]["id"], "result": {} }),
    );
    let out = sent(&ops);
    assert_eq!(out[0], json!({ "method": "initialized", "params": {} }));
    assert_eq!(out[1]["method"], "thread/resume");
    assert_eq!(
        out[1]["params"],
        json!({ "threadId": "thr-9", "excludeTurns": true, "model": "gpt-5.5",
                "sandbox": "workspace-write", "approvalPolicy": "on-request" })
    );
    assert!(out.iter().all(|line| line.get("jsonrpc").is_none()));
}

#[test]
fn the_developer_instructions_reach_the_app_server_beside_the_effort() {
    let mut adapter = CodexAdapter::new();
    let args = adapter.launch_args(
        [
            "-c",
            "developer_instructions=\"be brief\"",
            "-c",
            "model_reasoning_effort=high",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    assert_eq!(
        args,
        expected_app_server_args(&[
            "app-server",
            "-c",
            "developer_instructions=\"be brief\"",
            "-c",
            "model_reasoning_effort=high",
        ])
    );
}

#[test]
fn the_bypass_and_auto_review_modes_are_the_threads_policy_and_no_mode_asks() {
    let mut adapter = CodexAdapter::new();
    adapter.launch_args(Vec::new());
    let (_, params) = super::super::launch::open_thread(&adapter.plan);
    assert_eq!(
        params,
        json!({ "sandbox": "workspace-write", "approvalPolicy": "on-request" })
    );
    adapter.launch_args(vec![
        "--dangerously-bypass-approvals-and-sandbox".to_owned(),
    ]);
    let (_, params) = super::super::launch::open_thread(&adapter.plan);
    assert_eq!(
        params,
        json!({ "sandbox": "danger-full-access", "approvalPolicy": "never" })
    );
    adapter.launch_args(vec!["--approve-for-me".to_owned()]);
    let (method, params) = super::super::launch::open_thread(&adapter.plan);
    assert_eq!(method, "thread/start");
    assert_eq!(params["approvalsReviewer"], "auto_review");
}

#[test]
fn a_prompt_waits_for_the_thread_and_the_thread_id_is_learned() {
    let mut adapter = CodexAdapter::new();
    adapter.launch_args(Vec::new());
    adapter.opening();
    assert!(
        adapter.encode_prompt("hello").is_empty(),
        "the thread is not open yet"
    );
    feed(&mut adapter, json!({ "id": 1, "result": {} }));
    let ops = feed(
        &mut adapter,
        json!({ "id": 2, "result": { "thread": { "id": "thr-1" } } }),
    );
    assert_eq!(
        ops[0],
        JournalOp::LearnRef {
            agent_ref: "thr-1".to_owned()
        }
    );
    let turn = &sent(&ops)[0];
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(
        turn["params"],
        json!({ "threadId": "thr-1", "input": [{ "type": "text", "text": "hello" }] })
    );
    // Once open, a prompt goes out at once.
    assert_eq!(
        lines(&adapter.encode_prompt("again"))[0]["method"],
        "turn/start"
    );
}

#[test]
fn a_refused_thread_is_an_error_and_the_waiting_turn_ends_failed() {
    let mut adapter = CodexAdapter::new();
    adapter.launch_args(vec!["resume".to_owned(), "thr-gone".to_owned()]);
    adapter.opening();
    adapter.encode_prompt("hello");
    feed(&mut adapter, json!({ "id": 1, "result": {} }));
    let ops = feed(
        &mut adapter,
        json!({ "id": 2, "error": { "code": -32600, "message": "no rollout found" } }),
    );
    assert!(
        matches!(&ops[0], JournalOp::Add { body: ChatItemBody::Notice { level: NoticeLevel::Error, text }, .. }
        if text.contains("no rollout found"))
    );
    assert_eq!(
        ops[1],
        JournalOp::EndTurn {
            state: TurnState::Completed,
            outcome: Some(Outcome::Failure)
        }
    );
}

#[test]
fn set_mode_updates_thread_before_open_and_overrides_subsequent_turns_after_open() {
    use crate::kind::PermissionModeDecl;

    let mode = |id: &str, args: &[&str]| PermissionModeDecl {
        id: id.to_owned(),
        label: id.to_owned(),
        description: None,
        args: args.iter().map(|&s| s.to_owned()).collect(),
        launch_values: Vec::new(),
        live_switch: None,
        bypass: id == "full-access",
        may_fall_back: false,
        icon: None,
        tone: None,
        selectable: true,
    };

    // Before the thread opens, encode_set_mode updates thread/start params directly.
    let mut pre_open = CodexAdapter::new();
    pre_open.launch_args(vec![
        "--sandbox".to_owned(),
        "workspace-write".to_owned(),
        "--ask-for-approval".to_owned(),
        "on-request".to_owned(),
    ]);
    pre_open.opening();
    assert_eq!(
        pre_open.encode_set_mode(&mode(
            "read-only-never",
            &["--sandbox", "read-only", "--ask-for-approval", "never"]
        )),
        Some(Vec::new())
    );
    let ops = feed(&mut pre_open, json!({ "id": 1, "result": {} }));
    let thread_start = &sent(&ops)[1];
    assert_eq!(thread_start["method"], "thread/start");
    assert_eq!(thread_start["params"]["sandbox"], "read-only");
    assert_eq!(thread_start["params"]["approvalPolicy"], "never");

    // Once the thread is open, encode_set_mode overrides approvalPolicy/sandboxPolicy/approvalsReviewer on turn/start.
    let mut adapter = CodexAdapter::new();
    adapter.launch_args(vec!["--approve-for-me".to_owned()]);
    adapter.opening();
    feed(&mut adapter, json!({ "id": 1, "result": {} }));
    feed(
        &mut adapter,
        json!({ "id": 2, "result": { "thread": { "id": "thr-1" } } }),
    );
    assert_eq!(
        adapter.encode_set_mode(&mode(
            "full-access",
            &["--dangerously-bypass-approvals-and-sandbox"]
        )),
        Some(Vec::new())
    );
    let turn = &lines(&adapter.encode_prompt("run it"))[0];
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["approvalPolicy"], "never");
    assert_eq!(
        turn["params"]["sandboxPolicy"],
        json!({ "type": "dangerFullAccess" })
    );
    assert_eq!(
        turn["params"]["approvalsReviewer"], "user",
        "switching away from auto-review explicitly resets approvalsReviewer to user"
    );

    // A mode without Codex policy flags is not live-switchable.
    assert_eq!(adapter.encode_set_mode(&mode("empty", &[])), None);
}

#[test]
fn windows_app_server_disables_unified_exec_by_default() {
    let (windows_args, _) = super::super::launch::plan_with_windows_defaults(
        vec!["-m".to_owned(), "gpt-6.3-astra".to_owned()],
        true,
    );
    assert_eq!(
        windows_args,
        [
            "app-server",
            "--disable",
            "unified_exec",
            "--disable",
            "unified_exec_tty"
        ]
    );

    let (unix_args, _) = super::super::launch::plan_with_windows_defaults(
        vec!["-m".to_owned(), "gpt-6.3-astra".to_owned()],
        false,
    );
    assert_eq!(unix_args, ["app-server"]);
}

#[test]
fn explicit_unified_exec_override_is_preserved_on_windows() {
    for (input, expected) in [
        (
            vec!["--enable".to_owned(), "unified_exec".to_owned()],
            vec![
                "app-server",
                "--enable",
                "unified_exec",
                "--disable",
                "unified_exec_tty",
            ],
        ),
        (
            vec!["--disable".to_owned(), "unified_exec".to_owned()],
            vec![
                "app-server",
                "--disable",
                "unified_exec",
                "--disable",
                "unified_exec_tty",
            ],
        ),
        (
            vec!["-c".to_owned(), "features.unified_exec=true".to_owned()],
            vec![
                "app-server",
                "-c",
                "features.unified_exec=true",
                "--disable",
                "unified_exec_tty",
            ],
        ),
        (
            vec!["--config=features.unified_exec=true".to_owned()],
            vec![
                "app-server",
                "-c",
                "features.unified_exec=true",
                "--disable",
                "unified_exec_tty",
            ],
        ),
        (
            vec!["--enable".to_owned(), "unified_exec_tty".to_owned()],
            vec![
                "app-server",
                "--enable",
                "unified_exec_tty",
                "--disable",
                "unified_exec",
            ],
        ),
        (
            vec!["-c".to_owned(), "features.unified_exec_tty=true".to_owned()],
            vec![
                "app-server",
                "-c",
                "features.unified_exec_tty=true",
                "--disable",
                "unified_exec",
            ],
        ),
        (
            vec![
                "--enable".to_owned(),
                "unified_exec".to_owned(),
                "--enable".to_owned(),
                "unified_exec_tty".to_owned(),
            ],
            vec![
                "app-server",
                "--enable",
                "unified_exec",
                "--enable",
                "unified_exec_tty",
            ],
        ),
    ] {
        let (args, _) = super::super::launch::plan_with_windows_defaults(input, true);
        assert_eq!(args, expected);
    }
}
