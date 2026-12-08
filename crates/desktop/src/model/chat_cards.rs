//! Pure view-model logic for structured transcript cards: Results (AG-35), shared interactive
//! checklists (AG-32), and question cards (AG-34).

use std::collections::{HashMap, HashSet};

use massorca_protocol::methods::chat as wire;

/// One extracted item for a session's live Results card.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ExtractedResult {
    Url { url: String, remote: bool },
    File { path: String },
    Artifact { name: String, kind: String },
}

/// A parsed checklist block before merging with host-side interactive edits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedChecklist {
    pub title: Option<String>,
    pub entries: Vec<ParsedChecklistEntry>,
}

/// One checklist entry parsed from an `orca-checklist` block or wire item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedChecklistEntry {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub note: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Host-side state for one checklist entry (merging agent output and user edits).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecklistEntryState {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub note: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
    pub user_added: bool,
}

/// Interactive shared checklist state kept on the host per chat session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharedChecklistState {
    pub source_item_id: String,
    pub title: Option<String>,
    pub entries: Vec<ChecklistEntryState>,
    removed_ids: HashSet<String>,
    pending_updates: Vec<String>,
    last_source_digest: String,
    next_user_id: usize,
}

impl SharedChecklistState {
    /// Syncs the host checklist with the latest checklist emitted by the agent while preserving
    /// user toggles, notes, additions, and removals.
    pub fn sync_from_source(&mut self, source_item_id: &str, parsed: &ParsedChecklist) {
        let digest = source_digest(source_item_id, parsed);
        if self.last_source_digest == digest {
            return;
        }
        self.last_source_digest = digest;
        self.source_item_id = source_item_id.to_owned();
        if let Some(title) = parsed.title.as_ref().filter(|t| !t.trim().is_empty()) {
            self.title = Some(title.clone());
        }

        let existing_by_id: HashMap<String, ChecklistEntryState> = self
            .entries
            .iter()
            .filter(|entry| !entry.user_added)
            .map(|entry| (entry.id.clone(), entry.clone()))
            .collect();
        let user_added: Vec<ChecklistEntryState> = self
            .entries
            .iter()
            .filter(|entry| entry.user_added)
            .cloned()
            .collect();

        let mut merged = Vec::new();
        for item in &parsed.entries {
            if self.removed_ids.contains(&item.id) {
                continue;
            }
            if let Some(prev) = existing_by_id.get(&item.id) {
                let user_owned = prev.updated_by.as_deref() == Some("you");
                merged.push(ChecklistEntryState {
                    id: item.id.clone(),
                    text: item.text.clone(),
                    done: if user_owned { prev.done } else { item.done },
                    note: if prev.note.is_some() {
                        prev.note.clone()
                    } else {
                        item.note.clone()
                    },
                    updated_by: prev.updated_by.clone().or_else(|| item.updated_by.clone()),
                    updated_at: prev.updated_at.clone().or_else(|| item.updated_at.clone()),
                    user_added: false,
                });
            } else {
                merged.push(ChecklistEntryState {
                    id: item.id.clone(),
                    text: item.text.clone(),
                    done: item.done,
                    note: item.note.clone(),
                    updated_by: item.updated_by.clone(),
                    updated_at: item.updated_at.clone(),
                    user_added: false,
                });
            }
        }
        merged.extend(user_added);
        self.entries = merged;
    }

