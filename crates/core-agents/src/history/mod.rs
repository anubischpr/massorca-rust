//! Conversations Claude Code, Codex, and Antigravity kept on this machine, read from their session logs (decisions 0157, 0246).
//!
//! Read-only: the logs are read, never written, and only messages, titles and times are kept. A reader is one agent
//! kind's log format; a kind without one has no history.

mod antigravity;
mod claude;
mod codex;
mod import;

use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(feature = "test-hooks")]
pub use antigravity::{
    AntigravitySummaryFixture, write_summaries_db_fixture as write_antigravity_summaries_db_fixture,
};
pub use import::{ImportedConversation, ImportedTurn, read_for_import};

use massorca_protocol::methods::history::{Conversation, HistoryList, HistoryShow, Message, Role};
use serde_json::Value;

use crate::log_files::{MAX_LINE_BYTES, ScanEnd, scan_within};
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
/// Head bytes scanned when summarizing a large conversation log for `history.list`.
pub(super) const LIST_HEAD_BYTES: u64 = 384 * 1024;
/// Tail bytes scanned when summarizing a large conversation log for `history.list`.
pub(super) const LIST_TAIL_BYTES: u64 = 128 * 1024;
/// Logs larger than this use a bounded head+tail summary read during `history.list`.
pub(super) const LIST_FULL_SCAN_THRESHOLD: u64 = LIST_HEAD_BYTES + LIST_TAIL_BYTES;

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
    /// A vendor-assigned custom/renamed title (highest display priority).
    pub custom_title: Option<String>,
    /// A title or summary the vendor wrote for the conversation.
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

/// The external vendor folder where the user's own `kind` app keeps its conversation logs (`default`),
/// excluding MassOrca's own managed `profile` and `accounts` directories so MassOrca-launched runs do
/// not surface as unrecognized external conversations to import.
pub fn external_homes(usual: &UsualHomes, profile_dir: &Path, kind: &str) -> Vec<HistoryHome> {
    let Some(path) = usual.for_kind(kind) else {
        return Vec::new();
    };
    // Guard against an env override pointing inside MassOrca's own profile folder.
    if path.starts_with(profile_dir) {
        return Vec::new();
    }
    vec![HistoryHome {
        kind: kind.to_owned(),
        label: "default".to_owned(),
        path,
    }]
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
    list_excluding(homes, kind, &HashSet::new())
}

/// Like [`list`], while excluding any conversation whose `(kind, vendor_session_id)` is in `excluded_refs`
/// (for example native sessions already created and tracked by MassOrca).
pub fn list_excluding(
    homes: &[HistoryHome],
    kind: Option<&str>,
    excluded_refs: &HashSet<(String, String)>,
) -> HistoryList {
    list_within_excluding(homes, kind, Limits::DEFAULT, excluded_refs)
}

/// `list` within `limits`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn list_within(
    homes: &[HistoryHome],
    kind: Option<&str>,
    limits: Limits,
) -> HistoryList {
    list_within_excluding(homes, kind, limits, &HashSet::new())
}

