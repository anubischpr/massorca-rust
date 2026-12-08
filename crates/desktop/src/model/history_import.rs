//! View model for importing a local Claude Code, Codex, or Antigravity conversation into a
//! workspace (HIST-18, decisions 0157, 0246). Free of GPUI types so every rule tests as plain Rust.

use massorca_protocol::methods::history::{
    Conversation, HistoryImportParams, HistoryList, HistoryShow,
};

use super::usage::ago_text;
use crate::service::Refusal;

/// Plain-language guarantee shown inside the import dialog.
pub const VENDOR_LOGS_READONLY_NOTE: &str = "Read-only on vendor logs: files on disk are never modified or deleted. Deleting an imported session later (agent forget) only removes the workspace copy or reference.";

/// Agent filter tabs for the conversation list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentFilter {
    #[default]
    All,
    Claude,
    Codex,
    Antigravity,
}

impl AgentFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Claude, Self::Codex, Self::Antigravity];

    pub fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Claude => 1,
            Self::Codex => 2,
            Self::Antigravity => 3,
        }
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::All)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
        }
    }

    pub fn kind(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Claude => Some("claude"),
            Self::Codex => Some("codex"),
            Self::Antigravity => Some("antigravity"),
        }
    }

    pub fn matches(self, kind: &str) -> bool {
        self.kind().is_none_or(|expected| expected == kind)
    }
}

/// Preview state for the currently selected conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewState {
    Loading(String),
    Loaded(HistoryShow),
    /// Antigravity imports keep a reference (`--conversation <id>`) with zero copied turns.
    AntigravityReference(Conversation),
    Error {
        id: String,
        message: String,
    },
}

/// State of the History Import modal for one active workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryImportModel {
    pub workspace_id: String,
    pub workspace_name: String,
    pub filter: AgentFilter,
    pub query: String,
    pub loading_list: bool,
    pub list_error: Option<String>,
    pub conversations: Vec<Conversation>,
    pub list_truncated: bool,
    pub selected_id: Option<String>,
    pub preview: Option<PreviewState>,
    pub importing: bool,
    pub import_error: Option<String>,
}