    pub fn toggle(&mut self, entry_id: &str, done: bool) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == entry_id) else {
            return false;
        };
        entry.done = done;
        entry.updated_by = Some("you".to_owned());
        entry.updated_at = Some("just now".to_owned());
        let mark = if done { "x" } else { " " };
        self.pending_updates
            .push(format!("- [{mark}] {}", entry.text));
        true
    }

    pub fn set_note(&mut self, entry_id: &str, note: String) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == entry_id) else {
            return false;
        };
        let trimmed = note.trim().to_owned();
        entry.note = (!trimmed.is_empty()).then_some(trimmed.clone());
        entry.updated_by = Some("you".to_owned());
        entry.updated_at = Some("just now".to_owned());
        let mark = if entry.done { "x" } else { " " };
        if let Some(note_text) = entry.note.as_deref() {
            self.pending_updates
                .push(format!("- [{mark}] {} (note: {note_text})", entry.text));
        } else {
            self.pending_updates
                .push(format!("- [{mark}] {} (note cleared)", entry.text));
        }
        true
    }

    pub fn add_item(&mut self, text: String) -> bool {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return false;
        }
        self.next_user_id += 1;
        let id = format!("user-{}", self.next_user_id);
        self.entries.push(ChecklistEntryState {
            id,
            text: trimmed.clone(),
            done: false,
            note: None,
            updated_by: Some("you".to_owned()),
            updated_at: Some("just now".to_owned()),
            user_added: true,
        });
        self.pending_updates
            .push(format!("- [ ] {trimmed} (added)"));
        true
    }

    pub fn remove_item(&mut self, entry_id: &str) -> bool {
        let Some(pos) = self.entries.iter().position(|entry| entry.id == entry_id) else {
            return false;
        };
        let removed = self.entries.remove(pos);
        if !removed.user_added {
            self.removed_ids.insert(removed.id);
        }
        self.pending_updates
            .push(format!("- {} (removed)", removed.text));
        true
    }

    pub fn unseen_update_count(&self) -> usize {
        self.pending_updates.len()
    }

    pub fn unseen_update_block(&self) -> Option<String> {
        if self.pending_updates.is_empty() {
            return None;
        }
        let mut lines = vec!["[Checklist updates]".to_owned()];
        lines.extend(self.pending_updates.iter().cloned());
        Some(lines.join("\n"))
    }

    pub fn take_unseen_update_block(&mut self) -> Option<String> {
        let block = self.unseen_update_block()?;
        self.pending_updates.clear();
        Some(block)
    }

    pub fn mark_sent(&mut self) {
        self.pending_updates.clear();
    }

    pub fn ack_sent(&mut self, count: usize) {
        let to_drain = count.min(self.pending_updates.len());
        self.pending_updates.drain(..to_drain);
    }
}

/// Per-session interactive state for checklists and answered questions.
#[derive(Clone, Debug, Default)]
pub struct SessionCardsModel {
    pub checklists: HashMap<String, SharedChecklistState>,
    pub answered_questions: HashMap<String, HashMap<String, String>>,
}

impl SessionCardsModel {
    pub fn sync_from_items(&mut self, session: &str, items: &[wire::ChatItem]) {
        if let Some((item_id, parsed)) = latest_checklist_in_items(items) {
            self.checklists
                .entry(session.to_owned())
                .or_default()
                .sync_from_source(&item_id, &parsed);
        }
    }

    pub fn checklist(&self, session: &str) -> Option<&SharedChecklistState> {
        self.checklists.get(session)
    }

    pub fn checklist_mut(&mut self, session: &str) -> &mut SharedChecklistState {
        self.checklists.entry(session.to_owned()).or_default()
    }

    pub fn record_question_answer(&mut self, session: &str, request_id: &str, summary: String) {
        self.answered_questions
            .entry(session.to_owned())
            .or_default()
            .insert(request_id.to_owned(), summary);
    }

    pub fn question_answer(&self, session: &str, request_id: &str) -> Option<&str> {
        self.answered_questions
            .get(session)
            .and_then(|map| map.get(request_id))
            .map(String::as_str)
    }
}

/// Finds the latest checklist block across wire `Checklist` items and `AssistantMessage`
/// `orca-checklist` fenced blocks (AG-32: one checklist per chat, latest wins).
pub fn latest_checklist_in_items(items: &[wire::ChatItem]) -> Option<(String, ParsedChecklist)> {
    let mut latest: Option<(String, ParsedChecklist)> = None;
    for item in items {
        match &item.body {
            wire::ChatItemBody::Checklist { title, entries } => {
                let parsed = ParsedChecklist {
                    title: title.clone(),
                    entries: entries
                        .iter()
                        .map(|entry| ParsedChecklistEntry {
                            id: entry.id.clone(),
                            text: entry.text.clone(),
                            done: entry.done,
                            note: entry.note.clone(),
                            updated_by: entry.updated_by.clone(),
                            updated_at: entry.updated_at_ms.map(|ms| format!("{ms}ms")),
                        })
                        .collect(),
                };
                if !parsed.entries.is_empty() {
                    latest = Some((item.id.clone(), parsed));
                }
            }
            wire::ChatItemBody::AssistantMessage { text, .. } => {
                if let Some(parsed) = parse_orca_checklist(text)
                    && !parsed.entries.is_empty()
                {
                    latest = Some((item.id.clone(), parsed));
                }
            }
            _ => {}
        }
    }
    latest
}

