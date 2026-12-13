//! Antigravity's conversations across both `~/.gemini/antigravity/` (IDE / 2.0) and
//! `~/.gemini/antigravity-cli/` (CLI) (decisions 0054, 0157, 0246).
//!
//! Discovery reads `conversation_summaries.db` (read-only SQLite) and legacy `history.jsonl`,
//! deduplicating by `conversation_id`. Preview (`history.show`) reads real user/assistant turns
//! from `brain/<id>/.system_generated/logs/transcript.jsonl` when present, falling back to
//! `history.jsonl` or summary metadata.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_protocol::methods::history::{Conversation, HistoryShow, Message, Role};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use super::{
    HistoryHome, ImportedConversation, Limits, Line, MAX_SESSION_BYTES, Page, Summary, Turn,
    build_show, non_empty_str, one_line,
};
use crate::log_files::{ScanEnd, scan_within, timestamp_ms};

pub(super) const KIND: &str = "antigravity";
const HISTORY_FILE: &str = "history.jsonl";
const SUMMARIES_DB_FILE: &str = "conversation_summaries.db";
const GEMINI_DIR: &str = ".gemini";
const ANTIGRAVITY_CLI_DIR: &str = "antigravity-cli";
const ANTIGRAVITY_DIR: &str = "antigravity";
const DB_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

struct ParsedRecord {
    conversation_id: String,
    line: Line,
}

#[derive(Default)]
struct DbSummaryRow {
    title: Option<String>,
    project: Option<String>,
    started_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
    step_count: u64,
}

/// Returns the valid, non-symlink Antigravity data folders for `home`.
///
/// When `home` points to `<parent>/.gemini/antigravity-cli`, this checks both `antigravity-cli`
/// and its sibling `.gemini/antigravity` folder (even if only one of the two exists), refusing
/// any symlink or junction on `.gemini` or either data folder.
fn candidate_dirs(home: &Path) -> Vec<PathBuf> {
    let parent = home.parent();
    let under_gemini =
        parent.and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some(GEMINI_DIR);
    if under_gemini {
        let Some(gemini_dir) = parent else {
            return Vec::new();
        };
        let Ok(meta) = fs::symlink_metadata(gemini_dir) else {
            return Vec::new();
        };
        if !meta.is_dir() || meta.is_symlink() {
            return Vec::new();
        }
    }

    let mut candidates = vec![home.to_path_buf()];
    if under_gemini
        && home.file_name().and_then(|n| n.to_str()) == Some(ANTIGRAVITY_CLI_DIR)
        && let Some(gemini_dir) = parent
    {
        candidates.push(gemini_dir.join(ANTIGRAVITY_DIR));
    }

    let mut valid = Vec::new();
    for dir in candidates {
        if let Ok(meta) = fs::symlink_metadata(&dir)
            && meta.is_dir()
            && !meta.is_symlink()
            && !valid.contains(&dir)
        {
            valid.push(dir);
        }
    }
    valid
}

fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id.len() <= MAX_SESSION_BYTES
        && !id.contains(['/', '\\', ':'])
        && !id.chars().any(char::is_control)
}

fn non_symlink_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !meta.is_symlink())
}

fn non_symlink_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !meta.is_symlink())
}

/// Resolves `<dir>/brain/<session>/.system_generated/logs/transcript.jsonl`, refusing any symlink
/// or junction on every intermediate directory and the file itself.
fn transcript_file(dir: &Path, session: &str) -> Option<PathBuf> {
    if !valid_conversation_id(session) {
        return None;
    }
    let mut current = dir.to_path_buf();
    for segment in ["brain", session, ".system_generated", "logs"] {
        current.push(segment);
        if !non_symlink_dir(&current) {
            return None;
        }
    }
    current.push("transcript.jsonl");
    non_symlink_file(&current).then_some(current)
}

fn open_summaries_db_readonly(path: &Path) -> Option<Connection> {
    if !non_symlink_file(path) {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).ok()?;
    let _ = conn.busy_timeout(DB_BUSY_TIMEOUT);
    let _ = conn.pragma_update(None, "query_only", true);
    Some(conn)
}

fn table_columns(conn: &Connection) -> HashSet<String> {
    let mut columns = HashSet::new();
    let Ok(mut stmt) = conn.prepare("PRAGMA table_info(conversation_summaries)") else {
        return columns;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return columns;
    };
    for name in rows.flatten() {
        columns.insert(name);
    }
    columns
}