impl HistoryImportModel {
    pub fn new(workspace_id: impl Into<String>, workspace_name: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            workspace_name: workspace_name.into(),
            filter: AgentFilter::All,
            query: String::new(),
            loading_list: true,
            list_error: None,
            conversations: Vec::new(),
            list_truncated: false,
            selected_id: None,
            preview: None,
            importing: false,
            import_error: None,
        }
    }

    /// Conversations matching the active agent filter and search query, preserving server order.
    pub fn filtered_conversations(&self) -> Vec<&Conversation> {
        self.conversations
            .iter()
            .filter(|conv| self.filter.matches(&conv.kind) && matches_query(conv, &self.query))
            .collect()
    }

    /// The selected conversation if it is currently visible under the filter and search query.
    pub fn selected_conversation(&self) -> Option<&Conversation> {
        let selected = self.selected_id.as_deref()?;
        self.filtered_conversations()
            .into_iter()
            .find(|conv| conv.id == selected)
    }

    /// Applies the response of `history.list`. Returns the conversation id to preview via
    /// `history.show`, if the newly selected item is a copied-log kind (`claude` / `codex`).
    pub fn set_list_result(&mut self, result: Result<HistoryList, Refusal>) -> Option<String> {
        self.loading_list = false;
        match result {
            Ok(list) => {
                self.list_error = None;
                self.conversations = list.conversations;
                self.list_truncated = list.truncated;
                self.ensure_valid_selection()
            }
            Err(refusal) => {
                self.conversations.clear();
                self.list_truncated = false;
                self.selected_id = None;
                self.preview = None;
                self.list_error = Some(refusal.sentence());
                None
            }
        }
    }

    /// Updates the agent filter and ensures the selection stays visible. Returns a conversation id
    /// to fetch via `history.show` if selection changed to a non-Antigravity item.
    pub fn set_filter(&mut self, filter: AgentFilter) -> Option<String> {
        if self.filter == filter {
            return None;
        }
        self.filter = filter;
        self.import_error = None;
        self.ensure_valid_selection()
    }

    /// Updates the search query and ensures the selection stays visible. Returns a conversation id
    /// to fetch via `history.show` if selection changed to a non-Antigravity item.
    pub fn set_query(&mut self, query: &str) -> Option<String> {
        if self.query == query {
            return None;
        }
        self.query = query.to_owned();
        self.import_error = None;
        self.ensure_valid_selection()
    }

    /// Selects a conversation by id. Returns `Some(id)` when `history.show` should be fetched, or
    /// `None` when the conversation is an Antigravity reference (no copied turns to preview).
    pub fn select(&mut self, id: &str) -> Option<String> {
        let conv = self
            .conversations
            .iter()
            .find(|conv| conv.id == id)?
            .clone();
        self.selected_id = Some(conv.id.clone());
        self.import_error = None;
        if is_antigravity(&conv) {
            self.preview = Some(PreviewState::AntigravityReference(conv));
            None
        } else {
            self.preview = Some(PreviewState::Loading(conv.id.clone()));
            Some(conv.id)
        }
    }

    /// Applies the response of `history.show`, ignoring stale answers for another selection.
    pub fn set_show_result(&mut self, id: &str, result: Result<HistoryShow, Refusal>) {
        if self.selected_id.as_deref() != Some(id) {
            return;
        }
        self.preview = Some(match result {
            Ok(shown) => PreviewState::Loaded(shown),
            Err(refusal) => PreviewState::Error {
                id: id.to_owned(),
                message: refusal.sentence(),
            },
        });
    }

    pub fn can_import(&self) -> bool {
        !self.loading_list && !self.importing && self.selected_conversation().is_some()
    }

    /// Builds `history.import` params for the selected conversation and optional title override.
    pub fn import_params(&self, title_input: &str) -> Option<HistoryImportParams> {
        let selected = self.selected_conversation()?;
        let trimmed = title_input.trim();
        let title = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        Some(HistoryImportParams {
            id: selected.id.clone(),
            workspace: self.workspace_id.clone(),
            title,
        })
    }

    pub fn begin_import(&mut self) -> bool {
        if !self.can_import() {
            return false;
        }
        self.importing = true;
        self.import_error = None;
        true
    }

    pub fn import_failed(&mut self, refusal: &Refusal) {
        self.importing = false;
        self.import_error = Some(refusal.sentence());
    }

    fn ensure_valid_selection(&mut self) -> Option<String> {
        let visible: Vec<String> = self
            .filtered_conversations()
            .into_iter()
            .map(|conv| conv.id.clone())
            .collect();
        if let Some(current) = &self.selected_id
            && visible.iter().any(|id| id == current)
        {
            return None;
        }
        let Some(first) = visible.into_iter().next() else {
            self.selected_id = None;
            self.preview = None;
            return None;
        };
        self.select(&first)
    }
}

pub fn is_antigravity(conv: &Conversation) -> bool {
    conv.kind == "antigravity"
}

/// Extracts the vendor `<id>` segment from `<kind>/<home>/<id>`.
pub fn antigravity_conversation_id(id: &str) -> &str {
    id.splitn(3, '/').nth(2).unwrap_or(id)
}

/// Clear reference notice shown for Antigravity conversations (zero copied turns).
pub fn antigravity_reference_note(conv: &Conversation) -> String {
    format!(
        "Antigravity reference (resumes via --conversation {})",
        antigravity_conversation_id(&conv.id)
    )
}

pub fn kind_badge_label(kind: &str) -> &str {
    match kind {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        other => other,
    }
}

pub fn conversation_title(conv: &Conversation) -> &str {
    conv.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("Untitled conversation")
}

pub fn format_timestamp_ago(conv: &Conversation, now_ms: i64) -> String {
    match conv.updated_at_ms.or(conv.started_at_ms) {
        Some(at_ms) => ago_text(now_ms - at_ms),
        None => "Unknown time".to_owned(),
    }
}

