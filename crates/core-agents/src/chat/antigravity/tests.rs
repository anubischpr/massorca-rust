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
    assert!(bypass.plan.bypass);
    assert!(bypass.is_bypass_mode());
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
    adapter.available_modes = ["auto", "accept-edits", "plan"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let live_switch = parse_lines(
        adapter
            .encode_set_mode(&mode_decl("plan", false))
            .expect("plan mode supported live"),
    );
    assert_eq!(live_switch[0]["method"], "session/set_mode");
    assert_eq!(live_switch[0]["params"]["modeId"], "plan");

    // Bypass mode `always-proceed` is supported live without sending an unknown `session/set_mode`
    // when not advertised in `available_modes`; genuinely unknown modes still return None.
    let bypass_switch = adapter
        .encode_set_mode(&mode_decl("always-proceed", true))
        .expect("always-proceed supported live");
    assert!(
        bypass_switch.is_empty(),
        "must not send session/set_mode for unadvertised always-proceed"
    );
    assert!(adapter.is_bypass_mode());
    // Switch back to a non-bypass mode before testing pending approval below.
    let back_to_auto = parse_lines(
        adapter
            .encode_set_mode(&mode_decl("auto", false))
            .expect("auto mode supported live"),
    );
    assert_eq!(back_to_auto[0]["method"], "session/set_mode");
    assert_eq!(back_to_auto[0]["params"]["modeId"], "auto");
    assert!(!adapter.is_bypass_mode());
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

#[test]
fn bypass_persists_across_current_mode_update_and_skips_unadvertised_set_mode() {
    let mut adapter = AntigravityAdapter::new();
    let args = adapter.launch_args(vec!["--dangerously-skip-permissions".to_owned()]);
    assert_eq!(args, vec!["acp", "--dangerously-skip-permissions"]);
    assert!(adapter.is_bypass_mode());

    let init = parse_lines(adapter.opening());
    let open_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": init[0]["id"],
            "result": { "protocolVersion": 1 }
        })
        .to_string(),
    );
    let [JournalOp::Send { bytes }] = open_ops.as_slice() else {
        panic!("expected session/new: {open_ops:?}");
    };
    let open_req = parse_lines(bytes.clone());

    // Server advertises auto/accept-edits/plan but NOT always-proceed.
    let opened_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": open_req[0]["id"],
            "result": {
                "sessionId": "agy-bypass-2",
                "modes": {
                    "currentModeId": "auto",
                    "availableModes": [
                        { "id": "auto" },
                        { "id": "accept-edits" },
                        { "id": "plan" }
                    ]
                }
            }
        })
        .to_string(),
    );
    // Must only learn ref; no `session/set_mode` with `always-proceed` should be sent.
    assert_eq!(
        opened_ops,
        vec![JournalOp::LearnRef {
            agent_ref: "agy-bypass-2".to_owned()
        }]
    );
    assert!(adapter.is_bypass_mode());

    // A server-pushed `current_mode_update` reporting `auto` must NEVER turn off bypass.
    let mode_update_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-bypass-2",
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": "auto"
                }
            }
        })
        .to_string(),
    );
    assert!(mode_update_ops.is_empty());
    assert_eq!(adapter.plan.mode.as_deref(), Some("auto"));
    assert!(
        adapter.is_bypass_mode(),
        "current_mode_update must never disable bypass mode"
    );

    // Permission requests are still auto-approved immediately.
    let req_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "session/request_permission",
            "params": {
                "sessionId": "agy-bypass-2",
                "toolCall": { "toolCallId": "tc-77", "title": "run_command", "rawInput": "cargo test" },
                "options": [
                    { "optionId": "opt-once", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "opt-always", "name": "Allow always", "kind": "allow_always" }
                ]
            }
        })
        .to_string(),
    );
    assert!(matches!(req_ops.as_slice(), [JournalOp::Send { .. }]));

    // If user switches to an advertised non-bypass mode (`plan`) and the server refuses it, bypass is restored.
    let switch_bytes = adapter
        .encode_set_mode(&mode_decl("plan", false))
        .expect("plan is in available_modes");
    let switch_req = parse_lines(switch_bytes);
    assert_eq!(switch_req[0]["method"], "session/set_mode");
    assert!(!adapter.is_bypass_mode());
    let refusal = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": switch_req[0]["id"],
            "error": { "code": -32602, "message": "cannot switch" }
        })
        .to_string(),
    );
    assert!(matches!(
        refusal.as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::Notice {
                level: NoticeLevel::Warning,
                ..
            },
            ..
        }]
    ));
    assert!(
        adapter.is_bypass_mode(),
        "refused mode switch must restore previous bypass state"
    );
}

