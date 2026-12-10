use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{
    ApprovalDecision, ApprovalScope, ChatItemBody, DiffStatus, MessageState, NoticeLevel,
    PlanStatus, ToolStatus, TurnState,
};
use serde_json::{Value, json};

use super::*;
use crate::chat::adapter::approval_key;
use crate::kind::PermissionModeDecl;

fn parse_lines(bytes: Vec<u8>) -> Vec<Value> {
    String::from_utf8(bytes)
        .expect("utf-8")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect()
}

fn mode_decl(id: &str, bypass: bool) -> PermissionModeDecl {
    PermissionModeDecl {
        id: id.to_owned(),
        label: id.to_owned(),
        description: None,
        args: Vec::new(),
        launch_values: Vec::new(),
        live_switch: None,
        bypass,
        may_fall_back: false,
        icon: None,
        tone: None,
        selectable: true,
    }
}

#[test]
fn launch_args_extracts_acp_session_plan_and_keeps_bypass_flag() {
    let mut adapter = AntigravityAdapter::new();
    let args = adapter.launch_args(vec![
        "--mode=accept-edits".to_owned(),
        "--model".to_owned(),
        "gemini-3-pro".to_owned(),
        "--effort".to_owned(),
        "high".to_owned(),
        "--conversation".to_owned(),
        "conv-42".to_owned(),
        "--sandbox".to_owned(),
    ]);
    assert_eq!(args, vec!["acp", "--sandbox"]);
    assert_eq!(adapter.plan.resume.as_deref(), Some("conv-42"));
    assert_eq!(adapter.plan.mode.as_deref(), Some("accept-edits"));
    assert_eq!(adapter.plan.model.as_deref(), Some("gemini-3-pro"));
    assert_eq!(adapter.plan.effort.as_deref(), Some("high"));

    let mut bypass = AntigravityAdapter::new();
    let bypass_args = bypass.launch_args(vec!["--dangerously-skip-permissions".to_owned()]);
    assert_eq!(bypass_args, vec!["acp", "--dangerously-skip-permissions"]);
    assert_eq!(bypass.plan.mode.as_deref(), Some("always-proceed"));
}

#[test]
fn handshake_opens_session_learns_ref_sets_options_and_releases_queued_prompt() {
    let mut adapter = AntigravityAdapter::new();
    adapter.launch_args(vec![
        "--mode=plan".to_owned(),
        "--model".to_owned(),
        "gemini-4-carbon".to_owned(),
        "--effort".to_owned(),
        "high".to_owned(),
    ]);
    let init = parse_lines(adapter.opening());
    assert_eq!(init.len(), 1);
    assert_eq!(init[0]["method"], "initialize");
    assert_eq!(init[0]["params"]["protocolVersion"], 1);

    // Prompt sent during handshake is queued until session/new returns.
    assert!(adapter.encode_prompt("inspect repo").is_empty());

    let ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": init[0]["id"],
            "result": { "protocolVersion": 1 }
        })
        .to_string(),
    );
    let [JournalOp::Send { bytes }] = ops.as_slice() else {
        panic!("expected session/new send: {ops:?}");
    };
    let open = parse_lines(bytes.clone());
    assert_eq!(open[0]["method"], "session/new");

    let ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": open[0]["id"],
            "result": {
                "sessionId": "agy-sess-1",
                "modes": {
                    "currentModeId": "auto",
                    "availableModes": [
                        { "id": "auto" },
                        { "id": "accept-edits" },
                        { "id": "plan" }
                    ]
                },
                "configOptions": [
                    { "id": "reasoning_effort", "category": "thought_level" }
                ]
            }
        })
        .to_string(),
    );
    assert_eq!(
        ops[0],
        JournalOp::LearnRef {
            agent_ref: "agy-sess-1".to_owned()
        }
    );
    let JournalOp::Send { bytes: cfg_bytes } = &ops[1] else {
        panic!("expected mode/model/config send: {ops:?}");
    };
    let cfg_msgs = parse_lines(cfg_bytes.clone());
    assert_eq!(cfg_msgs.len(), 3);
    assert_eq!(cfg_msgs[0]["method"], "session/set_mode");
    assert_eq!(cfg_msgs[0]["params"]["modeId"], "plan");
    assert_eq!(cfg_msgs[1]["method"], "session/set_model");
    assert_eq!(cfg_msgs[1]["params"]["modelId"], "gemini-4-carbon");
    assert_eq!(cfg_msgs[2]["method"], "session/set_config_option");
    assert_eq!(cfg_msgs[2]["params"]["configId"], "reasoning_effort");
    assert_eq!(cfg_msgs[2]["params"]["value"], "high");

    let JournalOp::Send {
        bytes: prompt_bytes,
    } = &ops[2]
    else {
        panic!("expected prompt send: {ops:?}");
    };
    let prompt_msgs = parse_lines(prompt_bytes.clone());
    assert_eq!(prompt_msgs[0]["method"], "session/prompt");
    assert_eq!(prompt_msgs[0]["params"]["sessionId"], "agy-sess-1");
    assert_eq!(
        prompt_msgs[0]["params"]["prompt"][0]["text"],
        "inspect repo"
    );
}