pub fn matches_query(conv: &Conversation, query: &str) -> bool {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|part| part.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let title = conv.title.as_deref().unwrap_or_default().to_lowercase();
    let project = conv.project.as_deref().unwrap_or_default().to_lowercase();
    let kind = conv.kind.to_lowercase();
    let id = conv.id.to_lowercase();
    tokens.iter().all(|token| {
        title.contains(token)
            || project.contains(token)
            || kind.contains(token)
            || id.contains(token)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::history::{Message, Role};

    fn conv(id: &str, kind: &str, title: Option<&str>, project: Option<&str>) -> Conversation {
        Conversation {
            id: id.to_owned(),
            kind: kind.to_owned(),
            home: "default".to_owned(),
            title: title.map(str::to_owned),
            project: project.map(str::to_owned),
            started_at_ms: Some(1_000),
            updated_at_ms: Some(2_000),
            message_count: 4,
        }
    }

    #[test]
    fn list_result_selects_first_conversation_and_requests_show_for_claude_only() {
        let mut model = HistoryImportModel::new("w1", "main");
        let fetch = model.set_list_result(Ok(HistoryList {
            conversations: vec![
                conv(
                    "claude/default/c1",
                    "claude",
                    Some("Fix login"),
                    Some("/repo"),
                ),
                conv(
                    "antigravity/default/agy-9",
                    "antigravity",
                    Some("Refactor"),
                    None,
                ),
            ],
            truncated: false,
        }));
        assert_eq!(fetch.as_deref(), Some("claude/default/c1"));
        assert!(matches!(
            &model.preview,
            Some(PreviewState::Loading(id)) if id == "claude/default/c1"
        ));

        // Selecting Antigravity sets reference preview immediately without calling history.show.
        assert_eq!(model.select("antigravity/default/agy-9"), None);
        let Some(PreviewState::AntigravityReference(agy)) = &model.preview else {
            panic!("expected antigravity reference preview");
        };
        assert_eq!(
            antigravity_reference_note(agy),
            "Antigravity reference (resumes via --conversation agy-9)"
        );
    }

    #[test]
    fn filtering_by_agent_and_query_updates_visible_rows_and_selection() {
        let mut model = HistoryImportModel::new("w1", "main");
        model.set_list_result(Ok(HistoryList {
            conversations: vec![
                conv(
                    "claude/default/c1",
                    "claude",
                    Some("Login flow"),
                    Some("/apps/web"),
                ),
                conv(
                    "codex/default/x1",
                    "codex",
                    Some("Retry logic"),
                    Some("/apps/api"),
                ),
                conv(
                    "antigravity/default/a1",
                    "antigravity",
                    Some("UI polish"),
                    Some("/apps/ui"),
                ),
            ],
            truncated: false,
        }));

        let fetch = model.set_filter(AgentFilter::Codex);
        assert_eq!(fetch.as_deref(), Some("codex/default/x1"));
        assert_eq!(model.filtered_conversations().len(), 1);
        assert_eq!(model.selected_id.as_deref(), Some("codex/default/x1"));

        model.set_filter(AgentFilter::All);
        model.set_query("apps/ui polish");
        let visible = model.filtered_conversations();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "antigravity/default/a1");
        assert!(matches!(
            model.preview,
            Some(PreviewState::AntigravityReference(_))
        ));
    }

    #[test]
    fn stale_show_response_for_previous_selection_is_ignored() {
        let mut model = HistoryImportModel::new("w1", "main");
        model.set_list_result(Ok(HistoryList {
            conversations: vec![
                conv("claude/default/c1", "claude", Some("First"), None),
                conv("codex/default/x1", "codex", Some("Second"), None),
            ],
            truncated: false,
        }));
        model.select("codex/default/x1");
        model.set_show_result(
            "claude/default/c1",
            Ok(HistoryShow {
                conversation: conv("claude/default/c1", "claude", Some("First"), None),
                messages: vec![Message {
                    role: Role::User,
                    text: "stale".to_owned(),
                    at_ms: None,
                    truncated: false,
                }],
                total_messages: 1,
                next_offset: None,
                complete: true,
            }),
        );
        assert!(matches!(
            &model.preview,
            Some(PreviewState::Loading(id)) if id == "codex/default/x1"
        ));
    }

    #[test]
    fn import_params_trim_optional_title_and_omit_blank_title() {
        let mut model = HistoryImportModel::new("w1", "main");
        model.set_list_result(Ok(HistoryList {
            conversations: vec![conv("claude/default/c1", "claude", Some("First"), None)],
            truncated: false,
        }));
        let blank = model.import_params("   ").expect("selected");
        assert_eq!(blank.title, None);
        assert_eq!(blank.workspace, "w1");
        assert_eq!(blank.id, "claude/default/c1");

        let custom = model.import_params("  Custom Title  ").expect("selected");
        assert_eq!(custom.title.as_deref(), Some("Custom Title"));
    }
}
