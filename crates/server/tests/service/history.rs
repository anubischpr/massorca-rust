//! `history.list` and `history.show` (decision 0157) on a throwaway profile. The user's home is a temporary folder with fake
//! vendor logs, so no read reaches the real home.

use std::fs;
use std::path::Path;

use massorca_core_agents::paths::valid_account_home;
use massorca_core_extensions::skills::SkillRootEnv;
use massorca_core_store::{
    AgentAccountRow, AgentSessionRow, ProjectKind, ProjectRow, RunMode, Store, WorkspaceKind,
    WorkspaceRow, WorkspaceState, new_id, now_ms,
};
use massorca_protocol::capabilities;
use massorca_protocol::codes;
use massorca_protocol::methods::history::{HistoryListParams, HistoryShowParams, Role};
use massorca_server::DiscoveryOptions;
use serde_json::{Value, json};

use super::common::{connect, profile, remote_code, start_with_discovery, stop, temp_home};

const ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000d1";
const CLAUDE_SESSION: &str = "0195c0de-0000-7000-8000-0000000000d2";
const OWNED_CLAUDE_SESSION: &str = "0195c0de-0000-7000-8000-0000000000d6";
const SWARM_CLAUDE_SESSION: &str = "0195c0de-0000-7000-8000-0000000000d7";
const ACCOUNT_SESSION: &str = "0195c0de-0000-7000-8000-0000000000d4";
const AGY_CONVERSATION: &str = "0195c0de-0000-7000-8000-0000000000d5";
const CODEX_THREAD: &str = "0195c0de-0000-7000-8000-0000000000d3";
const OWNED_CODEX_THREAD: &str = "0195c0de-0000-7000-8000-0000000000d8";
const EXEC_CODEX_THREAD: &str = "0195c0de-0000-7000-8000-0000000000d9";
const SUBAGENT_CODEX_THREAD: &str = "0195c0de-0000-7000-8000-0000000000da";
const ROLLOUT: &str = "rollout-2026-11-27T10-00-00-0195c0de-0000-7000-8000-0000000000d3";
const OWNED_ROLLOUT: &str = "rollout-2026-11-27T10-05-00-0195c0de-0000-7000-8000-0000000000d8";
const EXEC_ROLLOUT: &str = "rollout-2026-11-27T10-06-00-0195c0de-0000-7000-8000-0000000000d9";
const SUBAGENT_ROLLOUT: &str = "rollout-2026-11-27T10-07-00-0195c0de-0000-7000-8000-0000000000da";

fn discovery(user_home: &Path) -> DiscoveryOptions {
    DiscoveryOptions {
        home: Some(user_home.to_path_buf()),
        env: SkillRootEnv::default(),
    }
}

fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

