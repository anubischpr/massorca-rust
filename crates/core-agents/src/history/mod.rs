//! Conversations Claude Code and Codex kept on this machine, read from their session logs (decision 0157).
//!
//! Read-only: the logs are read, never written, and only messages, titles and times are kept. A reader is one agent
//! kind's log format; a kind without one has no history.

mod claude;

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use massorca_protocol::methods::history::{Conversation, HistoryList, Role};
use serde_json::Value;

use crate::log_files::{scan, walk};

/// Characters of a title.
const MAX_TITLE_CHARS: usize = 120;

/// One folder that may hold a kind's conversation logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryHome {
    /// The agent kind whose logs the folder holds, such as `claude`.
    pub kind: String,
    /// `default` (the vendor's usual folder), `profile` (the kind's credential home) or an account id.
    pub label: String,
    /// The vendor config folder. Never shown in an answer.
    pub path: PathBuf,
}

/// One message of a conversation: its author and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub role: Role,
    pub text: String,
}

/// What one log line says of a conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    /// The line's time, when it has one.
    pub at_ms: Option<i64>,
    /// The working folder the line records.
    pub project: Option<String>,
    /// A title the vendor wrote for the conversation.
    pub title: Option<String>,
    /// A message of the conversation.
    pub turn: Option<Turn>,
}

/// One agent kind's log format (decision 0157): where its logs sit and what one line says. Listing is shared; a new
/// agent adds a reader and lists it in `readers`.
pub trait HistoryReader: Send + Sync {
    /// The agent kind, such as `claude`.
    fn kind(&self) -> &'static str;
    /// The folder under the vendor config folder that holds the logs, and how many folders deep they sit below it.
    fn log_root(&self) -> (&'static str, usize);
    /// What one parsed log line says.
    fn read_line(&self, line: &Value) -> Line;
}

/// The readers, in the order the listing shows them.
pub fn readers() -> &'static [&'static dyn HistoryReader] {
    &[&claude::ClaudeHistory]
}

/// The reader of `kind`, when it has one.
pub fn reader(kind: &str) -> Option<&'static dyn HistoryReader> {
    readers()
        .iter()
        .copied()
        .find(|reader| reader.kind() == kind)
}

/// Every conversation in the logs of `homes` (of `kind` when given), newest first.
pub fn list(homes: &[HistoryHome], kind: Option<&str>) -> HistoryList {
    let mut conversations = Vec::new();
    for log in find(homes, kind) {
        let Some(reader) = reader(&log.kind) else {
            continue;
        };
        let summary = read_log(reader, &log.path);
        if summary.count > 0 {
            conversations.push(conversation(&log, &summary));
        }
    }
    // Stable, so conversations with the same last update keep the order of their files.
    conversations.sort_by_key(|conversation| Reverse(conversation.updated_at_ms));
    HistoryList {
        conversations,
        truncated: false,
    }
}

/// A conversation log the walk found, before it is read.
struct Found {
    kind: String,
    label: String,
    session: String,
    path: PathBuf,
    modified: SystemTime,
}

/// The logs of `homes` (of `kind` when given), newest first.
fn find(homes: &[HistoryHome], kind: Option<&str>) -> Vec<Found> {
    let mut found = Vec::new();
    for home in homes {
        if kind.is_some_and(|kind| kind != home.kind) {
            continue;
        }
        let Some(reader) = reader(&home.kind) else {
            continue;
        };
        let (folder, depth) = reader.log_root();
        let Ok(Some(logs)) = walk(&home.path.join(folder), depth, None) else {
            continue;
        };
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
    }
    found.sort_by_key(|log| Reverse(log.modified));
    found
}

/// The facts a conversation's log sums up to.
#[derive(Default)]
struct Summary {
    vendor_title: Option<String>,
    prompt_title: Option<String>,
    project: Option<String>,
    started_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
    count: u64,
}

/// Reads one conversation's log in one pass and sums it up.
fn read_log(reader: &dyn HistoryReader, path: &Path) -> Summary {
    let mut summary = Summary::default();
    scan(path, "", |value| {
        let line = reader.read_line(&value);
        if let Some(at) = line.at_ms {
            summary.started_at_ms = Some(summary.started_at_ms.map_or(at, |first| first.min(at)));
            summary.updated_at_ms = Some(summary.updated_at_ms.map_or(at, |last| last.max(at)));
        }
        if summary.project.is_none() {
            summary.project = line.project;
        }
        if let Some(title) = line.title {
            summary.vendor_title = Some(one_line(&title));
        }
        let Some(turn) = line.turn else {
            return;
        };
        summary.count += 1;
        if summary.prompt_title.is_none() && turn.role == Role::User {
            summary.prompt_title = Some(one_line(&turn.text));
        }
    });
    summary
}

fn conversation(log: &Found, summary: &Summary) -> Conversation {
    Conversation {
        id: format!("{}/{}/{}", log.kind, log.label, log.session),
        kind: log.kind.clone(),
        home: log.label.clone(),
        title: summary
            .vendor_title
            .clone()
            .or_else(|| summary.prompt_title.clone()),
        project: summary.project.clone(),
        started_at_ms: summary.started_at_ms,
        updated_at_ms: summary.updated_at_ms,
        message_count: summary.count,
    }
}

/// The first non-blank line of `text`, cut to `MAX_TITLE_CHARS` characters.
fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    line.chars().take(MAX_TITLE_CHARS).collect()
}

#[cfg(test)]
mod tests;
