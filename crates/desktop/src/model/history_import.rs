//! View model for importing local Claude Code, Codex, or Antigravity conversations into a
//! project (HIST-18, decisions 0157, 0246). Free of GPUI types so every rule tests as plain Rust.

use std::collections::HashSet;

use massorca_protocol::methods::history::{
    Conversation, HistoryImportParams, HistoryList, HistoryShow,
};

use super::usage::ago_text;
use crate::service::Refusal;

/// Plain-language guarantee shown inside the import dialog.
pub const VENDOR_LOGS_READONLY_NOTE: &str = "Read-only on vendor logs: files on disk are never modified or deleted. Deleting an imported session later (agent forget) only removes the workspace copy or reference.";

/// Scope tabs for the conversation list: this project (default) or all detected conversations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeFilter {
    #[default]
    Project,
    All,
}

impl ScopeFilter {
    pub fn index(self) -> usize {
        match self {
            Self::Project => 0,
            Self::All => 1,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::All,
            _ => Self::Project,
        }
    }
}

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

/// One workspace belonging to the target project, used to route each imported conversation to the
/// best matching workspace of the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectWorkspaceTarget {
    pub id: String,
    pub name: String,
    pub path: String,
    pub in_place: bool,
}

/// Checkbox selection summary for the currently visible conversation list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionSummary {
    pub visible_total: usize,
    pub visible_checked: usize,
    pub total_checked: usize,
}

impl SelectionSummary {
    pub fn all_visible_checked(self) -> bool {
        self.visible_total > 0 && self.visible_checked == self.visible_total
    }

    pub fn some_visible_checked(self) -> bool {
        self.visible_checked > 0 && self.visible_checked < self.visible_total
    }
}

/// Preview state for the currently focused conversation.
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

/// State of the History Import modal scoped to one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryImportModel {
    pub project_id: String,
    pub project_name: String,
    /// Normalized folder roots belonging to this project (root path, workspaces_root, workspace
    /// paths, and attached local project folders).
    pub project_paths: Vec<String>,
    pub workspaces: Vec<ProjectWorkspaceTarget>,
    pub default_workspace_id: String,
    pub scope: ScopeFilter,
    pub filter: AgentFilter,
    pub query: String,
    pub loading_list: bool,
    pub list_error: Option<String>,
    pub conversations: Vec<Conversation>,
    pub list_truncated: bool,
    pub selected_id: Option<String>,
    pub checked_ids: HashSet<String>,
    pub preview: Option<PreviewState>,
    pub importing: bool,
    pub import_progress: Option<(usize, usize)>,
    pub import_error: Option<String>,
}

impl HistoryImportModel {
    /// Creates a project-scoped import model. Defaults to [`ScopeFilter::Project`] when the
    /// project has at least one known folder path, otherwise [`ScopeFilter::All`].
    pub fn for_project(
        project_id: impl Into<String>,
        project_name: impl Into<String>,
        default_workspace_id: impl Into<String>,
        project_paths: impl IntoIterator<Item = String>,
        workspaces: Vec<ProjectWorkspaceTarget>,
    ) -> Self {
        let mut normalized_paths = Vec::new();
        for raw in project_paths {
            if let Some(norm) = normalize_path_for_match(&raw)
                && !normalized_paths.contains(&norm)
            {
                normalized_paths.push(norm);
            }
        }
        let scope = if normalized_paths.is_empty() {
            ScopeFilter::All
        } else {
            ScopeFilter::Project
        };
        Self {
            project_id: project_id.into(),
            project_name: project_name.into(),
            project_paths: normalized_paths,
            workspaces,
            default_workspace_id: default_workspace_id.into(),
            scope,
            filter: AgentFilter::All,
            query: String::new(),
            loading_list: true,
            list_error: None,
            conversations: Vec::new(),
            list_truncated: false,
            selected_id: None,
            checked_ids: HashSet::new(),
            preview: None,
            importing: false,
            import_progress: None,
            import_error: None,
        }
    }

    /// Adds additional folder roots associated with the project (for example from
    /// `project.folders.list`) and refreshes the active selection if newly matching rows appear.
    pub fn add_project_paths(&mut self, paths: impl IntoIterator<Item = String>) -> Option<String> {
        let mut added = false;
        for raw in paths {
            if let Some(norm) = normalize_path_for_match(&raw)
                && !self.project_paths.contains(&norm)
            {
                self.project_paths.push(norm);
                added = true;
            }
        }
        if added && !self.loading_list {
            self.ensure_valid_selection()
        } else {
            None
        }
    }

