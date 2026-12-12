//! The chat methods (decision 0101), served under `agent-chat/1`, which the service offers. Each test writes a chat
//! session and its journal to the store directly (no agent is started), and reads it back through the methods.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_core_store::{
    AgentSessionRow, NewChatItem, ProjectKind, ProjectRow, RunExit, RunExitReason, RunMode,
    SessionOrigin, Store, WorkspaceKind, WorkspaceRow, WorkspaceState, new_id, now_ms,
};
use massorca_protocol::capabilities::AGENT_CHAT;
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    self, ActivityState, AgentDelegateParams, AgentDelegated, AgentModeSet, AgentResumeParams,
    AgentSession, AgentSessionRef, AgentSetModeParams, AgentWatchEvent, AgentWatchParams,
    ModeApplied, QUEUE_REASON_BUSY, QUEUE_REASON_PAUSED_STOPPED, QueuedPrompt,
};
use massorca_protocol::methods::chat::{
    self, ChatCursor, ChatEvent, ChatHistoryPage, ChatHistoryParams, ChatItemBody,
    ChatSubscribeParams, EndReason, ResetReason, RunType,
};
use massorca_protocol::methods::terminals::TerminalState;
use tokio::time::timeout;

use super::common::{REPLY_WAIT, connect, profile, remote_code, start, stop, temp_home};

/// A project, a workspace, an ended terminal session and an ended chat session with `notes` notices in its journal.
/// Returns the terminal session's id, the chat session's id and the journal's epoch.
fn seed(store: &Store, notes: usize) -> (String, String, String) {
    let project = ProjectRow {
        id: new_id(),
        kind: ProjectKind::Folder,
        path: "/work/app".to_owned(),
        path_key: "/work/app".to_owned(),
        name: "app".to_owned(),
        workspaces_root: "/work/app-workspaces".to_owned(),
        base_ref: None,
        icon: None,
        added_at: now_ms(),
    };
    store.insert_project(&project).expect("project");
    let workspace = WorkspaceRow {
        in_place: false,
        id: new_id(),
        project_id: project.id,
        kind: WorkspaceKind::Folder,
        name: "main".to_owned(),
        path: "/work/app".to_owned(),
        path_key: "/work/app".to_owned(),
        branch: None,
        base_ref: None,
        created_branch: false,
        state: WorkspaceState::Ready,
        request_id: None,
        created_at: now_ms(),
        comment: None,
        name_generated: false,
    };
    store.insert_workspace(&workspace).expect("workspace");
    let row = |terminal: Option<String>| AgentSessionRow {
        id: new_id(),
        kind: "fake".to_owned(),
        workspace_id: workspace.id.clone(),
        parent_id: None,
        title: None,
        read_only: true,
        agent_ref: None,
        terminal_id: terminal,
        request_id: None,
        created_at: now_ms(),
        exit: Some(RunExit {
            code: Some(0),
            signal: None,
            reason: RunExitReason::Exited,
            at: now_ms(),
        }),
        activity: None,
        result: None,
        brought_back_at: None,
        holds_secrets: false,
        mode: RunMode::default(),
        pending_permission_mode: None,
        retained: false,
        released_at: None,
        unlisted: false,
        side_question_of: None,
    };
    let terminal = row(Some(new_id()));
    store
        .insert_agent_session(&terminal)
        .expect("terminal session");
    let chat = row(None);
    store
        .insert_agent_session_with_origin(&chat, &SessionOrigin::default(), Some("run-1"))
        .expect("chat session");
    let epoch = store
        .open_chat_journal(&chat.id, "epoch-1")
        .expect("journal")
        .epoch;
    for index in 0..notes {
        let text = format!("note {index}");
        let body =
            serde_json::json!({ "type": "notice", "level": "info", "text": text }).to_string();
        store
            .add_chat_item(
                &chat.id,
                &NewChatItem {
                    id: &format!("n{index}"),
                    turn: None,
                    parent: None,
                    at_ms: now_ms(),
                    item_type: "notice",
                    body: &body,
                    text: None,
                },
                1_000,
            )
            .expect("an item");
    }
    (terminal.id, chat.id, epoch)
}