/// Parses the latest fenced ```` ```orca-checklist ```` block in an assistant message.
/// Supports unclosed fences while a message is still streaming.
pub fn parse_orca_checklist(markdown: &str) -> Option<ParsedChecklist> {
    let mut latest: Option<ParsedChecklist> = None;
    let mut in_block = false;
    let mut current = ParsedChecklist::default();

    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim();
        if !in_block {
            if let Some(rest) = trimmed.strip_prefix("```")
                && rest.trim().eq_ignore_ascii_case("orca-checklist")
            {
                in_block = true;
                current = ParsedChecklist::default();
            }
            continue;
        }

        if trimmed.starts_with("```") {
            if !current.entries.is_empty() || current.title.is_some() {
                latest = Some(std::mem::take(&mut current));
            }
            in_block = false;
            continue;
        }

        if let Some((done, text)) = parse_checkbox_line(trimmed) {
            let idx = current.entries.len() + 1;
            let (id, clean_text) = split_explicit_id(text, idx);
            current.entries.push(ParsedChecklistEntry {
                id,
                text: clean_text,
                done,
                note: None,
                updated_by: None,
                updated_at: None,
            });
            continue;
        }

        if let Some(note) = parse_note_line(trimmed) {
            if let Some(last) = current.entries.last_mut() {
                let merged = match last.note.take() {
                    Some(existing) if !existing.is_empty() => format!("{existing}\n{note}"),
                    _ => note.to_owned(),
                };
                last.note = (!merged.is_empty()).then_some(merged);
            }
            continue;
        }

        if current.entries.is_empty() && !trimmed.is_empty() && current.title.is_none() {
            let title = trimmed
                .strip_prefix("title:")
                .or_else(|| trimmed.strip_prefix("# "))
                .unwrap_or(trimmed)
                .trim();
            if !title.is_empty() {
                current.title = Some(title.to_owned());
            }
        }
    }

    if in_block && (!current.entries.is_empty() || current.title.is_some()) {
        latest = Some(current);
    }

    latest.filter(|parsed| !parsed.entries.is_empty())
}

fn parse_checkbox_line(trimmed: &str) -> Option<(bool, &str)> {
    let after_bullet = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))?
        .trim_start();
    if let Some(rest) = after_bullet
        .strip_prefix("[ ]")
        .or_else(|| after_bullet.strip_prefix("[]"))
    {
        let text = rest.trim();
        return (!text.is_empty()).then_some((false, text));
    }
    if let Some(rest) = after_bullet
        .strip_prefix("[x]")
        .or_else(|| after_bullet.strip_prefix("[X]"))
    {
        let text = rest.trim();
        return (!text.is_empty()).then_some((true, text));
    }
    None
}

fn parse_note_line(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("note:")
        .or_else(|| trimmed.strip_prefix("> "))
        .map(str::trim)
        .filter(|note| !note.is_empty())
}

fn split_explicit_id(text: &str, index: usize) -> (String, String) {
    if let Some(after_open) = text.strip_prefix('[')
        && let Some((raw_id, rest)) = after_open.split_once(']')
    {
        let candidate = raw_id.trim();
        let remainder = rest.trim();
        if !candidate.is_empty() && !remainder.is_empty() && !candidate.contains(' ') {
            return (candidate.to_owned(), remainder.to_owned());
        }
    }
    (format!("item-{index}"), text.to_owned())
}

fn source_digest(source_item_id: &str, parsed: &ParsedChecklist) -> String {
    let mut out = format!("{source_item_id}|{}", parsed.title.as_deref().unwrap_or(""));
    for entry in &parsed.entries {
        out.push('|');
        out.push_str(&entry.id);
        out.push(':');
        out.push(if entry.done { '1' } else { '0' });
        out.push(':');
        out.push_str(&entry.text);
        if let Some(note) = entry.note.as_deref() {
            out.push(':');
            out.push_str(note);
        }
    }
    out
}

