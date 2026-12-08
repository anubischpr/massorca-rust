//! View model for the dedicated Past Sessions browser page (HIST-01, decisions 0157, 0246).
//! Free of GPUI types so scope filtering, grouping, sorting, and 0246 preview/import rules test as plain Rust.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;

use massorca_protocol::methods::history::{
    Conversation, HistoryImportParams, HistoryList, HistoryShow,
};

use super::history_import::{
    AgentFilter, PreviewState, is_antigravity, kind_badge_label, matches_query,
};
use crate::service::Refusal;

/// Scope filter for past conversations (HIST-01).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeFilter {
    #[default]
    All,
    CurrentWorkspace,
    CurrentProject,
}

impl ScopeFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::CurrentWorkspace, Self::CurrentProject];

    pub fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::CurrentWorkspace => 1,
            Self::CurrentProject => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::All)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::CurrentWorkspace => "Workspace",
            Self::CurrentProject => "Project",
        }
    }
}

/// How conversations are grouped in the Past Sessions browser (HIST-01).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryGroupBy {
    #[default]
    None,
    Project,
    Folder,
    Agent,
}

impl HistoryGroupBy {
    pub const ALL: [Self; 4] = [Self::None, Self::Project, Self::Folder, Self::Agent];

    pub fn index(self) -> usize {
        match self {
            Self::None => 0,
            Self::Project => 1,
            Self::Folder => 2,
            Self::Agent => 3,
        }
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::None)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Flat",
            Self::Project => "Project",
            Self::Folder => "Folder",
            Self::Agent => "Agent",
        }
    }
}

/// Sort order for past conversations (HIST-01).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistorySortBy {
    #[default]
    LastUpdated,
    Created,
}

impl HistorySortBy {
    pub const ALL: [Self; 2] = [Self::LastUpdated, Self::Created];

    pub fn index(self) -> usize {
        match self {
            Self::LastUpdated => 0,
            Self::Created => 1,
        }
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::LastUpdated)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::LastUpdated => "Updated",
            Self::Created => "Created",
        }
    }
}

/// Known project entry used to match a conversation's folder to a MassOrca project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeProject {
    pub id: String,
    pub name: String,
    pub root: String,
    pub workspace_paths: Vec<String>,
}

/// Active workspace and project context for scope filtering and grouping.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryScopeContext {
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub workspace_path: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub project_root: Option<String>,
    pub project_workspace_paths: Vec<String>,
    pub projects: Vec<ScopeProject>,
}

impl HistoryScopeContext {
    /// Whether `ScopeFilter::CurrentWorkspace` has an active workspace path to filter by.
    pub fn has_workspace_scope(&self) -> bool {
        self.workspace_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
    }

    /// Whether `ScopeFilter::CurrentProject` has an active project path set to filter by.
    pub fn has_project_scope(&self) -> bool {
        self.project_root
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
            || !self.project_workspace_paths.is_empty()
    }

    /// Whether `conv` falls within `scope`.
    pub fn matches_scope(&self, conv: &Conversation, scope: ScopeFilter) -> bool {
        match scope {
            ScopeFilter::All => true,
            ScopeFilter::CurrentWorkspace => {
                let Some(conv_dir) = conv.project.as_deref() else {
                    return false;
                };
                self.workspace_path
                    .as_deref()
                    .is_some_and(|ws| paths_match(conv_dir, ws))
            }
            ScopeFilter::CurrentProject => {
                let Some(conv_dir) = conv.project.as_deref() else {
                    return false;
                };
                self.project_root
                    .as_deref()
                    .is_some_and(|root| paths_match(conv_dir, root))
                    || self
                        .project_workspace_paths
                        .iter()
                        .any(|ws| paths_match(conv_dir, ws))
            }
        }
    }

    /// Resolves the MassOrca project name for `conv`, if its folder matches a registered project or workspace.
    pub fn resolve_project_name(&self, conv: &Conversation) -> Option<&str> {
        let conv_dir = conv.project.as_deref()?;
        self.projects
            .iter()
            .find(|project| {
                paths_match(conv_dir, &project.root)
                    || project
                        .workspace_paths
                        .iter()
                        .any(|ws| paths_match(conv_dir, ws))
            })
            .map(|project| project.name.as_str())
    }
}