fn build_select_clause(columns: &HashSet<String>) -> Option<String> {
    if !columns.contains("conversation_id") {
        return None;
    }
    let title = if columns.contains("title") {
        "COALESCE(title, '')"
    } else {
        "''"
    };
    let preview = if columns.contains("preview") {
        "COALESCE(preview, '')"
    } else {
        "''"
    };
    let step_count = if columns.contains("step_count") {
        "COALESCE(step_count, 0)"
    } else {
        "0"
    };
    let modified = if columns.contains("last_modified_time") {
        "COALESCE(CAST(last_modified_time AS TEXT), '')"
    } else {
        "''"
    };
    let uris = if columns.contains("workspace_uris") {
        "COALESCE(workspace_uris, '')"
    } else {
        "''"
    };
    let user_input = if columns.contains("last_user_input_time") {
        "COALESCE(CAST(last_user_input_time AS TEXT), '')"
    } else {
        "''"
    };
    Some(format!(
        "SELECT conversation_id, {title}, {preview}, {step_count}, {modified}, {uris}, {user_input} FROM conversation_summaries"
    ))
}

fn top_level_where_clause(columns: &HashSet<String>) -> String {
    let mut clauses = Vec::new();
    if columns.contains("nesting_depth") {
        clauses.push("COALESCE(nesting_depth, 0) = 0");
    }
    if columns.contains("parent_conversation_id") {
        clauses.push("COALESCE(parent_conversation_id, '') = ''");
    }
    if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    }
}

fn row_to_db_summary(
    title: &str,
    preview: &str,
    step_count: i64,
    last_modified: &str,
    workspace_uris: &str,
    last_user_input: &str,
) -> DbSummaryRow {
    let title = non_empty_trimmed(title)
        .or_else(|| non_empty_trimmed(preview))
        .map(|text| one_line(&text));
    let project = select_primary_workspace(workspace_uris);
    let modified_ms = parse_antigravity_timestamp(last_modified);
    let user_input_ms = parse_antigravity_timestamp(last_user_input);
    let updated_at_ms = match (modified_ms, user_input_ms) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let started_at_ms = match (modified_ms, user_input_ms) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    DbSummaryRow {
        title,
        project,
        started_at_ms,
        updated_at_ms,
        step_count: u64::try_from(step_count.max(0)).unwrap_or(0),
    }
}

fn merge_db_row(summary: &mut Summary, row: DbSummaryRow) {
    if let Some(title) = row.title
        && summary.vendor_title.is_none()
    {
        summary.vendor_title = Some(title);
    }
    if let Some(project) = row.project
        && summary.project.is_none()
    {
        summary.project = Some(project);
    }
    if let Some(at) = row.started_at_ms {
        summary.started_at_ms = Some(summary.started_at_ms.map_or(at, |first| first.min(at)));
    }
    if let Some(at) = row.updated_at_ms {
        summary.updated_at_ms = Some(summary.updated_at_ms.map_or(at, |last| last.max(at)));
    }
    summary.count = summary.count.max(row.step_count);
}

fn scan_summaries_db(
    dir: &Path,
    limits: Limits,
    budget: &mut u64,
    by_id: &mut HashMap<String, usize>,
    entries: &mut Vec<(String, Summary)>,
    truncated: &mut bool,
) {
    let Some(conn) = open_summaries_db_readonly(&dir.join(SUMMARIES_DB_FILE)) else {
        return;
    };
    let columns = table_columns(&conn);
    let Some(select) = build_select_clause(&columns) else {
        return;
    };
    let where_clause = top_level_where_clause(&columns);
    let order_clause = if columns.contains("last_modified_time") {
        " ORDER BY last_modified_time DESC"
    } else {
        ""
    };
    let row_limit = limits.files.saturating_add(1);
    let sql = format!("{select}{where_clause}{order_clause} LIMIT {row_limit}");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return;
    };

    let mut seen_rows = 0usize;
    while let Ok(Some(row)) = rows.next() {
        if *budget == 0 {
            *truncated = true;
            break;
        }
        if seen_rows >= limits.files {
            *truncated = true;
            break;
        }
        let Ok(conversation_id) = row.get::<_, String>(0) else {
            continue;
        };
        if !valid_conversation_id(&conversation_id) {
            continue;
        }
        let title: String = row.get(1).unwrap_or_default();
        let preview: String = row.get(2).unwrap_or_default();
        let step_count: i64 = row.get(3).unwrap_or(0);
        let last_modified: String = row.get(4).unwrap_or_default();
        let workspace_uris: String = row.get(5).unwrap_or_default();
        let last_user_input: String = row.get(6).unwrap_or_default();

        let approx_bytes = u64::try_from(
            conversation_id.len()
                + title.len()
                + preview.len()
                + last_modified.len()
                + workspace_uris.len()
                + last_user_input.len()
                + 64,
        )
        .unwrap_or(u64::MAX);
        *budget = budget.saturating_sub(approx_bytes);
        seen_rows += 1;

        let parsed = row_to_db_summary(
            &title,
            &preview,
            step_count,
            &last_modified,
            &workspace_uris,
            &last_user_input,
        );
        let idx = if let Some(&idx) = by_id.get(&conversation_id) {
            idx
        } else {
            let idx = entries.len();
            by_id.insert(conversation_id.clone(), idx);
            entries.push((conversation_id, Summary::default()));
            idx
        };
        merge_db_row(&mut entries[idx].1, parsed);
    }
}

