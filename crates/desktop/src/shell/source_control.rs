//! The Source control panel's state and the calls it makes (screen D-DF-02, decisions 0010 and 0012):
//! which workspace the panel follows, the watch that keeps its status current, and the stage,
//! unstage and commit calls. The panel reads the service's answers from the store; these flows only
//! hold what the panel asked for and what the service refused.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, AppContext, ClipboardItem, Context, Entity, SharedString, Subscription, Window};
use massorca_protocol::methods::files::{
    FileKind, FileList, FileListParams, FileSearch, FileSearchParams,
};
use massorca_protocol::methods::git::ChangeKind;
use massorca_protocol::methods::git::diff::{
    DiffTarget, GitDiffFile, GitDiffFileParams, GitFileContent, GitFileContentParams,
};
use massorca_protocol::methods::git::index::GitPathsParams;
use massorca_protocol::methods::git::status::StatusEntry;
use massorca_ui::components::diff_view::{DiffModel, DiffStatus};
use massorca_ui::components::file_tree::{
    ContentMatch, FileEntry as UiFileEntry, FileTreeEvent, FileTreeState, FileTreeStatus,
    FileTreeView, GitStatus as UiGitStatus, SearchScope,
};
use massorca_ui::components::text_field::TextField;
use massorca_ui::style::Surface;

use super::Shell;
use crate::model::canvas::Canvas;
use crate::model::home_start::home_choice;
use crate::model::image_preview::{ImagePreview, ImageSide, sides};
use crate::model::navigation::Mode;
use crate::model::regions::Region;
use crate::model::source_control_diff::{diff_status, file_status, parse_patch};
use crate::model::source_control_flow::{
    Answer, CommitForm, DiscardFlow, DiscardStage, DiscardTarget,
};
use crate::model::source_control_sync::SyncNote;
use crate::model::start_page::first_workspace_of;
use crate::model::workspace_flow::ProjectChoice;
use crate::service::{Refusal, ServiceHandle, StoreState};

/// The Project sidebar's tabs in their fixed order (ProjectSidebarTabs.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectTab {
    Files,
    Sessions,
    SourceControl,
    Checks,
}

impl ProjectTab {
    const ALL: [Self; 4] = [
        Self::Files,
        Self::Sessions,
        Self::SourceControl,
        Self::Checks,
    ];

    pub(super) fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|tab| *tab == self)
            .unwrap_or_default()
    }

    pub(super) fn at(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// A file the Canvas shows the diff of: its path, the side of the change, and the kind of change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OpenFile {
    pub path: String,
    pub target: DiffTarget,
    pub original_path: Option<String>,
    pub kind: ChangeKind,
}

/// The diff of the open file, as the Canvas draws it.
#[derive(Debug)]
pub(super) enum DiffLoad {
    Loading,
    Failed(String),
    Ready {
        model: Rc<DiffModel>,
        status: DiffStatus,
        truncated: bool,
    },
}

/// What the Files tab browses: a workspace checkout, or a project root when it has no workspace yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FilesTarget {
    Workspace(String),
    Project(String),
}

impl FilesTarget {
    fn list_params(&self, dir: &str) -> FileListParams {
        let path = (!dir.is_empty()).then(|| dir.to_owned());
        match self {
            Self::Workspace(workspace) => FileListParams {
                workspace: workspace.clone(),
                project: None,
                path,
                limit: None,
            },
            Self::Project(project) => FileListParams {
                workspace: String::new(),
                project: Some(project.clone()),
                path,
                limit: None,
            },
        }
    }

    fn search_params(&self, query: &str) -> FileSearchParams {
        match self {
            Self::Workspace(workspace) => FileSearchParams {
                workspace: workspace.clone(),
                project: None,
                query: query.to_owned(),
                limit: Some(100),
            },
            Self::Project(project) => FileSearchParams {
                workspace: String::new(),
                project: Some(project.clone()),
                query: query.to_owned(),
                limit: Some(100),
            },
        }
    }
}

/// The Files tab's state inside the Project sidebar.
#[derive(Debug, Default)]
pub(super) struct FilesTab {
    /// The workspace or project currently loaded in the tree.
    pub target: Option<FilesTarget>,
    /// Lazily mounted file tree entity and its event subscription.
    pub tree: Option<Entity<FileTreeView>>,
    /// Directories already fetched via `file.list` (`""` for root).
    pub loaded_dirs: BTreeSet<String>,
    /// Directories with an in-flight `file.list` call.
    pub loading_dirs: BTreeSet<String>,
    /// Known entries keyed by root-relative path.
    pub entries: BTreeMap<String, UiFileEntry>,
    /// Current search query from the tree's search field.
    pub search_query: String,
    /// Search matches returned by `file.search`, while a query is active.
    pub search_entries: Option<Vec<UiFileEntry>>,
    /// The file path the user last selected/opened in the tree.
    pub selected_file: Option<String>,
    /// The last `file.list` / `file.search` error, if any.
    pub error: Option<String>,
    /// Whether the last directory listing was cut at the service limit.
    pub truncated: bool,
    request_seq: u64,
    search_seq: u64,
    last_synced: Vec<UiFileEntry>,
    last_status: FileTreeStatus,
    _tree_events: Option<Subscription>,
}

