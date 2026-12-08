//! Codex's usage: the rate limits its session logs (`sessions/YYYY/MM/DD/rollout-*.jsonl`) record with each token count,
//! as the vendor reported them on the last reply. The newest record wins (decision 0154).

use std::io;
use std::path::{Path, PathBuf};

use massorca_protocol::methods::usage::{UsageSource as SourceName, UsageWindow, WindowKind};

use super::{
    MINUTE_MS, RunTokenUsage, RunUsageQuery, UsageReading, UsageSource, all_logs, recent_logs,
    same_folder, scan, timestamp_ms, tokens_to_i64,
};

pub(super) const KIND: &str = "codex";

/// Windows up to a day long are the session limit; longer ones are the weekly limit.
const SESSION_MAX_MINUTES: u64 = 24 * 60;

/// Codex's session logs in the account's folder.
#[derive(Debug)]
pub(super) struct CodexLogs;

impl UsageSource for CodexLogs {
    fn name(&self) -> SourceName {
        SourceName::LocalLogs
    }

    fn read(&self, home: &Path, now_ms: i64) -> io::Result<Option<UsageReading>> {
        read(home, now_ms)
    }
}

fn read(home: &Path, now_ms: i64) -> io::Result<Option<UsageReading>> {
    let Some(files) = recent_logs(&home.join("sessions"), 3, now_ms)? else {
        return Ok(None);
    };
    let mut newest: Option<(i64, serde_json::Value)> = None;
    for file in &files {
        scan(file, "\"rate_limits\"", |line| {
            let Some(at_ms) = line.get("timestamp").and_then(timestamp_ms) else {
                return;
            };
            if at_ms > now_ms || newest.as_ref().is_some_and(|(seen, _)| *seen >= at_ms) {
                return;
            }
            let Some(limits) = line
                .get("payload")
                .filter(|payload| {
                    payload.get("type").and_then(|kind| kind.as_str()) == Some("token_count")
                })
                .and_then(|payload| payload.get("rate_limits"))
                .filter(|limits| limits.is_object())
            else {
                return;
            };
            newest = Some((at_ms, limits.clone()));
        });
    }
    let Some((at_ms, limits)) = newest else {
        return Ok(None);
    };
    let windows = ["primary", "secondary"]
        .iter()
        .enumerate()
        .filter_map(|(index, name)| window(limits.get(*name)?, index == 0, at_ms, now_ms))
        .collect();
    Ok(Some(UsageReading {
        source: SourceName::LocalLogs,
        windows,
        observed_at_ms: Some(at_ms),
    }))
}

/// Sums input and output tokens for one run from Codex's rollout logs within `[since_ms, until_ms]`.
pub(super) fn read_run(query: &RunUsageQuery<'_>) -> io::Result<Option<RunTokenUsage>> {
    let Some(files) = all_logs(&query.home.join("sessions"), 3)? else {
        return Ok(None);
    };
    if let Some(agent_ref) = query.agent_ref {
        let stem_matches: Vec<&Path> = files
            .iter()
            .map(PathBuf::as_path)
            .filter(|path| stem_matches_ref(path, agent_ref))
            .collect();
        let (candidates, match_meta_id) = if stem_matches.is_empty() {
            (files.iter().map(PathBuf::as_path).collect::<Vec<_>>(), true)
        } else {
            (stem_matches, false)
        };
        for file in candidates {
            let scanned = scan_rollout(file, query.since_ms, query.until_ms);
            if match_meta_id && scanned.session_id.as_deref() != Some(agent_ref) {
                continue;
            }
            if let Some((input, output)) = scanned.usage() {
                return Ok(Some(tokens_to_i64(input, output)));
            }
        }
        return Ok(None);
    }

    let mut matched: Option<(String, u64, u64)> = None;
    for file in &files {
        let scanned = scan_rollout(file, query.since_ms, query.until_ms);
        let Some((input, output)) = scanned.usage() else {
            continue;
        };
        if let (Some(logged), Some(workspace)) = (scanned.cwd.as_deref(), query.workspace_path)
            && !same_folder(logged, workspace)
        {
            continue;
        }
        let key = scanned
            .session_id
            .unwrap_or_else(|| file.to_string_lossy().into_owned());
        match &matched {
            Some((seen_key, _, _)) if seen_key != &key => return Ok(None),
            Some(_) => {}
            None => matched = Some((key, input, output)),
        }
    }
    Ok(matched.map(|(_, input, output)| tokens_to_i64(input, output)))
}

fn stem_matches_ref(path: &Path, agent_ref: &str) -> bool {
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    stem == agent_ref || stem.ends_with(&format!("-{agent_ref}"))
}

