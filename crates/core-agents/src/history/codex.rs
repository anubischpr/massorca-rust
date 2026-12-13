//! Codex's conversations: `sessions/YYYY/MM/DD/rollout-*.jsonl`, enriched and backed by
//! `session_index.jsonl`, `state_*.sqlite`, and `thread_history_*.sqlite` when present (decision 0157).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_protocol::methods::history::{Conversation, HistoryShow, Message, Role};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use super::{
    Found, HistoryHome, HistoryReader, ImportedConversation, ImportedTurn, Limits, Line,
    MAX_MESSAGE_BYTES, MAX_PAGE, Page, Summary, Turn, build_show, conversation, cut,
    is_excluded_ref, is_massorca_internal_prompt, non_empty_str, one_line, scan_head_and_tail,
    strip_windows_verbatim_prefix,
};
use crate::log_files::{ScanEnd, scan_within, timestamp_ms, walk_capped};

pub(super) const KIND: &str = "codex";

const SESSION_INDEX_FILE: &str = "session_index.jsonl";
const SESSION_INDEX_BUDGET: u64 = 4 * 1024 * 1024;
const DB_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// User text the CLI injects into a rollout: environment, instructions, and internal markers, not the person's prompts.
const INJECTED: [&str; 6] = [
    "<environment_context>",
    "<user_instructions>",
    "# AGENTS.md instructions",
    "<permissions instructions>",
    "<collaboration_mode>",
    "<turn_aborted>",
];

/// Codex's rollouts: three folders below `sessions` (year, month, day), one file per session.
#[derive(Debug)]
pub(super) struct CodexHistory;

impl HistoryReader for CodexHistory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn log_root(&self) -> (&'static str, usize) {
        ("sessions", 3)
    }

    fn read_line(&self, line: &Value) -> Line {
        let mut out = Line {
            at_ms: line.get("timestamp").and_then(timestamp_ms),
            ..Line::default()
        };
        let payload = line.get("payload");
        match line.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                out.project = payload
                    .and_then(|payload| payload.get("cwd"))
                    .and_then(Value::as_str)
                    .map(strip_windows_verbatim_prefix)
                    .filter(|cwd| !cwd.is_empty());
            }
            Some("response_item") => {
                out.turn = payload
                    .filter(|payload| {
                        payload.get("type").and_then(Value::as_str) == Some("message")
                    })
                    .and_then(message_turn);
            }
            _ => {}
        }
        out
    }
}

#[derive(Default)]
struct StateIndex {
    archived_ids: HashSet<String>,
    excluded_ids: HashSet<String>,
    threads: HashMap<String, CodexStateThread>,
}

struct CodexStateThread {
    id: String,
    name: Option<String>,
    title: Option<String>,
    first_user_message: Option<String>,
    cwd: Option<String>,
    started_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
}

struct ThreadHistoryStats {
    count: u64,
    started_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
}