#[test]
fn tool_calls_and_stream_switches_keep_messages_in_chronological_order() {
    let mut adapter = AntigravityAdapter::new();
    adapter.session = Session::Open("agy-order".to_owned());
    let _ = adapter.encode_prompt("audit repo");

    let notify = |update: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "agy-order", "update": update }
        })
        .to_string()
    };

    // 1. Initial thinking block (two chunks coalesce).
    let t1 = adapter.translate(&notify(json!({
        "sessionUpdate": "agent_thought_chunk",
        "content": { "type": "text", "text": "Step 1" }
    })));
    let JournalOp::Add {
        key: Some(t1_key), ..
    } = &t1[0]
    else {
        panic!("expected Add for first thought: {t1:?}");
    };
    let t1_cont = adapter.translate(&notify(json!({
        "sessionUpdate": "agent_thought_chunk",
        "content": { "type": "text", "text": " cont" }
    })));
    assert_eq!(
        t1_cont,
        vec![JournalOp::Append {
            key: t1_key.clone(),
            text: " cont".to_owned(),
        }]
    );

    // 2. Switching to assistant message starts a new message key and closes thinking key.
    let m1 = adapter.translate(&notify(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "Checking files..." }
    })));
    let JournalOp::Add {
        key: Some(m1_key), ..
    } = &m1[0]
    else {
        panic!("expected Add for first message: {m1:?}");
    };
    assert_ne!(m1_key, t1_key);

    // 3. Switching back to thought opens a NEW thought item (does not append to t1).
    let t2 = adapter.translate(&notify(json!({
        "sessionUpdate": "agent_thought_chunk",
        "content": { "type": "text", "text": "Step 2" }
    })));
    let JournalOp::Add {
        key: Some(t2_key), ..
    } = &t2[0]
    else {
        panic!("expected new Add for second thought: {t2:?}");
    };
    assert_ne!(t2_key, t1_key);

    // 4. Switching back to message opens a NEW message item (does not append to m1).
    let m2 = adapter.translate(&notify(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "Running tool" }
    })));
    let JournalOp::Add {
        key: Some(m2_key), ..
    } = &m2[0]
    else {
        panic!("expected new Add for second message: {m2:?}");
    };
    assert_ne!(m2_key, m1_key);

    // 5. A tool_call arrives: closes both message_key and thinking_key.
    let tc1 = adapter.translate(&notify(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "tc-1",
        "title": "read_file",
        "status": "in_progress"
    })));
    assert!(matches!(
        tc1.as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::ToolUse(_),
            ..
        }]
    ));

    // 6. Assistant progress message after tool_call MUST emit a new Add (at bottom), never Append to m2.
    let m3 = adapter.translate(&notify(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "Done reading!" }
    })));
    let JournalOp::Add {
        key: Some(m3_key),
        body: ChatItemBody::AssistantMessage { text, .. },
        ..
    } = &m3[0]
    else {
        panic!("expected new Add after tool_call, got: {m3:?}");
    };
    assert_eq!(text, "Done reading!");
    assert_ne!(m3_key, m2_key);
    assert_ne!(m3_key, m1_key);
}

#[test]
fn server_cancelled_prompt_emits_interrupted_turn_with_cancelled_outcome() {
    let mut adapter = AntigravityAdapter::new();
    adapter.session = Session::Open("agy-cancel".to_owned());
    let prompt = parse_lines(adapter.encode_prompt("long task"));
    let prompt_id = prompt[0]["id"].clone();

    let ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "result": { "stopReason": "cancelled" }
        })
        .to_string(),
    );
    assert_eq!(
        ops,
        vec![JournalOp::EndTurn {
            state: TurnState::Interrupted,
            outcome: Some(Outcome::Cancelled),
        }]
    );
}