#[derive(Default)]
struct RolloutScan {
    session_id: Option<String>,
    cwd: Option<String>,
    baseline_total: Option<(i64, (u64, u64))>,
    window_total: Option<(i64, (u64, u64))>,
    last_sum: Option<(u64, u64)>,
}

impl RolloutScan {
    fn usage(&self) -> Option<(u64, u64)> {
        if let Some((_, (end_in, end_out))) = self.window_total {
            let (base_in, base_out) = self.baseline_total.map_or((0, 0), |(_, counts)| counts);
            return Some((
                end_in.saturating_sub(base_in),
                end_out.saturating_sub(base_out),
            ));
        }
        self.last_sum
    }
}

fn scan_rollout(file: &Path, since_ms: i64, until_ms: i64) -> RolloutScan {
    let mut out = RolloutScan::default();
    scan(file, "", |line| {
        let payload = line.get("payload");
        match line.get("type").and_then(serde_json::Value::as_str) {
            Some("session_meta") => {
                if out.session_id.is_none() {
                    out.session_id = payload
                        .and_then(|p| p.get("id"))
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
                if out.cwd.is_none() {
                    out.cwd = payload
                        .and_then(|p| p.get("cwd"))
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
            }
            Some("event_msg")
                if payload.and_then(|p| p.get("type").and_then(serde_json::Value::as_str))
                    == Some("token_count") =>
            {
                let Some(at_ms) = line.get("timestamp").and_then(timestamp_ms) else {
                    return;
                };
                if at_ms > until_ms {
                    return;
                }
                let Some(info) = payload
                    .and_then(|p| p.get("info"))
                    .filter(|v| v.is_object())
                else {
                    return;
                };
                if let Some(total) = info.get("total_token_usage").and_then(token_pair) {
                    if at_ms < since_ms {
                        if out.baseline_total.is_none_or(|(seen, _)| at_ms >= seen) {
                            out.baseline_total = Some((at_ms, total));
                        }
                    } else if out.window_total.is_none_or(|(seen, _)| at_ms >= seen) {
                        out.window_total = Some((at_ms, total));
                    }
                }
                if at_ms >= since_ms
                    && let Some((in_tokens, out_tokens)) =
                        info.get("last_token_usage").and_then(token_pair)
                {
                    let (acc_in, acc_out) = out.last_sum.unwrap_or((0, 0));
                    out.last_sum = Some((
                        acc_in.saturating_add(in_tokens),
                        acc_out.saturating_add(out_tokens),
                    ));
                }
            }
            _ => {}
        }
    });
    out
}

fn token_pair(usage: &serde_json::Value) -> Option<(u64, u64)> {
    let input = usage
        .get("input_tokens")
        .and_then(serde_json::Value::as_u64);
    let output = usage
        .get("output_tokens")
        .and_then(serde_json::Value::as_u64);
    if input.is_none() && output.is_none() {
        return None;
    }
    Some((input.unwrap_or(0), output.unwrap_or(0)))
}

/// One limit as Codex recorded it at `at_ms`. A newer Codex writes the reset as Unix seconds (`resets_at`), an older one
/// as seconds from the record (`resets_in_seconds`). Once the reset has passed the recorded percent is stale: it is left
/// unknown rather than shown as the old figure or as zero.
fn window(
    limit: &serde_json::Value,
    primary: bool,
    at_ms: i64,
    now_ms: i64,
) -> Option<UsageWindow> {
    let used = limit.get("used_percent")?.as_f64()?;
    let minutes = limit
        .get("window_minutes")
        .and_then(serde_json::Value::as_u64);
    let kind = match minutes {
        Some(minutes) if minutes <= SESSION_MAX_MINUTES => WindowKind::Session,
        Some(_) => WindowKind::Weekly,
        None if primary => WindowKind::Session,
        None => WindowKind::Weekly,
    };
    let resets_at_ms = limit
        .get("resets_at")
        .and_then(serde_json::Value::as_i64)
        .map(|seconds| seconds.saturating_mul(1000))
        .or_else(|| {
            let seconds = limit.get("resets_in_seconds")?.as_i64()?;
            Some(at_ms.saturating_add(seconds.saturating_mul(1000)))
        });
    let window_minutes = minutes.and_then(|minutes| u32::try_from(minutes).ok());
    let stale = resets_at_ms.is_some_and(|reset| reset <= now_ms);
    let used_percent = (!stale).then_some(used.clamp(0.0, 100.0));
    Some(UsageWindow {
        window_minutes,
        used_percent,
        started_at_ms: resets_at_ms
            .zip(window_minutes)
            .map(|(reset, minutes)| reset - i64::from(minutes) * MINUTE_MS),
        resets_at_ms,
        tokens: None,
        limited: used_percent.is_some_and(|used| used >= 100.0),
        ..UsageWindow::new(kind)
    })
}