    /// Whether `conv` ran in this project's root, one of its `.worktrees/*` or subfolders, its
    /// configured `workspaces_root`, or any registered workspace or project folder.
    pub fn conversation_matches_project(&self, conv: &Conversation) -> bool {
        let Some(conv_norm) = conv.project.as_deref().and_then(normalize_path_for_match) else {
            return false;
        };
        self.project_paths
            .iter()
            .any(|root| is_normalized_path_within(&conv_norm, root))
    }

    /// Counts `(matching_project, all)` under the active agent filter and search query.
    pub fn scope_counts(&self) -> (usize, usize) {
        let mut project_count = 0usize;
        let mut all_count = 0usize;
        for conv in &self.conversations {
            if self.filter.matches(&conv.kind) && matches_query(conv, &self.query) {
                all_count += 1;
                if self.conversation_matches_project(conv) {
                    project_count += 1;
                }
            }
        }
        (project_count, all_count)
    }

    /// Conversations matching the active scope, agent filter, and search query.
    ///
    /// In [`ScopeFilter::Project`], only project-matching conversations are returned.
    /// In [`ScopeFilter::All`], project-matching conversations are prioritized at the top while
    /// preserving newest-first server order within each group.
    pub fn filtered_conversations(&self) -> Vec<&Conversation> {
        let matching_filter = self
            .conversations
            .iter()
            .filter(|conv| self.filter.matches(&conv.kind) && matches_query(conv, &self.query));
        match self.scope {
            ScopeFilter::Project => matching_filter
                .filter(|conv| self.conversation_matches_project(conv))
                .collect(),
            ScopeFilter::All => {
                let mut in_project = Vec::new();
                let mut others = Vec::new();
                for conv in matching_filter {
                    if self.conversation_matches_project(conv) {
                        in_project.push(conv);
                    } else {
                        others.push(conv);
                    }
                }
                in_project.extend(others);
                in_project
            }
        }
    }

    /// The focused conversation if it is currently visible under the active filters.
    pub fn selected_conversation(&self) -> Option<&Conversation> {
        let selected = self.selected_id.as_deref()?;
        self.filtered_conversations()
            .into_iter()
            .find(|conv| conv.id == selected)
    }

    pub fn is_checked(&self, id: &str) -> bool {
        self.checked_ids.contains(id)
    }

    pub fn selection_summary(&self) -> SelectionSummary {
        let visible = self.filtered_conversations();
        let visible_total = visible.len();
        let visible_checked = visible
            .iter()
            .filter(|conv| self.checked_ids.contains(&conv.id))
            .count();
        let total_checked = self
            .conversations
            .iter()
            .filter(|conv| self.checked_ids.contains(&conv.id))
            .count();
        SelectionSummary {
            visible_total,
            visible_checked,
            total_checked,
        }
    }

    /// Conversations that clicking Import will import: all checked conversations when any are
    /// checked, otherwise the single currently focused visible conversation.
    pub fn effective_import_targets(&self) -> Vec<&Conversation> {
        if !self.checked_ids.is_empty() {
            let mut in_project = Vec::new();
            let mut others = Vec::new();
            for conv in &self.conversations {
                if !self.checked_ids.contains(&conv.id) {
                    continue;
                }
                if self.conversation_matches_project(conv) {
                    in_project.push(conv);
                } else {
                    others.push(conv);
                }
            }
            in_project.extend(others);
            return in_project;
        }
        self.selected_conversation().into_iter().collect()
    }

    /// Applies the response of `history.list`. Returns the conversation id to preview via
    /// `history.show`, if a visible conversation is selected.
    pub fn set_list_result(&mut self, result: Result<HistoryList, Refusal>) -> Option<String> {
        self.loading_list = false;
        match result {
            Ok(list) => {
                self.list_error = None;
                self.conversations = list.conversations;
                self.list_truncated = list.truncated;
                let known: HashSet<&str> = self
                    .conversations
                    .iter()
                    .map(|conv| conv.id.as_str())
                    .collect();
                self.checked_ids.retain(|id| known.contains(id.as_str()));
                self.ensure_valid_selection()
            }
            Err(refusal) => {
                self.conversations.clear();
                self.list_truncated = false;
                self.selected_id = None;
                self.checked_ids.clear();
                self.preview = None;
                self.list_error = Some(refusal.sentence());
                None
            }
        }
    }

