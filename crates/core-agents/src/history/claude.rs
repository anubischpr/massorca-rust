//! Claude Code's conversations: `projects/<folder>/<session>.jsonl`, one JSON object per line (decision 0157).

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::Path;

use massorca_protocol::methods::history::{Conversation, HistoryShow, Role};
use serde_json::Value;

use super::{
    Found, HistoryHome, HistoryReader, ImportedConversation, ImportedTurn, Limits, Line,
    MAX_MESSAGE_BYTES, MAX_PAGE, Page, Summary, Turn, build_show, conversation, cut,
    is_excluded_ref, is_massorca_internal_prompt, non_empty_str, one_line, peek_tail_lines,
    scan_head_and_tail, strip_windows_verbatim_prefix,
};
use crate::log_files::{ScanEnd, scan_within, timestamp_ms, walk_capped};

pub(super) const KIND: &str = "claude";

/// Synthetic XML tags Claude Code injects into user message blocks that are not part of what the person typed.
const STRIPPED_TAGS: [&str; 9] = [
    "system-reminder",
    "ide_opened_file",
    "ide_selection",
    "local-command-caveat",
    "local-command-stdout",
    "task-notification",
    "task-id",
    "artifact-content-authored-by-others",
    "command-message",
];

/// Claude Code's logs: one folder below `projects`, one file per session.
#[derive(Debug)]
pub(super) struct ClaudeHistory;

impl HistoryReader for ClaudeHistory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn log_root(&self) -> (&'static str, usize) {
        ("projects", 1)
    }

    fn read_line(&self, line: &Value) -> Line {
        // A side chain is a subagent's exchange, not part of the main conversation.
        if line.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return Line::default();
        }
        // Compaction summaries and transcript-only injections are synthetic, not user prompts.
        if line
            .get("isVisibleInTranscriptOnly")
            .and_then(Value::as_bool)
            == Some(true)
        {
            return Line::default();
        }
        let mut out = Line {
            at_ms: line.get("timestamp").and_then(timestamp_ms),
            project: text_field(line, "cwd").map(|cwd| strip_windows_verbatim_prefix(&cwd)),
            ..Line::default()
        };
        let content = line
            .get("message")
            .and_then(|message| message.get("content"));
        match line.get("type").and_then(Value::as_str) {
            // A meta line is the CLI's own note, not something the person wrote.
            Some("user") if line.get("isMeta").and_then(Value::as_bool) != Some(true) => {
                out.turn = turn(Role::User, content);
            }
            Some("assistant") => out.turn = turn(Role::Assistant, content),
            Some("custom-title") => out.custom_title = text_field(line, "customTitle"),
            Some("summary") => out.title = text_field(line, "summary"),
            _ => {}
        }
        out
    }
}

/// Scans `homes` of kind `claude` within `limits`, skipping subagent files, empty/interrupted-only
/// transcripts, MassOrca-internal protocol prompts, and sessions already owned by MassOrca.
pub(super) fn list_into(
    homes: &[HistoryHome],
    limits: Limits,
    excluded_refs: &HashSet<(String, String)>,
    out: &mut Vec<Conversation>,
    truncated: &mut bool,
) {
    let (found, capped) = find_claude_logs(homes, limits.files);
    *truncated |= capped;
    let mut budget = limits.bytes;
    let mut empty_messages = Vec::new();
    let mut page_bytes = 0;

    for log in &found {
        if is_excluded_ref(excluded_refs, KIND, &log.session) {
            continue;
        }
        let mut summary = Summary::default();
        let mut session_id: Option<String> = None;
        let mut saw_first_user = false;
        let mut massorca_internal = false;

        let end = scan_head_and_tail(&log.path, &mut budget, |value, is_tail| {
            if session_id.is_none() {
                session_id = non_empty_str(value.get("sessionId"));
            }
            if !is_tail
                && !saw_first_user
                && let Some(raw_user) = raw_user_text(&value)
                && is_massorca_internal_prompt(&raw_user)
            {
                saw_first_user = true;
                massorca_internal = true;
            }
            let line = ClaudeHistory.read_line(&value);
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
                break;
            }
            ScanEnd::Unavailable => continue,
        }
        if massorca_internal {
            continue;
        }
        if let Some(ref sid) = session_id
            && is_excluded_ref(excluded_refs, KIND, sid)
        {
            continue;
        }
        if summary.count > 0 {
            out.push(conversation(log, &summary));
        }
    }
}

pub(super) fn show_within(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    offset: u64,
    limit: usize,
    limits: Limits,
) -> Option<HistoryShow> {
    let (found, _) = find_claude_logs(homes, limits.files);
    let log = found
        .into_iter()
        .find(|log| log.label == label && log.session == session)?;
    let mut budget = limits.bytes;
    let page = Page {
        offset,
        limit: limit.clamp(1, MAX_PAGE),
    };
    let mut summary = Summary::default();
    let mut messages = Vec::new();
    let mut page_bytes = 0;
    let end = scan_within(&log.path, "", &mut budget, |value| {
        let line = ClaudeHistory.read_line(&value);
        summary.push_line(line, page, &mut messages, &mut page_bytes);
    });
    if end == ScanEnd::Unavailable {
        return None;
    }
    if end == ScanEnd::OutOfBudget {
        enrich_summary_from_tail(&log.path, &mut summary);
    }
    Some(build_show(
        conversation(&log, &summary),
        &summary,
        messages,
        offset,
        end,
    ))
}