/// One grouped section of past conversations rendered in the browser list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryGroup<'a> {
    pub key: String,
    pub label: String,
    pub conversations: Vec<&'a Conversation>,
}

/// View state for the dedicated Past Sessions browser page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryBrowserModel {
    pub scope: ScopeFilter,
    pub agent: AgentFilter,
    pub group_by: HistoryGroupBy,
    pub sort_by: HistorySortBy,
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

impl HistoryBrowserModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Visible conversations matching scope, agent, and search query, sorted per `sort_by`.
    pub fn filtered_conversations(&self, ctx: &HistoryScopeContext) -> Vec<&Conversation> {
        let mut visible: Vec<&Conversation> = self
            .conversations
            .iter()
            .filter(|conv| {
                ctx.matches_scope(conv, self.scope)
                    && self.agent.matches(&conv.kind)
                    && matches_query(conv, &self.query)
            })
            .collect();
        visible.sort_by_key(|conv| match self.sort_by {
            HistorySortBy::LastUpdated => (
                Reverse(conv.updated_at_ms.or(conv.started_at_ms)),
                conv.id.as_str(),
            ),
            HistorySortBy::Created => (
                Reverse(conv.started_at_ms.or(conv.updated_at_ms)),
                conv.id.as_str(),
            ),
        });
        visible
    }

    /// Visible conversations grouped according to `self.group_by`, keeping newest groups first.
    pub fn grouped_conversations(&self, ctx: &HistoryScopeContext) -> Vec<HistoryGroup<'_>> {
        let visible = self.filtered_conversations(ctx);
        if visible.is_empty() {
            return Vec::new();
        }
        if self.group_by == HistoryGroupBy::None {
            return vec![HistoryGroup {
                key: "all".to_owned(),
                label: "All conversations".to_owned(),
                conversations: visible,
            }];
        }

        let mut order: Vec<String> = Vec::new();
        let mut groups: BTreeMap<String, (String, Vec<&Conversation>)> = BTreeMap::new();
        for conv in visible {
            let (key, label) = group_key_and_label(conv, self.group_by, ctx);
            if let Some((_, items)) = groups.get_mut(&key) {
                items.push(conv);
            } else {
                order.push(key.clone());
                groups.insert(key, (label, vec![conv]));
            }
        }
        order
            .into_iter()
            .filter_map(|key| {
                groups
                    .remove(&key)
                    .map(|(label, conversations)| HistoryGroup {
                        key,
                        label,
                        conversations,
                    })
            })
            .collect()
    }

    /// Currently selected conversation if visible under the active filters.
    pub fn selected_conversation(&self, ctx: &HistoryScopeContext) -> Option<&Conversation> {
        let selected = self.selected_id.as_deref()?;
        self.filtered_conversations(ctx)
            .into_iter()
            .find(|conv| conv.id == selected)
    }

    /// Applies `history.list` response and returns a conversation id to preview if needed.
    pub fn set_list_result(
        &mut self,
        result: Result<HistoryList, Refusal>,
        ctx: &HistoryScopeContext,
    ) -> Option<String> {
        self.loading_list = false;
        match result {
            Ok(list) => {
                self.list_error = None;
                self.conversations = list.conversations;
                self.list_truncated = list.truncated;
                self.ensure_valid_selection(ctx)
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

    pub fn set_scope(&mut self, scope: ScopeFilter, ctx: &HistoryScopeContext) -> Option<String> {
        if self.scope == scope {
            return None;
        }
        self.scope = scope;
        self.import_error = None;
        self.ensure_valid_selection(ctx)
    }

    pub fn set_agent_filter(
        &mut self,
        agent: AgentFilter,
        ctx: &HistoryScopeContext,
    ) -> Option<String> {
        if self.agent == agent {
            return None;
        }
        self.agent = agent;
        self.import_error = None;
        self.ensure_valid_selection(ctx)
    }

    pub fn set_group_by(&mut self, group_by: HistoryGroupBy) {
        self.group_by = group_by;
    }

    pub fn set_sort_by(
        &mut self,
        sort_by: HistorySortBy,
        ctx: &HistoryScopeContext,
    ) -> Option<String> {
        if self.sort_by == sort_by {
            return None;
        }
        self.sort_by = sort_by;
        self.ensure_valid_selection(ctx)
    }

    pub fn set_query(&mut self, query: &str, ctx: &HistoryScopeContext) -> Option<String> {
        if self.query == query {
            return None;
        }
        self.query = query.to_owned();
        self.import_error = None;
        self.ensure_valid_selection(ctx)
    }

    /// Selects `id`; returns `Some(id)` when `history.show` should be fetched (Claude/Codex),
    /// or `None` for Antigravity reference entries (decision 0246).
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

    pub fn can_import(&self, workspace_id: Option<&str>, ctx: &HistoryScopeContext) -> bool {
        !self.loading_list
            && !self.importing
            && workspace_id.is_some()
            && self.selected_conversation(ctx).is_some()
    }

    pub fn import_params(
        &self,
        workspace_id: &str,
        ctx: &HistoryScopeContext,
    ) -> Option<HistoryImportParams> {
        let selected = self.selected_conversation(ctx)?;
        Some(HistoryImportParams {
            id: selected.id.clone(),
            workspace: workspace_id.to_owned(),
            title: None,
        })
    }

    pub fn begin_import(&mut self, workspace_id: Option<&str>, ctx: &HistoryScopeContext) -> bool {
        if !self.can_import(workspace_id, ctx) {
            return false;
        }
        self.importing = true;
        self.import_error = None;
        true
    }

    pub fn import_succeeded(&mut self) {
        self.importing = false;
        self.import_error = None;
    }

    pub fn import_failed(&mut self, refusal: &Refusal) {
        self.importing = false;
        self.import_error = Some(refusal.sentence());
    }

    fn ensure_valid_selection(&mut self, ctx: &HistoryScopeContext) -> Option<String> {
        let visible: Vec<String> = self
            .filtered_conversations(ctx)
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

fn group_key_and_label(
    conv: &Conversation,
    group_by: HistoryGroupBy,
    ctx: &HistoryScopeContext,
) -> (String, String) {
    match group_by {
        HistoryGroupBy::None => ("all".to_owned(), "All conversations".to_owned()),
        HistoryGroupBy::Agent => {
            let label = kind_badge_label(&conv.kind).to_owned();
            (format!("agent:{}", conv.kind), label)
        }
        HistoryGroupBy::Folder => match conv
            .project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            Some(folder) => (
                format!("folder:{}", normalize_path(folder)),
                folder.to_owned(),
            ),
            None => ("folder:none".to_owned(), "No project folder".to_owned()),
        },
        HistoryGroupBy::Project => {
            if let Some(name) = ctx.resolve_project_name(conv) {
                return (format!("project:{name}"), name.to_owned());
            }
            match conv
                .project
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                Some(folder) => {
                    let basename = Path::new(folder)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(folder);
                    (
                        format!("external:{}", normalize_path(folder)),
                        format!("{basename} (external)"),
                    )
                }
                None => ("project:none".to_owned(), "No project folder".to_owned()),
            }
        }
    }
}

fn normalize_path(raw: &str) -> String {
    let mut normalized = raw.trim().replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if cfg!(windows) || is_windows_drive_path(&normalized) {
        normalized.make_ascii_lowercase();
    }
    normalized
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn paths_match(candidate: &str, scope_root: &str) -> bool {
    let a = normalize_path(candidate);
    let b = normalize_path(scope_root);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.strip_prefix(&b).is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::history::HistoryList;

    fn conv(
        id: &str,
        kind: &str,
        title: Option<&str>,
        project: Option<&str>,
        started: i64,
        updated: i64,
    ) -> Conversation {
        Conversation {
            id: id.to_owned(),
            kind: kind.to_owned(),
            home: "default".to_owned(),
            title: title.map(str::to_owned),
            project: project.map(str::to_owned),
            started_at_ms: Some(started),
            updated_at_ms: Some(updated),
            message_count: 3,
        }
    }

    fn scope_ctx() -> HistoryScopeContext {
        HistoryScopeContext {
            workspace_id: Some("w1".to_owned()),
            workspace_name: Some("feat-auth".to_owned()),
            workspace_path: Some("D:\\repos\\alpha\\.worktrees\\feat-auth".to_owned()),
            project_id: Some("p1".to_owned()),
            project_name: Some("Alpha".to_owned()),
            project_root: Some("D:\\repos\\alpha".to_owned()),
            project_workspace_paths: vec![
                "D:\\repos\\alpha\\.worktrees\\feat-auth".to_owned(),
                "D:\\repos\\alpha\\.worktrees\\main".to_owned(),
            ],
            projects: vec![ScopeProject {
                id: "p1".to_owned(),
                name: "Alpha".to_owned(),
                root: "D:\\repos\\alpha".to_owned(),
                workspace_paths: vec![
                    "D:\\repos\\alpha\\.worktrees\\feat-auth".to_owned(),
                    "D:\\repos\\alpha\\.worktrees\\main".to_owned(),
                ],
            }],
        }
    }

    #[test]
    fn scope_filter_narrows_by_workspace_and_project_paths() {
        let ctx = scope_ctx();
        let mut model = HistoryBrowserModel::new();
        model.set_list_result(
            Ok(HistoryList {
                conversations: vec![
                    conv(
                        "claude/default/c1",
                        "claude",
                        Some("Auth fix"),
                        Some("d:/repos/alpha/.worktrees/feat-auth"),
                        100,
                        400,
                    ),
                    conv(
                        "codex/default/x1",
                        "codex",
                        Some("Main cleanup"),
                        Some("D:\\repos\\alpha\\.worktrees\\main"),
                        200,
                        300,
                    ),
                    conv(
                        "antigravity/default/a1",
                        "antigravity",
                        Some("Other repo"),
                        Some("D:\\repos\\beta"),
                        300,
                        500,
                    ),
                ],
                truncated: false,
            }),
            &ctx,
        );

        assert_eq!(model.filtered_conversations(&ctx).len(), 3);

        model.set_scope(ScopeFilter::CurrentWorkspace, &ctx);
        let ws_ids: Vec<&str> = model
            .filtered_conversations(&ctx)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ws_ids, vec!["claude/default/c1"]);

        model.set_scope(ScopeFilter::CurrentProject, &ctx);
        let proj_ids: Vec<&str> = model
            .filtered_conversations(&ctx)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(proj_ids, vec!["claude/default/c1", "codex/default/x1"]);
    }

    #[test]
    fn grouping_by_project_folder_and_agent_and_sorting_by_created_or_updated() {
        let ctx = scope_ctx();
        let mut model = HistoryBrowserModel::new();
        model.set_list_result(
            Ok(HistoryList {
                conversations: vec![
                    conv(
                        "claude/default/c1",
                        "claude",
                        Some("First started, latest updated"),
                        Some("D:/repos/alpha/.worktrees/feat-auth"),
                        100,
                        500,
                    ),
                    conv(
                        "codex/default/x1",
                        "codex",
                        Some("Second started"),
                        Some("D:/repos/beta"),
                        300,
                        350,
                    ),
                    conv(
                        "antigravity/default/a1",
                        "antigravity",
                        Some("No folder"),
                        None,
                        200,
                        400,
                    ),
                ],
                truncated: false,
            }),
            &ctx,
        );

        model.set_group_by(HistoryGroupBy::Project);
        let by_project = model.grouped_conversations(&ctx);
        let labels: Vec<&str> = by_project.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["Alpha", "No project folder", "beta (external)"]
        );

        model.set_group_by(HistoryGroupBy::Agent);
        let by_agent = model.grouped_conversations(&ctx);
        let agent_labels: Vec<&str> = by_agent.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(agent_labels, vec!["Claude", "Antigravity", "Codex"]);

        model.set_group_by(HistoryGroupBy::None);
        model.set_sort_by(HistorySortBy::Created, &ctx);
        let created_order: Vec<&str> = model
            .filtered_conversations(&ctx)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            created_order,
            vec![
                "codex/default/x1",
                "antigravity/default/a1",
                "claude/default/c1"
            ]
        );
    }

    #[test]
    fn antigravity_selection_produces_reference_preview_without_show_rpc() {
        let ctx = scope_ctx();
        let mut model = HistoryBrowserModel::new();
        let fetch = model.set_list_result(
            Ok(HistoryList {
                conversations: vec![conv(
                    "antigravity/default/agy-7",
                    "antigravity",
                    Some("Investigate"),
                    None,
                    100,
                    200,
                )],
                truncated: false,
            }),
            &ctx,
        );
        assert_eq!(fetch, None);
        assert!(matches!(
            model.preview,
            Some(PreviewState::AntigravityReference(_))
        ));
    }
}