#[test]
fn streams_thinking_text_tools_diffs_plans_usage_and_finishes_turn() {
    let mut adapter = AntigravityAdapter::new();
    adapter.session = Session::Open("agy-1".to_owned());
    let prompt = parse_lines(adapter.encode_prompt("run check"));
    let prompt_id = prompt[0]["id"].clone();

    let notify = |update: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "agy-1", "update": update }
        })
        .to_string()
    };

    let thought_key = format!("thought:{}:1:1", adapter.run);
    let msg_key = format!("msg:{}:1:2", adapter.run);
    assert_eq!(
        adapter.translate(&notify(json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": { "type": "text", "text": "Thinking..." }
        }))),
        vec![JournalOp::Add {
            key: Some(thought_key),
            parent: None,
            body: ChatItemBody::Thinking {
                text: "Thinking...".to_owned(),
                state: MessageState::Running,
            },
        }]
    );

    assert_eq!(
        adapter.translate(&notify(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Hello" }
        }))),
        vec![JournalOp::Add {
            key: Some(msg_key.clone()),
            parent: None,
            body: ChatItemBody::AssistantMessage {
                text: "Hello".to_owned(),
                state: MessageState::Running,
            },
        }]
    );
    assert_eq!(
        adapter.translate(&notify(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": " world" }
        }))),
        vec![JournalOp::Append {
            key: msg_key,
            text: " world".to_owned(),
        }]
    );

    let tool_start = adapter.translate(&notify(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "tc-1",
        "title": "edit_file",
        "status": "in_progress",
        "rawInput": { "path": "src/lib.rs" }
    })));
    assert!(matches!(
        tool_start.as_slice(),
        [JournalOp::Add { body: ChatItemBody::ToolUse(tool), .. }] if tool.tool_use_id == "tc-1" && tool.status == ToolStatus::Updated
    ));

    let tool_done = adapter.translate(&notify(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "tc-1",
        "status": "completed",
        "rawOutput": "updated",
        "content": [
            { "type": "diff", "path": "src/lib.rs", "oldText": "a", "newText": "b" }
        ]
    })));
    assert!(matches!(
        tool_done.as_slice(),
        [
            JournalOp::Replace { body: ChatItemBody::ToolUse(tool), .. },
            JournalOp::Add { body: ChatItemBody::Diff { path, status: DiffStatus::Modified, patch, .. }, .. }
        ] if tool.status == ToolStatus::Completed && path == "src/lib.rs" && patch == "b"
    ));

    let plan = adapter.translate(&notify(json!({
        "sessionUpdate": "plan",
        "entries": [{ "content": "Verify tests", "status": "in_progress" }]
    })));
    assert!(matches!(
        plan.as_slice(),
        [JournalOp::Add { body: ChatItemBody::Plan { entries, .. }, .. }] if entries[0].status == PlanStatus::InProgress
    ));

    let usage = adapter.translate(&notify(json!({
        "sessionUpdate": "usage_update",
        "used": 120,
        "inputTokens": 100,
        "outputTokens": 20
    })));
    assert!(matches!(usage.as_slice(), [JournalOp::Usage { usage }] if usage.total_tokens == 120));

    let end = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "result": { "stopReason": "end_turn" }
        })
        .to_string(),
    );
    assert_eq!(
        end,
        vec![JournalOp::EndTurn {
            state: TurnState::Completed,
            outcome: Some(Outcome::Success),
        }]
    );
}