    /// Switches between [`ScopeFilter::Project`] and [`ScopeFilter::All`], updating selection.
    pub fn set_scope(&mut self, scope: ScopeFilter) -> Option<String> {
        if self.scope == scope {
            return None;
        }
        self.scope = scope;
        self.import_error = None;
        self.ensure_valid_selection()
    }

    /// Updates the agent filter and ensures the selection stays visible.
    pub fn set_filter(&mut self, filter: AgentFilter) -> Option<String> {
        if self.filter == filter {
            return None;
        }
        self.filter = filter;
        self.import_error = None;
        self.ensure_valid_selection()
    }

    /// Updates the search query and ensures the selection stays visible.
    pub fn set_query(&mut self, query: &str) -> Option<String> {
        if self.query == query {
            return None;
        }
        self.query = query.to_owned();
        self.import_error = None;
        self.ensure_valid_selection()
    }

    /// Focuses a conversation by id for preview. Returns `Some(id)` to fetch via `history.show`.
    pub fn select(&mut self, id: &str) -> Option<String> {
        let conv = self
            .conversations
            .iter()
            .find(|conv| conv.id == id)?
            .clone();
        self.selected_id = Some(conv.id.clone());
        self.import_error = None;
        self.preview = Some(PreviewState::Loading(conv.id.clone()));
        Some(conv.id)
    }

    /// Toggles multi-select checkbox state for `id` and focuses it for preview when not already
    /// focused.
    pub fn toggle_checked(&mut self, id: &str) -> Option<String> {
        if !self.conversations.iter().any(|conv| conv.id == id) {
            return None;
        }
        if !self.checked_ids.remove(id) {
            self.checked_ids.insert(id.to_owned());
        }
        self.import_error = None;
        if self.selected_id.as_deref() != Some(id) {
            self.select(id)
        } else {
            None
        }
    }

    /// Selects every currently visible conversation, or unchecks all visible conversations if every
    /// visible one is already checked.
    pub fn toggle_select_all_visible(&mut self) {
        let visible_ids: Vec<String> = self
            .filtered_conversations()
            .into_iter()
            .map(|conv| conv.id.clone())
            .collect();
        if visible_ids.is_empty() {
            return;
        }
        let all_checked = visible_ids.iter().all(|id| self.checked_ids.contains(id));
        if all_checked {
            for id in visible_ids {
                self.checked_ids.remove(&id);
            }
        } else {
            for id in visible_ids {
                self.checked_ids.insert(id);
            }
        }
        self.import_error = None;
    }

    pub fn clear_checked(&mut self) {
        self.checked_ids.clear();
        self.import_error = None;
    }

    /// Applies the response of `history.show`, ignoring stale answers for another selection.
    pub fn set_show_result(&mut self, id: &str, result: Result<HistoryShow, Refusal>) {
        if self.selected_id.as_deref() != Some(id) {
            return;
        }
        self.preview = Some(match result {
            Ok(shown) => {
                if is_antigravity(&shown.conversation) && shown.messages.is_empty() {
                    PreviewState::AntigravityReference(shown.conversation)
                } else {
                    PreviewState::Loaded(shown)
                }
            }
            Err(refusal) => PreviewState::Error {
                id: id.to_owned(),
                message: refusal.sentence(),
            },
        });
    }

    pub fn can_import(&self) -> bool {
        !self.loading_list && !self.importing && !self.effective_import_targets().is_empty()
    }

    /// True when the single-session custom title input applies (single target only).
    pub fn allows_custom_title(&self) -> bool {
        self.effective_import_targets().len() <= 1
    }

    pub fn import_action_label(&self) -> String {
        if self.importing {
            if let Some((done, total)) = self.import_progress
                && total > 1
            {
                return format!("Importing {done} of {total}…");
            }
            return "Importing…".to_owned();
        }
        let count = self.effective_import_targets().len();
        if count > 1 {
            format!("Import ({count})")
        } else {
            "Import".to_owned()
        }
    }

