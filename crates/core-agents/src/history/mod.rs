//! Conversations Claude Code, Codex, and Antigravity kept on this machine, read from their session logs (decisions 0157, 0246).
//!
//! Read-only: the logs are read, never written, and only messages, titles and times are kept. A reader is one agent
//! kind's log format; a kind without one has no history.

mod antigravity;
mod claude;
mod codex;
mod import;

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(feature = "test-hooks")]
pub use antigravity::{
    AntigravitySummaryFixture, write_summaries_db_fixture as write_antigravity_summaries_db_fixture,
};
pub use import::{ImportedConversation, ImportedTurn, read_for_import};

use massorca_protocol::methods::history::{Conversation, HistoryList, HistoryShow, Message, Role};
use serde_json::Value;

use crate::log_files::{ScanEnd, scan_within, walk_capped};
use crate::paths;

/// Messages a page returns when it does not say how many, and at most.
pub const DEFAULT_PAGE: usize = 50;
pub const MAX_PAGE: usize = 200;
/// Bytes of one message's text in a page; a longer message is cut on a character boundary.
pub(crate) const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// Bytes of message text a page returns at most; a page ends before the message that would pass it.
const MAX_PAGE_BYTES: usize = 512 * 1024;
/// Characters of a title.
const MAX_TITLE_CHARS: usize = 120;
/// Conversation logs listed per call, newest first, across every folder read.
pub(crate) const MAX_LISTED_FILES: usize = 1_000;
/// Bytes of log read per call; a listing counts every conversation's messages within it.
pub(crate) const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;
/// Longest session part of a conversation id.
pub(super) const MAX_SESSION_BYTES: usize = 255;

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

/// The vendor folders a CLI uses when nothing else is set, from the user's folder and the overrides the vendor reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsualHomes {
    /// The user's home folder; the vendor folders sit below it.
    pub user_home: Option<PathBuf>,
    /// `CLAUDE_CONFIG_DIR`, when set to an absolute path.
    pub claude_config_dir: Option<PathBuf>,
    /// `CODEX_HOME`, when set to an absolute path.
    pub codex_home: Option<PathBuf>,
}

impl UsualHomes {
    /// The vendor folder `kind` keeps its logs in, when it has one.
    pub fn for_kind(&self, kind: &str) -> Option<PathBuf> {
        match kind {
            claude::KIND => self
                .claude_config_dir
                .clone()
                .or_else(|| self.user_home.as_ref().map(|home| home.join(".claude"))),
            codex::KIND => self
                .codex_home
                .clone()
                .or_else(|| self.user_home.as_ref().map(|home| home.join(".codex"))),
            antigravity::KIND => self
                .user_home
                .as_ref()
                .map(|home| home.join(".gemini").join("antigravity-cli")),
            _ => None,
        }
    }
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

/// One agent kind's log format (decision 0157): where its logs sit and what one line says. Listing, paging and the bounds
/// are shared; a new agent adds a reader and lists it in `readers`.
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
    &[&claude::ClaudeHistory, &codex::CodexHistory]
}

/// The reader of `kind`, when it has one.
pub fn reader(kind: &str) -> Option<&'static dyn HistoryReader> {
    readers()
        .iter()
        .copied()
        .find(|reader| reader.kind() == kind)
}

/// Every agent kind whose local history can be listed, shown, and imported.
pub fn supported_kinds() -> &'static [&'static str] {
    &[claude::KIND, codex::KIND, antigravity::KIND]
}

/// Whether `kind` has local conversation history support.
pub fn supports_kind(kind: &str) -> bool {
    supported_kinds().contains(&kind)
}

/// The folders that may hold `kind`'s conversation logs, in the order they are listed: the usual folder, the kind's
/// credential home when it exists, then each account's folder. A folder listed twice is listed once.
pub fn homes(
    usual: &UsualHomes,
    profile_dir: &Path,
    kind: &str,
    accounts: &[&str],
) -> Vec<HistoryHome> {
    let candidates = [
        ("default".to_owned(), usual.for_kind(kind)),
        ("profile".to_owned(), paths::valid_home(profile_dir, kind)),
    ]
    .into_iter()
    .chain(accounts.iter().map(|account| {
        (
            (*account).to_owned(),
            paths::valid_account_home(profile_dir, kind, account),
        )
    }));
    let mut homes: Vec<HistoryHome> = Vec::new();
    for (label, path) in candidates {
        let Some(path) = path else { continue };
        if homes.iter().any(|home| home.path == path) {
            continue;
        }
        homes.push(HistoryHome {
            kind: kind.to_owned(),
            label,
            path,
        });
    }
    homes
}