#[test]
fn permissions_live_mode_switch_and_interrupt_work() {
    let mut adapter = AntigravityAdapter::new();
    // Live switch while Opening stores mode in plan.
    let opening_switch = adapter.encode_set_mode(&mode_decl("accept-edits", false));
    assert_eq!(opening_switch, Some(Vec::new()));
    assert_eq!(adapter.plan.mode.as_deref(), Some("accept-edits"));

    adapter.session = Session::Open("agy-2".to_owned());
    let live_switch = parse_lines(
        adapter
            .encode_set_mode(&mode_decl("plan", false))
            .expect("plan mode supported live"),
    );
    assert_eq!(live_switch[0]["method"], "session/set_mode");
    assert_eq!(live_switch[0]["params"]["modeId"], "plan");

    // Bypass mode `always-proceed` is supported live; genuinely unknown modes still return None.
    let bypass_switch = parse_lines(
        adapter
            .encode_set_mode(&mode_decl("always-proceed", true))
            .expect("always-proceed supported live"),
    );
    assert_eq!(bypass_switch[0]["method"], "session/set_mode");
    assert_eq!(bypass_switch[0]["params"]["modeId"], "always-proceed");
    // Switch back to a non-bypass mode before testing pending approval below.
    adapter.encode_set_mode(&mode_decl("auto", false));
    assert_eq!(
        adapter.encode_set_mode(&mode_decl("unknown-mode", true)),
        None
    );

    // Permission request and approval answer.
    let req_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {
                "sessionId": "agy-2",
                "toolCall": { "toolCallId": "tc-9", "title": "run_command", "rawInput": { "command": "ls" } },
                "options": [
                    { "optionId": "opt-once", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "opt-always", "name": "Allow always", "kind": "allow_always" },
                    { "optionId": "opt-deny", "name": "Reject", "kind": "reject_once" }
                ]
            }
        })
        .to_string(),
    );
    let req_id = format!("{}:99", adapter.run);
    assert!(matches!(
        req_ops.as_slice(),
        [JournalOp::Add { key: Some(key), body: ChatItemBody::Approval(approval), .. }]
            if *key == approval_key(&req_id) && approval.can_always
    ));

    let answer = parse_lines(
        adapter
            .encode_approval(
                &req_id,
                &ApprovalAnswer {
                    decision: ApprovalDecision::Allow,
                    scope: ApprovalScope::Always,
                    message: None,
                },
            )
            .expect("approval bytes"),
    );
    assert_eq!(answer[0]["id"], 99);
    assert_eq!(answer[0]["result"]["outcome"]["optionId"], "opt-always");
    adapter.forget_request(&req_id);

    // Start prompt and interrupt: sends cancel notification and skips late cancelled prompt response.
    let prompt = parse_lines(adapter.encode_prompt("work"));
    let prompt_id = prompt[0]["id"].clone();
    let cancel = parse_lines(adapter.encode_interrupt().expect("interrupt"));
    assert_eq!(cancel[0]["method"], "session/cancel");
    assert_eq!(cancel[0]["params"]["sessionId"], "agy-2");
    assert!(
        adapter
            .translate(
                &json!({
                    "jsonrpc": "2.0",
                    "id": prompt_id,
                    "result": { "stopReason": "cancelled" }
                })
                .to_string()
            )
            .is_empty()
    );
    let notice_ops = adapter.translate("not valid json");
    assert!(matches!(
        notice_ops.as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::Notice {
                level: NoticeLevel::Warning,
                ..
            },
            ..
        }]
    ));
}