/// Scans `homes` of kind `codex` within `limits`, keeping only real interactive user conversations
/// (excluding `exec`, `subagent`, archived, empty, MassOrca-originated, and already-owned sessions),
/// deduplicating multiple rollouts per thread, and discovering Codex Desktop threads whose rollouts
/// were rotated into `state_*.sqlite` + `thread_history_*.sqlite`.
pub(super) fn list_into(
    homes: &[HistoryHome],
    limits: Limits,
    excluded_refs: &HashSet<(String, String)>,
    out: &mut Vec<Conversation>,
    truncated: &mut bool,
) {
    if limits.files == 0 {
        return;
    }
    let mut budget = limits.bytes;
    let mut collected: Vec<Conversation> = Vec::new();
    let mut empty_messages = Vec::new();
    let mut page_bytes = 0;

    for home in homes {
        if home.kind != KIND {
            continue;
        }
        let session_index = load_session_index(&home.path);
        let state_index = load_state_index(&home.path);
        let history_stats = load_thread_history_stats(&home.path);

        let (found, capped) = find_codex_logs_in_home(home, limits.files);
        *truncated |= capped;
        let mut seen_thread_ids: HashSet<String> = HashSet::new();
        let mut out_of_budget = false;

        for log in &found {
            if is_excluded_ref(excluded_refs, KIND, &log.session) {
                continue;
            }
            if let Some(stem_tid) = canonical_thread_id(&log.session)
                && (is_excluded_ref(excluded_refs, KIND, stem_tid)
                    || state_index.archived_ids.contains(stem_tid)
                    || state_index.excluded_ids.contains(stem_tid)
                    || seen_thread_ids.contains(stem_tid))
            {
                continue;
            }

            let mut summary = Summary::default();
            let mut meta_id: Option<String> = None;
            let mut interactive_source = true;
            let mut excluded_originator = false;
            let mut saw_first_user = false;
            let mut massorca_internal = false;

            let end = scan_head_and_tail(&log.path, &mut budget, |value, is_tail| {
                inspect_session_meta(
                    &value,
                    &mut meta_id,
                    &mut interactive_source,
                    &mut excluded_originator,
                );
                let line = CodexHistory.read_line(&value);
                if !is_tail
                    && !saw_first_user
                    && let Some(turn) = &line.turn
                    && turn.role == Role::User
                {
                    saw_first_user = true;
                    if is_massorca_internal_prompt(&turn.text) {
                        massorca_internal = true;
                    }
                }
                summary.push_line(line, Page::NONE, &mut empty_messages, &mut page_bytes);
            });

            match end {
                ScanEnd::Complete => {}
                ScanEnd::OutOfBudget => {
                    *truncated = true;
                    out_of_budget = true;
                    break;
                }
                ScanEnd::Unavailable => continue,
            }

            if !interactive_source || excluded_originator || massorca_internal || summary.count == 0
            {
                continue;
            }

            let thread_id = meta_id
                .or_else(|| canonical_thread_id(&log.session).map(str::to_owned))
                .unwrap_or_else(|| log.session.clone());

            if is_excluded_ref(excluded_refs, KIND, &thread_id)
                || state_index.archived_ids.contains(&thread_id)
                || state_index.excluded_ids.contains(&thread_id)
            {
                continue;
            }
            if !seen_thread_ids.insert(thread_id.clone()) {
                continue;
            }

            enrich_summary_from_metadata(&mut summary, &thread_id, &session_index, &state_index);
            collected.push(conversation(log, &summary));
        }

        // Include active interactive Codex Desktop threads stored in state_*.sqlite + thread_history_*.sqlite
        // whose `.jsonl` rollout was rotated/cleaned up from `sessions/`.
        if !out_of_budget && !state_index.threads.is_empty() && !history_stats.is_empty() {
            for thread in state_index.threads.values() {
                if seen_thread_ids.contains(&thread.id)
                    || is_excluded_ref(excluded_refs, KIND, &thread.id)
                {
                    continue;
                }
                let Some(stats) = history_stats.get(&thread.id) else {
                    continue;
                };
                if stats.count == 0 {
                    continue;
                }
                if thread
                    .first_user_message
                    .as_deref()
                    .is_some_and(is_massorca_internal_prompt)
                    || thread
                        .title
                        .as_deref()
                        .is_some_and(is_massorca_internal_prompt)
                {
                    continue;
                }
                let title = resolve_state_thread_title(thread, &session_index);
                let started_at_ms = merge_min(thread.started_at_ms, stats.started_at_ms);
                let updated_at_ms = merge_max(thread.updated_at_ms, stats.updated_at_ms);
                collected.push(Conversation {
                    id: format!("{KIND}/{}/{}", home.label, thread.id),
                    kind: KIND.to_owned(),
                    home: home.label.clone(),
                    title,
                    project: thread.cwd.clone(),
                    started_at_ms,
                    updated_at_ms,
                    message_count: stats.count,
                });
            }
        }

        if out_of_budget {
            break;
        }
    }

    collected.sort_by_key(|conv| Reverse(conv.updated_at_ms));
    if collected.len() > limits.files {
        *truncated = true;
        collected.truncate(limits.files);
    }
    out.extend(collected);
}

