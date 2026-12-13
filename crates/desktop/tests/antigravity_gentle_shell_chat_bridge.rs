//! Antigravity (`antigravity-acp`) and Gentle Shell (`gentle-shell-rpc`) chat sessions against a real
//! service and `ServiceBridge` in throwaway profiles: verifies capability advertisement, streaming replies,
//! tool calls, approval handling, `session_ref` capture, interrupt/stop, and resume with mode arguments.
//!
//! One test only: it updates process variables read by the service and fake agent without racing other tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::{AgentPromptParams, AgentStartParams};
use massorca_protocol::methods::chat::{
    ApprovalDecision, ApprovalScope, ApprovalState, ChatApprovalAnswerParams, ChatItem,
    ChatItemBody, MessageState, RunType, ToolStatus, TurnState,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_server::{Service, ServiceConfig};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(30);

fn fake_agent() -> PathBuf {
    let exe = std::env::current_exe().expect("the test's own path");
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("the profile folder of the test binary");
    let name = format!("massorca-fake-agent{}", std::env::consts::EXE_SUFFIX);
    let path = profile_dir.join("examples").join(name);
    assert!(
        path.is_file(),
        "build the fake agent first: cargo build -p massorca-desktop --examples ({})",
        path.display()
    );
    path
}

#[expect(
    unsafe_code,
    reason = "sets process env once in a single-test binary before starting the service"
)]
fn set_process_env(vars: &[(&str, &str)]) {
    for (name, value) in vars {
        // SAFETY: this binary contains a single test and updates env only while no service/bridge runs.
        unsafe { std::env::set_var(name, value) };
    }
}

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

fn write_script(path: &Path, steps: &[Value]) {
    let text: String = steps.iter().map(|step| format!("{step}\n")).collect();
    std::fs::write(path, text).expect("write script");
}

async fn wait_for_chat_kind(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    kind: &str,
) {
    timeout(WAIT, async {
        while !(state.agent_chat
            && state
                .agent_kind_chat
                .get(kind)
                .is_some_and(|cap| cap.supported))
        {
            let update = updates.recv().await.expect("bridge alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected service to advertise chat support for {kind}"));
}

async fn until_chat<T>(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    session: &str,
    what: &str,
    mut found: impl FnMut(&[ChatItem]) -> Option<T>,
) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(transcript) = state.chat.get(session)
                && let Some(value) = found(transcript.items())
            {
                return value;
            }
            let update = updates.recv().await.expect("bridge alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{what} in time; transcript: {:#?}",
            state.chat.get(session).map(|held| held.items().to_vec())
        )
    })
}