fn lookup_summary_in_db(dir: &Path, session: &str) -> Option<DbSummaryRow> {
    let conn = open_summaries_db_readonly(&dir.join(SUMMARIES_DB_FILE))?;
    let columns = table_columns(&conn);
    let select = build_select_clause(&columns)?;
    let sql = format!("{select} WHERE conversation_id = ?1 LIMIT 1");
    let mut stmt = conn.prepare(&sql).ok()?;
    let mut rows = stmt.query([session]).ok()?;
    let row = rows.next().ok()??;
    let title: String = row.get(1).unwrap_or_default();
    let preview: String = row.get(2).unwrap_or_default();
    let step_count: i64 = row.get(3).unwrap_or(0);
    let last_modified: String = row.get(4).unwrap_or_default();
    let workspace_uris: String = row.get(5).unwrap_or_default();
    let last_user_input: String = row.get(6).unwrap_or_default();
    Some(row_to_db_summary(
        &title,
        &preview,
        step_count,
        &last_modified,
        &workspace_uris,
        &last_user_input,
    ))
}

fn parse_record(value: &Value) -> Option<ParsedRecord> {
    let conversation_id =
        non_empty_str(value.get("conversationId")).filter(|id| valid_conversation_id(id))?;
    let at_ms = value
        .get("timestamp")
        .and_then(|ts| ts.as_i64().or_else(|| timestamp_ms(ts)));
    let project = non_empty_str(value.get("workspace")).and_then(|raw| decode_workspace_uri(&raw));
    let title = non_empty_str(value.get("title"));
    let turn = non_empty_str(value.get("display"))
        .or_else(|| non_empty_str(value.get("prompt")))
        .map(|text| Turn {
            role: Role::User,
            text,
        });
    Some(ParsedRecord {
        conversation_id,
        line: Line {
            at_ms,
            project,
            title,
            turn,
            ..Line::default()
        },
    })
}

fn parse_transcript_line(value: &Value) -> Line {
    let at_ms = value
        .get("created_at")
        .and_then(|ts| ts.as_i64().or_else(|| timestamp_ms(ts)));
    let msg_type = value.get("type").and_then(Value::as_str);
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let turn = match msg_type {
        Some("USER_INPUT") if source.starts_with("USER") => value
            .get("content")
            .and_then(Value::as_str)
            .and_then(clean_user_request)
            .map(|text| Turn {
                role: Role::User,
                text,
            }),
        Some("PLANNER_RESPONSE") if source == "MODEL" => {
            non_empty_str(value.get("content")).map(|text| Turn {
                role: Role::Assistant,
                text,
            })
        }
        _ => None,
    };
    Line {
        at_ms,
        project: None,
        title: None,
        turn,
        ..Line::default()
    }
}