    /// Resolves the best target workspace within this project for `conv`:
    /// 1. Most specific workspace whose folder contains `conv.project`.
    /// 2. Project's in-place root workspace when one exists.
    /// 3. Fallback to `default_workspace_id`.
    pub fn target_workspace_for(&self, conv: &Conversation) -> String {
        if let Some(conv_norm) = conv.project.as_deref().and_then(normalize_path_for_match)
            && let Some(best) = self
                .workspaces
                .iter()
                .filter_map(|ws| {
                    let ws_norm = normalize_path_for_match(&ws.path)?;
                    is_normalized_path_within(&conv_norm, &ws_norm).then_some((ws_norm.len(), ws))
                })
                .max_by_key(|(len, _)| *len)
                .map(|(_, ws)| ws)
        {
            return best.id.clone();
        }
        if let Some(in_place) = self.workspaces.iter().find(|ws| ws.in_place) {
            return in_place.id.clone();
        }
        self.default_workspace_id.clone()
    }

    /// Builds `history.import` params for all effective import targets (one or multiple).
    /// The optional custom title override is only applied when importing a single conversation.
    pub fn import_params_batch(&self, title_input: &str) -> Vec<HistoryImportParams> {
        let targets = self.effective_import_targets();
        let trimmed = title_input.trim();
        let single_title = (targets.len() == 1 && !trimmed.is_empty()).then(|| trimmed.to_owned());
        targets
            .into_iter()
            .map(|conv| HistoryImportParams {
                id: conv.id.clone(),
                workspace: self.target_workspace_for(conv),
                title: single_title.clone(),
            })
            .collect()
    }

    pub fn begin_import(&mut self, total: usize) -> bool {
        if !self.can_import() || total == 0 {
            return false;
        }
        self.importing = true;
        self.import_progress = Some((0, total));
        self.import_error = None;
        true
    }

    pub fn advance_import_progress(&mut self, completed: usize, total: usize) {
        self.import_progress = Some((completed, total));
    }