/// Splits a conversation id into its kind, its home label and its session. `None` for a malformed id.
pub fn parse_id(id: &str) -> Option<(&str, &str, &str)> {
    let mut parts = id.split('/');
    let (kind, home, session) = (parts.next()?, parts.next()?, parts.next()?);
    let well_formed = parts.next().is_none()
        && [kind, home, session].iter().all(|part| !part.is_empty())
        && session.len() <= MAX_SESSION_BYTES
        && !session.contains(['\\', ':'])
        && !session.chars().any(char::is_control);
    well_formed.then_some((kind, home, session))
}

/// Every conversation in the logs of `homes` (of `kind` when given), newest first, within the default bounds.
pub fn list(homes: &[HistoryHome], kind: Option<&str>) -> HistoryList {
    list_within(homes, kind, Limits::DEFAULT)
}

/// `list` within `limits`.
pub(crate) fn list_within(
    homes: &[HistoryHome],
    kind: Option<&str>,
    limits: Limits,
) -> HistoryList {
    let (found, mut truncated) = find(homes, kind, limits.files);
    let mut budget = limits.bytes;
    let mut conversations = Vec::new();
    for log in &found {
        let Some(reader) = reader(&log.kind) else {
            continue;
        };
        let read = read_log(reader, &log.path, Page::NONE, &mut budget);
        match read.end {
            ScanEnd::Complete => {}
            ScanEnd::OutOfBudget => {
                truncated = true;
                break;
            }
            ScanEnd::Unavailable => continue,
        }
        if read.summary.count > 0 {
            conversations.push(conversation(log, &read.summary));
        }
    }
    if kind.is_none_or(|wanted| wanted == antigravity::KIND) {
        let mut antigravity_budget = limits.bytes;
        antigravity::list_into(
            homes,
            limits,
            &mut antigravity_budget,
            &mut conversations,
            &mut truncated,
        );
    }
    // Stable, so conversations with the same last update keep the order of their files.
    conversations.sort_by_key(|conversation| Reverse(conversation.updated_at_ms));
    if conversations.len() > limits.files {
        truncated = true;
        conversations.truncate(limits.files);
    }
    HistoryList {
        conversations,
        truncated,
    }
}

/// One page of the messages of the conversation `id`, within the default bounds; `None` when no such conversation.
pub fn show(homes: &[HistoryHome], id: &str, offset: u64, limit: usize) -> Option<HistoryShow> {
    show_within(homes, id, offset, limit, Limits::DEFAULT)
}

/// `show` within `limits`.
pub(crate) fn show_within(
    homes: &[HistoryHome],
    id: &str,
    offset: u64,
    limit: usize,
    limits: Limits,
) -> Option<HistoryShow> {
    let (kind, label, session) = parse_id(id)?;
    if kind == antigravity::KIND {
        return antigravity::show_within(homes, label, session, offset, limit, limits);
    }
    let (found, _) = find(homes, Some(kind), limits.files);
    let log = found
        .into_iter()
        .find(|log| log.label == label && log.session == session)?;
    let reader = reader(kind)?;
    let mut budget = limits.bytes;
    let page = Page {
        offset,
        limit: limit.clamp(1, MAX_PAGE),
    };
    let read = read_log(reader, &log.path, page, &mut budget);
    if read.end == ScanEnd::Unavailable {
        return None;
    }
    Some(build_show(
        conversation(&log, &read.summary),
        &read.summary,
        read.messages,
        offset,
        read.end,
    ))
}

/// The bounds of one call. The service uses `DEFAULT`; tests use smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    /// Conversation logs listed per call, newest first.
    pub(crate) files: usize,
    /// Bytes of log read per call.
    pub(crate) bytes: u64,
}

impl Limits {
    pub(crate) const DEFAULT: Self = Self {
        files: MAX_LISTED_FILES,
        bytes: MAX_READ_BYTES,
    };
}

/// A conversation log the walk found, before it is read.
pub(crate) struct Found {
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) session: String,
    pub(crate) path: PathBuf,
    modified: SystemTime,
}