pub(super) fn read_for_import_within(
    homes: &[HistoryHome],
    label: &str,
    session: &str,
    limits: Limits,
) -> Option<ImportedConversation> {
    let (found, _) = find_claude_logs(homes, limits.files);
    let log = found
        .into_iter()
        .find(|log| log.label == label && log.session == session)?;
    let mut budget = limits.bytes;
    let mut custom_title: Option<String> = None;
    let mut vendor_title: Option<String> = None;
    let mut prompt_title: Option<String> = None;
    let mut project: Option<String> = None;
    let mut started_at_ms: Option<i64> = None;
    let mut updated_at_ms: Option<i64> = None;
    let mut learned_ref: Option<String> = None;
    let mut turns = Vec::new();

    let end = scan_within(&log.path, "", &mut budget, |value| {
        if learned_ref.is_none() {
            learned_ref = non_empty_str(value.get("sessionId"));
        }
        let line = ClaudeHistory.read_line(&value);
        if let Some(at) = line.at_ms {
            started_at_ms = Some(started_at_ms.map_or(at, |first| first.min(at)));
            updated_at_ms = Some(updated_at_ms.map_or(at, |last| last.max(at)));
        }
        if project.is_none() {
            project = line.project;
        }
        if let Some(title) = line.custom_title {
            let trimmed = one_line(&title);
            if !trimmed.is_empty() {
                custom_title = Some(trimmed);
            }
        }
        if let Some(title) = line.title {
            let trimmed = one_line(&title);
            if !trimmed.is_empty() {
                vendor_title = Some(trimmed);
            }
        }
        let Some(turn) = line.turn else {
            return;
        };
        if prompt_title.is_none() && turn.role == Role::User {
            let trimmed = one_line(&turn.text);
            if !trimmed.is_empty() {
                prompt_title = Some(trimmed);
            }
        }
        let (text, _) = cut(&turn.text, MAX_MESSAGE_BYTES);
        turns.push(ImportedTurn {
            role: turn.role,
            text,
            at_ms: line.at_ms,
        });
    });

    if end == ScanEnd::Unavailable {
        return None;
    }

    if end == ScanEnd::OutOfBudget {
        let mut tail_summary = Summary::default();
        enrich_summary_from_tail(&log.path, &mut tail_summary);
        if tail_summary.custom_title.is_some() {
            custom_title = tail_summary.custom_title;
        }
        if vendor_title.is_none() {
            vendor_title = tail_summary.vendor_title;
        }
        if project.is_none() {
            project = tail_summary.project;
        }
        if let Some(at) = tail_summary.updated_at_ms {
            updated_at_ms = Some(updated_at_ms.map_or(at, |last| last.max(at)));
        }
    }

    let agent_ref = learned_ref.unwrap_or_else(|| log.session.clone());
    Some(ImportedConversation {
        id: format!("{}/{}/{}", log.kind, log.label, log.session),
        kind: log.kind,
        home: log.label,
        agent_ref,
        title: custom_title.or(vendor_title).or(prompt_title),
        project,
        started_at_ms,
        updated_at_ms,
        turns,
        reference_only: false,
        complete: end == ScanEnd::Complete,
    })
}

fn enrich_summary_from_tail(path: &Path, summary: &mut Summary) {
    peek_tail_lines(path, |value| {
        let line = ClaudeHistory.read_line(&value);
        if let Some(at) = line.at_ms {
            summary.updated_at_ms = Some(summary.updated_at_ms.map_or(at, |last| last.max(at)));
        }
        if summary.project.is_none() {
            summary.project = line.project;
        }
        if let Some(custom) = line.custom_title {
            let trimmed = one_line(&custom);
            if !trimmed.is_empty() {
                summary.custom_title = Some(trimmed);
            }
        }
        if let Some(title) = line.title {
            let trimmed = one_line(&title);
            if !trimmed.is_empty() {
                summary.vendor_title = Some(trimmed);
            }
        }
    });
}

fn find_claude_logs(homes: &[HistoryHome], max_files: usize) -> (Vec<Found>, bool) {
    let mut found = Vec::new();
    let mut capped = false;
    for home in homes {
        if home.kind != KIND {
            continue;
        }
        let Ok(Some((logs, cut))) = walk_capped(&home.path.join("projects"), 1, None) else {
            continue;
        };
        capped |= cut;
        for (modified, path) in logs {
            if is_subagent_path(&path) {
                continue;
            }
            let Some(session) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if session.starts_with("agent-") {
                continue;
            }
            found.push(Found {
                kind: home.kind.clone(),
                label: home.label.clone(),
                session: session.to_owned(),
                path,
                modified,
            });
        }
    }
    found.sort_by_key(|log| Reverse(log.modified));
    let truncated = capped || found.len() > max_files;
    found.truncate(max_files);
    (found, truncated)
}