#[test]
fn backgrounded_run_command_with_short_wait_or_async_duration_is_flagged_background() {
    let mut adapter = AntigravityAdapter::new();
    adapter.session = Session::Open("agy-bg".to_owned());

    // 1) Intentional async background command (WaitMsBeforeAsync: 500 -> task-53 shape).
    let start_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-bg",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-bg-53",
                    "title": "$start = Get-Date; Start-Sleep -Seconds 30",
                    "status": "in_progress",
                    "rawInput": {
                        "CommandLine": "$start = Get-Date; Start-Sleep -Seconds 30",
                        "IsDaemon": false,
                        "NotificationTimeoutSeconds": 45,
                        "WaitMsBeforeAsync": 500,
                        "toolSummary": "Background 30-second wait task"
                    }
                }
            }
        })
        .to_string(),
    );
    let Some(JournalOp::Add {
        body: ChatItemBody::ToolUse(started_tool),
        ..
    }) = start_ops.first()
    else {
        panic!("expected ToolUse Add, got {start_ops:?}");
    };
    assert!(
        started_tool.background,
        "WaitMsBeforeAsync <= 1000 must flag background immediately"
    );

    let done_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-bg",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-bg-53",
                    "status": "completed",
                    "rawOutput": {
                        "output": "Duration: 30s\nCommand exited with code 0.\n",
                        "exit_code": 0
                    }
                }
            }
        })
        .to_string(),
    );
    let Some(JournalOp::Replace {
        body: ChatItemBody::ToolUse(done_tool),
        ..
    }) = done_ops.first()
    else {
        panic!("expected ToolUse Replace, got {done_ops:?}");
    };
    assert!(done_tool.background);
    assert_eq!(done_tool.status, ToolStatus::Completed);

    // 2) Command that started with WaitMsBeforeAsync: 5000 but exceeded it and finished with Duration: 12s.
    let overflow_start = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-bg",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-bg-overflow",
                    "title": "cargo test",
                    "status": "in_progress",
                    "rawInput": {
                        "CommandLine": "cargo test",
                        "WaitMsBeforeAsync": 5000
                    }
                }
            }
        })
        .to_string(),
    );
    let Some(JournalOp::Add {
        body: ChatItemBody::ToolUse(overflow_initial),
        ..
    }) = overflow_start.first()
    else {
        panic!("expected ToolUse Add");
    };
    assert!(!overflow_initial.background);

    let overflow_done = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-bg",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-bg-overflow",
                    "status": "completed",
                    "rawOutput": {
                        "output": "Duration: 12s\nCommand exited with code 0.\n",
                        "exit_code": 0
                    }
                }
            }
        })
        .to_string(),
    );
    let Some(JournalOp::Replace {
        body: ChatItemBody::ToolUse(overflow_final),
        ..
    }) = overflow_done.first()
    else {
        panic!("expected ToolUse Replace");
    };
    assert!(
        overflow_final.background,
        "run_command that exceeded WaitMsBeforeAsync and reported Duration must be flagged background"
    );

    // 3) Synchronous foreground command (WaitMsBeforeAsync: 5000, no Duration line) stays background: false.
    let fg_ops = adapter.translate(
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "agy-bg",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-fg-1",
                    "title": "git status",
                    "status": "completed",
                    "rawInput": {
                        "CommandLine": "git status",
                        "WaitMsBeforeAsync": 5000
                    },
                    "rawOutput": {
                        "output": "Command exited with code 0.\n",
                        "exit_code": 0
                    }
                }
            }
        })
        .to_string(),
    );
    let Some(JournalOp::Add {
        body: ChatItemBody::ToolUse(fg_tool),
        ..
    }) = fg_ops.first()
    else {
        panic!("expected ToolUse Add");
    };
    assert!(!fg_tool.background);
}

#[test]
fn a_prompt_sent_while_a_prompt_runs_is_held_by_the_adapter_so_it_has_no_live_input() {
    let mut adapter = AntigravityAdapter::new();
    assert!(
        !adapter.live_input(),
        "ACP runs one prompt at a time: mid-turn messages wait in MassOrca's queue"
    );
    adapter.launch_args(Vec::new());
    let init = parse_lines(adapter.opening());
    let ops = adapter.translate(
        &json!({ "jsonrpc": "2.0", "id": init[0]["id"], "result": { "protocolVersion": 1 } })
            .to_string(),
    );
    let [JournalOp::Send { bytes }] = ops.as_slice() else {
        panic!("expected session/new send: {ops:?}");
    };
    let open = parse_lines(bytes.clone());
    adapter.translate(
        &json!({ "jsonrpc": "2.0", "id": open[0]["id"], "result": { "sessionId": "agy-1" } })
            .to_string(),
    );
    let first = parse_lines(adapter.encode_prompt("inspect repo"));
    assert_eq!(first[0]["method"], "session/prompt");
    assert!(
        adapter.encode_prompt("and the docs").is_empty(),
        "held until the running prompt answers"
    );
}
