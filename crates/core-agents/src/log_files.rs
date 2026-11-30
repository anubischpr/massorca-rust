//! Bounded reads of a vendor CLI's session logs under one folder: its `.jsonl` files, newest first, and their lines.
//! The usage readers (decision 0154) and the local history readers (decision 0157) share these walks.

use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Lines longer than this are skipped unread: usage records are short, transcripts of large outputs are not.
pub(crate) const MAX_LINE_BYTES: usize = 1024 * 1024;

/// How a read of one file ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanEnd {
    /// The whole file was read.
    Complete,
    /// The byte budget ran out before the end of the file.
    OutOfBudget,
    /// The file could not be opened or read, or is not a plain file.
    Unavailable,
}

/// The `.jsonl` files under `root`, at most `depth` folders down and modified at or after `since` when it is set, newest
/// first. Links are not followed, `root` included. `None` when `root` does not exist or is not a plain folder.
pub(crate) fn walk(
    root: &Path,
    depth: usize,
    since: Option<SystemTime>,
) -> io::Result<Option<Vec<(SystemTime, PathBuf)>>> {
    // A link or junction at the root could point anywhere: it counts as no data.
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() && !meta.is_symlink() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    collect(entries, depth, since, &mut found);
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    Ok(Some(found))
}

fn collect(
    entries: fs::ReadDir,
    depth: usize,
    since: Option<SystemTime>,
    found: &mut Vec<(SystemTime, PathBuf)>,
) {
    for entry in entries.flatten() {
        // `file_type` does not follow links, so a link is neither a folder nor a file here and is skipped.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if depth > 0
                && let Ok(inner) = fs::read_dir(&path)
            {
                collect(inner, depth - 1, since, found);
            }
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
                continue;
            };
            if since.is_none_or(|since| modified >= since) {
                found.push((modified, path));
            }
        }
    }
}

/// Calls `line` with each line of `path` that contains `needle`, parsed as JSON. Unreadable files, oversized lines and
/// lines that are not JSON are skipped: a log the CLI is still writing ends in a partial line.
pub(crate) fn scan(path: &Path, needle: &str, line: impl FnMut(serde_json::Value)) {
    let mut unlimited = u64::MAX;
    scan_within(path, needle, &mut unlimited, line);
}

/// `scan` that reads at most `budget` more bytes, counting every line and the skipped rest of an oversized one. The
/// budget is checked between lines, so the last line read may pass it by up to `MAX_LINE_BYTES`.
pub(crate) fn scan_within(
    path: &Path,
    needle: &str,
    budget: &mut u64,
    mut line: impl FnMut(serde_json::Value),
) -> ScanEnd {
    let Ok(file) = fs::File::open(path) else {
        return ScanEnd::Unavailable;
    };
    // Checked on the open handle, so a file swapped for a pipe or device after the walk is not read.
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return ScanEnd::Unavailable;
    }
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let cap = bytes(MAX_LINE_BYTES + 1);
    loop {
        if *budget == 0 {
            return match reader.fill_buf() {
                Ok(chunk) if chunk.is_empty() => ScanEnd::Complete,
                Ok(_) => ScanEnd::OutOfBudget,
                Err(_) => ScanEnd::Unavailable,
            };
        }
        buffer.clear();
        let read = match reader.by_ref().take(cap).read_until(b'\n', &mut buffer) {
            Ok(0) => return ScanEnd::Complete,
            Ok(read) => bytes(read),
            Err(_) => return ScanEnd::Unavailable,
        };
        *budget = budget.saturating_sub(read);
        if buffer.len() > MAX_LINE_BYTES {
            if buffer.last() != Some(&b'\n') {
                let (found, skipped) = skip_line(&mut reader);
                *budget = budget.saturating_sub(skipped);
                if !found {
                    return ScanEnd::Complete;
                }
            }
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buffer) else {
            continue;
        };
        if !text.contains(needle) {
            continue;
        }
        if let Ok(value) = serde_json::from_str(text) {
            line(value);
        }
    }
}

/// Skips the rest of the current line without storing it. Returns whether a newline was found, and the bytes skipped.
fn skip_line(reader: &mut impl BufRead) -> (bool, u64) {
    let mut skipped = 0;
    loop {
        let chunk = match reader.fill_buf() {
            Ok(chunk) if !chunk.is_empty() => chunk,
            _ => return (false, skipped),
        };
        if let Some(at) = chunk.iter().position(|byte| *byte == b'\n') {
            reader.consume(at + 1);
            return (true, skipped + bytes(at + 1));
        }
        let read = chunk.len();
        reader.consume(read);
        skipped += bytes(read);
    }
}

fn bytes(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// An RFC 3339 timestamp as Unix milliseconds.
pub(crate) fn timestamp_ms(value: &serde_json::Value) -> Option<i64> {
    let text = value.as_str()?;
    let parsed: jiff::Timestamp = text.parse().ok()?;
    Some(parsed.as_millisecond())
}
