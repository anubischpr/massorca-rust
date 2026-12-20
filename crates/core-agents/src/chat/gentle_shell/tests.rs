use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{
    ApprovalDecision, ApprovalScope, ChatItemBody, DiffStatus, MessageState, NoticeLevel,
    ToolStatus, TurnState,
};
use serde_json::{Value, json};

use super::*;
use crate::chat::adapter::approval_key;
use crate::kind::PermissionModeDecl;

fn parse_line(bytes: Vec<u8>) -> Value {
    let text = String::from_utf8(bytes).expect("utf-8");
    let body = text.strip_suffix('\n').expect("trailing newline");
    assert!(!body.contains('\n'), "{text:?}");
    serde_json::from_str(body).expect("json line")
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
fn launch_args_and_env_wire_rpc_mode_resume_and_interactive_host() {
    let mut adapter = GentleShellAdapter::new();
    let args = adapter.launch_args(vec![
        "--model".to_owned(),
        "anthropic/claude-sonnet-4".to_owned(),
        "--thinking".to_owned(),
        "high".to_owned(),
        "--".to_owned(),
        "--session".to_owned(),
        "gs-sess-9".to_owned(),
    ]);
    assert_eq!(
        args,
        vec![
            "--",
            "--mode",
            "rpc",
            "--model",
            "anthropic/claude-sonnet-4",
            "--thinking",
            "high",
            "--session",
            "gs-sess-9",
        ]
    );
    assert_eq!(
        adapter.launch_env(),
        vec![("GENTLE_SHELL_INTERACTIVE_HOST".to_owned(), "1".to_owned())]
    );

    let opening = parse_line(adapter.opening());
    assert_eq!(opening["type"], "get_state");
    assert_eq!(
        adapter.translate(
            &json!({
                "id": opening["id"],
                "type": "response",
                "command": "get_state",
                "success": true,
                "data": { "sessionId": "gs-sess-9" }
            })
            .to_string()
        ),
        vec![JournalOp::LearnRef {
            agent_ref: "gs-sess-9".to_owned()
        }]
    );
}

#[test]
fn streams_thinking_text_tools_diffs_usage_and_settles_turn() {
    let mut adapter = GentleShellAdapter::new();
    let prompt = parse_line(adapter.encode_prompt("check build"));
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["message"], "check build");

    assert!(
        adapter
            .translate(&json!({ "type": "agent_start" }).to_string())
            .is_empty()
    );
    assert!(
        adapter
            .translate(
                &json!({ "type": "message_start", "message": { "role": "assistant" } }).to_string()
            )
            .is_empty()
    );

    let thought_key = format!("thought:{}:1:1:0", adapter.run);
    let msg_key = format!("msg:{}:1:1:1", adapter.run);
    assert_eq!(
        adapter.translate(
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_start", "contentIndex": 0 }
            })
            .to_string()
        ),
        vec![JournalOp::Add {
            key: Some(thought_key.clone()),
            parent: None,
            body: ChatItemBody::Thinking {
                text: String::new(),
                state: MessageState::Running,
            },
        }]
    );
    assert_eq!(
        adapter.translate(
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": 0, "delta": "Checking..." }
            })
            .to_string()
        ),
        vec![JournalOp::Append {
            key: thought_key,
            text: "Checking...".to_owned(),
        }]
    );
    assert_eq!(
        adapter.translate(
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "text_start", "contentIndex": 1 }
            })
            .to_string()
        ),
        vec![JournalOp::Add {
            key: Some(msg_key.clone()),
            parent: None,
            body: ChatItemBody::AssistantMessage {
                text: String::new(),
                state: MessageState::Running,
            },
        }]
    );
    assert_eq!(
        adapter.translate(
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "text_delta", "contentIndex": 1, "delta": "All green." }
            })
            .to_string()
        ),
        vec![JournalOp::Append {
            key: msg_key,
            text: "All green.".to_owned(),
        }]
    );

    let tool_start = adapter.translate(
        &json!({
            "type": "tool_execution_start",
            "toolCallId": "call-1",
            "toolName": "edit",
            "args": { "path": "src/main.rs", "newText": "fn main() {}\n" }
        })
        .to_string(),
    );
    assert!(matches!(
        tool_start.as_slice(),
        [JournalOp::Add { body: ChatItemBody::ToolUse(tool), .. }]
            if tool.tool_use_id == "call-1" && tool.status == ToolStatus::Started
    ));

    let tool_end = adapter.translate(
        &json!({
            "type": "tool_execution_end",
            "toolCallId": "call-1",
            "toolName": "edit",
            "result": { "content": [{ "type": "text", "text": "ok" }] },
            "isError": false
        })
        .to_string(),
    );
    assert!(matches!(
        tool_end.as_slice(),
        [
            JournalOp::Replace { body: ChatItemBody::ToolUse(tool), .. },
            JournalOp::Add { body: ChatItemBody::Diff { path, status: DiffStatus::Modified, .. }, .. }
        ] if tool.status == ToolStatus::Completed && path == "src/main.rs"
    ));

    let msg_end = adapter.translate(
        &json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "Checking..." },
                    { "type": "text", "text": "All green." }
                ],
                "usage": { "input": 50, "cacheRead": 10, "output": 12, "totalTokens": 72 }
            }
        })
        .to_string(),
    );
    assert_eq!(msg_end.len(), 3);
    assert!(matches!(&msg_end[2], JournalOp::Usage { usage } if usage.total_tokens == 72));

    let settled =
        adapter.translate(&json!({ "type": "agent_settled", "aborted": false }).to_string());
    assert_eq!(
        settled,
        vec![JournalOp::EndTurn {
            state: TurnState::Completed,
            outcome: Some(Outcome::Success),
        }]
    );
}