pub(super) fn show_within(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    offset: u64,
    limit: usize,
    limits: Limits,
) -> Option<HistoryShow> {
    let home = homes
        .iter()
        .find(|home| home.kind == KIND && home.label == label)?;
    let session_index = load_session_index(&home.path);
    let state_index = load_state_index(&home.path);
    let page = Page {
        offset,
        limit: limit.clamp(1, MAX_PAGE),
    };

    if let Some(log) = find_codex_log(home, session, limits.files) {
        let mut budget = limits.bytes;
        let mut summary = Summary::default();
        let mut messages = Vec::new();
        let mut page_bytes = 0;
        let mut meta_id: Option<String> = None;
        let end = scan_within(&log.path, "", &mut budget, |value| {
            if meta_id.is_none()
                && value.get("type").and_then(Value::as_str) == Some("session_meta")
            {
                meta_id = non_empty_str(value.get("payload").and_then(|p| p.get("id")));
            }
            let line = CodexHistory.read_line(&value);
            summary.push_line(line, page, &mut messages, &mut page_bytes);
        });
        if end == ScanEnd::Unavailable {
            return None;
        }
        let thread_id = meta_id
            .or_else(|| canonical_thread_id(&log.session).map(str::to_owned))
            .unwrap_or_else(|| log.session.clone());
        enrich_summary_from_metadata(&mut summary, &thread_id, &session_index, &state_index);
        return Some(build_show(
            conversation(&log, &summary),
            &summary,
            messages,
            offset,
            end,
        ));
    }

    // Fallback: Codex Desktop thread stored in thread_history_*.sqlite + state_*.sqlite.
    if state_index.archived_ids.contains(session) || state_index.excluded_ids.contains(session) {
        return None;
    }
    let mut budget = limits.bytes;
    let (mut summary, messages, end) =
        read_thread_history_page(&home.path, session, page, &mut budget)?;
    enrich_summary_from_metadata(&mut summary, session, &session_index, &state_index);
    let conv = Conversation {
        id: format!("{KIND}/{label}/{session}"),
        kind: KIND.to_owned(),
        home: label.to_owned(),
        title: summary.title(),
        project: summary.project.clone(),
        started_at_ms: summary.started_at_ms,
        updated_at_ms: summary.updated_at_ms,
        message_count: summary.count,
    };
    Some(build_show(conv, &summary, messages, offset, end))
}

pub(super) fn read_for_import_within(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    limits: Limits,
) -> Option<ImportedConversation> {
    let home = homes
        .iter()
        .find(|home| home.kind == KIND && home.label == label)?;
    let session_index = load_session_index(&home.path);
    let state_index = load_state_index(&home.path);

    if let Some(log) = find_codex_log(home, session, limits.files) {
        let mut budget = limits.bytes;
        let mut summary = Summary::default();
        let mut learned_ref: Option<String> = None;
        let mut turns = Vec::new();
        let mut empty_messages = Vec::new();
        let mut page_bytes = 0;

        let end = scan_within(&log.path, "", &mut budget, |value| {
            if learned_ref.is_none()
                && value.get("type").and_then(Value::as_str) == Some("session_meta")
            {
                learned_ref = non_empty_str(value.get("payload").and_then(|p| p.get("id")));
            }
            let line = CodexHistory.read_line(&value);
            if let Some(turn) = &line.turn {
                let (text, _) = cut(&turn.text, MAX_MESSAGE_BYTES);
                turns.push(ImportedTurn {
                    role: turn.role,
                    text,
                    at_ms: line.at_ms,
                });
            }
            summary.push_line(line, Page::NONE, &mut empty_messages, &mut page_bytes);
        });
        if end == ScanEnd::Unavailable {
            return None;
        }
        let agent_ref = learned_ref
            .or_else(|| canonical_thread_id(&log.session).map(str::to_owned))
            .unwrap_or_else(|| log.session.clone());
        enrich_summary_from_metadata(&mut summary, &agent_ref, &session_index, &state_index);
        return Some(ImportedConversation {
            id: format!("{KIND}/{label}/{}", log.session),
            kind: KIND.to_owned(),
            home: label.to_owned(),
            agent_ref,
            title: summary.title(),
            project: summary.project,
            started_at_ms: summary.started_at_ms,
            updated_at_ms: summary.updated_at_ms,
            turns,
            reference_only: false,
            complete: end == ScanEnd::Complete,
        });
    }

    // Fallback: import from Codex Desktop's thread_history_*.sqlite + state_*.sqlite.
    if state_index.archived_ids.contains(session) || state_index.excluded_ids.contains(session) {
        return None;
    }
    let mut budget = limits.bytes;
    let (mut summary, turns, end) =
        read_thread_history_for_import(&home.path, session, &mut budget)?;
    enrich_summary_from_metadata(&mut summary, session, &session_index, &state_index);
    Some(ImportedConversation {
        id: format!("{KIND}/{label}/{session}"),
        kind: KIND.to_owned(),
        home: label.to_owned(),
        agent_ref: session.to_owned(),
        title: summary.title(),
        project: summary.project,
        started_at_ms: summary.started_at_ms,
        updated_at_ms: summary.updated_at_ms,
        turns,
        reference_only: false,
        complete: end == ScanEnd::Complete,
    })
}

