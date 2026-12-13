//! Codex's rollouts: `sessions/YYYY/MM/DD/rollout-*.jsonl`.

use std::path::{Path, PathBuf};

use massorca_protocol::methods::history::Role;
use serde_json::{Value, json};

use super::{SESSION, T0, T1, T2, home, millis, write_lines};
use crate::history;

const ROLLOUT: &str = "rollout-2026-11-27T10-00-00-0195c0de-0000-7000-8000-0000000000b1";

fn rollout(root: &Path) -> PathBuf {
    root.join("sessions/2026/11/27")
        .join(format!("{ROLLOUT}.jsonl"))
}

fn message(at: &str, role: &str, kind: &str, text: &str) -> Value {
    json!({ "timestamp": at, "type": "response_item",
            "payload": { "type": "message", "role": role, "content": [{ "type": kind, "text": text }] } })
}

#[test]
fn codex_lists_rollouts_with_their_working_folder_and_skips_injected_context() {
    let root = tempfile::tempdir().unwrap();
    write_lines(
        &rollout(root.path()),
        &[
            json!({ "timestamp": T0, "type": "session_meta",
                    "payload": { "id": SESSION, "timestamp": T0, "cwd": "/work/api" } }),
            message(
                T0,
                "user",
                "input_text",
                "<environment_context>\n  <cwd>/work/api</cwd>\n</environment_context>",
            ),
            message(T0, "developer", "input_text", "Sandbox rules"),
            message(T1, "user", "input_text", "Fix the retry loop"),
            json!({ "timestamp": T1, "type": "response_item",
                    "payload": { "type": "function_call", "name": "shell", "arguments": "{}" } }),
            json!({ "timestamp": T1, "type": "event_msg", "payload": { "type": "token_count" } }),
            message(T2, "assistant", "output_text", "Fixed it."),
        ],
    );
    let homes = [home("codex", "default", root.path())];

    let listed = history::list(&homes, Some("codex"));

    let conversation = &listed.conversations[0];
    assert_eq!(conversation.id, format!("codex/default/{ROLLOUT}"));
    assert_eq!(conversation.kind, "codex");
    assert_eq!(conversation.title.as_deref(), Some("Fix the retry loop"));
    assert_eq!(conversation.project.as_deref(), Some("/work/api"));
    assert_eq!(conversation.message_count, 2);
    assert_eq!(conversation.started_at_ms, Some(millis(T0)));
    assert_eq!(conversation.updated_at_ms, Some(millis(T2)));
    let shown = history::show(&homes, &conversation.id, 0, 10).unwrap();
    let texts: Vec<&str> = shown
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(texts, ["Fix the retry loop", "Fixed it."]);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[1].role, Role::Assistant);
}