/// `list` within `limits`, excluding any `(kind, vendor_session_id)` in `excluded_refs`.
pub(crate) fn list_within_excluding(
    homes: &[HistoryHome],
    kind: Option<&str>,
    limits: Limits,
    excluded_refs: &HashSet<(String, String)>,
) -> HistoryList {
    let mut conversations = Vec::new();
    let mut truncated = false;

    if kind.is_none_or(|wanted| wanted == claude::KIND) {
        claude::list_into(
            homes,
            limits,
            excluded_refs,
            &mut conversations,
            &mut truncated,
        );
    }
    if kind.is_none_or(|wanted| wanted == codex::KIND) {
        codex::list_into(
            homes,
            limits,
            excluded_refs,
            &mut conversations,
            &mut truncated,
        );
    }
    if kind.is_none_or(|wanted| wanted == antigravity::KIND) {
        let mut antigravity_budget = limits.bytes;
        let before = conversations.len();
        antigravity::list_into(
            homes,
            limits,
            &mut antigravity_budget,
            &mut conversations,
            &mut truncated,
        );
        if !excluded_refs.is_empty() {
            let mut idx = before;
            while idx < conversations.len() {
                let excluded = parse_id(&conversations[idx].id)
                    .is_some_and(|(k, _, session)| is_excluded_ref(excluded_refs, k, session));
                if excluded {
                    conversations.remove(idx);
                } else {
                    idx += 1;
                }
            }
        }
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
    match kind {
        antigravity::KIND => antigravity::show_within(homes, label, session, offset, limit, limits),
        claude::KIND => claude::show_within(homes, label, session, offset, limit, limits),
        codex::KIND => codex::show_within(homes, label, session, offset, limit, limits),
        _ => None,
    }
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
    pub(crate) modified: SystemTime,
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

/// The facts a conversation's log sums up to.
#[derive(Default)]
pub(super) struct Summary {
    pub(super) custom_title: Option<String>,
    pub(super) vendor_title: Option<String>,
    pub(super) prompt_title: Option<String>,
    pub(super) project: Option<String>,
    pub(super) started_at_ms: Option<i64>,
    pub(super) updated_at_ms: Option<i64>,
    pub(super) count: u64,
}

impl Summary {
    pub(super) fn title(&self) -> Option<String> {
        self.custom_title
            .clone()
            .or_else(|| self.vendor_title.clone())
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
        if let Some(custom) = line.custom_title {
            let trimmed = one_line(&custom);
            if !trimmed.is_empty() {
                self.custom_title = Some(trimmed);
            }
        }
        if let Some(title) = line.title {
            let trimmed = one_line(&title);
            if !trimmed.is_empty() {
                self.vendor_title = Some(trimmed);
            }
        }
        let Some(turn) = line.turn else {
            return;
        };
        let index = self.count;
        self.count += 1;
        if self.prompt_title.is_none() && turn.role == Role::User {
            let trimmed = one_line(&turn.text);
            if !trimmed.is_empty() {
                self.prompt_title = Some(trimmed);
            }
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

pub(super) fn conversation(log: &Found, summary: &Summary) -> Conversation {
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

/// Removes Windows extended-length path prefixes (`\\?\` and `\\?\UNC\`) for clean display and matching.
pub(super) fn strip_windows_verbatim_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| trimmed.strip_prefix(r"\\?\unc\"))
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    trimmed.to_owned()
}

/// Whether `text` is a MassOrca-generated internal protocol, delegation, side-question, coordinator,
/// or bot-worker prompt that should never appear as an external user conversation to import.
pub(super) fn is_massorca_internal_prompt(text: &str) -> bool {
    let mut trimmed = text.trim_start();
    // Strip optional `<pasted_content ...>` wrapper used by some routed coordinator prompts.
    if let Some(rest) = trimmed.strip_prefix("<pasted_content")
        && let Some(end) = rest.find('>')
    {
        trimmed = rest[end + 1..].trim_start();
    }
    const PREFIXES: [&str; 10] = [
        "[MassOrca Workspace Swarm Protocol]",
        "[MassOrca read-only delegation",
        "[MassOrca Read-Only Planning Mode]",
        "[MassOrca Read-Only Design Interview Mode]",
        "[MassOrca Boost Pipeline]",
        "[MassOrca team message ",
        "You are answering a read-only ephemeral side question about a separate main conversation",
        "You are the sole Coordinator",
        "You are the Coordinator for team ",
        "You route one request posted in the Conference room",
    ];
    if PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix)) {
        return true;
    }
    // Bot / ephemeral team-swarm worker prompts:
    // `You are <name>, a bot in the team <team>. Your job: ...`
    // `You are <name>, an ephemeral Swarm worker in the team <team>. Your job: ...`
    if let Some(after_you_are) = trimmed.strip_prefix("You are ")
        && let Some(first_line) = after_you_are.lines().next()
        && let Some((_, rest)) = first_line.split_once(", ")
        && (rest.starts_with("a bot in the team ")
            || rest.starts_with("an ephemeral Swarm worker in the team "))
    {
        return true;
    }
    false
}

pub(super) fn is_excluded_ref(
    excluded: &HashSet<(String, String)>,
    kind: &str,
    candidate: &str,
) -> bool {
    if excluded.is_empty() || candidate.is_empty() {
        return false;
    }
    excluded.contains(&(kind.to_owned(), candidate.to_owned()))
}

/// Opens `path` read-only without following a link at its last component, returning `None` if it is
/// missing, unreadable, or not a plain file.
pub(super) fn open_plain_file_no_follow(path: &Path) -> Option<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: open a link or junction itself instead of its target.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && !meta.is_symlink()).then_some(file)
}

/// Scans a JSONL log for listing summary within `budget`.
///
/// Small files (up to `LIST_FULL_SCAN_THRESHOLD`) or calls with a remaining budget below that threshold
/// are read completely via `scan_within`, preserving exact byte-budget accounting. Large files (for
/// example 100+ MiB Claude transcripts) read a bounded head window plus a bounded tail window so a
/// single huge conversation never starves the listing while still capturing `cwd`, initial user prompt,
/// latest `custom-title`/`summary`, and latest timestamp.
pub(super) fn scan_head_and_tail(
    path: &Path,
    budget: &mut u64,
    mut on_line: impl FnMut(Value, bool),
) -> ScanEnd {
    let Some(mut file) = open_plain_file_no_follow(path) else {
        return ScanEnd::Unavailable;
    };
    let Ok(meta) = file.metadata() else {
        return ScanEnd::Unavailable;
    };
    let file_len = meta.len();
    if file_len <= LIST_FULL_SCAN_THRESHOLD || *budget < LIST_FULL_SCAN_THRESHOLD {
        drop(file);
        return scan_within(path, "", budget, |value| on_line(value, false));
    }
    if *budget == 0 {
        return ScanEnd::OutOfBudget;
    }

    let mut head_cap = LIST_HEAD_BYTES.min(*budget);
    {
        let mut reader = BufReader::new(&mut file);
        let head_end = scan_reader_capped(&mut reader, &mut head_cap, budget, &mut |value| {
            on_line(value, false);
        });
        if head_end == ScanEnd::Unavailable {
            return ScanEnd::Unavailable;
        }
    }

    if *budget == 0 {
        return ScanEnd::Complete;
    }

    let tail_start = file_len.saturating_sub(LIST_TAIL_BYTES);
    if file.seek(SeekFrom::Start(tail_start)).is_err() {
        return ScanEnd::Complete;
    }
    let mut reader = BufReader::new(&mut file);
    // Discard the partial line at `tail_start`.
    let (_, skipped) = skip_until_newline(&mut reader);
    *budget = budget.saturating_sub(skipped);
    if *budget == 0 {
        return ScanEnd::Complete;
    }
    let mut tail_cap = LIST_TAIL_BYTES.min(*budget);
    let _ = scan_reader_capped(&mut reader, &mut tail_cap, budget, &mut |value| {
        on_line(value, true);
    });
    ScanEnd::Complete
}

/// Peeks the last `LIST_TAIL_BYTES` of `path` (anti-symlink) to recover trailing metadata such as the
/// latest `custom-title` on logs larger than the preview read bound.
pub(super) fn peek_tail_lines(path: &Path, mut on_line: impl FnMut(Value)) {
    let Some(mut file) = open_plain_file_no_follow(path) else {
        return;
    };
    let Ok(meta) = file.metadata() else {
        return;
    };
    let file_len = meta.len();
    if file_len == 0 {
        return;
    }
    let tail_start = file_len.saturating_sub(LIST_TAIL_BYTES);
    if file.seek(SeekFrom::Start(tail_start)).is_err() {
        return;
    }
    let mut reader = BufReader::new(&mut file);
    if tail_start > 0 {
        let _ = skip_until_newline(&mut reader);
    }
    let mut local_cap = LIST_TAIL_BYTES;
    let mut global_cap = LIST_TAIL_BYTES;
    let _ = scan_reader_capped(&mut reader, &mut local_cap, &mut global_cap, &mut on_line);
}

fn scan_reader_capped(
    reader: &mut impl BufRead,
    local_cap: &mut u64,
    global_budget: &mut u64,
    on_line: &mut impl FnMut(Value),
) -> ScanEnd {
    let mut buffer = Vec::new();
    let max_line = u64::try_from(MAX_LINE_BYTES + 1).unwrap_or(u64::MAX);
    loop {
        if *local_cap == 0 || *global_budget == 0 {
            return ScanEnd::OutOfBudget;
        }
        buffer.clear();
        let read = match reader
            .by_ref()
            .take(max_line)
            .read_until(b'\n', &mut buffer)
        {
            Ok(0) => return ScanEnd::Complete,
            Ok(count) => u64::try_from(count).unwrap_or(u64::MAX),
            Err(_) => return ScanEnd::Unavailable,
        };
        *local_cap = local_cap.saturating_sub(read);
        *global_budget = global_budget.saturating_sub(read);
        if buffer.len() > MAX_LINE_BYTES {
            if buffer.last() != Some(&b'\n') {
                let (found, skipped) = skip_until_newline(reader);
                *local_cap = local_cap.saturating_sub(skipped);
                *global_budget = global_budget.saturating_sub(skipped);
                if !found {
                    return ScanEnd::Complete;
                }
            }
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buffer) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str(text) {
            on_line(value);
        }
    }
}

fn skip_until_newline(reader: &mut impl BufRead) -> (bool, u64) {
    let mut skipped = 0u64;
    loop {
        let chunk = match reader.fill_buf() {
            Ok(chunk) if !chunk.is_empty() => chunk,
            _ => return (false, skipped),
        };
        if let Some(at) = chunk.iter().position(|byte| *byte == b'\n') {
            reader.consume(at + 1);
            let consumed = u64::try_from(at + 1).unwrap_or(u64::MAX);
            return (true, skipped.saturating_add(consumed));
        }
        let len = chunk.len();
        reader.consume(len);
        skipped = skipped.saturating_add(u64::try_from(len).unwrap_or(u64::MAX));
    }
}

#[cfg(test)]
mod tests;