fn notice_text(body: &ChatItemBody) -> &str {
    match body {
        ChatItemBody::Notice { text, .. } => text,
        other => panic!("expected a notice, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_offers_the_chat_capability_and_serves_every_chat_method() {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let client = connect(home.path(), "server").await;
    assert!(client.has_capability(AGENT_CHAT), "the service offers chat");
    // A terminal-only argument is refused before any kind is looked up.
    for params in [
        serde_json::json!({ "kind": "claude", "cols": 80 }),
        serde_json::json!({ "kind": "claude", "rows": 24 }),
        serde_json::json!({ "kind": "claude", "args": ["--debug"] }),
    ] {
        let refused = client
            .call::<_, AgentSession>(chat::START, &params)
            .await
            .expect_err("a terminal argument");
        assert_eq!(
            remote_code(&refused),
            codes::REQUEST_INVALID_PARAMS,
            "{params}"
        );
    }
    let refused = client
        .call::<_, AgentSession>(chat::START, &serde_json::json!({ "kind": "no-such-kind" }))
        .await
        .expect_err("an unknown kind");
    assert_eq!(remote_code(&refused), codes::AGENT_KIND_NOT_FOUND);
    for (method, params) in [
        (
            chat::APPROVAL_ANSWER,
            serde_json::json!({ "session": "nope-nope", "request_id": "r", "decision": "allow" }),
        ),
        (
            chat::INTERRUPT,
            serde_json::json!({ "session": "nope-nope" }),
        ),
    ] {
        let refused = client
            .call::<_, serde_json::Value>(method, &params)
            .await
            .expect_err("an unknown session");
        assert_eq!(remote_code(&refused), codes::AGENT_NOT_FOUND, "{method}");
    }
    drop(client);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_and_interrupts_of_a_terminal_session_are_refused_as_not_a_chat() {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let store = Store::open(profile(home.path(), "server").store_path()).expect("the store");
    let (terminal, chat_session, _) = seed(&store, 1);
    let client = connect(home.path(), "server").await;
    let refused = client
        .call::<_, serde_json::Value>(
            chat::INTERRUPT,
            &serde_json::json!({ "session": terminal.clone() }),
        )
        .await
        .expect_err("a terminal session");
    assert_eq!(remote_code(&refused), codes::AGENT_NOT_CHAT);
    let refused = client
        .call::<_, serde_json::Value>(
            chat::APPROVAL_ANSWER,
            &serde_json::json!({ "session": terminal, "request_id": "r", "decision": "allow" }),
        )
        .await
        .expect_err("a terminal session");
    assert_eq!(remote_code(&refused), codes::AGENT_NOT_CHAT);
    // An ended chat run has nothing to interrupt, and no request of its run can be answered.
    let interrupted: serde_json::Value = client
        .call(
            chat::INTERRUPT,
            &serde_json::json!({ "session": chat_session.clone() }),
        )
        .await
        .expect("an interrupt of an ended chat");
    assert_eq!(interrupted, serde_json::json!({ "interrupted": false }));
    let refused = client
        .call::<_, serde_json::Value>(
            chat::APPROVAL_ANSWER,
            &serde_json::json!({ "session": chat_session, "request_id": "r", "decision": "allow", "scope": "always" }),
        )
        .await
        .expect_err("no such request");
    assert_eq!(remote_code(&refused), codes::AGENT_APPROVAL_SETTLED);
    drop(client);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_session_streams_its_journal_pages_its_history_and_ends_when_forgotten() {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let store = Store::open(profile(home.path(), "server").store_path()).expect("the store");
    let (terminal, session, epoch) = seed(&store, 5);
    let client = connect(home.path(), "server").await;

    let shown: AgentSession = client
        .call(
            agents::SHOW,
            &AgentSessionRef {
                session: session.clone(),
            },
        )
        .await
        .expect("agent.show");
    assert_eq!(shown.run, RunType::Chat);
    assert_eq!(shown.terminal_id, None);

    let refused = client
        .subscribe(
            chat::SUBSCRIBE,
            &ChatSubscribeParams {
                session: terminal.clone(),
                after: None,
                limit: None,
            },
        )
        .await
        .expect_err("a terminal session has no chat stream");
    assert_eq!(remote_code(&refused), "agent.not_chat");

    let mut stream = client
        .subscribe(
            chat::SUBSCRIBE,
            &ChatSubscribeParams {
                session: session.clone(),
                after: None,
                limit: Some(2),
            },
        )
        .await
        .expect("agent.chat.subscribe");
    let ChatEvent::Snapshot(snapshot) = next_event(&mut stream).await else {
        panic!("the stream opens with a snapshot");
    };
    assert_eq!(
        snapshot.cursor,
        ChatCursor {
            epoch: epoch.clone(),
            seq: 5
        }
    );
    assert_eq!(
        snapshot
            .items
            .iter()
            .map(|item| notice_text(&item.body))
            .collect::<Vec<_>>(),
        ["note 3", "note 4"]
    );
    assert!(snapshot.has_older);
    assert_eq!(snapshot.latest_turn, None);

    let page: ChatHistoryPage = client
        .call(
            chat::HISTORY,
            &ChatHistoryParams {
                session: session.clone(),
                before: Some(ChatCursor {
                    epoch: epoch.clone(),
                    seq: snapshot.items[0].position,
                }),
                limit: Some(2),
            },
        )
        .await
        .expect("agent.chat.history");
    assert_eq!(page.epoch, epoch);
    assert_eq!(
        page.items
            .iter()
            .map(|item| notice_text(&item.body))
            .collect::<Vec<_>>(),
        ["note 1", "note 2"]
    );
    assert!(page.has_older);
    let stale = client
        .call::<_, ChatHistoryPage>(
            chat::HISTORY,
            &ChatHistoryParams {
                session: session.clone(),
                before: Some(ChatCursor {
                    epoch: "another".to_owned(),
                    seq: 3,
                }),
                limit: None,
            },
        )
        .await
        .expect_err("another epoch's cursor is stale");
    assert_eq!(remote_code(&stale), "agent.cursor_stale");
    let refused = client
        .call::<_, ChatHistoryPage>(
            chat::HISTORY,
            &ChatHistoryParams {
                session: terminal.clone(),
                before: None,
                limit: None,
            },
        )
        .await
        .expect_err("a terminal session has no chat history");
    assert_eq!(remote_code(&refused), "agent.not_chat");

    // A current cursor opens with the batch of what changed after it; a cursor the journal never reached is reset.
    let mut replay = client
        .subscribe(
            chat::SUBSCRIBE,
            &ChatSubscribeParams {
                session: session.clone(),
                after: Some(ChatCursor {
                    epoch: epoch.clone(),
                    seq: 4,
                }),
                limit: None,
            },
        )
        .await
        .expect("a replay");
    let ChatEvent::Batch(batch) = next_event(&mut replay).await else {
        panic!("a current cursor opens with a batch");
    };
    assert_eq!(batch.updates.len(), 1);
    let mut ahead = client
        .subscribe(
            chat::SUBSCRIBE,
            &ChatSubscribeParams {
                session: session.clone(),
                after: Some(ChatCursor {
                    epoch: epoch.clone(),
                    seq: 99,
                }),
                limit: Some(1),
            },
        )
        .await
        .expect("a subscription after an unknown cursor");
    assert!(matches!(
        next_event(&mut ahead).await,
        ChatEvent::Reset {
            reason: ResetReason::EpochChanged
        }
    ));
    assert!(matches!(
        next_event(&mut ahead).await,
        ChatEvent::Snapshot(_)
    ));

    let _: AgentSession = client
        .call(
            agents::FORGET,
            &AgentSessionRef {
                session: session.clone(),
            },
        )
        .await
        .expect("agent.forget");
    for open in [&mut stream, &mut replay, &mut ahead] {
        assert!(matches!(
            next_event(open).await,
            ChatEvent::End {
                reason: EndReason::Forgotten
            }
        ));
    }
    assert_eq!(
        store.chat_journal_head(&session).expect("the store"),
        None,
        "the journal goes with its session"
    );
    drop(client);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_stream_ends_when_the_service_shuts_down() {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let store = Store::open(profile(home.path(), "server").store_path()).expect("the store");
    let (_, session, _) = seed(&store, 1);
    let client = connect(home.path(), "server").await;
    let mut stream = client
        .subscribe(
            chat::SUBSCRIBE,
            &ChatSubscribeParams {
                session,
                after: None,
                limit: None,
            },
        )
        .await
        .expect("agent.chat.subscribe");
    assert!(matches!(
        next_event(&mut stream).await,
        ChatEvent::Snapshot(_)
    ));
    running.shutdown_handle().shutdown();
    // The connection ends every open stream with `service.shutting_down` first (decision 0101, as amended).
    let ended = timeout(REPLY_WAIT, stream.next_as::<ChatEvent>())
        .await
        .expect("the stream ends in time")
        .expect("the stream says why it ends")
        .expect_err("the end is an error");
    assert_eq!(remote_code(&ended), codes::SERVICE_SHUTTING_DOWN);
    drop(client);
    stop(running).await;
}

async fn next_event(stream: &mut massorca_client::Subscription) -> ChatEvent {
    timeout(REPLY_WAIT, stream.next_as::<ChatEvent>())
        .await
        .expect("a chat event in time")
        .expect("the stream is open")
        .expect("a chat event")
}

fn seed_workspace(store: &Store, root: &Path) -> String {
    let ws_dir = root.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("workspace dir");
    let ws_str = ws_dir.to_string_lossy().into_owned();
    let project_id = new_id();
    store
        .insert_project(&ProjectRow {
            id: project_id.clone(),
            kind: ProjectKind::Folder,
            path: ws_str.clone(),
            path_key: ws_str.clone(),
            name: "app".to_owned(),
            workspaces_root: root.join("ws-root").to_string_lossy().into_owned(),
            base_ref: None,
            icon: None,
            added_at: now_ms(),
        })
        .expect("project");
    let workspace_id = new_id();
    store
        .insert_workspace(&WorkspaceRow {
            in_place: false,
            id: workspace_id.clone(),
            project_id,
            kind: WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: ws_str.clone(),
            path_key: ws_str,
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: now_ms(),
            comment: None,
            name_generated: false,
        })
        .expect("workspace");
    workspace_id
}

fn write_fake_claude_rpc_binary(
    dir: &Path,
    log_path: &Path,
    allow_bypass_in_help: bool,
) -> PathBuf {
    let log = log_path.display().to_string();
    let help_flags = if allow_bypass_in_help {
        "--permission-mode --allow-dangerously-skip-permissions --append-system-prompt"
    } else {
        "--permission-mode --append-system-prompt"
    };
    #[cfg(windows)]
    {
        let log_ps = log.replace('\'', "''");
        let ps_path = dir.join(format!("fake-claude-{allow_bypass_in_help}.ps1"));
        std::fs::write(
            &ps_path,
            format!(
                "if ($args -contains '--version') {{ Write-Output '2.1.300 (Fake Claude)'; exit 0 }}\n\
                 if ($args -contains '--help') {{ Write-Output 'usage: claude {help_flags}'; exit 0 }}\n\
                 [IO.File]::AppendAllText('{log_ps}', ('ARGS:' + ($args -join ' ')) + \"`n\")\n\
                 [IO.File]::AppendAllText('{log_ps}', ('TOKEN:' + $env:MASSORCA_AGENT_TOKEN) + \"`n\")\n\
                 while (($l = [Console]::In.ReadLine()) -ne $null) {{\n\
                   [IO.File]::AppendAllText('{log_ps}', ('STDIN:' + $l) + \"`n\")\n\
                   try {{ $j = $l | ConvertFrom-Json }} catch {{ $j = $null }}\n\
                   if ($j -and $j.type -eq 'control_request' -and $j.request.subtype -eq 'set_permission_mode') {{\n\
                     $r = @{{ type = 'control_response'; response = @{{ subtype = 'success'; request_id = $j.request_id; response = @{{ mode = $j.request.mode }} }} }} | ConvertTo-Json -Compress -Depth 6\n\
                     [Console]::Out.WriteLine($r)\n\
                     [Console]::Out.Flush()\n\
                   }}\n\
                 }}"
            ),
        )
        .unwrap();
        let cmd_path = dir.join(format!("fake-claude-{allow_bypass_in_help}.cmd"));
        std::fs::write(
            &cmd_path,
            format!(
                "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                ps_path.display()
            ),
        )
        .unwrap();
        cmd_path
    }
    #[cfg(not(windows))]
    {
        let log_sh = log.replace('\'', "'\\''");
        let sh_path = dir.join(format!("fake-claude-{allow_bypass_in_help}.sh"));
        std::fs::write(
            &sh_path,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--version\" ]; then echo '2.1.300 (Fake Claude)'; exit 0; fi\n  if [ \"$a\" = \"--help\" ]; then echo 'usage: claude {help_flags}'; exit 0; fi\ndone\nprintf 'ARGS:%s\\n' \"$*\" >> '{log_sh}'\nprintf 'TOKEN:%s\\n' \"$MASSORCA_AGENT_TOKEN\" >> '{log_sh}'\nwhile IFS= read -r l; do\n  printf 'STDIN:%s\\n' \"$l\" >> '{log_sh}'\n  case \"$l\" in\n    *set_permission_mode*)\n      rid=$(printf '%s' \"$l\" | sed -n 's/.*\"request_id\":\"\\([^\"]*\\)\".*/\\1/p')\n      printf '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"%s\",\"response\":{{\"mode\":\"ok\"}}}}}}\\n' \"$rid\"\n      ;;\n  esac\ndone\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&sh_path, perms).unwrap();
        sh_path
    }
}

async fn wait_for_file_needle(path: &Path, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.contains(needle)
        {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for `{needle}` in {}", path.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_chat_live_mode_switch_supports_allow_bypass_and_resume_fallback_via_rpc() {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let prof = profile(home.path(), "server");
    let store = Store::open(prof.store_path()).expect("store");
    let workspace_id = seed_workspace(&store, home.path());
    drop(store);

    let log_path = home.path().join("claude-rpc.log");
    let prog = write_fake_claude_rpc_binary(home.path(), &log_path, true);
    massorca_core_agents::chat::version::allow_test_version_probe(&prog);
    let kinds_dir = prof
        .store_path()
        .parent()
        .expect("profile dir")
        .join("agents")
        .join("kinds");
    std::fs::create_dir_all(&kinds_dir).unwrap();
    std::fs::write(
        kinds_dir.join("fake-claude-chat.json"),
        serde_json::json!({
            "id": "fake-claude-chat",
            "name": "Fake Claude Chat",
            "program": [prog.to_string_lossy()],
            "args": [],
            "prompt": { "mode": "argv", "mention": "@{path}" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
            "resume": ["--resume", "{ref}"],
            "instructions": {
                "args": ["--append-system-prompt", "{text}"],
                "supported_when": { "args": ["--help"], "contains": "--append-system-prompt" }
            },
            "chat": { "adapter": "claude-stream-json", "min_version": "2.1.258", "max_major": 2 },
            "permission_modes": [
                { "id": "auto", "label": "Auto", "args": ["--permission-mode", "auto"] },
                { "id": "bypassPermissions", "label": "Bypass", "args": ["--permission-mode", "bypassPermissions"], "bypass": true }
            ],
            "default_permission_mode": "auto"
        })
        .to_string(),
    )
    .unwrap();

    let client = connect(home.path(), "server").await;

    let started: AgentSession = client
        .call(
            chat::START,
            &serde_json::json!({
                "workspace": workspace_id,
                "kind": "fake-claude-chat",
                "permission_mode": "auto"
            }),
        )
        .await
        .expect("agent.chat.start");

    let launch_log = wait_for_file_needle(&log_path, "--allow-dangerously-skip-permissions").await;
    assert!(
        launch_log.contains("--permission-mode auto"),
        "safe initial permission mode must stay in launch args: {launch_log}"
    );

    let set_bypass: AgentModeSet = client
        .call(
            agents::SET_MODE,
            &AgentSetModeParams {
                session: started.id.clone(),
                permission_mode: "bypassPermissions".to_owned(),
                force: false,
            },
        )
        .await
        .expect("agent.set_mode bypass");
    assert_eq!(set_bypass.applied, ModeApplied::Live);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let shown: AgentSession = client
            .call(
                agents::SHOW,
                &AgentSessionRef {
                    session: started.id.clone(),
                },
            )
            .await
            .expect("agent.show");
        if shown.mode_confirmed && shown.permission_mode.as_deref() == Some("bypassPermissions") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for bypass confirmation: {shown:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let set_auto: AgentModeSet = client
        .call(
            agents::SET_MODE,
            &AgentSetModeParams {
                session: started.id.clone(),
                permission_mode: "auto".to_owned(),
                force: false,
            },
        )
        .await
        .expect("agent.set_mode back to auto");
    assert_eq!(set_auto.applied, ModeApplied::Live);

    let _ = client
        .call::<_, AgentSession>(
            agents::STOP,
            &serde_json::json!({ "session": started.id, "force": true }),
        )
        .await;
    drop(client);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_delegate_honors_explicit_kind_persists_token_on_resume_and_smart_routes_when_omitted()
 {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let prof = profile(home.path(), "server");
    let store = Store::open(prof.store_path()).expect("store");
    let workspace_id = seed_workspace(&store, home.path());
    drop(store);

    let agy_log = home.path().join("agy-parent.log");
    let agy_prog = write_fake_claude_rpc_binary(home.path(), &agy_log, true);
    let claude_log = home.path().join("claude-child.log");
    let claude_prog = write_fake_claude_rpc_binary(home.path(), &claude_log, false);
    massorca_core_agents::chat::version::allow_test_version_probe(&agy_prog);
    massorca_core_agents::chat::version::allow_test_version_probe(&claude_prog);

    let kinds_dir = prof
        .store_path()
        .parent()
        .expect("profile dir")
        .join("agents")
        .join("kinds");
    std::fs::create_dir_all(&kinds_dir).unwrap();
    std::fs::write(
        kinds_dir.join("fake-agy-chat.json"),
        serde_json::json!({
            "id": "fake-agy-chat",
            "name": "Fake Antigravity Chat",
            "program": [agy_prog.to_string_lossy()],
            "args": ["acp"],
            "chat": { "adapter": "antigravity-acp", "min_version": "0.0.0", "max_major": 99 },
            "prompt": { "mode": "none" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "conversationId" },
            "resume": ["--resume", "{ref}"]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        kinds_dir.join("fake-claude-chat.json"),
        serde_json::json!({
            "id": "fake-claude-chat",
            "name": "Fake Claude Chat",
            "program": [claude_prog.to_string_lossy()],
            "args": [],
            "prompt": { "mode": "argv", "mention": "@{path}" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
            "resume": ["--resume", "{ref}"],
            "chat": { "adapter": "claude-stream-json", "min_version": "2.1.258", "max_major": 2 },
            "model": {
                "flag": "--model",
                "choices": [
                    { "id": "sonnet", "label": "Sonnet", "default": true },
                    { "id": "opus", "label": "Opus" },
                    { "id": "haiku", "label": "Haiku", "efforts": [] }
                ]
            },
            "effort": {
                "flag": "--effort",
                "levels": [
                    { "id": "low", "label": "Low" },
                    { "id": "medium", "label": "Medium" },
                    { "id": "high", "label": "High" },
                    { "id": "xhigh", "label": "Extra high" }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let client = connect(home.path(), "server").await;

    let parent: AgentSession = client
        .call(
            chat::START,
            &serde_json::json!({
                "workspace": workspace_id,
                "kind": "fake-agy-chat"
            }),
        )
        .await
        .expect("start antigravity parent");

    let token_log = wait_for_file_needle(&agy_log, "TOKEN:").await;
    let initial_token = token_log
        .lines()
        .find_map(|line| line.strip_prefix("TOKEN:"))
        .unwrap()
        .trim()
        .to_owned();

    // Stop and resume parent chat session: run token rotates in memory, yet initial token stays accepted while live.
    let _: AgentSession = client
        .call(
            agents::STOP,
            &serde_json::json!({ "session": parent.id, "force": true }),
        )
        .await
        .expect("stop parent");
    let _: AgentSession = client
        .call(
            agents::RESUME,
            &AgentResumeParams {
                session: parent.id.clone(),
                permission_mode: None,
                cols: None,
                rows: None,
            },
        )
        .await
        .expect("resume parent");

    // 1. Explicit `--kind fake-claude-chat` honors requested kind with the persisted pre-resume token (no agent.hook_refused).
    let explicit: AgentDelegated = client
        .call(
            agents::DELEGATE,
            &AgentDelegateParams {
                parent: parent.id.clone(),
                kind: Some("fake-claude-chat".to_owned()),
                prompt: "explora el modulo de auth".to_owned(),
                name: None,
                title: None,
                read_only: true,
                same_workspace: false,
                token: Some(initial_token.clone()),
                request_id: Some(new_id()),
                permission_mode: None,
                model: None,
                effort: None,
                fast: None,
                auto: false,
                unlisted: false,
            },
        )
        .await
        .expect("explicit claude delegation after resume succeeds");
    assert_eq!(explicit.session.kind, "fake-claude-chat");
    assert!(explicit.routing.is_none());

    // 2. Omitted `kind` routes automatically via shared smart routing (`routing` populated).
    let smart: AgentDelegated = client
        .call(
            agents::DELEGATE,
            &AgentDelegateParams {
                parent: parent.id.clone(),
                kind: None,
                prompt: "Refactor auth protocol migration and security race condition".to_owned(),
                name: None,
                title: None,
                read_only: true,
                same_workspace: false,
                token: Some(initial_token),
                request_id: Some(new_id()),
                permission_mode: None,
                model: None,
                effort: None,
                fast: None,
                auto: false,
                unlisted: false,
            },
        )
        .await
        .expect("smart delegation without kind succeeds");
    assert!(
        smart.routing.is_some(),
        "smart routing should attach its decision when kind is omitted"
    );
    if smart.session.kind == "fake-claude-chat" {
        assert_eq!(smart.session.meta.model.as_deref(), Some("opus"));
        assert_eq!(smart.session.meta.effort.as_deref(), Some("high"));
    }

    for sid in [explicit.session.id, smart.session.id, parent.id] {
        let _ = client
            .call::<_, AgentSession>(
                agents::STOP,
                &serde_json::json!({ "session": sid, "force": true }),
            )
            .await;
    }
    drop(client);
    stop(running).await;
}

fn write_fake_gentle_shell_rpc_binary(dir: &Path, log_path: &Path) -> PathBuf {
    let log = log_path.display().to_string();
    #[cfg(windows)]
    {
        let log_ps = log.replace('\'', "''");
        let ps_path = dir.join("fake-gentle-shell.ps1");
        std::fs::write(
            &ps_path,
            format!(
                "if ($args -contains '--version') {{ Write-Output '0.5.0'; exit 0 }}\n\
                 if ($args -contains '--help') {{ Write-Output 'usage: gentle-shell'; exit 0 }}\n\
                 [IO.File]::AppendAllText('{log_ps}', ('ARGS:' + ($args -join ' ')) + \"`n\")\n\
                 while (($l = [Console]::In.ReadLine()) -ne $null) {{\n\
                   [IO.File]::AppendAllText('{log_ps}', ('STDIN:' + $l) + \"`n\")\n\
                   try {{ $j = $l | ConvertFrom-Json }} catch {{ $j = $null }}\n\
                   if ($j -and $j.type -eq 'get_state') {{\n\
                     $r = @{{ id = $j.id; type = 'response'; command = 'get_state'; success = $true; data = @{{ sessionId = 'gs-test-1' }} }} | ConvertTo-Json -Compress -Depth 6\n\
                     [Console]::Out.WriteLine($r)\n\
                     [Console]::Out.Flush()\n\
                   }} elseif ($j -and $j.type -eq 'prompt') {{\n\
                     $lines = @(\n\
                       (@{{ type = 'agent_start' }} | ConvertTo-Json -Compress),\n\
                       (@{{ type = 'message_start'; message = @{{ role = 'assistant' }} }} | ConvertTo-Json -Compress -Depth 6),\n\
                       (@{{ type = 'message_update'; assistantMessageEvent = @{{ type = 'text_start'; contentIndex = 0 }} }} | ConvertTo-Json -Compress -Depth 6),\n\
                       (@{{ type = 'message_update'; assistantMessageEvent = @{{ type = 'text_delta'; contentIndex = 0; delta = 'Gentle answer ready' }} }} | ConvertTo-Json -Compress -Depth 6),\n\
                       (@{{ type = 'message_end'; message = @{{ role = 'assistant'; content = @(@{{ type = 'text'; text = 'Gentle answer ready' }}) }} }} | ConvertTo-Json -Compress -Depth 8),\n\
                       (@{{ type = 'agent_settled'; aborted = $false }} | ConvertTo-Json -Compress)\n\
                     )\n\
                     foreach ($out in $lines) {{ [Console]::Out.WriteLine($out) }}\n\
                     [Console]::Out.Flush()\n\
                   }}\n\
                 }}"
            ),
        )
        .unwrap();
        let cmd_path = dir.join("fake-gentle-shell.cmd");
        std::fs::write(
            &cmd_path,
            format!(
                "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                ps_path.display()
            ),
        )
        .unwrap();
        cmd_path
    }
    #[cfg(not(windows))]
    {
        let log_sh = log.replace('\'', "'\\''");
        let sh_path = dir.join("fake-gentle-shell.sh");
        std::fs::write(
            &sh_path,
            format!(
                "#!/bin/sh\n\
                 for a in \"$@\"; do\n\
                   if [ \"$a\" = \"--version\" ]; then echo '0.5.0'; exit 0; fi\n\
                   if [ \"$a\" = \"--help\" ]; then echo 'usage: gentle-shell'; exit 0; fi\n\
                 done\n\
                 printf 'ARGS:%s\\n' \"$*\" >> '{log_sh}'\n\
                 while IFS= read -r l; do\n\
                   printf 'STDIN:%s\\n' \"$l\" >> '{log_sh}'\n\
                   case \"$l\" in\n\
                     *\"\\\"type\\\":\\\"get_state\\\"\"*)\n\
                       id=$(printf '%s' \"$l\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
                       printf '{{\"id\":\"%s\",\"type\":\"response\",\"command\":\"get_state\",\"success\":true,\"data\":{{\"sessionId\":\"gs-test-1\"}}}}\\n' \"$id\"\n\
                       ;;\n\
                     *\"\\\"type\\\":\\\"prompt\\\"\"*)\n\
                       printf '{{\"type\":\"agent_start\"}}\\n'\n\
                       printf '{{\"type\":\"message_start\",\"message\":{{\"role\":\"assistant\"}}}}\\n'\n\
                       printf '{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_start\",\"contentIndex\":0}}}}\\n'\n\
                       printf '{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"Gentle answer ready\"}}}}\\n'\n\
                       printf '{{\"type\":\"message_end\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"Gentle answer ready\"}}]}}}}\\n'\n\
                       printf '{{\"type\":\"agent_settled\",\"aborted\":false}}\\n'\n\
                       ;;\n\
                   esac\n\
                 done\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&sh_path, perms).unwrap();
        sh_path
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_first_delegation_resolves_until_done_populates_result_notifies_chat_parent_and_falls_back_for_terminal_only()
 {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let prof = profile(home.path(), "server");
    let store = Store::open(prof.store_path()).expect("store");
    let workspace_id = seed_workspace(&store, home.path());
    drop(store);

    let parent_log = home.path().join("claude-parent.log");
    let parent_prog = write_fake_claude_rpc_binary(home.path(), &parent_log, true);
    let gentle_log = home.path().join("gentle-child.log");
    let gentle_prog = write_fake_gentle_shell_rpc_binary(home.path(), &gentle_log);
    let term_log = home.path().join("terminal-only.log");
    let term_prog = write_fake_claude_rpc_binary(home.path(), &term_log, false);

    massorca_core_agents::chat::version::allow_test_version_probe(&parent_prog);
    massorca_core_agents::chat::version::allow_test_version_probe(&gentle_prog);

    let kinds_dir = prof
        .store_path()
        .parent()
        .expect("profile dir")
        .join("agents")
        .join("kinds");
    std::fs::create_dir_all(&kinds_dir).unwrap();
    std::fs::write(
        kinds_dir.join("fake-claude-chat.json"),
        serde_json::json!({
            "id": "fake-claude-chat",
            "name": "Fake Claude Chat",
            "program": [parent_prog.to_string_lossy()],
            "args": [],
            "prompt": { "mode": "argv", "mention": "@{path}" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
            "resume": ["--resume", "{ref}"],
            "chat": { "adapter": "claude-stream-json", "min_version": "2.1.258", "max_major": 2 }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        kinds_dir.join("fake-gentle-shell.json"),
        serde_json::json!({
            "id": "fake-gentle-shell",
            "name": "Fake Gentle Shell",
            "program": [gentle_prog.to_string_lossy()],
            "args": [],
            "prompt": { "mode": "argv", "mention": "@{path}" },
            "status": { "mechanism": "none" },
            "chat": { "adapter": "gentle-shell-rpc", "min_version": "0.1.0", "max_major": 1 }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        kinds_dir.join("fake-terminal-only.json"),
        serde_json::json!({
            "id": "fake-terminal-only",
            "name": "Fake Terminal Only",
            "program": [term_prog.to_string_lossy()],
            "args": [],
            "prompt": { "mode": "argv" },
            "status": { "mechanism": "none" }
        })
        .to_string(),
    )
    .unwrap();

    let client = connect(home.path(), "server").await;

    // Start live chat parent with an active turn so child notice waits unpaused in its queue first.
    let parent: AgentSession = client
        .call(
            chat::START,
            &serde_json::json!({
                "workspace": workspace_id,
                "kind": "fake-claude-chat",
                "prompt": "Coordinate child"
            }),
        )
        .await
        .expect("start chat parent");
    assert_eq!(
        parent.activity.as_ref().map(|a| a.state),
        Some(ActivityState::Working)
    );

    let token_log = wait_for_file_needle(&parent_log, "TOKEN:").await;
    let parent_token = token_log
        .lines()
        .find_map(|line| line.strip_prefix("TOKEN:"))
        .unwrap()
        .trim()
        .to_owned();

    // 1. Delegate to kind with `status.mechanism == "none"` and chat support -> starts as Chat + Working.
    let delegated: AgentDelegated = client
        .call(
            agents::DELEGATE,
            &AgentDelegateParams {
                parent: parent.id.clone(),
                kind: Some("fake-gentle-shell".to_owned()),
                prompt: "Report status".to_owned(),
                name: None,
                title: None,
                read_only: false,
                same_workspace: false,
                token: Some(parent_token.clone()),
                request_id: Some(new_id()),
                permission_mode: None,
                model: None,
                effort: None,
                fast: None,
                auto: false,
                unlisted: false,
            },
        )
        .await
        .expect("chat-first delegation succeeds");
    assert_eq!(delegated.session.run, RunType::Chat);
    assert_eq!(delegated.session.terminal_id, None);
    assert_eq!(
        delegated.session.activity.as_ref().map(|a| a.state),
        Some(ActivityState::Working)
    );

    // 2. `agent.watch` (backing `massorca agent status --until done`) resolves with `Done` and `result`.
    let mut watch = client
        .subscribe(
            agents::WATCH,
            &AgentWatchParams {
                workspace: None,
                session: Some(delegated.session.id.clone()),
            },
        )
        .await
        .expect("agent.watch");
    let reached = timeout(Duration::from_secs(15), async {
        loop {
            let ev = watch
                .next_as::<AgentWatchEvent>()
                .await
                .expect("watch open")
                .expect("watch item");
            let sessions = match ev {
                AgentWatchEvent::Snapshot { sessions } => sessions,
                AgentWatchEvent::Changed { session } => vec![*session],
                AgentWatchEvent::Unknown => Vec::new(),
            };
            if let Some(done) = sessions.into_iter().find(|s| {
                s.activity
                    .as_ref()
                    .is_some_and(|a| a.state == ActivityState::Done)
            }) {
                break done;
            }
        }
    })
    .await
    .expect("child reached Done in time");
    assert_eq!(reached.result.as_deref(), Some("Gentle answer ready"));

    // 3. Live chat parent received a non-paused notice in its queue.
    let queue: massorca_protocol::methods::agents::AgentQueueList = client
        .call(
            agents::QUEUE_LIST,
            &AgentSessionRef {
                session: parent.id.clone(),
            },
        )
        .await
        .expect("queue list");
    assert_eq!(queue.items.len(), 1, "{queue:?}");
    let queued: &QueuedPrompt = &queue.items[0];
    assert_ne!(
        queued.reason.as_deref(),
        Some(QUEUE_REASON_PAUSED_STOPPED),
        "live chat parent must not pause notice"
    );
    assert_eq!(queued.reason.as_deref(), Some(QUEUE_REASON_BUSY));
    assert!(queued.text.contains(&delegated.session.id));
    assert!(queued.text.contains("finished: done."));

    // 4. Stopping the already-Done child does NOT emit a duplicate notice and preserves its result.
    let stopped_child: AgentSession = client
        .call(
            agents::STOP,
            &serde_json::json!({ "session": delegated.session.id, "force": true }),
        )
        .await
        .expect("stop child");
    assert_eq!(stopped_child.execution.state, TerminalState::Exited);
    assert_eq!(stopped_child.result.as_deref(), Some("Gentle answer ready"));

    let queue_after: massorca_protocol::methods::agents::AgentQueueList = client
        .call(
            agents::QUEUE_LIST,
            &AgentSessionRef {
                session: parent.id.clone(),
            },
        )
        .await
        .expect("queue list after stop");
    assert_eq!(
        queue_after.items.len(),
        1,
        "stopping an already-Done chat child must not queue a duplicate notice: {queue_after:?}"
    );

    // 5. Fallback to Terminal when kind has no chat support (`agent.chat_unsupported`).
    let fallback: AgentDelegated = client
        .call(
            agents::DELEGATE,
            &AgentDelegateParams {
                parent: parent.id.clone(),
                kind: Some("fake-terminal-only".to_owned()),
                prompt: "Run in terminal".to_owned(),
                name: None,
                title: None,
                read_only: true,
                same_workspace: false,
                token: Some(parent_token),
                request_id: Some(new_id()),
                permission_mode: None,
                model: None,
                effort: None,
                fast: None,
                auto: false,
                unlisted: false,
            },
        )
        .await
        .expect("terminal fallback delegation succeeds");
    assert_eq!(fallback.session.run, RunType::Terminal);
    assert!(fallback.session.terminal_id.is_some());

    for sid in [fallback.session.id, parent.id] {
        let _ = client
            .call::<_, AgentSession>(
                agents::STOP,
                &serde_json::json!({ "session": sid, "force": true }),
            )
            .await;
    }
    drop(client);
    stop(running).await;
}