    pub fn batch_import_failed(&mut self, succeeded_ids: &[String], message: String) {
        self.importing = false;
        self.import_progress = None;
        for id in succeeded_ids {
            self.checked_ids.remove(id);
        }
        self.import_error = Some(message);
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

/// Normalizes a local filesystem path or `file://` URI for cross-platform prefix matching:
/// decodes `file://` URIs (including `%3A` and UTF-8 escapes), strips `\\?\` prefixes, converts
/// backslashes to forward slashes, trims trailing slashes, and lowercases Windows drive / UNC
/// paths so `D:\Projects\PeruLaunch` and `file:///d%3A/projects/perulaunch/` match identically.
pub fn normalize_path_for_match(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let decoded = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("file://") {
        let after = percent_decode(&trimmed[7..]);
        if let Some(local) = after.strip_prefix('/') {
            if is_windows_drive_prefix(local) {
                local.to_owned()
            } else {
                after
            }
        } else {
            format!("//{after}")
        }
    } else {
        trimmed.to_owned()
    };

    let mut slash = decoded.replace('\\', "/");
    if let Some(unc) = slash.strip_prefix("//?/UNC/") {
        slash = format!("//{unc}");
    } else if let Some(unc) = slash.strip_prefix("//?/unc/") {
        slash = format!("//{unc}");
    } else if let Some(rest) = slash.strip_prefix("//?/") {
        slash = rest.to_owned();
    }

    let is_unc = slash.starts_with("//");
    let mut collapsed = String::with_capacity(slash.len());
    let mut prev_slash = false;
    for (idx, ch) in slash.chars().enumerate() {
        if ch == '/' {
            if (idx == 1 && is_unc) || !prev_slash {
                collapsed.push('/');
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }

    while collapsed.len() > 1 && collapsed.ends_with('/') {
        if collapsed.len() == 3 && is_windows_drive_prefix(&collapsed) {
            break;
        }
        collapsed.pop();
    }

    if is_windows_drive_prefix(&collapsed) || collapsed.starts_with("//") {
        collapsed = collapsed.to_lowercase();
    }
    (!collapsed.is_empty()).then_some(collapsed)
}

/// Whether `candidate` equals `root` or sits inside `root` on a path-segment boundary.
pub fn is_normalized_path_within(candidate: &str, root: &str) -> bool {
    if candidate == root {
        return true;
    }
    if let Some(rest) = candidate.strip_prefix(root) {
        return root.ends_with('/') || rest.starts_with('/');
    }
    false
}

fn is_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/')
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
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

fn matches_query(conv: &Conversation, query: &str) -> bool {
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

    fn ws_target(id: &str, name: &str, path: &str, in_place: bool) -> ProjectWorkspaceTarget {
        ProjectWorkspaceTarget {
            id: id.to_owned(),
            name: name.to_owned(),
            path: path.to_owned(),
            in_place,
        }
    }

    fn sample_project_model() -> HistoryImportModel {
        HistoryImportModel::for_project(
            "p1",
            "perulaunch",
            "w-active",
            vec![
                r"D:\projects\perulaunch".to_owned(),
                r"D:\projects\perulaunch\.worktrees".to_owned(),
            ],
            vec![
                ws_target(
                    "w-active",
                    "massorca-grill-me",
                    r"D:\projects\perulaunch\.worktrees\massorca-grill-me",
                    false,
                ),
                ws_target(
                    "w-swarm",
                    "massorca-swarm-explora",
                    r"D:\projects\perulaunch\.worktrees\massorca-swarm-explora",
                    false,
                ),
            ],
        )
    }

    #[test]
    fn path_normalization_matches_windows_uris_worktrees_and_rejects_sibling_prefix() {
        assert_eq!(
            normalize_path_for_match(r"D:\Projects\PeruLaunch\"),
            Some("d:/projects/perulaunch".to_owned())
        );
        assert_eq!(
            normalize_path_for_match("file:///d%3A/projects/perulaunch"),
            Some("d:/projects/perulaunch".to_owned())
        );
        assert_eq!(
            normalize_path_for_match(r"\\?\D:\projects\perulaunch\.worktrees\feat-a"),
            Some("d:/projects/perulaunch/.worktrees/feat-a".to_owned())
        );
        assert_eq!(
            normalize_path_for_match("file:///Users/alice/projects/perulaunch/"),
            Some("/Users/alice/projects/perulaunch".to_owned())
        );

        let root = normalize_path_for_match(r"D:\projects\perulaunch").unwrap();
        assert!(is_normalized_path_within(
            &normalize_path_for_match("file:///d%3A/projects/perulaunch").unwrap(),
            &root
        ));
        assert!(is_normalized_path_within(
            &normalize_path_for_match(r"d:/projects/perulaunch/.worktrees/massorca-swarm").unwrap(),
            &root
        ));
        assert!(!is_normalized_path_within(
            &normalize_path_for_match(r"D:\projects\perulaunch-old").unwrap(),
            &root
        ));
    }

    #[test]
    fn defaults_to_project_scope_and_prioritizes_project_matches_in_all_scope() {
        let mut model = sample_project_model();
        assert_eq!(model.scope, ScopeFilter::Project);

        let fetch = model.set_list_result(Ok(HistoryList {
            conversations: vec![
                conv(
                    "claude/default/duwest-1",
                    "claude",
                    Some("Duwest task"),
                    Some(r"D:\projects\duwest"),
                ),
                conv(
                    "claude/default/pl-wt",
                    "claude",
                    Some("Swarm explore"),
                    Some(r"D:\projects\perulaunch\.worktrees\massorca-swarm-explora"),
                ),
                conv(
                    "antigravity/default/agy-pl",
                    "antigravity",
                    Some("Deploy PeruLaunch"),
                    Some(r"D:\projects\perulaunch"),
                ),
            ],
            truncated: false,
        }));

        assert_eq!(fetch.as_deref(), Some("claude/default/pl-wt"));
        assert_eq!(model.scope_counts(), (2, 3));
        let project_ids: Vec<&str> = model
            .filtered_conversations()
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            project_ids,
            ["claude/default/pl-wt", "antigravity/default/agy-pl"]
        );

        // Switching to All scope prioritizes PeruLaunch conversations ahead of Duwest.
        model.set_scope(ScopeFilter::All);
        let all_ids: Vec<&str> = model
            .filtered_conversations()
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            all_ids,
            [
                "claude/default/pl-wt",
                "antigravity/default/agy-pl",
                "claude/default/duwest-1"
            ]
        );
    }

    #[test]
    fn multi_select_routes_conversations_to_matching_project_workspaces_and_handles_select_all() {
        let mut model = sample_project_model();
        model.set_list_result(Ok(HistoryList {
            conversations: vec![
                conv(
                    "claude/default/pl-wt",
                    "claude",
                    Some("Swarm explore"),
                    Some(r"D:\projects\perulaunch\.worktrees\massorca-swarm-explora"),
                ),
                conv(
                    "antigravity/default/agy-pl",
                    "antigravity",
                    Some("Deploy PeruLaunch"),
                    Some(r"D:\projects\perulaunch"),
                ),
            ],
            truncated: false,
        }));

        // Single focused import applies optional custom title.
        let single = model.import_params_batch("  Custom Title  ");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].id, "claude/default/pl-wt");
        assert_eq!(single[0].workspace, "w-swarm");
        assert_eq!(single[0].title.as_deref(), Some("Custom Title"));
        assert_eq!(model.import_action_label(), "Import");

        // Select all checks both visible conversations and omits single-title override.
        model.toggle_select_all_visible();
        let summary = model.selection_summary();
        assert!(summary.all_visible_checked());
        assert_eq!(summary.total_checked, 2);
        assert_eq!(model.import_action_label(), "Import (2)");
        assert!(!model.allows_custom_title());

        let batch = model.import_params_batch("Custom Title");
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].id, "claude/default/pl-wt");
        assert_eq!(batch[0].workspace, "w-swarm");
        assert_eq!(batch[0].title, None);
        assert_eq!(batch[1].id, "antigravity/default/agy-pl");
        assert_eq!(batch[1].workspace, "w-active");
        assert_eq!(batch[1].title, None);

