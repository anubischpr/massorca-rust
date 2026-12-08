//! Claude Code's usage: the token counts its session logs (`projects/<folder>/<session>.jsonl`) record per reply, grouped
//! into the 5-hour session and the last 7 days. Claude Code records no limit, so the percent is known only when a reply
//! says the limit was reached (decision 0154).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use massorca_protocol::methods::usage::{UsageSource as SourceName, UsageWindow, WindowKind};
use regex::Regex;

use super::{
    HOUR_MS, RunTokenUsage, RunUsageQuery, UsageReading, UsageSource, WEEK_MS, all_logs,
    recent_logs, same_folder, scan, timestamp_ms, tokens_to_i64,
};

pub(super) const KIND: &str = "claude";

/// A session window: starts at the hour of its first reply and lasts five hours.
const SESSION_MS: i64 = 5 * HOUR_MS;

/// The limit message an older Claude Code writes, with the reset as Unix seconds.
static LIMIT_RESET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"usage limit reached\|(\d{9,11})").expect("a valid pattern"));
/// The limit messages a newer one writes, without a machine-readable reset.
static LIMIT_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(5-hour|session|weekly|opus weekly) limit reached").expect("a valid pattern")
});

/// One reply with its tokens, or a limit notice.
struct Record {
    at_ms: i64,
    tokens: u64,
    limit: Option<Limit>,
}

#[derive(Clone, Copy)]
struct Limit {
    weekly: bool,
    resets_at_ms: Option<i64>,
}

/// Claude Code's session logs in the account's folder.
#[derive(Debug)]
pub(super) struct ClaudeLogs;

impl UsageSource for ClaudeLogs {
    fn name(&self) -> SourceName {
        SourceName::LocalLogs
    }

    fn read(&self, home: &Path, now_ms: i64) -> io::Result<Option<UsageReading>> {
        read(home, now_ms)
    }
}

fn read(home: &Path, now_ms: i64) -> io::Result<Option<UsageReading>> {
    let Some(files) = recent_logs(&home.join("projects"), 2, now_ms)? else {
        return Ok(None);
    };
    let since = now_ms - WEEK_MS;
    let mut seen = HashSet::new();
    let mut records = Vec::new();
    for file in &files {
        scan(file, "\"assistant\"", |line| {
            if let Some(record) = record(&line, &mut seen)
                && record.at_ms >= since
                && record.at_ms <= now_ms
            {
                records.push(record);
            }
        });
    }
    records.sort_by_key(|record| record.at_ms);
    Ok(Some(reading(&records, now_ms)))
}

struct ReplyUsage {
    input: u64,
    output: u64,
}

fn reply_usage(
    line: &serde_json::Value,
    message: &serde_json::Value,
    seen: &mut HashSet<String>,
) -> Option<ReplyUsage> {
    let usage = message.get("usage")?;
    let key = format!(
        "{}:{}",
        message.get("id").and_then(|id| id.as_str()).unwrap_or(""),
        line.get("requestId")
            .and_then(|id| id.as_str())
            .unwrap_or("")
    );
    if key != ":" && !seen.insert(key) {
        return None;
    }
    let input = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .filter_map(|name| usage.get(*name).and_then(serde_json::Value::as_u64))
    .fold(None, |acc: Option<u64>, value| {
        Some(acc.unwrap_or(0).saturating_add(value))
    });
    let output = usage
        .get("output_tokens")
        .and_then(serde_json::Value::as_u64);
    if input.is_none() && output.is_none() {
        return None;
    }
    Some(ReplyUsage {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
    })
}

/// A reply's tokens, counted once: Claude Code writes one line per content block of a reply, each with the reply's usage.
fn record(line: &serde_json::Value, seen: &mut HashSet<String>) -> Option<Record> {
    if line.get("type")?.as_str()? != "assistant" {
        return None;
    }
    let at_ms = timestamp_ms(line.get("timestamp")?)?;
    let message = line.get("message")?;
    let limit = limit(message);
    let tokens = reply_usage(line, message, seen)
        .map_or(0, |usage| usage.input.saturating_add(usage.output));
    (tokens > 0 || limit.is_some()).then_some(Record {
        at_ms,
        tokens,
        limit,
    })
}