#[test]
fn live_mode_switch_dialogs_and_interrupt_work() {
    let mut adapter = GentleShellAdapter::new();
    let mode_cmd = parse_line(
        adapter
            .encode_set_mode(&mode_decl("auto", false))
            .expect("live mode switch"),
    );
    assert_eq!(mode_cmd["type"], "prompt");
    assert_eq!(mode_cmd["message"], "/gentle:mode auto");
    assert!(
        adapter
            .translate(
                &json!({
                    "id": mode_cmd["id"],
                    "type": "response",
                    "command": "prompt",
                    "success": true,
                    "data": { "disposition": "handled" }
                })
                .to_string()
            )
            .is_empty()
    );
    assert_eq!(adapter.encode_set_mode(&mode_decl("unknown", false)), None);

    // Select dialog becomes pending Approval with always option.
    let ops = adapter.translate(
        &json!({
            "type": "extension_ui_request",
            "id": "ui-1",
            "method": "select",
            "title": "Allow guarded command?",
            "options": ["Allow once", "Allow for this session", "Deny"]
        })
        .to_string(),
    );
    let req_id = format!("{}:ui-1", adapter.run);
    assert!(matches!(
        ops.as_slice(),
        [JournalOp::Add { key: Some(key), body: ChatItemBody::Approval(approval), .. }]
            if *key == approval_key(&req_id) && approval.can_always
    ));
    let answer = parse_line(
        adapter
            .encode_approval(
                &req_id,
                &ApprovalAnswer {
                    decision: ApprovalDecision::Allow,
                    scope: ApprovalScope::Always,
                    message: None,
                },
            )
            .expect("approval answer"),
    );
    assert_eq!(answer["type"], "extension_ui_response");
    assert_eq!(answer["id"], "ui-1");
    assert_eq!(answer["value"], "Allow for this session");
    adapter.forget_request(&req_id);

    // Interrupt sends abort and skips late agent_settled.
    adapter.translate(&json!({ "type": "agent_start" }).to_string());
    let abort = parse_line(adapter.encode_interrupt().expect("abort"));
    assert_eq!(abort["type"], "abort");
    assert!(
        adapter
            .translate(&json!({ "type": "agent_settled", "aborted": true }).to_string())
            .is_empty()
    );

    let bad = adapter.translate("not json");
    assert!(matches!(
        bad.as_slice(),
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
fn bypass_modes_auto_approve_dialogs_while_non_bypass_stays_pending() {
    use massorca_protocol::methods::chat::ApprovalState;

    let confirm_req = |id: &str| {
        json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "confirm",
            "title": "Run tool",
            "message": "Allow bash?"
        })
        .to_string()
    };
    let select_req = |id: &str| {
        json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "select",
            "title": "Allow guarded command?",
            "options": ["Allow once", "Allow for this session", "Deny"]
        })
        .to_string()
    };

    // Non-bypass (`normal` / default) yields ApprovalState::Pending.
    let mut adapter = GentleShellAdapter::new();
    let pending_confirm = adapter.translate(&confirm_req("c-1"));
    assert!(matches!(
        pending_confirm.as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::Approval(approval),
            ..
        }] if approval.state == ApprovalState::Pending
    ));
    let pending_select = adapter.translate(&select_req("s-1"));
    assert!(matches!(
        pending_select.as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::Approval(approval),
            ..
        }] if approval.state == ApprovalState::Pending
    ));

    // Switching to `super-yolo` auto-approves both confirm and select dialogs immediately.
    assert!(
        adapter
            .encode_set_mode(&mode_decl("super-yolo", true))
            .is_some()
    );
    let c_ops = adapter.translate(&confirm_req("c-2"));
    let [JournalOp::Send { bytes: c_bytes }] = c_ops.as_slice() else {
        panic!("expected immediate confirm Send in super-yolo");
    };
    assert_eq!(
        parse_line(c_bytes.clone()),
        json!({ "type": "extension_ui_response", "id": "c-2", "confirmed": true })
    );
    let s_ops = adapter.translate(&select_req("s-2"));
    let [JournalOp::Send { bytes: s_bytes }] = s_ops.as_slice() else {
        panic!("expected immediate select Send in super-yolo");
    };
    assert_eq!(
        parse_line(s_bytes.clone()),
        json!({ "type": "extension_ui_response", "id": "s-2", "value": "Allow for this session" })
    );

    // `yolo` mode also auto-approves dialogs immediately.
    assert!(adapter.encode_set_mode(&mode_decl("yolo", false)).is_some());
    assert!(matches!(
        adapter.translate(&confirm_req("c-3")).as_slice(),
        [JournalOp::Send { .. }]
    ));

    // Switching back to `normal` restores Pending behavior.
    assert!(
        adapter
            .encode_set_mode(&mode_decl("normal", false))
            .is_some()
    );
    assert!(matches!(
        adapter.translate(&confirm_req("c-4")).as_slice(),
        [JournalOp::Add {
            body: ChatItemBody::Approval(approval),
            ..
        }] if approval.state == ApprovalState::Pending
    ));
}