/// Extracts environment URLs, modified/opened files, and reported artifacts from transcript items
/// for the live Results card (AG-35).
pub fn extract_session_results(items: &[wire::ChatItem]) -> Vec<ExtractedResult> {
    let mut results = Vec::new();
    let mut seen_urls = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut seen_artifacts = HashSet::new();

    for item in items {
        match &item.body {
            wire::ChatItemBody::Results { items } => {
                for entry in items {
                    match entry {
                        wire::ReportedResult::Url { url, remote } => {
                            push_url(&mut results, &mut seen_urls, url.clone(), *remote);
                        }
                        wire::ReportedResult::File { path } => {
                            push_file(&mut results, &mut seen_files, path.clone());
                        }
                        wire::ReportedResult::Artifact {
                            name,
                            artifact_kind,
                        } => {
                            let key = (name.clone(), artifact_kind.clone());
                            if seen_artifacts.insert(key) {
                                results.push(ExtractedResult::Artifact {
                                    name: name.clone(),
                                    kind: artifact_kind.clone(),
                                });
                            }
                        }
                        wire::ReportedResult::Unknown => {}
                    }
                }
            }
            wire::ChatItemBody::Diff { path, .. } => {
                push_file(&mut results, &mut seen_files, path.clone());
            }
            wire::ChatItemBody::ToolUse(tool) => {
                if let Some(output) = tool.output_summary.as_deref() {
                    for url in extract_urls(output) {
                        let remote = !is_local_url(&url);
                        push_url(&mut results, &mut seen_urls, url, remote);
                    }
                }
            }
            wire::ChatItemBody::AssistantMessage { text, .. } => {
                for url in extract_urls(text) {
                    let remote = !is_local_url(&url);
                    push_url(&mut results, &mut seen_urls, url, remote);
                }
            }
            _ => {}
        }
    }

    results
}

fn push_url(
    results: &mut Vec<ExtractedResult>,
    seen_urls: &mut HashSet<String>,
    url: String,
    remote: bool,
) {
    if !url.is_empty() && seen_urls.insert(url.clone()) {
        results.push(ExtractedResult::Url { url, remote });
    }
}

fn push_file(results: &mut Vec<ExtractedResult>, seen_files: &mut HashSet<String>, path: String) {
    let trimmed = path.trim().to_owned();
    if !trimmed.is_empty() && seen_files.insert(trimmed.clone()) {
        results.push(ExtractedResult::File { path: trimmed });
    }
}

fn extract_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_start_matches(['(', '[', '<', '"', '\'']);
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
            continue;
        }
        let cleaned = trimmed.trim_end_matches(['.', ',', ';', ':', ')', ']', '>', '"', '\'']);
        if cleaned.len() > "https://".len() {
            urls.push(cleaned.to_owned());
        }
    }
    urls
}

fn is_local_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host_port = rest.split('/').next().unwrap_or(rest);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(host_port)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0")
}

/// Formats a user prompt by appending any pending shared checklist updates once.
pub fn attach_checklist_updates(prompt: String, updates: Option<String>) -> String {
    let Some(block) = updates else {
        return prompt;
    };
    if prompt.trim().is_empty() {
        block
    } else {
        format!("{prompt}\n\n{block}")
    }
}