/// Sums input and output tokens for one run from Claude Code's session logs within `[since_ms, until_ms]`.
pub(super) fn read_run(query: &RunUsageQuery<'_>) -> io::Result<Option<RunTokenUsage>> {
    let Some(files) = all_logs(&query.home.join("projects"), 2)? else {
        return Ok(None);
    };
    let mut seen = HashSet::new();
    if let Some(agent_ref) = query.agent_ref {
        let stem_matches: Vec<&Path> = files
            .iter()
            .map(PathBuf::as_path)
            .filter(|path| path.file_stem().and_then(|stem| stem.to_str()) == Some(agent_ref))
            .collect();
        let (candidates, match_session_id) = if stem_matches.is_empty() {
            (files.iter().map(PathBuf::as_path).collect::<Vec<_>>(), true)
        } else {
            (stem_matches, false)
        };
        let mut total_input = 0_u64;
        let mut total_output = 0_u64;
        let mut matched = false;
        for file in candidates {
            scan(file, "\"assistant\"", |line| {
                if match_session_id
                    && line.get("sessionId").and_then(serde_json::Value::as_str) != Some(agent_ref)
                {
                    return;
                }
                if let Some(usage) = assistant_usage_in_window(&line, query, &mut seen) {
                    total_input = total_input.saturating_add(usage.input);
                    total_output = total_output.saturating_add(usage.output);
                    matched = true;
                }
            });
        }
        return Ok(matched.then(|| tokens_to_i64(total_input, total_output)));
    }

    let mut matched_sessions: Vec<(String, u64, u64)> = Vec::new();
    for file in &files {
        let mut cwd: Option<String> = None;
        let mut session_id: Option<String> = None;
        let mut total_input = 0_u64;
        let mut total_output = 0_u64;
        let mut matched = false;
        scan(file, "", |line| {
            if cwd.is_none() {
                cwd = line
                    .get("cwd")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
            }
            if session_id.is_none() {
                session_id = line
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
            }
            if let Some(usage) = assistant_usage_in_window(&line, query, &mut seen) {
                total_input = total_input.saturating_add(usage.input);
                total_output = total_output.saturating_add(usage.output);
                matched = true;
            }
        });
        if !matched {
            continue;
        }
        if let (Some(logged), Some(workspace)) = (cwd.as_deref(), query.workspace_path)
            && !same_folder(logged, workspace)
        {
            continue;
        }
        let key = session_id.unwrap_or_else(|| file.to_string_lossy().into_owned());
        if let Some(existing) = matched_sessions.iter_mut().find(|(k, _, _)| k == &key) {
            existing.1 = existing.1.saturating_add(total_input);
            existing.2 = existing.2.saturating_add(total_output);
        } else {
            matched_sessions.push((key, total_input, total_output));
        }
        if matched_sessions.len() > 1 {
            return Ok(None);
        }
    }
    Ok(matched_sessions
        .into_iter()
        .next()
        .map(|(_, input, output)| tokens_to_i64(input, output)))
}

fn assistant_usage_in_window(
    line: &serde_json::Value,
    query: &RunUsageQuery<'_>,
    seen: &mut HashSet<String>,
) -> Option<ReplyUsage> {
    if line.get("type")?.as_str()? != "assistant" {
        return None;
    }
    let at_ms = timestamp_ms(line.get("timestamp")?)?;
    if at_ms < query.since_ms || at_ms > query.until_ms {
        return None;
    }
    let message = line.get("message")?;
    reply_usage(line, message, seen)
}

fn limit(message: &serde_json::Value) -> Option<Limit> {
    let content = message.get("content")?.as_array()?;
    content
        .iter()
        .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
        .find_map(|text| {
            if let Some(found) = LIMIT_RESET.captures(text) {
                let seconds: i64 = found.get(1)?.as_str().parse().ok()?;
                return Some(Limit {
                    weekly: false,
                    resets_at_ms: Some(seconds.saturating_mul(1000)),
                });
            }
            let found = LIMIT_TEXT.captures(text)?;
            let which = found.get(1)?.as_str().to_ascii_lowercase();
            Some(Limit {
                weekly: which.contains("weekly"),
                resets_at_ms: None,
            })
        })
}

fn reading(records: &[Record], now_ms: i64) -> UsageReading {
    let mut session = UsageWindow {
        window_minutes: Some(300),
        tokens: Some(0),
        ..UsageWindow::new(WindowKind::Session)
    };
    let mut weekly = UsageWindow {
        window_minutes: Some(7 * 24 * 60),
        started_at_ms: Some(now_ms - WEEK_MS),
        tokens: Some(records.iter().map(|record| record.tokens).sum()),
        ..UsageWindow::new(WindowKind::Weekly)
    };
    if let Some(start) = current_block(records, now_ms) {
        let end = start + SESSION_MS;
        session.started_at_ms = Some(start);
        session.resets_at_ms = Some(end);
        let in_block = records.iter().filter(|record| record.at_ms >= start);
        session.tokens = Some(in_block.clone().map(|record| record.tokens).sum());
        if let Some(limit) = in_block
            .filter_map(|record| record.limit)
            .rfind(|limit| !limit.weekly)
        {
            mark_limited(&mut session, limit.resets_at_ms.or(Some(end)), now_ms);
        }
    }
    if let Some(limit) = records
        .iter()
        .filter_map(|record| record.limit)
        .rfind(|limit| limit.weekly)
    {
        mark_limited(&mut weekly, limit.resets_at_ms, now_ms);
    }
    UsageReading {
        source: SourceName::LocalLogs,
        windows: vec![session, weekly],
        observed_at_ms: records.last().map(|record| record.at_ms),
    }
}

/// A limit notice counts until its reset; one with no known reset counts until a later window replaces it.
fn mark_limited(window: &mut UsageWindow, resets_at_ms: Option<i64>, now_ms: i64) {
    if resets_at_ms.is_some_and(|reset| reset <= now_ms) {
        return;
    }
    window.limited = true;
    window.used_percent = Some(100.0);
    if resets_at_ms.is_some() {
        window.resets_at_ms = resets_at_ms;
    }
}

/// The start of the session window that is open at `now_ms`, if any. A window opens at the hour of the first reply after
/// the previous window ended, and stays open five hours.
fn current_block(records: &[Record], now_ms: i64) -> Option<i64> {
    let mut start: Option<i64> = None;
    for record in records {
        if start.is_none_or(|open| record.at_ms >= open + SESSION_MS) {
            start = Some(record.at_ms - record.at_ms.rem_euclid(HOUR_MS));
        }
    }
    start.filter(|open| now_ms < open + SESSION_MS)
}