fn clean_user_request(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(start) = trimmed.find("<USER_REQUEST>") {
        let after = &trimmed[start + "<USER_REQUEST>".len()..];
        let body = if let Some(end) = after.find("</USER_REQUEST>") {
            &after[..end]
        } else if let Some(meta) = after.find("<ADDITIONAL_METADATA>") {
            &after[..meta]
        } else {
            after
        };
        let cleaned = body.trim();
        return (!cleaned.is_empty()).then(|| cleaned.to_owned());
    }
    if trimmed.starts_with("<SYSTEM_MESSAGE>") || trimmed.starts_with("<EPHEMERAL_MESSAGE>") {
        return None;
    }
    Some(trimmed.to_owned())
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Parses Antigravity timestamps: RFC 3339, Go/SQLite `YYYY-MM-DD HH:MM:SS.ffffff+00:00`, or Unix ms.
/// Treats Go zero-time (`0001-01-01...` / `<= 0`) as absent.
pub(crate) fn parse_antigravity_timestamp(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ms) = trimmed.parse::<i64>() {
        return (ms > 0).then_some(ms);
    }
    let normalized = if trimmed.len() > 10 && trimmed.as_bytes()[10] == b' ' {
        format!("{}T{}", &trimmed[..10], &trimmed[11..])
    } else {
        trimmed.to_owned()
    };
    let parsed: jiff::Timestamp = normalized.parse().ok()?;
    let ms = parsed.as_millisecond();
    (ms > 0).then_some(ms)
}

/// Decodes a `workspace_uris` column (JSON array, JSON string, or raw URI/path) into a primary
/// local path, preferring the shallowest listed ancestor when multiple folders belong to one root.
pub(crate) fn select_primary_workspace(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidates: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed).unwrap_or_default()
    } else if trimmed.starts_with('"') {
        serde_json::from_str::<String>(trimmed)
            .map(|single| vec![single])
            .unwrap_or_default()
    } else {
        vec![trimmed.to_owned()]
    };
    let decoded: Vec<String> = candidates
        .iter()
        .filter_map(|uri| decode_workspace_uri(uri))
        .collect();
    let first = decoded.first()?;
    let first_key = comparable_path_key(first);
    let best = decoded
        .iter()
        .filter(|path| is_path_prefix(&comparable_path_key(path), &first_key))
        .min_by_key(|path| path.len())
        .unwrap_or(first);
    Some(best.clone())
}

/// Decodes a `file://` URI (including percent-encoded Windows drive colons like `file:///d%3A/...`)
/// or passes through a plain local path cleanly.
pub(crate) fn decode_workspace_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("file://") {
        &trimmed[7..]
    } else {
        return Some(trim_trailing_sep(trimmed));
    };
    let decoded = percent_decode(rest);
    if decoded.is_empty() {
        return None;
    }
    if let Some(after_slash) = decoded.strip_prefix('/') {
        if is_windows_drive_path(after_slash) {
            let mut chars = after_slash.chars();
            let drive = chars.next()?.to_ascii_uppercase();
            let mut win = String::with_capacity(after_slash.len());
            win.push(drive);
            for ch in chars {
                win.push(if ch == '/' { '\\' } else { ch });
            }
            return Some(trim_trailing_sep(&win));
        }
        return Some(trim_trailing_sep(&decoded));
    }
    // `file://host/share/path` -> `\\host\share\path`
    let unc = format!("\\\\{}", decoded.replace('/', "\\"));
    Some(trim_trailing_sep(&unc))
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
}

fn trim_trailing_sep(path: &str) -> String {
    let mut out = path.to_owned();
    while out.len() > 1 && (out.ends_with('/') || out.ends_with('\\')) {
        // Keep drive roots like `D:\` or `D:/`.
        if out.len() == 3 && is_windows_drive_path(&out) {
            break;
        }
        out.pop();
    }
    out
}

fn comparable_path_key(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if is_windows_drive_path(&normalized) || normalized.starts_with("//") {
        normalized.to_ascii_lowercase()
    } else {
        normalized
    }
}