fn is_subagent_path(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "subagents")
}

/// A non-empty string field of a log line.
fn text_field(line: &Value, name: &str) -> Option<String> {
    line.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Raw joined text of a non-meta, non-sidechain user message before tag stripping, used to detect
/// MassOrca-internal protocol preambles even when wrapped in `<pasted_content>`.
fn raw_user_text(line: &Value) -> Option<String> {
    if line.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || line.get("isMeta").and_then(Value::as_bool) == Some(true)
        || line
            .get("isVisibleInTranscriptOnly")
            .and_then(Value::as_bool)
            == Some(true)
        || line.get("type").and_then(Value::as_str) != Some("user")
    {
        return None;
    }
    let content = line.get("message").and_then(|m| m.get("content"))?;
    let raw = match content {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n")
            .trim()
            .to_owned(),
        _ => return None,
    };
    (!raw.is_empty()).then_some(raw)
}

/// The text of a message's content: a plain string, or the joined `text` blocks of a list. Tool calls and results hold no
/// text here, so they make no message. For user turns, synthetic Claude Code XML blocks and interrupt-only markers are
/// cleaned so previews and titles match what Claude Code displays.
fn turn(role: Role, content: Option<&Value>) -> Option<Turn> {
    let text = match (role, content?) {
        (Role::User, Value::String(text)) => clean_claude_user_fragment(text),
        (Role::User, Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .map(clean_claude_user_fragment)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
            .trim()
            .to_owned(),
        (_, Value::String(text)) => text.trim().to_owned(),
        (_, Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n")
            .trim()
            .to_owned(),
        _ => return None,
    };
    if role == Role::User && is_synthetic_user_marker(&text) {
        return None;
    }
    (!text.is_empty()).then_some(Turn { role, text })
}

fn clean_claude_user_fragment(raw: &str) -> String {
    let mut text = raw.to_owned();
    for tag in STRIPPED_TAGS {
        text = strip_xml_tag_blocks(&text, tag);
    }
    if text.contains("<command-name>") {
        text = format_slash_command_wrapper(&text);
    }
    let trimmed = text.trim();
    if is_synthetic_user_marker(trimmed) {
        return String::new();
    }
    trimmed.to_owned()
}

fn is_synthetic_user_marker(trimmed: &str) -> bool {
    trimmed.is_empty()
        || matches!(
            trimmed,
            "[Request interrupted by user]"
                | "[Request interrupted by user for tool use]"
                | "Warmup"
        )
}

/// Removes all `<tag>...</tag>`, `<tag ...>...</tag>`, and `<tag/>` / `<tag .../>` occurrences of `tag`.
fn strip_xml_tag_blocks(input: &str, tag: &str) -> String {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(&open_prefix) {
        let after_name = &rest[start + open_prefix.len()..];
        let Some(next_char) = after_name.chars().next() else {
            break;
        };
        if !matches!(next_char, '>' | '/' | ' ' | '\t' | '\n' | '\r') {
            let advance = start + open_prefix.len();
            out.push_str(&rest[..advance]);
            rest = &rest[advance..];
            continue;
        }
        out.push_str(&rest[..start]);
        let Some(open_end) = after_name.find('>') else {
            // Unterminated synthetic tag: drop the remainder of this block.
            return out;
        };
        let tag_body = &after_name[..open_end];
        let after_open = &after_name[open_end + 1..];
        if tag_body.trim_end().ends_with('/') {
            rest = after_open;
            continue;
        }
        if let Some(close_pos) = after_open.find(&close_tag) {
            rest = &after_open[close_pos + close_tag.len()..];
        } else {
            // Synthetic tag opened without a closing tag: drop through the end of the fragment.
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Converts Claude Code's `<command-name>/cmd</command-name> <command-args>args</command-args>`
/// wrapper into a clean `/cmd args` line while preserving any surrounding text.
fn format_slash_command_wrapper(input: &str) -> String {
    let name = extract_xml_tag_inner(input, "command-name");
    let args = extract_xml_tag_inner(input, "command-args");
    let stripped =
        strip_xml_tag_blocks(&strip_xml_tag_blocks(input, "command-name"), "command-args");
    let mut parts = Vec::new();
    if let Some(name) = name {
        let mut cmd = name;
        if let Some(args) = args {
            cmd.push(' ');
            cmd.push_str(&args);
        }
        parts.push(cmd);
    } else if let Some(args) = args {
        parts.push(args);
    }
    let remainder = stripped.trim();
    if !remainder.is_empty() {
        parts.push(remainder.to_owned());
    }
    parts.join("\n\n")
}

fn extract_xml_tag_inner(input: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = input.find(&open)? + open.len();
    let end = input[start..].find(&close)?;
    let inner = input[start..start + end].trim();
    (!inner.is_empty()).then(|| inner.to_owned())
}