impl FilesTab {
    fn reset_for_target(&mut self, target: Option<FilesTarget>) {
        self.target = target;
        self.loaded_dirs.clear();
        self.loading_dirs.clear();
        self.entries.clear();
        self.search_entries = None;
        self.selected_file = None;
        self.error = None;
        self.truncated = false;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.search_seq = self.search_seq.wrapping_add(1);
        self.last_synced.clear();
        self.last_status = FileTreeStatus::Ready;
    }
}

/// The panel's own state. The store holds the service's answers; this holds what the panel asked
/// for and what it waits on.
#[derive(Debug)]
pub(super) struct SourceControl {
    pub tab: ProjectTab,
    /// The Files tab's tree, loaded directories, search state and selected file.
    pub files: FilesTab,
    /// The workspace the bridge follows for the open panel, if any.
    pub watching: Option<String>,
    /// The workspace the panel's state belongs to. Another selection resets it.
    pub workspace: Option<String>,
    pub commit: CommitForm,
    /// The message field. Its text is the commit form's message.
    pub commit_field: Entity<TextField>,
    /// Set after a commit, so the next frame (which has the window) empties the field.
    pub clear_field: bool,
    /// A message the agent wrote, which the next frame (which has the window) puts in the field.
    pub fill_field: Option<String>,
    /// A stage or unstage call is out, and its controls wait for the answer.
    pub busy: bool,
    /// What the last stage or unstage refused, under the panel's header.
    pub error: Option<String>,
    /// What the last Fetch, Pull or Push left to read under the panel, when it succeeded.
    pub notice: Option<SyncNote>,
    /// The file whose diff the Canvas shows, and the diff it is showing.
    pub open: Option<OpenFile>,
    pub diff: Option<DiffLoad>,
    /// The before and after images of the open file, while it is an image file (GIT-06).
    pub images: Option<ImagePreview>,
    /// Counts diff requests, so an answer for a file that is no longer open is dropped.
    diff_request: u64,
    /// The discard dialog's flow, while the dialog is open.
    pub discard: Option<DiscardFlow>,
    /// The last id given to a discard dialog or to one of its calls. Ids are never reused.
    next_id: u64,
    _field_changes: Subscription,
}

impl SourceControl {
    pub(super) fn new(commit_field: Entity<TextField>, field_changes: Subscription) -> Self {
        Self {
            tab: ProjectTab::Files,
            files: FilesTab::default(),
            watching: None,
            workspace: None,
            commit: CommitForm::default(),
            commit_field,
            clear_field: false,
            fill_field: None,
            busy: false,
            error: None,
            notice: None,
            open: None,
            diff: None,
            images: None,
            diff_request: 0,
            discard: None,
            next_id: 0,
            _field_changes: field_changes,
        }
    }
}

impl SourceControl {
    /// A fresh id, for a discard dialog or for one of its calls.
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

impl Shell {
    /// Opens the Project sidebar on its Source control tab: the start page's "Source control" action.
    pub(super) fn open_source_control(&mut self, cx: &mut Context<Self>) {
        if !self.model.region_visible(Region::ProjectSidebar) {
            self.model.toggle_region(Region::ProjectSidebar);
        }
        self.source_control.tab = ProjectTab::SourceControl;
        cx.notify();
    }

    pub(super) fn select_project_tab(&mut self, tab: ProjectTab, cx: &mut Context<Self>) {
        self.source_control.tab = tab;
        cx.notify();
    }

    /// Selects a Project sidebar tab by its place in the strip (0 Files, 1 Sessions, 2 Source control, 3 Checks). The
    /// screenshot harness calls it, since it cannot click the strip at a position it cannot measure.
    pub fn select_project_tab_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(tab) = ProjectTab::at(index) {
            self.select_project_tab(tab, cx);
        }
    }

    /// The workspace the Project sidebar operates on: the open local session's workspace, else the
    /// selected workspace start page, else the active project's first workspace on Home.
    pub(super) fn project_sidebar_workspace(&self, cx: &App) -> Option<String> {
        if self.model.open_remote_session().is_some() {
            return None;
        }
        if let Some(workspace) = self.model.current_workspace() {
            return Some(workspace.to_owned());
        }
        if self.model.canvas() != Canvas::Home(Mode::Workspaces) {
            return None;
        }
        let store = self.store.read(cx);
        if store.is_sample() {
            return self
                .model
                .snapshot()
                .projects
                .first()
                .and_then(|project| project.hosts.first())
                .and_then(|host| host.workspaces.first())
                .map(|workspace| workspace.id.clone());
        }
        let state = store.state();
        match home_choice(&state.projects, self.home_project.as_ref()) {
            Some(ProjectChoice::Project(project_id)) => first_workspace_of(state, &project_id),
            _ => None,
        }
    }

