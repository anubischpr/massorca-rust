//! Antigravity's conversations: `{home}/.gemini/antigravity-cli/history.jsonl`, one JSON object per line
//! (decisions 0054, 0157, 0246). Multiple conversations share one `history.jsonl`, keyed by `conversationId`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use massorca_protocol::methods::history::{Conversation, HistoryShow, Message, Role};
use serde_json::Value;

use super::{
    HistoryHome, ImportedConversation, Limits, Line, MAX_SESSION_BYTES, Page, Summary, Turn,
    build_show, non_empty_str,
};
use crate::log_files::{ScanEnd, scan_within, timestamp_ms};

pub(super) const KIND: &str = "antigravity";
const HISTORY_FILE: &str = "history.jsonl";
const GEMINI_DIR: &str = ".gemini";

struct ParsedRecord {
    conversation_id: String,
    line: Line,
}

/// Checks `home` (and an immediate `.gemini` parent when present) without following links, then returns `history.jsonl`.
fn history_file(home: &Path) -> Option<PathBuf> {
    if let Some(parent) = home.parent()
        && parent.file_name().and_then(|name| name.to_str()) == Some(GEMINI_DIR)
    {
        let meta = fs::symlink_metadata(parent).ok()?;
        if !meta.is_dir() || meta.is_symlink() {
            return None;
        }
    }
    let meta = fs::symlink_metadata(home).ok()?;
    if !meta.is_dir() || meta.is_symlink() {
        return None;
    }
    Some(home.join(HISTORY_FILE))
}

fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id.len() <= MAX_SESSION_BYTES
        && !id.contains(['/', '\\', ':'])
        && !id.chars().any(char::is_control)
}

fn parse_record(value: &Value) -> Option<ParsedRecord> {
    let conversation_id =
        non_empty_str(value.get("conversationId")).filter(|id| valid_conversation_id(id))?;
    let at_ms = value
        .get("timestamp")
        .and_then(|ts| ts.as_i64().or_else(|| timestamp_ms(ts)));
    let project = non_empty_str(value.get("workspace"));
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
        },
    })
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
        let Some(path) = history_file(&home.path) else {
            continue;
        };
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut entries: Vec<(String, Summary)> = Vec::new();
        let mut empty_messages = Vec::new();
        let mut page_bytes = 0;

        let end = scan_within(&path, "", budget, |value| {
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
            ScanEnd::Complete => {}
            ScanEnd::OutOfBudget => *truncated = true,
            ScanEnd::Unavailable => continue,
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
        if end == ScanEnd::OutOfBudget {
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
) -> Option<ScannedSession> {
    if !valid_conversation_id(session) {
        return None;
    }
    for home in homes {
        if home.kind != KIND || home.label != label {
            continue;
        }
        let Some(path) = history_file(&home.path) else {
            continue;
        };
        let mut budget = limits.bytes;
        let mut matched = false;
        let mut summary = Summary::default();
        let mut messages = Vec::new();
        let mut page_bytes = 0;

        let end = scan_within(&path, "", &mut budget, |value| {
            let Some(record) = parse_record(&value) else {
                return;
            };
            if record.conversation_id != session {
                return;
            }
            matched = true;
            summary.push_line(record.line, page, &mut messages, &mut page_bytes);
        });

        if end != ScanEnd::Unavailable && matched {
            return Some(ScannedSession {
                summary,
                messages,
                end,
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
    let scanned = scan_session(homes, label, session, page, limits)?;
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
    let scanned = scan_session(homes, label, session, Page::NONE, limits)?;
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