#[test]
fn codex_excludes_exec_subagent_massorca_originator_empty_and_internal_prompts() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions/2026/12/13");
    let real_tid = "01a26e7a-2f97-7692-b1e8-6dcc0eaaf0f6";

    // Real interactive Codex Desktop session with Windows verbatim cwd -> INCLUDED.
    write_lines(
        &dir.join(format!("rollout-2026-12-13T03-51-43-{real_tid}.jsonl")),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": {
                    "id": real_tid,
                    "cwd": r"\\?\D:\projects\billing",
                    "source": "vscode",
                    "originator": "Codex Desktop"
                }
            }),
            message(
                T0,
                "user",
                "input_text",
                "<permissions instructions>\nrules",
            ),
            message(
                T1,
                "user",
                "input_text",
                "Inspect OpenAI subscription usage",
            ),
            message(T2, "assistant", "output_text", "Checked billing limits."),
        ],
    );
    // Automated `codex exec` run -> EXCLUDED.
    write_lines(
        &dir.join("rollout-2026-12-13T03-10-00-01a25bdc-f705-71d2-8000-000000000001.jsonl"),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": {
                    "id": "01a25bdc-f705-71d2-8000-000000000001",
                    "cwd": r"D:\projects\billing",
                    "source": "exec",
                    "originator": "codex_exec"
                }
            }),
            message(T1, "user", "input_text", "You are a code reviewer."),
        ],
    );
    // Codex subagent thread -> EXCLUDED.
    write_lines(
        &dir.join("rollout-2026-12-13T03-11-00-01a25b72-11fa-7a40-8000-000000000002.jsonl"),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": {
                    "id": "01a25b72-11fa-7a40-8000-000000000002",
                    "cwd": r"D:\projects\billing",
                    "source": { "subagent": { "thread_spawn": { "depth": 1, "agent_nickname": "Popper" } } },
                    "originator": "Codex Desktop"
                }
            }),
            message(T1, "user", "input_text", "Map contracts"),
        ],
    );
    // MassOrca-originated Codex session -> EXCLUDED.
    write_lines(
        &dir.join("rollout-2026-12-13T03-12-00-01a26e31-97b4-7cd0-8000-000000000003.jsonl"),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": {
                    "id": "01a26e31-97b4-7cd0-8000-000000000003",
                    "cwd": r"D:\projects\billing",
                    "source": "vscode",
                    "originator": "massorca"
                }
            }),
            message(T1, "user", "input_text", "Analyze Duwest site"),
        ],
    );
    // MassOrca internal protocol prompt even with Codex Desktop originator -> EXCLUDED.
    write_lines(
        &dir.join("rollout-2026-12-13T03-13-00-01a26e31-97b4-7cd0-8000-000000000004.jsonl"),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": {
                    "id": "01a26e31-97b4-7cd0-8000-000000000004",
                    "cwd": r"D:\projects\billing",
                    "source": "vscode",
                    "originator": "Codex Desktop"
                }
            }),
            message(
                T1,
                "user",
                "input_text",
                "[MassOrca Read-Only Design Interview Mode]\nAsk one question.",
            ),
        ],
    );
    // Empty draft thread (only environment context, zero real turns) -> EXCLUDED.
    write_lines(
        &dir.join("rollout-2026-12-13T03-14-00-01a26e7a-1a4a-7b22-8000-000000000005.jsonl"),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": {
                    "id": "01a26e7a-1a4a-7b22-8000-000000000005",
                    "cwd": r"D:\projects\billing",
                    "source": "vscode",
                    "originator": "Codex Desktop"
                }
            }),
            message(
                T0,
                "user",
                "input_text",
                "<environment_context></environment_context>",
            ),
        ],
    );

    let homes = [home("codex", "default", root.path())];
    let listed = history::list(&homes, Some("codex"));

    assert_eq!(listed.conversations.len(), 1);
    let conv = &listed.conversations[0];
    assert_eq!(
        conv.title.as_deref(),
        Some("Inspect OpenAI subscription usage")
    );
    assert_eq!(conv.project.as_deref(), Some(r"D:\projects\billing"));
    assert_eq!(conv.message_count, 2);
}

#[test]
fn codex_deduplicates_continuation_rollouts_and_applies_session_index_title() {
    use super::set_modified;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions/2026/12/13");
    let tid = "01a26e7a-2f97-7692-b1e8-6dcc0eaaf0f6";
    let suffix = "01a26e99-ce93-7882-bf01-7712b3603c75";

    let older = dir.join(format!("rollout-2026-12-13T03-17-11-{tid}.jsonl"));
    write_lines(
        &older,
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": { "id": tid, "cwd": "/work/app", "source": "vscode", "originator": "Codex Desktop" }
            }),
            message(T0, "user", "input_text", "Initial message"),
        ],
    );
    set_modified(&older, 1_000);

    let newer = dir.join(format!("rollout-2026-12-13T03-51-43-{tid}_{suffix}.jsonl"));
    write_lines(
        &newer,
        &[
            json!({
                "timestamp": T1,
                "type": "session_meta",
                "payload": { "id": tid, "cwd": "/work/app", "source": "vscode", "originator": "Codex Desktop" }
            }),
            message(T1, "user", "input_text", "Follow-up after compaction"),
            message(T2, "assistant", "output_text", "Done."),
        ],
    );
    set_modified(&newer, 2_000);

    write_lines(
        &root.path().join("session_index.jsonl"),
        &[
            json!({ "id": tid, "thread_name": "Old name", "updated_at": T1 }),
            json!({ "id": tid, "thread_name": "Investigate OpenAI subscription", "updated_at": T2 }),
        ],
    );

    let homes = [home("codex", "default", root.path())];
    let listed = history::list(&homes, Some("codex"));

    assert_eq!(listed.conversations.len(), 1);
    let conv = &listed.conversations[0];
    assert_eq!(
        conv.id,
        format!("codex/default/rollout-2026-12-13T03-51-43-{tid}_{suffix}")
    );
    assert_eq!(
        conv.title.as_deref(),
        Some("Investigate OpenAI subscription")
    );
}