fn is_path_prefix(root: &str, child: &str) -> bool {
    if root == child {
        return true;
    }
    if let Some(rest) = child.strip_prefix(root) {
        return root.ends_with('/') || rest.starts_with('/');
    }
    false
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Scans `homes` of kind `antigravity` within `budget` and appends discovered conversations.
pub(super) fn list_into(
    homes: &[HistoryHome],
    limits: Limits,
    budget: &mut u64,
    out: &mut Vec<Conversation>,
    truncated: &mut bool,
) {
    if limits.files == 0 {
        return;
    }
    for home in homes {
        if home.kind != KIND {
            continue;
        }
        let dirs = candidate_dirs(&home.path);
        if dirs.is_empty() {
            continue;
        }
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut entries: Vec<(String, Summary)> = Vec::new();
        let mut empty_messages = Vec::new();
        let mut page_bytes = 0;
        let mut out_of_budget = false;

        for dir in &dirs {
            scan_summaries_db(dir, limits, budget, &mut by_id, &mut entries, truncated);
            let history_path = dir.join(HISTORY_FILE);
            let end = scan_within(&history_path, "", budget, |value| {
                let Some(record) = parse_record(&value) else {
                    return;
                };
                let idx = if let Some(&idx) = by_id.get(&record.conversation_id) {
                    idx
                } else {
                    let idx = entries.len();
                    by_id.insert(record.conversation_id.clone(), idx);
                    entries.push((record.conversation_id, Summary::default()));
                    idx
                };
                entries[idx].1.push_line(
                    record.line,
                    Page::NONE,
                    &mut empty_messages,
                    &mut page_bytes,
                );
            });
            match end {
                ScanEnd::Complete | ScanEnd::Unavailable => {}
                ScanEnd::OutOfBudget => {
                    *truncated = true;
                    out_of_budget = true;
                    break;
                }
            }
        }

        for (session, summary) in entries {
            out.push(Conversation {
                id: format!("{KIND}/{}/{session}", home.label),
                kind: KIND.to_owned(),
                home: home.label.clone(),
                title: summary.title(),
                project: summary.project,
                started_at_ms: summary.started_at_ms,
                updated_at_ms: summary.updated_at_ms,
                message_count: summary.count,
            });
        }
        if out_of_budget {
            break;
        }
    }
}

struct ScannedSession {
    summary: Summary,
    messages: Vec<Message>,
    end: ScanEnd,
}

fn scan_session(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    page: Page,
    limits: Limits,
    read_transcript: bool,
) -> Option<ScannedSession> {
    if !valid_conversation_id(session) {
        return None;
    }
    for home in homes {
        if home.kind != KIND || home.label != label {
            continue;
        }
        let dirs = candidate_dirs(&home.path);
        if dirs.is_empty() {
            continue;
        }
        let mut matched = false;
        let mut db_summary = Summary::default();
        for dir in &dirs {
            if let Some(row) = lookup_summary_in_db(dir, session) {
                matched = true;
                merge_db_row(&mut db_summary, row);
            }
        }

        let mut budget = limits.bytes;
        let mut transcript_messages = Vec::new();
        let mut transcript_summary = Summary::default();
        let mut transcript_end: Option<ScanEnd> = None;
        if read_transcript {
            for dir in &dirs {
                let Some(path) = transcript_file(dir, session) else {
                    continue;
                };
                let mut page_bytes = 0;
                let end = scan_within(&path, "", &mut budget, |value| {
                    let line = parse_transcript_line(&value);
                    transcript_summary.push_line(
                        line,
                        page,
                        &mut transcript_messages,
                        &mut page_bytes,
                    );
                });
                if end != ScanEnd::Unavailable {
                    matched = true;
                    transcript_end = Some(end);
                    break;
                }
            }
        }

        if let Some(end) = transcript_end {
            let mut merged = transcript_summary;
            if db_summary.vendor_title.is_some() {
                merged.vendor_title = db_summary.vendor_title;
            }
            if merged.project.is_none() {
                merged.project = db_summary.project;
            }
            if let Some(at) = db_summary.started_at_ms {
                merged.started_at_ms = Some(merged.started_at_ms.map_or(at, |first| first.min(at)));
            }
            if let Some(at) = db_summary.updated_at_ms {
                merged.updated_at_ms = Some(merged.updated_at_ms.map_or(at, |last| last.max(at)));
            }
            return Some(ScannedSession {
                summary: merged,
                messages: transcript_messages,
                end,
            });
        }

        let mut history_matched = false;
        let mut history_summary = Summary::default();
        let mut history_messages = Vec::new();
        let mut history_page_bytes = 0;
        let mut history_end = ScanEnd::Complete;
        for dir in &dirs {
            let path = dir.join(HISTORY_FILE);
            let end = scan_within(&path, "", &mut budget, |value| {
                let Some(record) = parse_record(&value) else {
                    return;
                };
                if record.conversation_id != session {
                    return;
                }
                history_matched = true;
                history_summary.push_line(
                    record.line,
                    page,
                    &mut history_messages,
                    &mut history_page_bytes,
                );
            });
            if end == ScanEnd::OutOfBudget {
                history_end = ScanEnd::OutOfBudget;
                break;
            }
        }

        if history_matched {
            if db_summary.vendor_title.is_some() && history_summary.vendor_title.is_none() {
                history_summary.vendor_title = db_summary.vendor_title;
            }
            if history_summary.project.is_none() {
                history_summary.project = db_summary.project;
            }
            if let Some(at) = db_summary.started_at_ms {
                history_summary.started_at_ms = Some(
                    history_summary
                        .started_at_ms
                        .map_or(at, |first| first.min(at)),
                );
            }
            if let Some(at) = db_summary.updated_at_ms {
                history_summary.updated_at_ms = Some(
                    history_summary
                        .updated_at_ms
                        .map_or(at, |last| last.max(at)),
                );
            }
            return Some(ScannedSession {
                summary: history_summary,
                messages: history_messages,
                end: history_end,
            });
        }

        if matched {
            return Some(ScannedSession {
                summary: db_summary,
                messages: Vec::new(),
                end: ScanEnd::Complete,
            });
        }
    }
    None
}

pub(super) fn show_within(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    offset: u64,
    limit: usize,
    limits: Limits,
) -> Option<HistoryShow> {
    let page = Page {
        offset,
        limit: limit.clamp(1, super::MAX_PAGE),
    };
    let scanned = scan_session(homes, label, session, page, limits, true)?;
    let conversation = Conversation {
        id: format!("{KIND}/{label}/{session}"),
        kind: KIND.to_owned(),
        home: label.to_owned(),
        title: scanned.summary.title(),
        project: scanned.summary.project.clone(),
        started_at_ms: scanned.summary.started_at_ms,
        updated_at_ms: scanned.summary.updated_at_ms,
        message_count: scanned.summary.count,
    };
    Some(build_show(
        conversation,
        &scanned.summary,
        scanned.messages,
        offset,
        scanned.end,
    ))
}

pub(super) fn read_for_import_within(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    limits: Limits,
) -> Option<ImportedConversation> {
    let scanned = scan_session(homes, label, session, Page::NONE, limits, false)?;
    Some(ImportedConversation {
        id: format!("{KIND}/{label}/{session}"),
        kind: KIND.to_owned(),
        home: label.to_owned(),
        agent_ref: session.to_owned(),
        title: scanned.summary.title(),
        project: scanned.summary.project,
        started_at_ms: scanned.summary.started_at_ms,
        updated_at_ms: scanned.summary.updated_at_ms,
        turns: Vec::new(),
        reference_only: true,
        complete: scanned.end == ScanEnd::Complete,
    })
}

/// Test fixture row for creating an isolated Antigravity `conversation_summaries.db`.
#[cfg(feature = "test-hooks")]
#[derive(Debug, Clone)]
pub struct AntigravitySummaryFixture<'a> {
    pub conversation_id: &'a str,
    pub title: &'a str,
    pub preview: &'a str,
    pub step_count: i64,
    pub last_modified_time: &'a str,
    pub workspace_uris: &'a str,
    pub last_user_input_time: &'a str,
    pub parent_conversation_id: &'a str,
    pub nesting_depth: i64,
}