fn find_codex_logs_in_home(home: &HistoryHome, max_files: usize) -> (Vec<Found>, bool) {
    let Ok(Some((logs, capped))) = walk_capped(&home.path.join("sessions"), 3, None) else {
        return (Vec::new(), false);
    };
    let mut found = Vec::new();
    for (modified, path) in logs {
        let Some(session) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        found.push(Found {
            kind: home.kind.clone(),
            label: home.label.clone(),
            session: session.to_owned(),
            path,
            modified,
        });
    }
    found.sort_by_key(|log| Reverse(log.modified));
    let truncated = capped || found.len() > max_files;
    found.truncate(max_files);
    (found, truncated)
}

fn find_codex_log(home: &HistoryHome, session: &str, max_files: usize) -> Option<Found> {
    let (found, _) = find_codex_logs_in_home(home, max_files);
    if let Some(exact) = found.iter().position(|log| log.session == session) {
        return found.into_iter().nth(exact);
    }
    found
        .into_iter()
        .find(|log| canonical_thread_id(&log.session) == Some(session))
}

fn inspect_session_meta(
    value: &Value,
    meta_id: &mut Option<String>,
    interactive_source: &mut bool,
    excluded_originator: &mut bool,
) {
    if value.get("type").and_then(Value::as_str) != Some("session_meta") {
        return;
    }
    let Some(payload) = value.get("payload") else {
        return;
    };
    if meta_id.is_none() {
        *meta_id = non_empty_str(payload.get("id"));
    }
    if !is_interactive_source(payload.get("source")) {
        *interactive_source = false;
    }
    if is_excluded_originator(payload.get("originator").and_then(Value::as_str)) {
        *excluded_originator = true;
    }
}

/// Interactive Codex app/CLI sources. Rejects `"exec"`, `"subagent"`, JSON subagent objects such as
/// `{"subagent":{"thread_spawn":...}}`, and non-interactive automation sources.
fn is_interactive_source(source: Option<&Value>) -> bool {
    match source {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => is_interactive_source_str(text),
        Some(_) => false,
    }
}

fn is_interactive_source_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with('{') {
        return false;
    }
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "cli" | "vscode" | "desktop" | "app" | "tui" | "ide"
    )
}

fn is_excluded_originator(originator: Option<&str>) -> bool {
    let Some(raw) = originator else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    lower == "codex_exec" || lower == "massorca" || lower.starts_with("massorca")
}