async fn until_agent(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    session: &str,
    what: &str,
    mut matches_row: impl FnMut(&massorca_protocol::methods::agents::AgentSession) -> bool,
) {
    timeout(WAIT, async {
        loop {
            if state
                .agents
                .iter()
                .find(|row| row.id == session)
                .is_some_and(&mut matches_row)
            {
                return;
            }
            let update = updates.recv().await.expect("bridge alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected session {session} to reach {what}"));
}

async fn until_agent_state(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    session: &str,
    wanted: TerminalState,
) {
    until_agent(updates, state, session, &format!("{wanted:?}"), |row| {
        row.execution.state == wanted
    })
    .await;
}

async fn until_agent_ref(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    session: &str,
    wanted: &str,
) {
    until_agent(
        updates,
        state,
        session,
        &format!("agent_ref {wanted}"),
        |row| row.agent_ref.as_deref() == Some(wanted),
    )
    .await;
}

async fn create_folder_workspace(handle: &ServiceHandle, dir: &Path) -> String {
    std::fs::create_dir_all(dir).expect("folder project dir");
    let project = handle
        .add_project(ProjectAddParams {
            path: dir.display().to_string(),
            name: Some("notes".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("project added");
    handle
        .create_workspace(WorkspaceCreateParams {
            project: project.id,
            name: "main".to_owned(),
            branch: None,
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: None,
            request_id: None,
            no_setup: false,
            unique_name: false,
            name_generated: false,
            in_place: false,
            startup_agent: None,
        })
        .await
        .expect("workspace created")
        .id
}

fn declare_fake_antigravity(home: &Path, fake: &Path) {
    let dir = profile(home).dir().join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("kinds folder");
    let kind = json!({
        "id": "fakeantigravity",
        "name": "Fake Antigravity",
        "program": [fake],
        "prompt": { "mode": "none" },
        "session_ref": { "learn": "sessionId" },
        "resume": ["--conversation", "{ref}"],
        "chat": { "adapter": "antigravity-acp", "min_version": "1.5.25", "max_major": 1 },
        "permission_modes": [
            { "id": "auto", "label": "auto", "args": ["--mode=auto"] },
            { "id": "accept-edits", "label": "accept-edits", "args": ["--mode=accept-edits"] },
            { "id": "plan", "label": "plan", "args": ["--mode=plan"] },
            { "id": "default", "label": "default", "args": ["--mode=default"] }
        ],
        "default_permission_mode": "auto"
    });
    std::fs::write(dir.join("fakeantigravity.json"), kind.to_string()).expect("kind file");
}

fn declare_fake_gentle_shell(home: &Path, fake: &Path) {
    let dir = profile(home).dir().join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("kinds folder");
    let kind = json!({
        "id": "fakegentleshell",
        "name": "Fake Gentle Shell",
        "program": [fake],
        "prompt": { "mode": "none" },
        "session_ref": { "learn": "sessionId" },
        "resume": ["--", "--session", "{ref}"],
        "ready_screen": "✿ waiting for input",
        "chat": { "adapter": "gentle-shell-rpc", "min_version": "5.0.0", "max_major": 5 },
        "permission_modes": [
            { "id": "normal", "label": "Normal", "live_switch": { "type": "input", "text": "/gentle:mode normal", "confirm": "Permissions: NORMAL" } },
            { "id": "auto", "label": "Auto", "live_switch": { "type": "input", "text": "/gentle:mode auto", "confirm": "Permissions: AUTO" } },
            { "id": "yolo", "label": "YOLO", "live_switch": { "type": "input", "text": "/gentle:mode yolo", "confirm": "Permissions: YOLO" } }
        ],
        "default_permission_mode": "normal"
    });
    std::fs::write(dir.join("fakegentleshell.json"), kind.to_string()).expect("kind file");
}

async fn verify_antigravity(fake: &Path, root: &Path) {
    let home = root.join("agy-home");
    massorca_profile::create_home(&home).expect("agy home");
    declare_fake_antigravity(&home, fake);
    let script = root.join("agy-first.jsonl");
    let resume_script = root.join("agy-resume.jsonl");
    let stdin_log = root.join("agy-stdin.log");
    let args_log = root.join("agy-args.log");

    let acp_update = |update: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "$SESSION", "update": update }
        })
    };
    write_script(
        &script,
        &[
            json!({ "await": "session/prompt" }),
            acp_update(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Checking " } }),
            ),
            acp_update(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "workspace." } }),
            ),
            acp_update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "tc-1", "title": "Read file", "kind": "read", "status": "in_progress" }),
            ),
            acp_update(
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }] }),
            ),
            json!({
                "jsonrpc": "2.0",
                "id": 91,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "$SESSION",
                    "toolCall": { "toolCallId": "tc-auth", "title": "Run status" },
                    "options": [
                        { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
                        { "optionId": "reject-once", "name": "Reject once", "kind": "reject_once" }
                    ]
                }
            }),
            json!({ "await": "response" }),
            json!({ "jsonrpc": "2.0", "id": "$PROMPT_ID", "result": { "stopReason": "end_turn" } }),
            json!({ "await": "session/prompt" }),
            acp_update(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Working..." } }),
            ),
            json!({ "await": "session/cancel" }),
            json!({ "jsonrpc": "2.0", "id": "$PROMPT_ID", "result": { "stopReason": "cancelled" } }),
        ],
    );
    write_script(
        &resume_script,
        &[
            json!({ "await": "session/prompt" }),
            acp_update(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Resumed reply." } }),
            ),
            json!({ "jsonrpc": "2.0", "id": "$PROMPT_ID", "result": { "stopReason": "end_turn" } }),
        ],
    );

    let fake_str = fake.to_string_lossy().into_owned();
    let script_str = script.to_string_lossy().into_owned();
    let resume_str = resume_script.to_string_lossy().into_owned();
    let stdin_str = stdin_log.to_string_lossy().into_owned();
    let args_str = args_log.to_string_lossy().into_owned();
    set_process_env(&[
        ("MASSORCA_TEST_VERSION_PROBE_ALLOW", &fake_str),
        ("FAKE_CLAUDE_VERSION", "1.5.25"),
        ("FAKE_ACP_SESSION", "agy-fake-1"),
        ("FAKE_ACP_SCRIPT", &script_str),
        ("FAKE_ACP_RESUME_SCRIPT", &resume_str),
        ("FAKE_ACP_STDIN_LOG", &stdin_str),
        ("FAKE_ACP_ARGS_LOG", &args_str),
    ]);

    let service = Service::start(ServiceConfig {
        profile: profile(&home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("agy service starts");
    let mut bridge =
        ServiceBridge::start(profile(&home), connect_options(None)).expect("bridge starts");
    let handle = bridge.handle();
    let mut updates = bridge.take_updates().expect("updates");
    let mut state = StoreState::default();

    wait_for_chat_kind(&mut updates, &mut state, "fakeantigravity").await;
    let workspace = create_folder_workspace(&handle, &root.join("agy-notes")).await;

    let started = handle
        .start_session(
            AgentStartParams {
                workspace: Some(workspace),
                kind: "fakeantigravity".to_owned(),
                prompt: Some("first task".to_owned()),
                permission_mode: Some("plan".to_owned()),
                ..base_start_params()
            },
            true,
        )
        .await
        .expect("agy chat starts");
    assert_eq!(started.fell_back, None);
    assert_eq!(started.session.run, RunType::Chat);
    let session = started.session.id;

    handle.watch_chat(&session);
    let (seq, request_id) = until_chat(
        &mut updates,
        &mut state,
        &session,
        "approval request",
        |items| {
            items.iter().find_map(|item| match &item.body {
                ChatItemBody::Approval(approval) if approval.state == ApprovalState::Pending => {
                    Some((item.seq, approval.request_id.clone()))
                }
                _ => None,
            })
        },
    )
    .await;
    handle
        .agent_chat_answer(ChatApprovalAnswerParams {
            session: session.clone(),
            seq: Some(seq),
            request_id,
            decision: ApprovalDecision::Allow,
            scope: Some(ApprovalScope::Once),
            message: None,
        })
        .await
        .expect("approval answered");

    until_chat(&mut updates, &mut state, &session, "turn 1 complete", |items| {
        let has_msg = items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::AssistantMessage { text, state: MessageState::Completed } if text == "Checking workspace."
        ));
        let has_tool = items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::ToolUse(tool) if tool.tool_use_id == "tc-1" && tool.status == ToolStatus::Completed
        ));
        let completed = items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::Turn(turn) if turn.state == TurnState::Completed
        ));
        (has_msg && has_tool && completed).then_some(())
    })
    .await;

    until_agent_ref(&mut updates, &mut state, &session, "agy-fake-1").await;

    handle
        .agent_prompt(AgentPromptParams {
            session: session.clone(),
            text: "long task".to_owned(),
            force: false,
            attachments: Vec::new(),
            reply_to: None,
            wire_prompt: None,
            annotations: Vec::new(),
        })
        .await
        .expect("second prompt accepted");
    until_chat(
        &mut updates,
        &mut state,
        &session,
        "partial reply",
        |items| {
            items
                .iter()
                .any(|item| {
                    matches!(
                        &item.body,
                        ChatItemBody::AssistantMessage { text, .. } if text == "Working..."
                    )
                })
                .then_some(())
        },
    )
    .await;
    handle
        .agent_chat_interrupt(&session)
        .await
        .expect("interrupt accepted");
    until_chat(
        &mut updates,
        &mut state,
        &session,
        "interrupted turn",
        |items| {
            items
                .iter()
                .any(|item| {
                    matches!(
                        &item.body,
                        ChatItemBody::Turn(turn) if turn.state == TurnState::Interrupted
                    )
                })
                .then_some(())
        },
    )
    .await;

    handle.agent_stop(&session).await.expect("agy stop");
    until_agent_state(&mut updates, &mut state, &session, TerminalState::Exited).await;

    handle
        .agent_resume(&session, Some("accept-edits".to_owned()), None)
        .await
        .expect("agy resume");
    until_agent_state(&mut updates, &mut state, &session, TerminalState::Live).await;
    handle
        .agent_prompt(AgentPromptParams {
            session: session.clone(),
            text: "after resume".to_owned(),
            force: false,
            attachments: Vec::new(),
            reply_to: None,
            wire_prompt: None,
            annotations: Vec::new(),
        })
        .await
        .expect("resumed prompt");
    until_chat(&mut updates, &mut state, &session, "resumed reply", |items| {
        items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::AssistantMessage { text, state: MessageState::Completed } if text == "Resumed reply."
        )).then_some(())
    })
    .await;

    let stdin_recorded = std::fs::read_to_string(&stdin_log).expect("agy stdin log");
    assert!(stdin_recorded.contains("\"method\":\"session/new\""));
    assert!(stdin_recorded.contains("\"modeId\":\"plan\""));
    assert!(stdin_recorded.contains("\"method\":\"session/resume\""));
    assert!(stdin_recorded.contains("\"sessionId\":\"agy-fake-1\""));
    assert!(stdin_recorded.contains("\"modeId\":\"accept-edits\""));

    let _ = handle.agent_stop(&session).await;
    handle.unwatch_chat(&session);
    drop(bridge);
    service.shutdown_handle().shutdown();
    timeout(WAIT, service.wait())
        .await
        .expect("agy service stops")
        .expect("agy service clean");
}