    /// The project the Project sidebar operates on: the active workspace's project, else the active
    /// project on Home (even before it has a workspace).
    pub(super) fn project_sidebar_project(&self, cx: &App) -> Option<String> {
        if self.model.open_remote_session().is_some() {
            return None;
        }
        let store = self.store.read(cx);
        let state = store.state();
        if let Some(workspace_id) = self.project_sidebar_workspace(cx) {
            if let Some(workspace) = state.workspace(&workspace_id) {
                return Some(workspace.project_id.clone());
            }
            if let Some(project) = self.model.snapshot().projects.iter().find(|project| {
                project
                    .hosts
                    .iter()
                    .any(|host| host.workspaces.iter().any(|ws| ws.id == workspace_id))
            }) {
                return Some(project.id.clone());
            }
        }
        if self.model.canvas() != Canvas::Home(Mode::Workspaces) {
            return None;
        }
        if store.is_sample() {
            return self
                .model
                .snapshot()
                .projects
                .first()
                .map(|project| project.id.clone());
        }
        match home_choice(&state.projects, self.home_project.as_ref()) {
            Some(ProjectChoice::Project(project_id)) => Some(project_id),
            _ => None,
        }
    }

    /// The Files tab target: the active workspace when one exists, else the active project root.
    pub(super) fn project_files_target(&self, cx: &App) -> Option<FilesTarget> {
        if let Some(workspace) = self.project_sidebar_workspace(cx) {
            return Some(FilesTarget::Workspace(workspace));
        }
        self.project_sidebar_project(cx).map(FilesTarget::Project)
    }

    /// On-disk root folder for the Files tab target, used when opening a file in the OS.
    pub(super) fn project_files_root(&self, cx: &App) -> Option<PathBuf> {
        let state = self.store.read(cx).state();
        match self.project_files_target(cx)? {
            FilesTarget::Workspace(workspace_id) => state
                .workspace(&workspace_id)
                .map(|workspace| PathBuf::from(&workspace.path)),
            FilesTarget::Project(project_id) => state
                .project(&project_id)
                .map(|project| PathBuf::from(&project.path)),
        }
    }