/// Extracts the canonical thread UUID from a Codex rollout stem or bare UUID.
/// Handles both `rollout-<timestamp>-<uuid>` and continuation stems `rollout-<timestamp>-<uuid>_<suffix_uuid>`.
pub(super) fn canonical_thread_id(stem: &str) -> Option<&str> {
    if uuid::Uuid::try_parse(stem).is_ok() {
        return Some(stem);
    }
    if !stem.starts_with("rollout-") {
        return None;
    }
    // Strip optional `_<36-char-uuid>` continuation suffix.
    let base = if stem.len() > 37 {
        let tail = &stem[stem.len() - 36..];
        let before = &stem[..stem.len() - 36];
        if before.ends_with('_') && uuid::Uuid::try_parse(tail).is_ok() {
            &before[..before.len() - 1]
        } else {
            stem
        }
    } else {
        stem
    };
    if base.len() <= 37 {
        return None;
    }
    let candidate = &base[base.len() - 36..];
    let prefix = &base[..base.len() - 36];
    (prefix.ends_with('-') && uuid::Uuid::try_parse(candidate).is_ok()).then_some(candidate)
}

/// Reads `<codex_home>/session_index.jsonl` (anti-symlink, bounded) mapping thread id -> latest display name.
fn load_session_index(codex_home: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let mut budget = SESSION_INDEX_BUDGET;
    let _ = scan_within(
        &codex_home.join(SESSION_INDEX_FILE),
        "",
        &mut budget,
        |val| {
            if let (Some(id), Some(name)) = (
                non_empty_str(val.get("id")),
                non_empty_str(val.get("thread_name")),
            ) {
                names.insert(id, name);
            }
        },
    );
    names
}

fn find_highest_numbered_sqlite(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || meta.is_symlink() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() || ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        let Some(digits) = rest.strip_suffix(".sqlite") else {
            continue;
        };
        let Ok(version) = digits.parse::<u64>() else {
            continue;
        };
        let path = entry.path();
        if best.as_ref().is_none_or(|(best_v, _)| version > *best_v) {
            best = Some((version, path));
        }
    }
    best.map(|(_, path)| path)
}

fn open_sqlite_readonly(path: &Path) -> Option<Connection> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.is_symlink() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).ok()?;
    let _ = conn.busy_timeout(DB_BUSY_TIMEOUT);
    let _ = conn.pragma_update(None, "query_only", true);
    Some(conn)
}

fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let mut cols = HashSet::new();
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return cols;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return cols;
    };
    for name in rows.flatten() {
        cols.insert(name);
    }
    cols
}

fn load_state_index(codex_home: &Path) -> StateIndex {
    let mut index = StateIndex::default();
    let Some(db_path) = find_highest_numbered_sqlite(codex_home, "state_") else {
        return index;
    };
    let Some(conn) = open_sqlite_readonly(&db_path) else {
        return index;
    };
    let cols = table_columns(&conn, "threads");
    if !cols.contains("id") {
        return index;
    }
    let col = |name: &str, fallback: &str| {
        if cols.contains(name) {
            format!("COALESCE({name}, {fallback})")
        } else {
            fallback.to_owned()
        }
    };
    let sql = format!(
        "SELECT id, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM threads",
        col("source", "''"),
        col("originator", "''"),
        col("archived", "0"),
        col("name", "''"),
        col("title", "''"),
        col("first_user_message", "''"),
        col("cwd", "''"),
        col("created_at", "0"),
        col("created_at_ms", "0"),
        col("updated_at", "0"),
        col("updated_at_ms", "0"),
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return index;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return index;
    };
    while let Ok(Some(row)) = rows.next() {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        let id = id.trim().to_owned();
        if id.is_empty() {
            continue;
        }
        let source: String = row.get(1).unwrap_or_default();
        let originator: String = row.get(2).unwrap_or_default();
        let archived: i64 = row.get(3).unwrap_or(0);
        if archived != 0 {
            index.archived_ids.insert(id);
            continue;
        }
        let orig_opt = (!originator.trim().is_empty()).then_some(originator.as_str());
        if !is_interactive_source_str(&source) || is_excluded_originator(orig_opt) {
            index.excluded_ids.insert(id);
            continue;
        }
        let name = trim_non_empty(row.get::<_, String>(4).unwrap_or_default());
        let title = trim_non_empty(row.get::<_, String>(5).unwrap_or_default());
        let first_user_message = trim_non_empty(row.get::<_, String>(6).unwrap_or_default());
        let cwd = trim_non_empty(row.get::<_, String>(7).unwrap_or_default())
            .map(|raw| strip_windows_verbatim_prefix(&raw))
            .filter(|clean| !clean.is_empty());
        let created_at: i64 = row.get(8).unwrap_or(0);
        let created_at_ms: i64 = row.get(9).unwrap_or(0);
        let updated_at: i64 = row.get(10).unwrap_or(0);
        let updated_at_ms: i64 = row.get(11).unwrap_or(0);

        index.threads.insert(
            id.clone(),
            CodexStateThread {
                id,
                name,
                title,
                first_user_message,
                cwd,
                started_at_ms: normalize_epoch_ms(created_at_ms, created_at),
                updated_at_ms: normalize_epoch_ms(updated_at_ms, updated_at),
            },
        );
    }
    index
}