#[test]
fn codex_discovers_shows_and_imports_sqlite_backed_threads_and_skips_archived() {
    use std::collections::HashSet;

    let root = tempfile::tempdir().unwrap();
    let active_tid = "01a23e1a-5de7-7573-92ed-f5aec07a0628";
    let archived_tid = "01a21656-d7e2-7953-8fe9-653f01b1abd9";
    let empty_tid = "01a26e7a-1a4a-7b22-a796-c4dec309f6bb";
    let exec_tid = "01a25bdc-f705-71d2-8000-000000000099";
    let owned_tid = "01a26e2f-6a44-7bd0-b3a6-9159b87a2845";

    // Create fake state_5.sqlite
    let state_conn = rusqlite::Connection::open(root.path().join("state_5.sqlite")).unwrap();
    state_conn
        .execute_batch(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                source TEXT,
                originator TEXT,
                archived INTEGER NOT NULL DEFAULT 0,
                name TEXT,
                title TEXT,
                first_user_message TEXT,
                cwd TEXT,
                created_at INTEGER,
                created_at_ms INTEGER,
                updated_at INTEGER,
                updated_at_ms INTEGER
            );",
        )
        .unwrap();
    for row in [
        (
            active_tid,
            "vscode",
            "Codex Desktop",
            0,
            Some("Download storefront components"),
            "Raw first prompt",
            r"\\?\D:\projects\storefront",
            1_796_338_250_000_i64,
            1_796_338_300_000_i64,
        ),
        (
            archived_tid,
            "vscode",
            "Codex Desktop",
            1,
            Some("Archived thread"),
            "Archived prompt",
            r"\\?\D:\projects\storefront",
            1_796_338_000_000_i64,
            1_796_338_050_000_i64,
        ),
        (
            empty_tid,
            "vscode",
            "Codex Desktop",
            0,
            None,
            "",
            r"\\?\D:\projects\storefront",
            1_796_338_400_000_i64,
            1_796_338_400_000_i64,
        ),
        (
            exec_tid,
            "exec",
            "codex_exec",
            0,
            None,
            "You are a code reviewer.",
            r"\\?\D:\projects\storefront",
            1_796_338_450_000_i64,
            1_796_338_450_000_i64,
        ),
        (
            owned_tid,
            "vscode",
            "Codex Desktop",
            0,
            Some("Native MassOrca thread"),
            "Native prompt",
            r"\\?\D:\projects\storefront",
            1_796_338_500_000_i64,
            1_796_338_500_000_i64,
        ),
    ] {
        state_conn
            .execute(
                "INSERT INTO threads (id, source, originator, archived, name, title, first_user_message, cwd, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9)",
                rusqlite::params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8],
            )
            .unwrap();
    }
    drop(state_conn);

    // Also place an on-disk rollout for the archived thread to prove state_5.sqlite archived=1 hides it.
    write_lines(
        &root
            .path()
            .join("sessions/2026/12/01")
            .join(format!("rollout-2026-12-01T10-00-00-{archived_tid}.jsonl")),
        &[
            json!({
                "timestamp": T0,
                "type": "session_meta",
                "payload": { "id": archived_tid, "cwd": r"D:\projects\storefront", "source": "vscode", "originator": "Codex Desktop" }
            }),
            message(T1, "user", "input_text", "Archived prompt"),
        ],
    );

    // Create fake thread_history_1.sqlite with turns for active_tid, exec_tid, and owned_tid (none for empty_tid).
    let th_conn = rusqlite::Connection::open(root.path().join("thread_history_1.sqlite")).unwrap();
    th_conn
        .execute_batch(
            "CREATE TABLE thread_items (
                thread_id TEXT NOT NULL,
                rollout_ordinal INTEGER NOT NULL,
                created_at_ms INTEGER NOT NULL,
                item_type TEXT NOT NULL,
                item_json TEXT NOT NULL
            );",
        )
        .unwrap();
    for (tid, ord, ts, kind, body) in [
        (
            active_tid,
            1,
            1_796_338_251_000_i64,
            "userMessage",
            json!({ "type": "userMessage", "content": [{ "type": "text", "text": "Download the storefront components" }] }),
        ),
        (
            active_tid,
            2,
            1_796_338_266_000_i64,
            "agentMessage",
            json!({ "type": "agentMessage", "text": "Downloaded all components." }),
        ),
        (
            exec_tid,
            1,
            1_796_338_451_000_i64,
            "userMessage",
            json!({ "type": "userMessage", "content": [{ "type": "text", "text": "You are a code reviewer." }] }),
        ),
        (
            owned_tid,
            1,
            1_796_338_501_000_i64,
            "userMessage",
            json!({ "type": "userMessage", "content": [{ "type": "text", "text": "Native prompt" }] }),
        ),
    ] {
        th_conn
            .execute(
                "INSERT INTO thread_items (thread_id, rollout_ordinal, created_at_ms, item_type, item_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![tid, ord, ts, kind, body.to_string()],
            )
            .unwrap();
    }
    drop(th_conn);

    let homes = [home("codex", "default", root.path())];
    let excluded = HashSet::from([("codex".to_owned(), owned_tid.to_owned())]);
    let listed = history::list_excluding(&homes, Some("codex"), &excluded);

    assert_eq!(listed.conversations.len(), 1);
    let conv = &listed.conversations[0];
    assert_eq!(conv.id, format!("codex/default/{active_tid}"));
    assert_eq!(
        conv.title.as_deref(),
        Some("Download storefront components")
    );
    assert_eq!(conv.project.as_deref(), Some(r"D:\projects\storefront"));
    assert_eq!(conv.message_count, 2);

    // Preview (`show`) reads the turns cleanly from thread_history_1.sqlite.
    let shown = history::show(&homes, &conv.id, 0, 10).unwrap();
    assert_eq!(shown.total_messages, 2);
    assert_eq!(shown.messages.len(), 2);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[0].text, "Download the storefront components");
    assert_eq!(shown.messages[1].role, Role::Assistant);
    assert_eq!(shown.messages[1].text, "Downloaded all components.");
    assert!(shown.complete);

    // Import (`read_for_import`) extracts turns and uses the thread UUID as agent_ref.
    let imported = history::read_for_import(&homes, &conv.id).unwrap();
    assert_eq!(imported.agent_ref, active_tid);
    assert_eq!(
        imported.title.as_deref(),
        Some("Download storefront components")
    );
    assert_eq!(imported.project.as_deref(), Some(r"D:\projects\storefront"));
    assert_eq!(imported.turns.len(), 2);
    assert!(imported.complete);
}