#[test]
fn instructions_are_injected_once_into_first_session_prompt() {
    let mut adapter = AntigravityAdapter::new();
    adapter.set_instructions(crate::instructions::DELEGATION_INSTRUCTIONS.to_owned());
    adapter.launch_args(Vec::new());
    let init = parse_lines(adapter.opening());
    let ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": init[0]["id"],
            "result": { "protocolVersion": 1 }
        })
        .to_string(),
    );
    let [JournalOp::Send { bytes }] = ops.as_slice() else {
        panic!("expected session/new: {ops:?}");
    };
    let new_req = parse_lines(bytes.clone());
    adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": new_req[0]["id"],
            "result": { "sessionId": "agy-inst" }
        })
        .to_string(),
    );

    let first =
        parse_lines(adapter.encode_prompt("en una sesión hija manda con @claude a explorar"));
    assert_eq!(first[0]["method"], "session/prompt");
    let first_text = first[0]["params"]["prompt"][0]["text"]
        .as_str()
        .expect("prompt text");
    assert!(
        first_text.contains("[MassOrca system instructions:")
            && first_text.contains("massorca agent delegate")
            && first_text.contains("--kind"),
        "expected delegation instructions in first prompt: {first_text}"
    );
    assert!(
        first_text.ends_with("en una sesión hija manda con @claude a explorar"),
        "user prompt should follow instructions: {first_text}"
    );

    // Queued follow-up runs after the first turn completes without repeating instructions.
    assert!(adapter.encode_prompt("follow-up task").is_empty());
    let turn_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": first[0]["id"],
            "result": { "stopReason": "end_turn" }
        })
        .to_string(),
    );
    let second_bytes = turn_ops
        .into_iter()
        .find_map(|op| match op {
            JournalOp::Send { bytes } => Some(bytes),
            _ => None,
        })
        .expect("follow-up session/prompt send");
    let second = parse_lines(second_bytes);
    let second_text = second[0]["params"]["prompt"][0]["text"]
        .as_str()
        .expect("follow-up text");
    assert_eq!(
        second_text, "follow-up task",
        "instructions must only be injected once per live run"
    );
}

#[test]
fn bypass_mode_auto_approves_permission_requests_while_non_bypass_stays_pending() {
    let permission_req = |id: u64| {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": "agy-bypass",
                "toolCall": { "toolCallId": "tc-1", "title": "run_command", "rawInput": { "command": "ls" } },
                "options": [
                    { "optionId": "opt-once", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "opt-always", "name": "Allow always", "kind": "allow_always" },
                    { "optionId": "opt-deny", "name": "Reject", "kind": "reject_once" }
                ]
            }
        })
        .to_string()
    };

    // Launch in bypass mode (`--dangerously-skip-permissions` -> `always-proceed`).
    let mut bypass = AntigravityAdapter::new();
    bypass.launch_args(vec!["--dangerously-skip-permissions".to_owned()]);
    bypass.session = Session::Open("agy-bypass".to_owned());
    let ops = bypass.translate(&permission_req(10));
    let [JournalOp::Send { bytes }] = ops.as_slice() else {
        panic!("expected immediate Send in bypass mode: {ops:?}");
    };
    let sent = parse_lines(bytes.clone());
    assert_eq!(sent[0]["id"], 10);
    assert_eq!(sent[0]["result"]["outcome"]["outcome"], "selected");
    assert_eq!(sent[0]["result"]["outcome"]["optionId"], "opt-always");

    // Non-bypass mode yields ApprovalState::Pending.
    let mut normal = AntigravityAdapter::new();
    normal.launch_args(vec!["--mode=auto".to_owned()]);
    normal.session = Session::Open("agy-bypass".to_owned());
    let pending_ops = normal.translate(&permission_req(11));
    assert!(matches!(
        pending_ops.as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::Approval(approval),
            ..
        }] if approval.state == massorca_protocol::methods::chat::ApprovalState::Pending
    ));

    // Switching live to `always-proceed` immediately enables auto-approval.
    assert!(
        normal
            .encode_set_mode(&mode_decl("always-proceed", true))
            .is_some()
    );
    let live_ops = normal.translate(&permission_req(12));
    assert!(matches!(live_ops.as_slice(), [JournalOp::Send { .. }]));
}