fn load_thread_history_stats(codex_home: &Path) -> HashMap<String, ThreadHistoryStats> {
    let mut stats = HashMap::new();
    let Some(db_path) = find_highest_numbered_sqlite(codex_home, "thread_history_") else {
        return stats;
    };
    let Some(conn) = open_sqlite_readonly(&db_path) else {
        return stats;
    };
    let cols = table_columns(&conn, "thread_items");
    if !cols.contains("thread_id") || !cols.contains("item_type") {
        return stats;
    }
    let ts_min = if cols.contains("created_at_ms") {
        "MIN(created_at_ms)"
    } else {
        "0"
    };
    let ts_max = if cols.contains("created_at_ms") {
        "MAX(created_at_ms)"
    } else {
        "0"
    };
    let sql = format!(
        "SELECT thread_id, COUNT(*), COALESCE({ts_min}, 0), COALESCE({ts_max}, 0) \
         FROM thread_items \
         WHERE item_type IN ('userMessage', 'agentMessage') \
         GROUP BY thread_id"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return stats;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return stats;
    };
    while let Ok(Some(row)) = rows.next() {
        let Ok(thread_id) = row.get::<_, String>(0) else {
            continue;
        };
        let count = u64::try_from(row.get::<_, i64>(1).unwrap_or(0).max(0)).unwrap_or(0);
        let min_ms = row.get::<_, i64>(2).unwrap_or(0);
        let max_ms = row.get::<_, i64>(3).unwrap_or(0);
        stats.insert(
            thread_id,
            ThreadHistoryStats {
                count,
                started_at_ms: (min_ms > 0).then_some(min_ms),
                updated_at_ms: (max_ms > 0).then_some(max_ms),
            },
        );
    }
    stats
}