/// Writes an isolated Antigravity `conversation_summaries.db` inside `dir` for integration tests.
#[cfg(feature = "test-hooks")]
pub fn write_summaries_db_fixture(dir: &Path, rows: &[AntigravitySummaryFixture<'_>]) {
    fs::create_dir_all(dir).expect("fixture antigravity dir");
    let conn = Connection::open(dir.join(SUMMARIES_DB_FILE)).expect("fixture summaries db");
    conn.execute_batch(
        "CREATE TABLE conversation_summaries (
            conversation_id TEXT PRIMARY KEY,
            title TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT '',
            step_count INTEGER NOT NULL DEFAULT 0,
            last_modified_time DATETIME NOT NULL,
            workspace_uris TEXT NOT NULL,
            last_user_input_time DATETIME NOT NULL DEFAULT '0001-01-01 00:00:00+00:00',
            parent_conversation_id TEXT NOT NULL DEFAULT '',
            nesting_depth INTEGER NOT NULL DEFAULT 0
        );",
    )
    .expect("create conversation_summaries table");
    for row in rows {
        conn.execute(
            "INSERT INTO conversation_summaries (
                conversation_id, title, preview, step_count, last_modified_time,
                workspace_uris, last_user_input_time, parent_conversation_id, nesting_depth
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                row.conversation_id,
                row.title,
                row.preview,
                row.step_count,
                row.last_modified_time,
                row.workspace_uris,
                row.last_user_input_time,
                row.parent_conversation_id,
                row.nesting_depth,
            ],
        )
        .expect("insert summary fixture row");
    }
}