    /// Brings the panel's state and its watch in line with the selection and the layout. It runs on
    /// each frame and sends a call only when something changed.
    pub(super) fn sync_source_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.project_sidebar_workspace(cx);
        if self.source_control.workspace != selected {
            self.source_control.workspace = selected.clone();
            self.source_control.error = None;
            self.source_control.notice = None;
            // A message typed for one workspace is not carried to another; the spec keeps no draft.
            self.source_control.commit = CommitForm::default();
            self.source_control.clear_field = true;
            self.source_control.fill_field = None;
            self.source_control.open = None;
            self.source_control.diff = None;
            self.source_control.images = None;
            self.cancel_discard();
            self.source_control.diff_request += 1;
        }
        if self.source_control.clear_field {
            self.source_control.clear_field = false;
            let field = self.source_control.commit_field.clone();
            field.update(cx, |field, cx| field.set_text("", window, cx));
        }
        if let Some(text) = self.source_control.fill_field.take() {
            let field = self.source_control.commit_field.clone();
            field.update(cx, |field, cx| field.set_text(&text, window, cx));
        }
        let sidebar_open = self.model.region_visible(Region::ProjectSidebar);
        let wanted = selected.filter(|_| sidebar_open);
        if wanted != self.source_control.watching {
            if let Some(handle) = &self.service {
                if let Some(old) = &self.source_control.watching {
                    handle.git_unwatch(old);
                }
                if let Some(new) = &wanted {
                    handle.git_watch(new);
                }
            }
            self.source_control.watching = wanted;
        }
        self.sync_files_tab(sidebar_open, cx);
    }

    /// Keeps the Files tab's tree entity and root listing aligned with the active workspace/project.
    fn sync_files_tab(&mut self, sidebar_open: bool, cx: &mut Context<Self>) {
        let target = self.project_files_target(cx);
        if self.source_control.files.target != target {
            self.source_control.files.reset_for_target(target.clone());
            if let Some(tree) = self.source_control.files.tree.clone() {
                tree.update(cx, |tree, cx| {
                    tree.set_entries(Vec::new(), cx);
                    tree.set_content(Vec::new(), cx);
                    tree.set_status(FileTreeStatus::Ready, cx);
                });
            }
        }
        if !sidebar_open || self.source_control.tab != ProjectTab::Files {
            return;
        }
        if target.is_none() {
            return;
        }
        self.ensure_files_tree(cx);
        let can_list = {
            let state = self.store.read(cx).state();
            self.service.is_some() && state.connection.is_connected() && state.files_offered
        };
        if can_list
            && !self.source_control.files.loaded_dirs.contains("")
            && !self.source_control.files.loading_dirs.contains("")
            && self.source_control.files.error.is_none()
        {
            self.load_files_dir("", cx);
        }
        self.sync_files_tree_view(cx);
    }

    /// Creates the Files tab's `FileTreeView` once and wires its events.
    fn ensure_files_tree(&mut self, cx: &mut Context<Self>) {
        if self.source_control.files.tree.is_some() {
            return;
        }
        let tree = cx.new(|cx| {
            FileTreeView::new(
                "project-files-tree",
                "Files",
                FileTreeState::new(Vec::new()),
                cx,
            )
            .surface(Surface::Canvas)
        });
        let sub = cx.subscribe(&tree, |shell, _, event: &FileTreeEvent, cx| match event {
            FileTreeEvent::Toggled { path, expanded } => {
                if *expanded {
                    shell.load_files_dir(path.as_ref(), cx);
                }
            }
            FileTreeEvent::Previewed(path) => {
                shell.preview_project_file(path.as_ref(), cx);
            }
            FileTreeEvent::Opened(path) => {
                shell.open_project_file(path.as_ref(), cx);
            }
            FileTreeEvent::Query(query) => {
                shell.search_project_files(query.as_ref(), cx);
            }
            FileTreeEvent::Scope(scope) => {
                if *scope == SearchScope::Content {
                    let query = shell.source_control.files.search_query.clone();
                    shell.search_project_files(&query, cx);
                } else {
                    shell.sync_files_tree_view(cx);
                }
            }
            FileTreeEvent::ContextMenu(path) => {
                shell.source_control.files.selected_file = Some(path.to_string());
                cx.notify();
            }
            FileTreeEvent::Retry => {
                shell.refresh_files_tab(cx);
            }
        });
        self.source_control.files.tree = Some(tree);
        self.source_control.files._tree_events = Some(sub);
    }

    /// Loads one directory of the active workspace/project via `file.list`.
    pub(super) fn load_files_dir(&mut self, dir: &str, cx: &mut Context<Self>) {
        let dir_key = dir.trim_matches('/').to_owned();
        if self.source_control.files.loaded_dirs.contains(&dir_key)
            || self.source_control.files.loading_dirs.contains(&dir_key)
        {
            return;
        }
        let (Some(target), Some(handle)) = (
            self.source_control.files.target.clone(),
            self.service.clone(),
        ) else {
            return;
        };
        let can_list = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.files_offered
        };
        if !can_list {
            return;
        }
        let seq = self.source_control.files.request_seq;
        let params = target.list_params(&dir_key);
        self.source_control
            .files
            .loading_dirs
            .insert(dir_key.clone());
        if dir_key.is_empty() {
            self.source_control.files.error = None;
            self.sync_files_tree_view(cx);
        }
        cx.spawn(async move |this, cx| {
            let result = handle.file_list(params).await;
            this.update(cx, |shell, cx| {
                shell.finish_files_dir(seq, &dir_key, result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish_files_dir(
        &mut self,
        seq: u64,
        dir: &str,
        result: Result<FileList, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if seq != self.source_control.files.request_seq {
            return;
        }
        self.source_control.files.loading_dirs.remove(dir);
        match result {
            Ok(list) => {
                self.source_control.files.loaded_dirs.insert(dir.to_owned());
                self.source_control.files.error = None;
                if dir.is_empty() {
                    self.source_control.files.truncated = list.truncated;
                }
                let prefix = list.path.trim_matches('/');
                for entry in list.entries {
                    let full_path = if prefix.is_empty() {
                        entry.name
                    } else {
                        format!("{prefix}/{}", entry.name)
                    };
                    let ui_entry = if entry.kind == FileKind::Dir {
                        UiFileEntry::dir(full_path.clone())
                    } else {
                        UiFileEntry::file(full_path.clone())
                    };
                    self.source_control
                        .files
                        .entries
                        .insert(full_path, ui_entry);
                }
            }
            Err(refusal) => {
                self.source_control.files.error = Some(refusal.message());
            }
        }
        self.sync_files_tree_view(cx);
        cx.notify();
    }

    /// Re-fetches the Files tab's root listing and any active search.
    pub(super) fn refresh_files_tab(&mut self, cx: &mut Context<Self>) {
        let target = self.project_files_target(cx);
        let query = self.source_control.files.search_query.clone();
        self.source_control.files.loaded_dirs.clear();
        self.source_control.files.loading_dirs.clear();
        self.source_control.files.entries.clear();
        self.source_control.files.search_entries = None;
        self.source_control.files.error = None;
        self.source_control.files.truncated = false;
        self.source_control.files.target = target;
        self.source_control.files.request_seq =
            self.source_control.files.request_seq.wrapping_add(1);
        self.source_control.files.last_synced.clear();
        self.load_files_dir("", cx);
        if !query.is_empty() {
            self.search_project_files(&query, cx);
        }
        cx.notify();
    }

    /// Runs `file.search` when the user filters the Files tab so matches in unopened folders appear.
    pub(super) fn search_project_files(&mut self, query: &str, cx: &mut Context<Self>) {
        let trimmed = query.trim().to_owned();
        self.source_control.files.search_query = trimmed.clone();
        self.source_control.files.search_seq = self.source_control.files.search_seq.wrapping_add(1);
        if trimmed.is_empty() {
            self.source_control.files.search_entries = None;
            if let Some(tree) = self.source_control.files.tree.clone() {
                tree.update(cx, |tree, cx| tree.set_content(Vec::new(), cx));
            }
            self.sync_files_tree_view(cx);
            cx.notify();
            return;
        }
        let (Some(target), Some(handle)) = (
            self.source_control.files.target.clone(),
            self.service.clone(),
        ) else {
            return;
        };
        let can_search = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.file_search_offered
        };
        if !can_search {
            return;
        }
        let seq = self.source_control.files.search_seq;
        let request_seq = self.source_control.files.request_seq;
        let params = target.search_params(&trimmed);
        cx.spawn(async move |this, cx| {
            let result = handle.file_search(params).await;
            this.update(cx, |shell, cx| {
                shell.finish_files_search(request_seq, seq, result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish_files_search(
        &mut self,
        request_seq: u64,
        search_seq: u64,
        result: Result<FileSearch, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if request_seq != self.source_control.files.request_seq
            || search_seq != self.source_control.files.search_seq
        {
            return;
        }
        match result {
            Ok(found) => {
                let mut ui_entries = Vec::with_capacity(found.matches.len());
                let mut content_matches = Vec::with_capacity(found.matches.len());
                for item in found.matches {
                    let is_dir = item.kind == FileKind::Dir;
                    let entry = if is_dir {
                        UiFileEntry::dir(item.path.clone())
                    } else {
                        UiFileEntry::file(item.path.clone())
                    };
                    ui_entries.push(entry);
                    if !is_dir {
                        let name = item
                            .path
                            .rsplit('/')
                            .next()
                            .unwrap_or(&item.path)
                            .to_owned();
                        content_matches.push(ContentMatch {
                            path: SharedString::from(item.path),
                            line: 1,
                            text: SharedString::from(name),
                        });
                    }
                }
                self.source_control.files.search_entries = Some(ui_entries);
                if let Some(tree) = self.source_control.files.tree.clone() {
                    tree.update(cx, |tree, cx| tree.set_content(content_matches, cx));
                }
            }
            Err(_) => {
                self.source_control.files.search_entries = None;
            }
        }
        self.sync_files_tree_view(cx);
        cx.notify();
    }

    /// Pushes merged directory + search + git status entries to `FileTreeView` only when changed.
    fn sync_files_tree_view(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.source_control.files.tree.clone() else {
            return;
        };
        let state = self.store.read(cx).state();
        let workspace = match &self.source_control.files.target {
            Some(FilesTarget::Workspace(ws)) => Some(ws.as_str()),
            _ => None,
        };
        let git_entries: Option<&[StatusEntry]> = workspace
            .and_then(|ws| state.git(ws))
            .and_then(|git| git.status.as_ref())
            .and_then(|res| res.as_ref().ok())
            .map(|status| status.entries.as_slice());

        let mut merged: BTreeMap<String, UiFileEntry> = self.source_control.files.entries.clone();
        if let Some(search_entries) = &self.source_control.files.search_entries {
            for entry in search_entries {
                merged
                    .entry(entry.path.to_string())
                    .or_insert_with(|| entry.clone());
            }
        }
        if let Some(git_entries) = git_entries {
            for git_entry in git_entries {
                if let Some(status) = ui_git_status(git_entry) {
                    if let Some(existing) = merged.get_mut(&git_entry.path) {
                        existing.git = Some(status);
                    } else if self.source_control.files.entries.is_empty() && !state.files_offered {
                        merged.insert(
                            git_entry.path.clone(),
                            UiFileEntry::file(git_entry.path.clone()).git(status),
                        );
                    }
                }
            }
        }
        let entries: Vec<UiFileEntry> = merged.into_values().collect();
        let status = if self.source_control.files.loading_dirs.contains("") && entries.is_empty() {
            FileTreeStatus::Loading
        } else if self.source_control.files.error.is_some() {
            FileTreeStatus::Error
        } else {
            FileTreeStatus::Ready
        };
        let entries_changed = entries != self.source_control.files.last_synced;
        let status_changed = status != self.source_control.files.last_status;
        if entries_changed || status_changed {
            self.source_control.files.last_synced = entries.clone();
            self.source_control.files.last_status = status;
            tree.update(cx, |tree, cx| {
                if entries_changed {
                    tree.set_entries(entries, cx);
                }
                if status_changed {
                    tree.set_status(status, cx);
                }
            });
        }
    }

    /// Handles single-clicking a file in the Files tab: opens its diff if it has git changes,
    /// otherwise previews it in an ephemeral Work Panel code editor tab.
    pub(super) fn preview_project_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.source_control.files.selected_file = Some(path.to_owned());
        if let Some(file) = self.git_open_file_for_path(path, cx) {
            self.open_file(file, cx);
            return;
        }
        match self.project_files_target(cx) {
            Some(FilesTarget::Workspace(workspace)) => {
                self.preview_file_in_work_panel(&workspace, path, cx);
                return;
            }
            Some(FilesTarget::Project(project)) => {
                self.preview_project_file_in_work_panel(&project, path, cx);
                return;
            }
            None => {}
        }
        cx.notify();
    }

    /// Handles activating a file in the Files tab via double-click or Enter: opens or promotes
    /// it to a pinned Work Panel code editor tab.
    pub(super) fn open_project_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.source_control.files.selected_file = Some(path.to_owned());
        match self.project_files_target(cx) {
            Some(FilesTarget::Workspace(workspace)) => {
                self.open_file_in_work_panel(&workspace, path, cx);
                return;
            }
            Some(FilesTarget::Project(project)) => {
                self.open_project_file_in_work_panel(&project, path, cx);
                return;
            }
            None => {}
        }
        cx.notify();
    }

    /// Opens the currently selected file from the Files tab directly in the Work Panel code editor.
    pub(super) fn edit_selected_project_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.source_control.files.selected_file.clone() else {
            return;
        };
        match self.project_files_target(cx) {
            Some(FilesTarget::Workspace(workspace)) => {
                self.open_file_in_work_panel(&workspace, &path, cx);
            }
            Some(FilesTarget::Project(project)) => {
                self.open_project_file_in_work_panel(&project, &path, cx);
            }
            None => {}
        }
    }

    /// Returns the diff descriptor for `path` if the active workspace has a non-conflicted git change for it.
    pub(super) fn git_open_file_for_path(&self, path: &str, cx: &App) -> Option<OpenFile> {
        let workspace = self.project_sidebar_workspace(cx)?;
        let state = self.store.read(cx).state();
        git_open_file_in_state(state, &workspace, path)
    }

    /// Opens the currently selected file from the Files tab with the operating system's default app.
    pub(super) fn open_selected_file_externally(&mut self, cx: &mut Context<Self>) {
        let (Some(root), Some(relative)) = (
            self.project_files_root(cx),
            self.source_control.files.selected_file.as_deref(),
        ) else {
            return;
        };
        let full = root.join(relative);
        cx.open_with_system(&full);
    }

    /// Copies the currently selected file's relative path to the clipboard.
    pub(super) fn copy_selected_file_path(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.source_control.files.selected_file.clone() {
            cx.write_to_clipboard(ClipboardItem::new_string(path));
        }
    }

    /// Copies the message box's text into the commit form as it changes.
    pub(super) fn read_commit_message(&mut self, cx: &mut Context<Self>) {
        let text = self.source_control.commit_field.read(cx).text().to_owned();
        self.source_control.commit.message = text;
        self.source_control.commit.message_error = None;
        cx.notify();
    }

    /// Stages or unstages `path`, or every change when `path` is `None`. The status follows through
    /// the refetch the bridge makes after the call.
    pub(super) fn set_staged(
        &mut self,
        path: Option<String>,
        staged: bool,
        cx: &mut Context<Self>,
    ) {
        let workspace = self
            .source_control
            .workspace
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx));
        let (Some(workspace), Some(handle)) = (workspace, self.service.clone()) else {
            return;
        };
        if self.source_control.busy {
            return;
        }
        let (paths, all) = match path {
            Some(path) => (vec![path], false),
            None => (Vec::new(), true),
        };
        let answer_for = workspace.clone();
        let params = GitPathsParams {
            workspace,
            paths,
            all,
        };
        self.source_control.busy = true;
        self.source_control.error = None;
        self.source_control.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = if staged {
                handle.git_unstage(params).await
            } else {
                handle.git_stage(params).await
            };
            this.update(cx, |shell, cx| shell.finish_index(&answer_for, result, cx))
                .ok();
        })
        .detach();
    }

    /// The stage call's answer. A refusal is shown only while the panel still shows that workspace.
    fn finish_index(
        &mut self,
        workspace: &str,
        result: Result<(), Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.source_control.busy = false;
        if self.source_control.workspace.as_deref() == Some(workspace) {
            self.source_control.error = result.err().map(|refusal| refusal.message());
        }
        cx.notify();
    }

    /// Commits the staged changes with the message in the box. The answer empties the box or says why not.
    pub(super) fn submit_commit(&mut self, cx: &mut Context<Self>) {
        let workspace = self
            .source_control
            .workspace
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx));
        let (Some(workspace), Some(handle)) = (workspace, self.service.clone()) else {
            return;
        };
        let current_text = self.source_control.commit_field.read(cx).text().to_owned();
        if self.source_control.commit.message != current_text {
            self.source_control.commit.message = current_text;
        }
        let answer_for = workspace.clone();
        let Some(params) = self.source_control.commit.submit(&workspace) else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.git_commit(params).await.map(|_| ());
            this.update(cx, |shell, cx| shell.finish_commit(&answer_for, result, cx))
                .ok();
        })
        .detach();
    }

    /// Asks the agent of the workspace's main session to write the commit message; its answer fills the box. The open
    /// session writes it when it is a top-level session of that workspace, else the service picks the workspace's
    /// newest one.
    pub(super) fn generate_commit_message(&mut self, cx: &mut Context<Self>) {
        let workspace = self
            .source_control
            .workspace
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx));
        let (Some(workspace), Some(handle)) = (workspace, self.service.clone()) else {
            return;
        };
        let session = self
            .model
            .open_session_row()
            .filter(|session| session.workspace_id == workspace && session.place.is_none())
            .map(|session| session.id.clone());
        let answer_for = workspace.clone();
        let Some(params) = self.source_control.commit.generate(&workspace, session) else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle
                .git_commit_message(params)
                .await
                .map(|generated| generated.message);
            this.update(cx, |shell, cx| {
                shell.finish_commit_message(&answer_for, result, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The agent's answer. One for a workspace the panel no longer shows changes nothing it shows.
    fn finish_commit_message(
        &mut self,
        workspace: &str,
        result: Result<String, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if self.source_control.workspace.as_deref() != Some(workspace) {
            cx.notify();
            return;
        }
        if let Ok(message) = &result {
            self.source_control.fill_field = Some(message.clone());
        }
        self.source_control.commit.generated(result);
        cx.notify();
    }

    /// The commit call's answer. An answer for a workspace the panel no longer shows changes nothing it shows.
    fn finish_commit(
        &mut self,
        workspace: &str,
        result: Result<(), Refusal>,
        cx: &mut Context<Self>,
    ) {
        if self.source_control.workspace.as_deref() != Some(workspace) {
            cx.notify();
            return;
        }
        match result {
            Ok(()) => {
                self.source_control.commit.committed();
                self.source_control.clear_field = true;
            }
            Err(refusal) => self.source_control.commit.refused(&refusal),
        }
        cx.notify();
    }

    /// Shows the diff of `file` in the Canvas. An answer counts only while this file is the open one.
    pub(super) fn open_file(&mut self, file: OpenFile, cx: &mut Context<Self>) {
        let workspace = self
            .source_control
            .workspace
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx));
        let (Some(workspace), Some(handle)) = (workspace, self.service.clone()) else {
            return;
        };
        self.source_control.diff_request += 1;
        let request = self.source_control.diff_request;
        self.source_control.diff = Some(DiffLoad::Loading);
        self.source_control.images = ImagePreview::loading(&file.path);
        if self.source_control.images.is_some() {
            let (base, new) = sides(&file.target);
            for (side, before) in [(base, true), (new, false)] {
                let params = GitFileContentParams {
                    workspace: workspace.clone(),
                    side,
                    path: file.path.clone(),
                    max_bytes: None,
                };
                self.read_image_side(handle.clone(), params, request, before, cx);
            }
        }
        let params = GitDiffFileParams {
            workspace,
            target: file.target.clone(),
            path: file.path.clone(),
            original_path: file.original_path.clone(),
            max_bytes: None,
        };
        self.source_control.open = Some(file.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.git_diff_file(params).await;
            this.update(cx, |shell, cx| shell.finish_diff(request, file, result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_diff(
        &mut self,
        request: u64,
        file: OpenFile,
        result: Result<GitDiffFile, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if request != self.source_control.diff_request {
            return;
        }
        self.source_control.diff = Some(match result {
            Ok(diff) => {
                let patch = diff.patch.as_deref().unwrap_or_default();
                let model = DiffModel::new(parse_patch(&file.path, file_status(file.kind), patch));
                DiffLoad::Ready {
                    model: Rc::new(model),
                    status: diff_status(&diff),
                    truncated: diff.truncated,
                }
            }
            Err(refusal) => DiffLoad::Failed(refusal.message()),
        });
        cx.notify();
    }

    /// Reads one side of an image file's diff for its preview (GIT-06). The answer is dropped when the file is no longer
    /// open, the same as a diff answer.
    fn read_image_side(
        &self,
        handle: ServiceHandle,
        params: GitFileContentParams,
        request: u64,
        before: bool,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let answer = handle.git_file_content(params).await;
            this.update(cx, |shell, cx| {
                shell.finish_image_side(request, before, answer, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Records one side's answer in the open file's preview; a side whose read failed is unreadable.
    fn finish_image_side(
        &mut self,
        request: u64,
        before: bool,
        answer: Result<GitFileContent, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if request != self.source_control.diff_request {
            return;
        }
        let Some(preview) = self.source_control.images.as_mut() else {
            return;
        };
        let side = match answer {
            Ok(content) => ImageSide::from_content(&content),
            Err(_) => ImageSide::Unreadable,
        };
        if before {
            preview.before = Some(side);
        } else {
            preview.after = Some(side);
        }
        cx.notify();
    }

    /// Opens the diff file currently shown on Canvas directly in the Work Panel code editor.
    pub(super) fn edit_diff_file(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if let Some(workspace) = self
            .source_control
            .workspace
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx))
        {
            self.open_file_in_work_panel(&workspace, rel_path, cx);
            return;
        }
        match self.project_files_target(cx) {
            Some(FilesTarget::Workspace(workspace)) => {
                self.open_file_in_work_panel(&workspace, rel_path, cx);
            }
            Some(FilesTarget::Project(project)) => {
                self.open_project_file_in_work_panel(&project, rel_path, cx);
            }
            None => {}
        }
    }

    /// Reveals more unchanged context lines around `gap` in the open diff, if present.
    pub(super) fn reveal_diff_gap(&mut self, gap: usize, cx: &mut Context<Self>) {
        if let Some(DiffLoad::Ready { model, .. }) = self.source_control.diff.as_mut()
            && Rc::make_mut(model).reveal(gap)
        {
            cx.notify();
        }
    }

    /// Switches an oversized diff placeholder into ready view when the user asks to show it anyway.
    pub(super) fn show_large_diff_anyway(&mut self, cx: &mut Context<Self>) {
        if let Some(DiffLoad::Ready { status, .. }) = self.source_control.diff.as_mut() {
            *status = DiffStatus::Ready;
            cx.notify();
        }
    }

    /// Closes the file's diff and drops an answer that is still on its way.
    pub(super) fn close_file(&mut self, cx: &mut Context<Self>) {
        self.source_control.open = None;
        self.source_control.diff = None;
        self.source_control.images = None;
        self.source_control.diff_request += 1;
        cx.notify();
    }

    /// Opens the discard dialog for `paths`. Nothing is discarded until the dialog is confirmed.
    pub(super) fn open_discard(&mut self, targets: Vec<DiscardTarget>, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .source_control
            .workspace
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx))
        else {
            return;
        };
        if self.service.is_none() || self.source_control.discard.is_some() {
            return;
        }
        let id = self.source_control.next_id();
        self.source_control.discard = Some(DiscardFlow::new(id, workspace, targets));
        cx.notify();
    }

    /// The dialog's action: gives the waiver its stage asks for and sends the call. The answer is matched
    /// against this dialog, this call, and the workspace the call was sent in.
    pub(super) fn confirm_discard(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.service.clone() else {
            return;
        };
        let call = self.source_control.next_id();
        let Some(flow) = self.source_control.discard.as_mut() else {
            return;
        };
        let (flow_id, workspace) = (flow.id(), flow.workspace_id().to_owned());
        let Some(params) = flow.confirm(call) else {
            let plain = matches!(flow.stage(), DiscardStage::Refused { .. });
            if plain {
                self.close_discard(cx);
            }
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.git_discard(params).await.map(|_| ());
            this.update(cx, |shell, cx| {
                shell.finish_discard(flow_id, call, &workspace, result, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The discard call's answer. It applies only to the dialog that sent the call, and only while the
    /// panel still shows the workspace the call was sent in. Any other answer is dropped.
    fn finish_discard(
        &mut self,
        flow_id: u64,
        call: u64,
        workspace: &str,
        result: Result<(), Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self.source_control.discard.as_mut() else {
            cx.notify();
            return;
        };
        if flow.id() != flow_id || flow.workspace_id() != workspace {
            cx.notify();
            return;
        }
        if flow.answered(call, result) != Answer::Finished {
            cx.notify();
            return;
        }
        let discarded = self
            .source_control
            .open
            .as_ref()
            .is_some_and(|open| flow.paths().contains(&open.path));
        self.source_control.discard = None;
        if discarded {
            self.close_file(cx);
        } else {
            cx.notify();
        }
    }

    /// Ends the discard dialog because the panel moved to another workspace. A call already sent still
    /// runs, since the user confirmed it, but its answer is dropped: it cannot reshape a dialog that is
    /// open for another workspace.
    fn cancel_discard(&mut self) {
        self.source_control.discard = None;
    }

    pub(super) fn close_discard(&mut self, cx: &mut Context<Self>) {
        self.source_control.discard = None;
        cx.notify();
    }

    /// Asks the service again for a panel that could not read its changes.
    pub(super) fn retry_source_control(&mut self, cx: &mut Context<Self>) {
        let workspace = self
            .source_control
            .watching
            .clone()
            .or_else(|| self.project_sidebar_workspace(cx));
        if let (Some(handle), Some(workspace)) = (&self.service, workspace) {
            handle.git_unwatch(&workspace);
            handle.git_watch(&workspace);
            self.source_control.watching = Some(workspace);
        }
        cx.notify();
    }
}

fn ui_git_status(entry: &StatusEntry) -> Option<UiGitStatus> {
    if entry.untracked {
        return Some(UiGitStatus::Untracked);
    }
    let kind = entry.unstaged.or(entry.staged)?;
    Some(match kind {
        ChangeKind::Added => UiGitStatus::Added,
        ChangeKind::Deleted => UiGitStatus::Deleted,
        ChangeKind::Modified
        | ChangeKind::Renamed
        | ChangeKind::Copied
        | ChangeKind::TypeChanged
        | ChangeKind::Unknown => UiGitStatus::Modified,
    })
}

fn git_open_file_in_state(state: &StoreState, workspace: &str, path: &str) -> Option<OpenFile> {
    let status = state.git(workspace)?.status.as_ref()?.as_ref().ok()?;
    let entry = status.entries.iter().find(|entry| entry.path == path)?;
    if entry.conflict.is_some() {
        return None;
    }
    if let Some(kind) = entry.unstaged {
        return Some(OpenFile {
            path: entry.path.clone(),
            target: DiffTarget::Worktree,
            original_path: entry.original_path.clone(),
            kind,
        });
    }
    if entry.untracked {
        return Some(OpenFile {
            path: entry.path.clone(),
            target: DiffTarget::Worktree,
            original_path: entry.original_path.clone(),
            kind: ChangeKind::Added,
        });
    }
    let kind = entry.staged?;
    Some(OpenFile {
        path: entry.path.clone(),
        target: DiffTarget::Staged,
        original_path: entry.original_path.clone(),
        kind,
    })
}