        // Toggling select all again clears every visible selection.
        model.toggle_select_all_visible();
        assert_eq!(model.selection_summary().total_checked, 0);
    }

    #[test]
    fn antigravity_show_with_messages_loads_preview_and_empty_falls_back_to_reference() {
        let mut model = sample_project_model();
        let agy = conv(
            "antigravity/default/agy-9",
            "antigravity",
            Some("Deploy Admin"),
            Some(r"D:\projects\perulaunch"),
        );
        let fetch = model.set_list_result(Ok(HistoryList {
            conversations: vec![agy.clone()],
            truncated: false,
        }));
        assert_eq!(fetch.as_deref(), Some("antigravity/default/agy-9"));
        assert!(matches!(
            &model.preview,
            Some(PreviewState::Loading(id)) if id == "antigravity/default/agy-9"
        ));

        model.set_show_result(
            "antigravity/default/agy-9",
            Ok(HistoryShow {
                conversation: agy.clone(),
                messages: vec![Message {
                    role: Role::User,
                    text: "Deploy admin".to_owned(),
                    at_ms: Some(1_000),
                    truncated: false,
                }],
                total_messages: 1,
                next_offset: None,
                complete: true,
            }),
        );
        assert!(matches!(&model.preview, Some(PreviewState::Loaded(s)) if s.messages.len() == 1));

        // Empty message list falls back to the reference card.
        model.set_show_result(
            "antigravity/default/agy-9",
            Ok(HistoryShow {
                conversation: agy,
                messages: Vec::new(),
                total_messages: 0,
                next_offset: None,
                complete: true,
            }),
        );
        let Some(PreviewState::AntigravityReference(ref_conv)) = &model.preview else {
            panic!("expected AntigravityReference fallback");
        };
        assert_eq!(
            antigravity_reference_note(ref_conv),
            "Antigravity reference (resumes via --conversation agy-9)"
        );
    }

    #[test]
    fn stale_show_response_for_previous_selection_is_ignored() {
        let mut model = HistoryImportModel::for_project(
            "p1",
            "alpha",
            "w1",
            vec!["/repos/alpha".to_owned()],
            vec![ws_target("w1", "main", "/repos/alpha", true)],
        );
        model.set_list_result(Ok(HistoryList {
            conversations: vec![
                conv(
                    "claude/default/c1",
                    "claude",
                    Some("First"),
                    Some("/repos/alpha"),
                ),
                conv(
                    "codex/default/x1",
                    "codex",
                    Some("Second"),
                    Some("/repos/alpha"),
                ),
            ],
            truncated: false,
        }));
        model.select("codex/default/x1");
        model.set_show_result(
            "claude/default/c1",
            Ok(HistoryShow {
                conversation: conv(
                    "claude/default/c1",
                    "claude",
                    Some("First"),
                    Some("/repos/alpha"),
                ),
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
    fn adding_registered_project_folders_unlocks_matching_conversations() {
        let mut model = sample_project_model();
        model.set_list_result(Ok(HistoryList {
            conversations: vec![conv(
                "claude/default/extra",
                "claude",
                Some("Docs folder"),
                Some(r"E:\shared\perulaunch-docs"),
            )],
            truncated: false,
        }));
        assert!(model.filtered_conversations().is_empty());

        let fetch = model.add_project_paths(vec![r"E:\shared\perulaunch-docs".to_owned()]);
        assert_eq!(fetch.as_deref(), Some("claude/default/extra"));
        assert_eq!(model.filtered_conversations().len(), 1);
    }
}