fn insert_account_and_owned_sessions(home: &Path) {
    let store = Store::open(profile(home, "default").store_path()).unwrap();
    store
        .insert_agent_account(&AgentAccountRow {
            id: ACCOUNT.to_owned(),
            kind: "claude".to_owned(),
            label: "claude work".to_owned(),
            created_at: 1,
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .unwrap();
    let project_id = new_id();
    let ws_id = new_id();
    store
        .insert_project(&ProjectRow {
            id: project_id.clone(),
            kind: ProjectKind::Folder,
            path: "/work/app".to_owned(),
            path_key: "/work/app".to_owned(),
            name: "app".to_owned(),
            workspaces_root: "/work/app-ws".to_owned(),
            added_at: now_ms(),
            base_ref: None,
            icon: None,
        })
        .unwrap();
    store
        .insert_workspace(&WorkspaceRow {
            in_place: false,
            id: ws_id.clone(),
            project_id,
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
        })
        .unwrap();

    for (kind, agent_ref) in [
        ("claude", OWNED_CLAUDE_SESSION),
        ("codex", OWNED_CODEX_THREAD),
    ] {
        store
            .insert_agent_session(&AgentSessionRow {
                id: new_id(),
                kind: kind.to_owned(),
                workspace_id: ws_id.clone(),
                parent_id: None,
                title: Some("Native MassOrca session".to_owned()),
                read_only: false,
                agent_ref: Some(agent_ref.to_owned()),
                terminal_id: None,
                request_id: None,
                created_at: now_ms(),
                exit: None,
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
            })
            .unwrap();
    }
}

/// Fake logs: real external Claude/Codex/Antigravity user conversations alongside MassOrca-managed
/// account logs, native MassOrca-owned sessions, swarm protocol transcripts, and non-interactive
/// Codex `exec` / `subagent` rollouts that must all be excluded.
fn write_fixtures(user_home: &Path, profile_dir: &Path) {
    // 1. Real external Claude Code conversation in `~/.claude/projects`.
    write_lines(
        &user_home
            .join(".claude/projects/-work-app")
            .join(format!("{CLAUDE_SESSION}.jsonl")),
        &[
            json!({ "type": "user", "cwd": "/work/app", "timestamp": "2026-11-27T10:00:00Z",
                    "sessionId": CLAUDE_SESSION,
                    "message": { "role": "user", "content": [
                        { "type": "text", "text": "<system-reminder>You are in a worktree.</system-reminder>" },
                        { "type": "text", "text": "Add a login page" }
                    ] } }),
            json!({ "type": "assistant", "timestamp": "2026-11-27T10:01:00Z",
                    "message": { "role": "assistant", "content": [{ "type": "text", "text": "Done." }] } }),
            json!({ "type": "custom-title", "customTitle": "Add a login page", "sessionId": CLAUDE_SESSION }),
        ],
    );
    // 2. Claude session already owned by MassOrca (`agent_sessions.agent_ref`), even inside `~/.claude`.
    write_lines(
        &user_home
            .join(".claude/projects/-work-app")
            .join(format!("{OWNED_CLAUDE_SESSION}.jsonl")),
        &[
            json!({ "type": "user", "cwd": "/work/app", "timestamp": "2026-11-27T10:02:00Z",
                    "sessionId": OWNED_CLAUDE_SESSION,
                    "message": { "role": "user", "content": "Native MassOrca Claude chat" } }),
        ],
    );
    // 3. Claude MassOrca swarm protocol session inside `~/.claude`.
    write_lines(
        &user_home
            .join(".claude/projects/-work-app")
            .join(format!("{SWARM_CLAUDE_SESSION}.jsonl")),
        &[
            json!({ "type": "user", "cwd": "/work/app", "timestamp": "2026-11-27T10:03:00Z",
                    "sessionId": SWARM_CLAUDE_SESSION,
                    "message": { "role": "user", "content": "[MassOrca Workspace Swarm Protocol]\nCoordinate workers." } }),
        ],
    );
    // 4. Real interactive Codex Desktop conversation in `~/.codex/sessions`.
    write_lines(
        &user_home
            .join(".codex/sessions/2026/11/27")
            .join(format!("{ROLLOUT}.jsonl")),
        &[
            json!({ "timestamp": "2026-11-27T10:00:00Z", "type": "session_meta",
                    "payload": { "id": CODEX_THREAD, "cwd": "/work/api", "source": "vscode", "originator": "Codex Desktop" } }),
            json!({ "timestamp": "2026-11-27T10:00:01Z", "type": "response_item",
                    "payload": { "type": "message", "role": "user",
                                 "content": [{ "type": "input_text", "text": "Fix the retry loop" }] } }),
        ],
    );
    // 5. Codex thread already owned by MassOrca (`agent_sessions.agent_ref`).
    write_lines(
        &user_home
            .join(".codex/sessions/2026/11/27")
            .join(format!("{OWNED_ROLLOUT}.jsonl")),
        &[
            json!({ "timestamp": "2026-11-27T10:05:00Z", "type": "session_meta",
                    "payload": { "id": OWNED_CODEX_THREAD, "cwd": "/work/api", "source": "vscode", "originator": "Codex Desktop" } }),
            json!({ "timestamp": "2026-11-27T10:05:01Z", "type": "response_item",
                    "payload": { "type": "message", "role": "user",
                                 "content": [{ "type": "input_text", "text": "Native MassOrca Codex chat" }] } }),
        ],
    );
    // 6. Automated `codex exec` rollout (non-interactive) — must be excluded.
    write_lines(
        &user_home
            .join(".codex/sessions/2026/11/27")
            .join(format!("{EXEC_ROLLOUT}.jsonl")),
        &[
            json!({ "timestamp": "2026-11-27T10:06:00Z", "type": "session_meta",
                    "payload": { "id": EXEC_CODEX_THREAD, "cwd": "/work/api", "source": "exec", "originator": "codex_exec" } }),
            json!({ "timestamp": "2026-11-27T10:06:01Z", "type": "response_item",
                    "payload": { "type": "message", "role": "user",
                                 "content": [{ "type": "input_text", "text": "You are a code reviewer." }] } }),
        ],
    );
    // 7. Codex subagent thread — must be excluded.
    write_lines(
        &user_home
            .join(".codex/sessions/2026/11/27")
            .join(format!("{SUBAGENT_ROLLOUT}.jsonl")),
        &[
            json!({ "timestamp": "2026-11-27T10:07:00Z", "type": "session_meta",
                    "payload": { "id": SUBAGENT_CODEX_THREAD, "cwd": "/work/api",
                                 "source": { "subagent": { "thread_spawn": { "depth": 1 } } },
                                 "originator": "Codex Desktop" } }),
            json!({ "timestamp": "2026-11-27T10:07:01Z", "type": "response_item",
                    "payload": { "type": "message", "role": "user",
                                 "content": [{ "type": "input_text", "text": "Subagent task" }] } }),
        ],
    );
    // 8. MassOrca-managed account directory session — must be excluded!
    let account = valid_account_home(profile_dir, "claude", ACCOUNT).unwrap();
    write_lines(
        &account
            .join("projects/-work-api")
            .join(format!("{ACCOUNT_SESSION}.jsonl")),
        &[
            json!({ "type": "user", "cwd": "/work/api", "timestamp": "2026-11-27T11:00:00Z",
                  "message": { "role": "user", "content": "Summarize the logs" } }),
        ],
    );
    // 9. Real Antigravity conversation.
    write_lines(
        &user_home.join(".gemini/antigravity-cli/history.jsonl"),
        &[json!({
            "conversationId": AGY_CONVERSATION,
            "workspace": "/work/agy",
            "timestamp": 1_764_244_800_000_i64,
            "display": "Inspect build cache"
        })],
    );
}

#[tokio::test]
async fn history_lists_external_user_conversations_and_excludes_massorca_accounts_and_owned_sessions()
 {
    let home = temp_home();
    let user = tempfile::tempdir().unwrap();
    let running = start_with_discovery(home.path(), "default", discovery(user.path())).await;
    // After the start, which creates the profile and its store.
    insert_account_and_owned_sessions(home.path());
    write_fixtures(user.path(), profile(home.path(), "default").dir());
    let client = connect(home.path(), "default").await;

    let listed = client
        .history_list(&HistoryListParams::default())
        .await
        .unwrap();

    let mut ids: Vec<&str> = listed
        .conversations
        .iter()
        .map(|conversation| conversation.id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        [
            format!("antigravity/default/{AGY_CONVERSATION}"),
            format!("claude/default/{CLAUDE_SESSION}"),
            format!("codex/default/{ROLLOUT}"),
        ]
    );
    let claude = listed
        .conversations
        .iter()
        .find(|conversation| conversation.id == format!("claude/default/{CLAUDE_SESSION}"))
        .unwrap();
    assert_eq!(claude.title.as_deref(), Some("Add a login page"));
    assert_eq!(claude.project.as_deref(), Some("/work/app"));
    assert_eq!(claude.message_count, 2);

    let codex = client
        .history_list(&HistoryListParams {
            kind: Some("codex".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(codex.conversations.len(), 1);
    assert_eq!(
        codex.conversations[0].title.as_deref(),
        Some("Fix the retry loop")
    );

    let agy = client
        .history_list(&HistoryListParams {
            kind: Some("antigravity".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(agy.conversations.len(), 1);
    assert_eq!(
        agy.conversations[0].title.as_deref(),
        Some("Inspect build cache")
    );
    assert_eq!(agy.conversations[0].project.as_deref(), Some("/work/agy"));

    let shown = client
        .history_show(&HistoryShowParams {
            id: format!("claude/default/{CLAUDE_SESSION}"),
            offset: None,
            limit: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(shown.messages.len(), 1);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[0].text, "Add a login page");
    assert_eq!(shown.next_offset, Some(1));
    assert!(shown.complete);

    // Managed account directory conversations are not accessible as external history.
    let error = client
        .history_show(&HistoryShowParams {
            id: format!("claude/{ACCOUNT}/{ACCOUNT_SESSION}"),
            offset: None,
            limit: None,
        })
        .await
        .unwrap_err();
    assert_eq!(remote_code(&error), codes::HISTORY_NOT_FOUND);

    stop(running).await;
}

#[tokio::test]
async fn history_refuses_an_unknown_kind_and_an_unknown_or_malformed_conversation() {
    let home = temp_home();
    let user = tempfile::tempdir().unwrap();
    let running = start_with_discovery(home.path(), "default", discovery(user.path())).await;
    let client = connect(home.path(), "default").await;

    let error = client
        .history_list(&HistoryListParams {
            kind: Some("gentle-shell".to_owned()),
        })
        .await
        .unwrap_err();
    assert_eq!(remote_code(&error), codes::REQUEST_INVALID_PARAMS);

    for id in ["claude/default/missing", "claude/default/../../etc/passwd"] {
        let error = client
            .history_show(&HistoryShowParams {
                id: id.to_owned(),
                offset: None,
                limit: None,
            })
            .await
            .unwrap_err();
        assert_eq!(remote_code(&error), codes::HISTORY_NOT_FOUND, "{id}");
    }

    stop(running).await;
}

#[tokio::test]
async fn the_service_offers_the_history_capability() {
    let home = temp_home();
    let user = tempfile::tempdir().unwrap();
    let running = start_with_discovery(home.path(), "default", discovery(user.path())).await;
    let client = connect(home.path(), "default").await;

    let info = client.service_info().await.unwrap();

    assert!(
        info.capabilities
            .iter()
            .any(|offered| offered == capabilities::HISTORY),
        "{:?}",
        info.capabilities
    );
    stop(running).await;
}