/// The logs of `homes` (of `kind` when given), newest first and at most `max_files`, and whether that cut any.
pub(crate) fn find(
    homes: &[HistoryHome],
    kind: Option<&str>,
    max_files: usize,
) -> (Vec<Found>, bool) {
    let mut found = Vec::new();
    let mut capped = false;
    for home in homes {
        if kind.is_some_and(|kind| kind != home.kind) {
            continue;
        }
        let Some(reader) = reader(&home.kind) else {
            continue;
        };
        let (folder, depth) = reader.log_root();
        let Ok(Some((logs, cut))) = walk_capped(&home.path.join(folder), depth, None) else {
            continue;
        };
        capped |= cut;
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
    let truncated = capped || found.len() > max_files;
    found.truncate(max_files);
    (found, truncated)
}

/// The messages a read collects: `limit` of them from `offset`. `NONE` collects none, for a listing.
#[derive(Clone, Copy)]
pub(super) struct Page {
    pub(super) offset: u64,
    pub(super) limit: usize,
}

impl Page {
    pub(super) const NONE: Self = Self {
        offset: 0,
        limit: 0,
    };
}

/// What one read of a conversation's log found.
struct Read {
    summary: Summary,
    messages: Vec<Message>,
    end: ScanEnd,
}

/// The facts a conversation's log sums up to.
#[derive(Default)]
pub(super) struct Summary {
    pub(super) vendor_title: Option<String>,
    pub(super) prompt_title: Option<String>,
    pub(super) project: Option<String>,
    pub(super) started_at_ms: Option<i64>,
    pub(super) updated_at_ms: Option<i64>,
    pub(super) count: u64,
}

impl Summary {
    pub(super) fn title(&self) -> Option<String> {
        self.vendor_title
            .clone()
            .or_else(|| self.prompt_title.clone())
    }

    pub(super) fn push_line(
        &mut self,
        line: Line,
        page: Page,
        messages: &mut Vec<Message>,
        page_bytes: &mut usize,
    ) {
        if let Some(at) = line.at_ms {
            self.started_at_ms = Some(self.started_at_ms.map_or(at, |first| first.min(at)));
            self.updated_at_ms = Some(self.updated_at_ms.map_or(at, |last| last.max(at)));
        }
        if self.project.is_none() {
            self.project = line.project;
        }
        if let Some(title) = line.title {
            self.vendor_title = Some(one_line(&title));
        }
        let Some(turn) = line.turn else {
            return;
        };
        let index = self.count;
        self.count += 1;
        if self.prompt_title.is_none() && turn.role == Role::User {
            self.prompt_title = Some(one_line(&turn.text));
        }
        let wanted =
            index >= page.offset && messages.len() < page.limit && *page_bytes < MAX_PAGE_BYTES;
        if wanted {
            let (text, truncated) = cut(&turn.text, MAX_MESSAGE_BYTES);
            *page_bytes += text.len();
            messages.push(Message {
                role: turn.role,
                text,
                at_ms: line.at_ms,
                truncated,
            });
        }
    }
}

pub(super) fn build_show(
    conversation: Conversation,
    summary: &Summary,
    messages: Vec<Message>,
    offset: u64,
    end: ScanEnd,
) -> HistoryShow {
    let complete = end == ScanEnd::Complete;
    let next = offset + u64::try_from(messages.len()).unwrap_or(u64::MAX);
    let more = next < summary.count || !complete;
    let next_offset = (!messages.is_empty() && more).then_some(next);
    HistoryShow {
        conversation,
        messages,
        total_messages: summary.count,
        next_offset,
        complete,
    }
}

/// Reads one conversation's log in one pass: its summary, and the messages of `page`.
fn read_log(reader: &dyn HistoryReader, path: &Path, page: Page, budget: &mut u64) -> Read {
    let mut summary = Summary::default();
    let mut messages = Vec::new();
    let mut page_bytes = 0;
    let end = scan_within(path, "", budget, |value| {
        let line = reader.read_line(&value);
        summary.push_line(line, page, &mut messages, &mut page_bytes);
    });
    Read {
        summary,
        messages,
        end,
    }
}

fn conversation(log: &Found, summary: &Summary) -> Conversation {
    Conversation {
        id: format!("{}/{}/{}", log.kind, log.label, log.session),
        kind: log.kind.clone(),
        home: log.label.clone(),
        title: summary.title(),
        project: summary.project.clone(),
        started_at_ms: summary.started_at_ms,
        updated_at_ms: summary.updated_at_ms,
        message_count: summary.count,
    }
}

pub(super) fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The first non-blank line of `text`, cut to `MAX_TITLE_CHARS` characters.
pub(crate) fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    line.chars().take(MAX_TITLE_CHARS).collect()
}

/// `text` cut to at most `max_bytes` on a character boundary, and whether it was cut.
pub(crate) fn cut(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

#[cfg(test)]
mod tests;
