//! Usage and limits of an account, read from the vendor CLI's own logs in the account's folder (decision 0154).
//!
//! Only log and state files that hold no secrets are read, and only their numbers are kept. Nothing is fetched over the
//! network. The walks never follow a link out of the folder and stop at fixed bounds, so a large history stays cheap.

mod claude;
mod codex;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use massorca_protocol::methods::usage::{UsageSource as SourceName, UsageWindow};

use crate::log_files::{self, scan, timestamp_ms};

/// How far back the readers look: the longest window, plus a day for files touched just before it opened.
const LOOKBACK: Duration = Duration::from_secs(8 * 24 * 60 * 60);
/// Files read per account at most, newest first.
const MAX_FILES: usize = 400;

const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const WEEK_MS: i64 = 7 * 24 * HOUR_MS;

/// What one read of an account found.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageReading {
    /// The source that produced the reading.
    pub source: SourceName,
    pub windows: Vec<UsageWindow>,
    /// The time of the newest record used.
    pub observed_at_ms: Option<i64>,
}

/// Token counts observed for one finished agent run (AUTO-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunTokenUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// Identifies the vendor logs and time window of one finished agent run.
#[derive(Debug, Clone, Copy)]
pub struct RunUsageQuery<'a> {
    pub kind: &'a str,
    pub home: &'a Path,
    pub agent_ref: Option<&'a str>,
    pub workspace_path: Option<&'a Path>,
    pub since_ms: i64,
    pub until_ms: i64,
}

/// Whether `kind` has a usage reader.
pub fn supports(kind: &str) -> bool {
    !sources(kind).is_empty()
}

/// One way to read a vendor's usage for an account (decision 0154). A kind lists its sources in order; the local logs come
/// last, as the fallback of any source added before them.
pub trait UsageSource: Send + Sync {
    /// The name answers carry for readings of this source.
    fn name(&self) -> SourceName;
    /// Reads the account whose vendor config folder is `home`, as of `now_ms`. `Ok(None)` when this source has nothing
    /// for it, so the next source is tried.
    fn read(&self, home: &Path, now_ms: i64) -> io::Result<Option<UsageReading>>;
}

/// The sources of `kind`, in the order they are tried.
pub fn sources(kind: &str) -> &'static [&'static dyn UsageSource] {
    match kind {
        claude::KIND => &[&claude::ClaudeLogs],
        codex::KIND => &[&codex::CodexLogs],
        _ => &[],
    }
}

/// Reads the usage of the account whose vendor config folder is `home`, as of `now_ms`, from the first of its kind's
/// sources that has a reading. `Ok(None)` when none has; an error when a source failed and no later source had a reading.
pub fn read(kind: &str, home: &Path, now_ms: i64) -> io::Result<Option<UsageReading>> {
    let mut failure = None;
    for source in sources(kind) {
        match source.read(home, now_ms) {
            Ok(Some(reading)) => return Ok(Some(reading)),
            Ok(None) => {}
            Err(error) => failure = Some(error),
        }
    }
    failure.map_or(Ok(None), Err)
}

/// Reads token counts for one finished run of `query.kind` from `query.home` within
/// `[query.since_ms, query.until_ms]`. Returns `Ok(None)` when the kind is unsupported, no logs match, or
/// multiple sessions match ambiguously.
pub fn read_run_usage(query: &RunUsageQuery<'_>) -> io::Result<Option<RunTokenUsage>> {
    match query.kind {
        claude::KIND => claude::read_run(query),
        codex::KIND => codex::read_run(query),
        _ => Ok(None),
    }
}

/// The `.jsonl` files under `root`, at most `depth` folders down, modified since `LOOKBACK` before `now_ms`, newest
/// first and at most `MAX_FILES`. Links are not followed, `root` included. `None` when `root` does not exist or is not a
/// plain folder.
fn recent_logs(root: &Path, depth: usize, now_ms: i64) -> io::Result<Option<Vec<PathBuf>>> {
    let since = system_time(now_ms).checked_sub(LOOKBACK);
    logs_since(root, depth, since)
}

/// The `.jsonl` files under `root`, at most `depth` folders down, newest first and at most `MAX_FILES`.
fn all_logs(root: &Path, depth: usize) -> io::Result<Option<Vec<PathBuf>>> {
    logs_since(root, depth, None)
}

fn logs_since(
    root: &Path,
    depth: usize,
    since: Option<SystemTime>,
) -> io::Result<Option<Vec<PathBuf>>> {
    let found = log_files::walk(root, depth, since)?;
    Ok(found.map(|found| {
        found
            .into_iter()
            .take(MAX_FILES)
            .map(|(_, path)| path)
            .collect()
    }))
}

fn same_folder(logged: &str, workspace: &Path) -> bool {
    normal_folder(logged) == normal_folder(&workspace.to_string_lossy())
}

fn normal_folder(path: &str) -> String {
    let path = path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

fn tokens_to_i64(input: u64, output: u64) -> RunTokenUsage {
    RunTokenUsage {
        input_tokens: i64::try_from(input).unwrap_or(i64::MAX),
        output_tokens: i64::try_from(output).unwrap_or(i64::MAX),
    }
}

fn system_time(ms: i64) -> SystemTime {
    let millis = u64::try_from(ms).unwrap_or(0);
    SystemTime::UNIX_EPOCH + Duration::from_millis(millis)
}

#[cfg(test)]
mod tests;