fn read_thread_history_page(
    codex_home: &Path,
    thread_id: &str,
    page: Page,
    budget: &mut u64,
) -> Option<(Summary, Vec<Message>, ScanEnd)> {
    let db_path = find_highest_numbered_sqlite(codex_home, "thread_history_")?;
    let conn = open_sqlite_readonly(&db_path)?;
    let cols = table_columns(&conn, "thread_items");
    if !cols.contains("thread_id") || !cols.contains("item_type") || !cols.contains("item_json") {
        return None;
    }
    let ts_col = if cols.contains("created_at_ms") {
        "COALESCE(created_at_ms, 0)"
    } else {
        "0"
    };
    let order = if cols.contains("rollout_ordinal") && cols.contains("created_at_ms") {
        "ORDER BY rollout_ordinal ASC, created_at_ms ASC"
    } else if cols.contains("rollout_ordinal") {
        "ORDER BY rollout_ordinal ASC"
    } else {
        "ORDER BY rowid ASC"
    };
    let sql = format!(
        "SELECT {ts_col}, item_type, item_json FROM thread_items \
         WHERE thread_id = ?1 AND item_type IN ('userMessage', 'agentMessage') {order}"
    );
    let mut stmt = conn.prepare(&sql).ok()?;
    let mut rows = stmt.query([thread_id]).ok()?;
    let mut summary = Summary::default();
    let mut messages = Vec::new();
    let mut page_bytes = 0;
    let mut saw_any = false;
    let mut end = ScanEnd::Complete;

    while let Ok(Some(row)) = rows.next() {
        if *budget == 0 {
            end = ScanEnd::OutOfBudget;
            break;
        }
        let created_at_ms: i64 = row.get(0).unwrap_or(0);
        let item_type: String = row.get(1).unwrap_or_default();
        let item_json: String = row.get(2).unwrap_or_default();
        *budget = budget.saturating_sub(u64::try_from(item_json.len()).unwrap_or(u64::MAX));
        let Some(turn) = parse_thread_history_item(&item_type, &item_json) else {
            continue;
        };
        saw_any = true;
        summary.push_line(
            Line {
                at_ms: (created_at_ms > 0).then_some(created_at_ms),
                turn: Some(turn),
                ..Line::default()
            },
            page,
            &mut messages,
            &mut page_bytes,
        );
    }
    saw_any.then_some((summary, messages, end))
}

fn read_thread_history_for_import(
    codex_home: &Path,
    thread_id: &str,
    budget: &mut u64,
) -> Option<(Summary, Vec<ImportedTurn>, ScanEnd)> {
    let db_path = find_highest_numbered_sqlite(codex_home, "thread_history_")?;
    let conn = open_sqlite_readonly(&db_path)?;
    let cols = table_columns(&conn, "thread_items");
    if !cols.contains("thread_id") || !cols.contains("item_type") || !cols.contains("item_json") {
        return None;
    }
    let ts_col = if cols.contains("created_at_ms") {
        "COALESCE(created_at_ms, 0)"
    } else {
        "0"
    };
    let order = if cols.contains("rollout_ordinal") && cols.contains("created_at_ms") {
        "ORDER BY rollout_ordinal ASC, created_at_ms ASC"
    } else if cols.contains("rollout_ordinal") {
        "ORDER BY rollout_ordinal ASC"
    } else {
        "ORDER BY rowid ASC"
    };
    let sql = format!(
        "SELECT {ts_col}, item_type, item_json FROM thread_items \
         WHERE thread_id = ?1 AND item_type IN ('userMessage', 'agentMessage') {order}"
    );
    let mut stmt = conn.prepare(&sql).ok()?;
    let mut rows = stmt.query([thread_id]).ok()?;
    let mut summary = Summary::default();
    let mut turns = Vec::new();
    let mut empty_messages = Vec::new();
    let mut page_bytes = 0;
    let mut saw_any = false;
    let mut end = ScanEnd::Complete;

    while let Ok(Some(row)) = rows.next() {
        if *budget == 0 {
            end = ScanEnd::OutOfBudget;
            break;
        }
        let created_at_ms: i64 = row.get(0).unwrap_or(0);
        let item_type: String = row.get(1).unwrap_or_default();
        let item_json: String = row.get(2).unwrap_or_default();
        *budget = budget.saturating_sub(u64::try_from(item_json.len()).unwrap_or(u64::MAX));
        let Some(turn) = parse_thread_history_item(&item_type, &item_json) else {
            continue;
        };
        saw_any = true;
        let at_ms = (created_at_ms > 0).then_some(created_at_ms);
        let (text, _) = cut(&turn.text, MAX_MESSAGE_BYTES);
        turns.push(ImportedTurn {
            role: turn.role,
            text,
            at_ms,
        });
        summary.push_line(
            Line {
                at_ms,
                turn: Some(turn),
                ..Line::default()
            },
            Page::NONE,
            &mut empty_messages,
            &mut page_bytes,
        );
    }
    saw_any.then_some((summary, turns, end))
}