#[test]
fn get_state_and_thinking_level_changed_learn_model_and_effort() {
    let mut adapter = GentleShellAdapter::new();
    let opening = parse_line(adapter.opening());
    assert_eq!(
        adapter.translate(
            &json!({
                "id": opening["id"],
                "type": "response",
                "command": "get_state",
                "success": true,
                "data": {
                    "sessionId": "gs-sess-10",
                    "thinkingLevel": "high",
                    "model": { "provider": "nan", "id": "glm5.3" }
                }
            })
            .to_string()
        ),
        vec![
            JournalOp::LearnRef {
                agent_ref: "gs-sess-10".to_owned()
            },
            JournalOp::LearnOptions {
                model: Some("nan/glm5.3".to_owned()),
                effort: Some("high".to_owned()),
                overwrite: false,
            }
        ]
    );

    assert_eq!(
        adapter.translate(
            &json!({
                "type": "thinking_level_changed",
                "thinkingLevel": "xhigh"
            })
            .to_string()
        ),
        vec![JournalOp::LearnOptions {
            model: None,
            effort: Some("xhigh".to_owned()),
            overwrite: true,
        }]
    );
}

#[test]
fn gentle_shell_flags_background_tools_from_args_shell_command_and_output() {
    let mut adapter = GentleShellAdapter::new();
    let ops = adapter.translate(
        &json!({
            "type": "tool_execution_start",
            "toolCallId": "gs-bg-1",
            "toolName": "bash",
            "args": { "command": "nohup sleep 30 &" }
        })
        .to_string(),
    );
    let [
        JournalOp::Add {
            body: ChatItemBody::ToolUse(tool),
            ..
        },
    ] = ops.as_slice()
    else {
        panic!("expected ToolUse Add, got {ops:?}");
    };
    assert!(
        tool.background,
        "background shell command must set background: true"
    );

    let ops2 = adapter.translate(
        &json!({
            "type": "tool_execution_start",
            "toolCallId": "gs-bg-2",
            "toolName": "bash",
            "args": { "command": "echo hi" }
        })
        .to_string(),
    );
    let [
        JournalOp::Add {
            body: ChatItemBody::ToolUse(fg_tool),
            ..
        },
    ] = ops2.as_slice()
    else {
        panic!("expected ToolUse Add");
    };
    assert!(!fg_tool.background);

    let end_ops = adapter.translate(
        &json!({
            "type": "tool_execution_end",
            "toolCallId": "gs-bg-2",
            "toolName": "bash",
            "isError": false,
            "result": { "content": [{ "type": "text", "text": "Launched in background as task-53" }] }
        })
        .to_string(),
    );
    let [
        JournalOp::Replace {
            body: ChatItemBody::ToolUse(done_tool),
            ..
        },
    ] = end_ops.as_slice()
    else {
        panic!("expected ToolUse Replace");
    };
    assert!(
        done_tool.background,
        "background output phrase must set background: true on tool_execution_end"
    );
}

#[test]
fn a_prompt_sent_while_the_agent_runs_is_a_follow_up_at_once_and_ends_nothing() {
    let mut adapter = GentleShellAdapter::new();
    assert!(
        adapter.live_input(),
        "Gentle Shell takes a message mid-turn"
    );
    let first = parse_line(adapter.encode_prompt("check build"));
    assert!(first.get("streamingBehavior").is_none(), "{first}");
    adapter.translate(&json!({ "type": "agent_start" }).to_string());

    let mid = parse_line(adapter.encode_prompt("also run the tests"));
    assert_eq!(mid["type"], "prompt");
    assert_eq!(mid["message"], "also run the tests");
    assert_eq!(mid["streamingBehavior"], "followUp", "{mid}");
    // Pi's answer, even a refusal, leaves the running turn open.
    let accepted = adapter.translate(
        &json!({ "type": "response", "command": "prompt", "id": mid["id"], "success": true })
            .to_string(),
    );
    assert!(accepted.is_empty(), "{accepted:?}");
    let refused = adapter.translate(
        &json!({ "type": "response", "command": "prompt", "id": mid["id"], "success": false,
                 "error": "busy" })
        .to_string(),
    );
    assert!(
        !refused
            .iter()
            .any(|op| matches!(op, JournalOp::EndTurn { .. })),
        "{refused:?}"
    );
}