#[test]
fn claude_exhausting_byte_budget_does_not_starve_codex_discovery() {
    use super::{reply, user};
    use crate::history::Limits;

    let claude_root = tempfile::tempdir().unwrap();
    let codex_root = tempfile::tempdir().unwrap();

    // Two Claude files larger than the tiny 120-byte budget.
    for id in [
        "0195c0de-0000-7000-8000-0000000000c1",
        "0195c0de-0000-7000-8000-0000000000c2",
    ] {
        write_lines(
            &claude_root
                .path()
                .join("projects/-w")
                .join(format!("{id}.jsonl")),
            &[
                user(T0, "Long claude prompt text", "/w"),
                reply(T1, "Long claude reply text"),
            ],
        );
    }
    write_lines(
        &rollout(codex_root.path()),
        &[
            json!({ "timestamp": T0, "type": "session_meta", "payload": { "id": SESSION, "cwd": "/work/api" } }),
            message(T1, "user", "input_text", "Codex prompt"),
        ],
    );

    let codex_size = std::fs::metadata(rollout(codex_root.path())).unwrap().len();
    let homes = [
        home("claude", "default", claude_root.path()),
        home("codex", "default", codex_root.path()),
    ];
    let listed = history::list_within(
        &homes,
        None,
        Limits {
            files: 100,
            bytes: codex_size + 16,
        },
    );

    assert!(
        listed.conversations.iter().any(|c| c.kind == "codex"),
        "codex must still be discovered when claude exhausts its byte budget: {:?}",
        listed.conversations
    );
}