fn parse_thread_history_item(item_type: &str, item_json: &str) -> Option<Turn> {
    let value: Value = serde_json::from_str(item_json).ok()?;
    match item_type {
        "userMessage" => {
            let text = value
                .get("content")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| {
                            matches!(
                                item.get("type").and_then(Value::as_str),
                                Some("text" | "input_text")
                            )
                        })
                        .filter_map(|item| item.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n\n")
                        .trim()
                        .to_owned()
                })
                .or_else(|| non_empty_str(value.get("text")))
                .unwrap_or_default();
            if text.is_empty() || is_injected_user_text(&text) {
                return None;
            }
            Some(Turn {
                role: Role::User,
                text,
            })
        }
        "agentMessage" => {
            let text = non_empty_str(value.get("text"))?;
            Some(Turn {
                role: Role::Assistant,
                text,
            })
        }
        _ => None,
    }
}

fn enrich_summary_from_metadata(
    summary: &mut Summary,
    thread_id: &str,
    session_index: &HashMap<String, String>,
    state_index: &StateIndex,
) {
    if let Some(indexed_name) = session_index.get(thread_id) {
        let clean = one_line(indexed_name);
        if !clean.is_empty() {
            summary.custom_title = Some(clean);
        }
    }
    if let Some(thread) = state_index.threads.get(thread_id) {
        if summary.custom_title.is_none()
            && let Some(name) = &thread.name
        {
            let clean = one_line(name);
            if !clean.is_empty() {
                summary.custom_title = Some(clean);
            }
        }
        if summary.vendor_title.is_none()
            && let Some(title) = &thread.title
            && !is_injected_user_text(title)
            && !is_massorca_internal_prompt(title)
        {
            let clean = one_line(title);
            if !clean.is_empty() {
                summary.vendor_title = Some(clean);
            }
        }
        if summary.project.is_none() {
            summary.project = thread.cwd.clone();
        }
        summary.started_at_ms = merge_min(summary.started_at_ms, thread.started_at_ms);
        summary.updated_at_ms = merge_max(summary.updated_at_ms, thread.updated_at_ms);
    }
}

fn resolve_state_thread_title(
    thread: &CodexStateThread,
    session_index: &HashMap<String, String>,
) -> Option<String> {
    if let Some(name) = session_index.get(&thread.id) {
        let clean = one_line(name);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    if let Some(name) = &thread.name {
        let clean = one_line(name);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    if let Some(title) = &thread.title
        && !is_injected_user_text(title)
        && !is_massorca_internal_prompt(title)
    {
        let clean = one_line(title);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    if let Some(first) = &thread.first_user_message
        && !is_injected_user_text(first)
        && !is_massorca_internal_prompt(first)
    {
        let clean = one_line(first);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    None
}

fn normalize_epoch_ms(ms: i64, fallback_secs_or_ms: i64) -> Option<i64> {
    if ms > 0 {
        return Some(ms);
    }
    if fallback_secs_or_ms <= 0 {
        return None;
    }
    if fallback_secs_or_ms < 10_000_000_000 {
        fallback_secs_or_ms.checked_mul(1_000)
    } else {
        Some(fallback_secs_or_ms)
    }
}

fn trim_non_empty(raw: String) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn merge_min(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

fn merge_max(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
}

fn is_injected_user_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    INJECTED.iter().any(|prefix| trimmed.starts_with(prefix))
}

/// A message item: a prompt or a reply with text. Other roles and the CLI's injected user text make no message.
fn message_turn(payload: &Value) -> Option<Turn> {
    let role = match payload.get("role").and_then(Value::as_str)? {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => return None,
    };
    let text = payload
        .get("content")?
        .as_array()?
        .iter()
        .filter(|item| {
            matches!(
                item.get("type").and_then(Value::as_str),
                Some("input_text" | "output_text" | "text")
            )
        })
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_owned();
    let injected = role == Role::User && is_injected_user_text(&text);
    (!text.is_empty() && !injected).then_some(Turn { role, text })
}