/// Formats a submitted question answer for delivery to the agent and settled card summary.
pub fn format_question_answer(selected: &[String], free_text: Option<&str>) -> String {
    let mut parts = Vec::new();
    if !selected.is_empty() {
        parts.push(selected.join(", "));
    }
    if let Some(extra) = free_text.map(str::trim).filter(|t| !t.is_empty()) {
        parts.push(extra.to_owned());
    }
    parts.join(" — ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::chat::{DiffStatus, MessageState, ToolStatus, ToolUse};

    fn item(id: &str, body: wire::ChatItemBody) -> wire::ChatItem {
        wire::ChatItem {
            id: id.to_owned(),
            position: 1,
            seq: 1,
            turn: None,
            parent: None,
            at_ms: 0,
            body,
        }
    }

    #[test]
    fn parses_orca_checklist_blocks_including_streaming_and_notes() {
        let md = "Working on release:\n\n```orca-checklist\ntitle: Launch checks\n- [ ] Build desktop\n  note: Needs release flag\n- [x] [smoke-test] Run smoke suite\n```";
        let parsed = parse_orca_checklist(md).expect("checklist parses");
        assert_eq!(parsed.title.as_deref(), Some("Launch checks"));
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].id, "item-1");
        assert!(!parsed.entries[0].done);
        assert_eq!(
            parsed.entries[0].note.as_deref(),
            Some("Needs release flag")
        );
        assert_eq!(parsed.entries[1].id, "smoke-test");
        assert!(parsed.entries[1].done);

        let streaming = "```orca-checklist\n# Partial\n- [ ] First step";
        let partial = parse_orca_checklist(streaming).expect("streaming checklist parses");
        assert_eq!(partial.title.as_deref(), Some("Partial"));
        assert_eq!(partial.entries.len(), 1);
    }

    #[test]
    fn shared_checklist_preserves_user_edits_and_formats_unseen_updates() {
        let mut state = SharedChecklistState::default();
        let parsed = ParsedChecklist {
            title: Some("Deploy".to_owned()),
            entries: vec![
                ParsedChecklistEntry {
                    id: "c1".to_owned(),
                    text: "Run migrations".to_owned(),
                    done: false,
                    note: None,
                    updated_by: None,
                    updated_at: None,
                },
                ParsedChecklistEntry {
                    id: "c2".to_owned(),
                    text: "Smoke test".to_owned(),
                    done: false,
                    note: None,
                    updated_by: None,
                    updated_at: None,
                },
            ],
        };
        state.sync_from_source("m-1", &parsed);
        assert!(state.toggle("c1", true));
        assert!(state.set_note("c1", "Ran on staging".to_owned()));
        assert!(state.add_item("Notify team".to_owned()));
        assert!(state.remove_item("c2"));

        assert_eq!(state.unseen_update_count(), 4);
        let block = state
            .take_unseen_update_block()
            .expect("unseen updates exist");
        assert!(block.contains("[Checklist updates]"));
        assert!(block.contains("- [x] Run migrations"));
        assert!(block.contains("Notify team (added)"));
        assert!(block.contains("Smoke test (removed)"));
        assert_eq!(state.unseen_update_count(), 0);

        // Agent re-emits the original block; user edits/removals/additions stay intact.
        state.sync_from_source("m-2", &parsed);
        assert_eq!(state.entries.len(), 2);
        assert!(state.entries[0].done);
        assert_eq!(state.entries[0].note.as_deref(), Some("Ran on staging"));
        assert_eq!(state.entries[1].text, "Notify team");
    }

    #[test]
    fn extracts_deduplicated_results_from_reported_diffs_tools_and_prose() {
        let items = vec![
            item(
                "t-1",
                wire::ChatItemBody::ToolUse(ToolUse {
                    tool_use_id: "c-1".to_owned(),
                    name: "Bash".to_owned(),
                    input_summary: "npm run dev".to_owned(),
                    status: ToolStatus::Completed,
                    output_summary: Some("Listening on http://localhost:3000/".to_owned()),
                    truncated: false,
                }),
            ),
            item(
                "d-1",
                wire::ChatItemBody::Diff {
                    path: "src/main.rs".to_owned(),
                    status: DiffStatus::Modified,
                    old_path: None,
                    patch: String::new(),
                    truncated: false,
                },
            ),
            item(
                "m-1",
                wire::ChatItemBody::AssistantMessage {
                    text: "Preview ready at https://preview.example.test/build.".to_owned(),
                    state: MessageState::Completed,
                },
            ),
            item(
                "r-1",
                wire::ChatItemBody::Results {
                    items: vec![
                        wire::ReportedResult::File {
                            path: "src/main.rs".to_owned(),
                        },
                        wire::ReportedResult::Artifact {
                            name: "Coverage report".to_owned(),
                            artifact_kind: "html".to_owned(),
                        },
                    ],
                },
            ),
        ];

        let results = extract_session_results(&items);
        assert_eq!(
            results,
            vec![
                ExtractedResult::Url {
                    url: "http://localhost:3000/".to_owned(),
                    remote: false,
                },
                ExtractedResult::File {
                    path: "src/main.rs".to_owned(),
                },
                ExtractedResult::Url {
                    url: "https://preview.example.test/build".to_owned(),
                    remote: true,
                },
                ExtractedResult::Artifact {
                    name: "Coverage report".to_owned(),
                    kind: "html".to_owned(),
                },
            ]
        );
    }
}