async fn verify_gentle_shell(fake: &Path, root: &Path) {
    let fake_gs = root.join(format!("fake-gs{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake, &fake_gs).expect("copy fake binary for separate version cache key");
    let home = root.join("gs-home");
    massorca_profile::create_home(&home).expect("gs home");
    declare_fake_gentle_shell(&home, &fake_gs);
    let script = root.join("gs-first.jsonl");
    let resume_script = root.join("gs-resume.jsonl");
    let stdin_log = root.join("gs-stdin.log");
    let args_log = root.join("gs-args.log");
    let env_log = root.join("gs-env.log");

    write_script(
        &script,
        &[
            json!({ "await": "get_state" }),
            json!({ "await": "prompt" }),
            json!({ "type": "agent_start" }),
            json!({ "type": "message_start", "message": { "role": "assistant" } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_start", "contentIndex": 0 } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "All " } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "green." } }),
            json!({ "type": "tool_execution_start", "toolCallId": "call-1", "toolName": "bash", "args": { "command": "cargo check" } }),
            json!({ "type": "tool_execution_end", "toolCallId": "call-1", "toolName": "bash", "result": { "content": [{ "type": "text", "text": "ok" }] }, "isError": false }),
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "stopReason": "stop",
                    "usage": { "input": 10, "output": 5, "cacheRead": 2, "totalTokens": 17 }
                }
            }),
            json!({ "type": "agent_settled", "aborted": false }),
            json!({ "await": "prompt" }),
            json!({ "type": "agent_start" }),
            json!({ "type": "message_start", "message": { "role": "assistant" } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_start", "contentIndex": 0 } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "Halfway..." } }),
            json!({ "await": "abort" }),
            json!({ "type": "agent_settled", "aborted": true }),
        ],
    );
    write_script(
        &resume_script,
        &[
            json!({ "await": "get_state" }),
            json!({ "await": "prompt" }),
            json!({ "type": "agent_start" }),
            json!({ "type": "message_start", "message": { "role": "assistant" } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_start", "contentIndex": 0 } }),
            json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "Resumed gentle." } }),
            json!({ "type": "message_end", "message": { "role": "assistant", "stopReason": "stop" } }),
            json!({ "type": "agent_settled", "aborted": false }),
        ],
    );

    let fake_str = fake_gs.to_string_lossy().into_owned();
    let script_str = script.to_string_lossy().into_owned();
    let resume_str = resume_script.to_string_lossy().into_owned();
    let stdin_str = stdin_log.to_string_lossy().into_owned();
    let args_str = args_log.to_string_lossy().into_owned();
    let env_str = env_log.to_string_lossy().into_owned();
    set_process_env(&[
        ("MASSORCA_TEST_VERSION_PROBE_ALLOW", &fake_str),
        ("FAKE_CLAUDE_VERSION", "5.0.0"),
        ("FAKE_GS_SESSION", "gs-fake-42"),
        ("FAKE_GS_SCRIPT", &script_str),
        ("FAKE_GS_RESUME_SCRIPT", &resume_str),
        ("FAKE_GS_STDIN_LOG", &stdin_str),
        ("FAKE_GS_ARGS_LOG", &args_str),
        ("FAKE_GS_ENV_LOG", &env_str),
    ]);

    let service = Service::start(ServiceConfig {
        profile: profile(&home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("gs service starts");
    let mut bridge =
        ServiceBridge::start(profile(&home), connect_options(None)).expect("bridge starts");
    let handle = bridge.handle();
    let mut updates = bridge.take_updates().expect("updates");
    let mut state = StoreState::default();

    wait_for_chat_kind(&mut updates, &mut state, "fakegentleshell").await;
    let workspace = create_folder_workspace(&handle, &root.join("gs-notes")).await;

    let started = handle
        .start_session(
            AgentStartParams {
                workspace: Some(workspace),
                kind: "fakegentleshell".to_owned(),
                prompt: Some("check build".to_owned()),
                permission_mode: None,
                ..base_start_params()
            },
            true,
        )
        .await
        .expect("gs chat starts");
    assert_eq!(started.fell_back, None);
    assert_eq!(started.session.run, RunType::Chat);
    let session = started.session.id;

    handle.watch_chat(&session);
    until_chat(&mut updates, &mut state, &session, "gs turn 1 complete", |items| {
        let has_msg = items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::AssistantMessage { text, state: MessageState::Completed } if text == "All green."
        ));
        let has_tool = items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::ToolUse(tool) if tool.tool_use_id == "call-1" && tool.status == ToolStatus::Completed
        ));
        let completed = items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::Turn(turn) if turn.state == TurnState::Completed
        ));
        (has_msg && has_tool && completed).then_some(())
    })
    .await;

    until_agent_ref(&mut updates, &mut state, &session, "gs-fake-42").await;

    handle
        .agent_prompt(AgentPromptParams {
            session: session.clone(),
            text: "long task".to_owned(),
            force: false,
            attachments: Vec::new(),
            reply_to: None,
            wire_prompt: None,
            annotations: Vec::new(),
        })
        .await
        .expect("second prompt accepted");
    until_chat(
        &mut updates,
        &mut state,
        &session,
        "partial gentle reply",
        |items| {
            items
                .iter()
                .any(|item| {
                    matches!(
                        &item.body,
                        ChatItemBody::AssistantMessage { text, .. } if text == "Halfway..."
                    )
                })
                .then_some(())
        },
    )
    .await;
    handle
        .agent_chat_interrupt(&session)
        .await
        .expect("gs interrupt accepted");
    until_chat(
        &mut updates,
        &mut state,
        &session,
        "gs interrupted turn",
        |items| {
            items
                .iter()
                .any(|item| {
                    matches!(
                        &item.body,
                        ChatItemBody::Turn(turn) if turn.state == TurnState::Interrupted
                    )
                })
                .then_some(())
        },
    )
    .await;

    handle.agent_stop(&session).await.expect("gs stop");
    until_agent_state(&mut updates, &mut state, &session, TerminalState::Exited).await;

    handle
        .agent_resume(&session, None, None)
        .await
        .expect("gs resume");
    until_agent_state(&mut updates, &mut state, &session, TerminalState::Live).await;
    handle
        .agent_prompt(AgentPromptParams {
            session: session.clone(),
            text: "continue".to_owned(),
            force: false,
            attachments: Vec::new(),
            reply_to: None,
            wire_prompt: None,
            annotations: Vec::new(),
        })
        .await
        .expect("gs resumed prompt");
    until_chat(&mut updates, &mut state, &session, "gs resumed reply", |items| {
        items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::AssistantMessage { text, state: MessageState::Completed } if text == "Resumed gentle."
        )).then_some(())
    })
    .await;

    let env_recorded = std::fs::read_to_string(&env_log).expect("gs env log");
    assert!(env_recorded.contains("GENTLE_SHELL_INTERACTIVE_HOST=1"));
    let args_recorded = std::fs::read_to_string(&args_log).expect("gs args log");
    assert!(args_recorded.contains("\"--\",\"--mode\",\"rpc\""));
    assert!(args_recorded.contains("\"--session\",\"gs-fake-42\""));

    let _ = handle.agent_stop(&session).await;
    handle.unwatch_chat(&session);
    drop(bridge);
    service.shutdown_handle().shutdown();
    timeout(WAIT, service.wait())
        .await
        .expect("gs service stops")
        .expect("gs service clean");
}

#[tokio::test]
async fn antigravity_and_gentle_shell_chat_sessions_stream_interrupt_and_resume() {
    let fake = fake_agent();
    let temp = tempfile::tempdir().expect("temp dir");
    verify_antigravity(&fake, temp.path()).await;
    verify_gentle_shell(&fake, temp.path()).await;
}

fn base_start_params() -> AgentStartParams {
    AgentStartParams {
        workspace: None,
        kind: String::new(),
        prompt: None,
        args: Vec::new(),
        env: BTreeMap::new(),
        read_only: false,
        title: None,
        cols: None,
        rows: None,
        request_id: None,
        permission_mode: None,
        model: None,
        effort: None,
        fast: None,
        account: None,
        trust_vendor_home: None,
        unlisted: false,
        side_question_of: None,
        wire_prompt: None,
    }
}
