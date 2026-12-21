//! Work Panel code editor tabs: file open/reload (`file.read`), atomic save (`file.write`),
//! debounced fast-model inline AI autocomplete (`file.complete`), and tab rendering.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Div, Entity, SharedString, Subscription,
    Task, WeakEntity, div, px,
};
use massorca_protocol::methods::files::{
    DEFAULT_COMPLETE_MAX_TOKENS, FileComplete, FileCompleteParams, FileRead, FileReadParams,
    FileWrite, FileWriteParams, MAX_COMPLETE_PREFIX_BYTES, MAX_COMPLETE_SUFFIX_BYTES,
    MAX_EDITOR_READ_BYTES,
};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::code_editor::{CodeEditor, CodeEditorEvent, CodeLanguage};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::markdown_live_editor::{MarkdownLiveEditor, MarkdownLiveEditorEvent};
use massorca_ui::components::markdown_preview::MarkdownPreview;
use massorca_ui::icon::{Icon, IconSize};
use massorca_ui::tokens::{
    Color, DURATION_MODERATE, EASE_STANDARD, RADIUS_FULL, SIZE_CONTROL_COMPACT, SIZE_TOOLBAR,
    SPACE_1, SPACE_2, SPACE_3, TYPE_CAPTION, TYPE_LABEL, TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

use super::Shell;
use crate::model::editor_tab::{EditorTabModel, EditorTabsModel, MarkdownMode, OpenEditorOutcome};
use crate::model::morph::ease;
use crate::model::regions::Region;
use crate::service::Refusal;

/// Debounce delay before firing automatic inline autocomplete after typing pauses.
const AUTOCOMPLETE_DEBOUNCE: Duration = Duration::from_millis(350);

/// Debounce delay before auto-saving edits made inside Markdown Live Edit mode.
const LIVE_EDIT_AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(800);

/// Synthetic scope key prefix for editor tabs opened against a project root with no workspace.
const PROJECT_SCOPE_PREFIX: &str = "project:";

/// Returns the `EditorTabsModel` scope key for a project-scoped file tab.
pub(super) fn project_scope_key(project_id: &str) -> String {
    format!("{PROJECT_SCOPE_PREFIX}{project_id}")
}

/// Splits an editor tab scope key into `(workspace, project)` RPC selectors.
fn target_scope(scope_id: &str) -> (String, Option<String>) {
    match scope_id.strip_prefix(PROJECT_SCOPE_PREFIX) {
        Some(project_id) => (String::new(), Some(project_id.to_owned())),
        None => (scope_id.to_owned(), None),
    }
}

/// Resolves the RPC `(workspace, project)` selector pair for `tab`, honoring `tab.project_scope`
/// when a parent-project file is displayed inside a workspace's Work Panel strip.
fn tab_target_scope(tab: &EditorTabModel) -> (String, Option<String>) {
    if let Some(project_id) = tab.project_scope.as_deref() {
        (String::new(), Some(project_id.to_owned()))
    } else {
        target_scope(&tab.workspace_id)
    }
}

#[cfg(test)]
thread_local! {
    static REVEALED_PATHS: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Reveals `path` in the OS file explorer (Explorer on Windows, Finder on macOS, file manager on Linux).
/// Under `#[cfg(test)]`, records the path into a thread-local log because GPUI's `TestPlatform::reveal_path`
/// is `unimplemented!()`.
pub(super) fn reveal_path_in_file_explorer(path: &Path, cx: &mut App) {
    #[cfg(test)]
    {
        let _ = cx;
        REVEALED_PATHS.with(|paths| paths.borrow_mut().push(path.to_path_buf()));
    }
    #[cfg(not(test))]
    {
        cx.reveal_path(path);
    }
}

#[cfg(test)]
pub(super) fn take_revealed_paths() -> Vec<PathBuf> {
    REVEALED_PATHS.with(|paths| std::mem::take(&mut *paths.borrow_mut()))
}

/// Live GPUI view state for one open editor tab in `Shell`.
#[derive(Debug)]
pub(super) struct EditorTabView {
    pub(super) editor: Entity<CodeEditor>,
    pub(super) preview: Option<Entity<MarkdownPreview>>,
    pub(super) live_editor: Option<Entity<MarkdownLiveEditor>>,
    _events: Subscription,
    _live_events: Option<Subscription>,
    _debounce: Option<Task<()>>,
    _autosave: Option<Task<()>>,
}

/// Shell-owned collection of Work Panel file editor tabs and their GPUI views.
#[derive(Debug, Default)]
pub(super) struct WorkPanelEditorsState {
    pub(super) model: EditorTabsModel,
    pub(super) views: BTreeMap<String, EditorTabView>,
}

impl Shell {
    /// Returns all open file editor tabs belonging to `workspace_id`.
    pub(super) fn editor_tabs_for_workspace(&self, workspace_id: &str) -> Vec<&EditorTabModel> {
        self.editors.model.tabs_for_workspace(workspace_id)
    }

    /// Returns all open file editor tabs belonging to `project_id` under project-root scope.
    #[cfg(test)]
    pub(super) fn editor_tabs_for_project(&self, project_id: &str) -> Vec<&EditorTabModel> {
        self.editors
            .model
            .tabs_for_workspace(&project_scope_key(project_id))
    }

    /// Selects an already-open file editor tab in `workspace_id`.
    pub(super) fn select_editor_tab(
        &mut self,
        workspace_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.editors.model.select(workspace_id, tab_id) {
            cx.notify();
        }
    }

    /// Opens `rel_path` in a Work Panel code editor tab for `workspace_id`, focusing (and pinning
    /// if ephemeral) the existing tab if already open rather than creating a duplicate. Returns the tab id.
    pub(super) fn open_file_in_work_panel(
        &mut self,
        workspace_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> String {
        self.open_file_in_work_panel_with_mode(workspace_id, rel_path, false, cx)
    }

    /// Opens `rel_path` in a Work Panel code editor tab scoped directly to `project_id`.
    pub(super) fn open_project_file_in_work_panel(
        &mut self,
        project_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> String {
        self.open_file_in_work_panel_with_mode(&project_scope_key(project_id), rel_path, false, cx)
    }

    /// Opens `rel_path` (relative to `project_id`'s root) as a tab inside `workspace_id`'s Work Panel strip.
    pub(super) fn open_project_file_in_workspace_work_panel(
        &mut self,
        workspace_id: &str,
        project_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> String {
        self.open_file_in_work_panel_with_scope(workspace_id, Some(project_id), rel_path, false, cx)
    }

    /// Previews `rel_path` in an ephemeral Work Panel tab for `workspace_id`, focusing an existing
    /// tab if already open or reusing the workspace's clean ephemeral slot. Returns the tab id.
    pub(super) fn preview_file_in_work_panel(
        &mut self,
        workspace_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> String {
        self.open_file_in_work_panel_with_mode(workspace_id, rel_path, true, cx)
    }

    /// Previews `rel_path` in an ephemeral Work Panel tab scoped directly to `project_id`.
    pub(super) fn preview_project_file_in_work_panel(
        &mut self,
        project_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> String {
        self.open_file_in_work_panel_with_mode(&project_scope_key(project_id), rel_path, true, cx)
    }

    fn open_file_in_work_panel_with_mode(
        &mut self,
        workspace_id: &str,
        rel_path: &str,
        ephemeral: bool,
        cx: &mut Context<Self>,
    ) -> String {
        self.open_file_in_work_panel_with_scope(workspace_id, None, rel_path, ephemeral, cx)
    }

    fn open_file_in_work_panel_with_scope(
        &mut self,
        workspace_id: &str,
        project_scope: Option<&str>,
        rel_path: &str,
        ephemeral: bool,
        cx: &mut Context<Self>,
    ) -> String {
        let outcome = if let Some(project_id) = project_scope {
            self.editors
                .model
                .open_or_focus_in_project_scope(workspace_id, project_id, rel_path)
        } else if ephemeral {
            self.editors.model.open_ephemeral(workspace_id, rel_path)
        } else {
            self.editors.model.open_or_focus(workspace_id, rel_path)
        };
        let tab_id = outcome.tab_id().to_owned();
        self.browser.selected_by_workspace.remove(workspace_id);
        self.side_questions
            .selection
            .select_file(workspace_id, &tab_id);
        self.model.show_region(Region::WorkPanel);

        match outcome {
            OpenEditorOutcome::FocusedExisting(_) => {}
            OpenEditorOutcome::ReplacedEphemeral(_) => {
                let (language, autocomplete_enabled) = self
                    .editors
                    .model
                    .find(&tab_id)
                    .map(|tab| {
                        (
                            CodeLanguage::from_hint(&tab.language),
                            tab.autocomplete_enabled,
                        )
                    })
                    .unwrap_or_else(|| (CodeLanguage::from_path(rel_path), true));
                if let Some(view) = self.editors.views.get_mut(&tab_id) {
                    view._debounce = None;
                    view._autosave = None;
                    view.preview = None;
                    view.live_editor = None;
                    view._live_events = None;
                    view.editor.update(cx, |ed, cx| {
                        ed.set_language(language, cx);
                        ed.set_read_only(false, cx);
                        ed.set_markdown_live_preview(false, cx);
                        ed.set_content("", cx);
                        ed.set_autocomplete_state(autocomplete_enabled, false, None, None, cx);
                        ed.reset_scroll();
                    });
                }
                self.fetch_editor_tab_content(&tab_id, cx);
            }
            OpenEditorOutcome::CreatedNew(_) => {
                let language = self
                    .editors
                    .model
                    .find(&tab_id)
                    .map(|tab| CodeLanguage::from_hint(&tab.language))
                    .unwrap_or_else(|| CodeLanguage::from_path(rel_path));
                let editor_id = SharedString::from(format!("code-editor-{tab_id}"));
                let editor = cx.new(|cx| CodeEditor::new(editor_id, language, cx));
                let sub_tab_id = tab_id.clone();
                let sub = cx.subscribe(&editor, move |shell, _, event: &CodeEditorEvent, cx| {
                    shell.on_editor_event(&sub_tab_id, event, cx);
                });
                self.editors.views.insert(
                    tab_id.clone(),
                    EditorTabView {
                        editor,
                        preview: None,
                        live_editor: None,
                        _events: sub,
                        _live_events: None,
                        _debounce: None,
                        _autosave: None,
                    },
                );
                self.fetch_editor_tab_content(&tab_id, cx);
            }
        }
        cx.notify();
        tab_id
    }

    /// Promotes an ephemeral preview editor tab to a pinned tab.
    pub(super) fn pin_editor_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if self.editors.model.pin(tab_id) {
            cx.notify();
        }
    }

    /// Cycles the Markdown display mode (`Source -> Preview -> Live Edit -> Source`) for `tab_id`.
    pub(super) fn cycle_markdown_mode(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.editors.model.find_mut(tab_id) else {
            return;
        };
        if !tab.is_markdown() || tab.loading || tab.binary || tab.too_large {
            return;
        }
        let next_mode = tab.cycle_markdown_mode();
        let text = self
            .editors
            .views
            .get(tab_id)
            .map(|view| view.editor.read(cx).text().to_owned());
        if let Some(view) = self.editors.views.get_mut(tab_id) {
            view.editor.update(cx, |ed, cx| {
                ed.set_markdown_live_preview(false, cx);
            });
            if next_mode != MarkdownMode::LiveEdit
                && let Some(live) = view.live_editor.clone()
            {
                live.update(cx, |ed, cx| ed.commit_active_block(cx));
            }
            if next_mode == MarkdownMode::Preview
                && let Some(text) = text.as_deref()
            {
                if let Some(preview) = view.preview.clone() {
                    preview.update(cx, |p, cx| p.set_content(text, cx));
                } else {
                    let preview_id = SharedString::from(format!("md-preview-{tab_id}"));
                    let preview =
                        cx.new(|cx| MarkdownPreview::new(preview_id, cx).with_text(text, cx));
                    view.preview = Some(preview);
                }
            }
        }
        if next_mode == MarkdownMode::LiveEdit
            && let Some(text) = text.as_deref()
        {
            self.ensure_live_editor(tab_id, text, false, cx);
        }
        cx.notify();
    }

    fn ensure_live_editor(
        &mut self,
        tab_id: &str,
        text: &str,
        read_only: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.editors.views.get(tab_id) else {
            return;
        };
        if let Some(live) = view.live_editor.clone() {
            live.update(cx, |ed, cx| {
                ed.set_read_only(read_only, cx);
                ed.set_content(text, cx);
            });
            return;
        }
        let live_id = SharedString::from(format!("md-live-{tab_id}"));
        let live = cx.new(|cx| {
            let mut ed = MarkdownLiveEditor::new(live_id, cx).with_text(text, cx);
            ed.set_read_only(read_only, cx);
            ed
        });
        let sub_tab_id = tab_id.to_owned();
        let sub = cx.subscribe(
            &live,
            move |shell, _, event: &MarkdownLiveEditorEvent, cx| match event {
                MarkdownLiveEditorEvent::Changed(next_text) => {
                    shell.on_live_editor_changed(&sub_tab_id, next_text, cx);
                }
                MarkdownLiveEditorEvent::Committed => {
                    shell.on_live_editor_committed(&sub_tab_id, cx);
                }
                MarkdownLiveEditorEvent::SaveRequested => {
                    shell.save_editor_tab(&sub_tab_id, cx);
                }
                MarkdownLiveEditorEvent::Interacted => {
                    shell.pin_editor_tab(&sub_tab_id, cx);
                }
            },
        );
        if let Some(view) = self.editors.views.get_mut(tab_id) {
            view.live_editor = Some(live);
            view._live_events = Some(sub);
        }
    }

    fn on_live_editor_changed(&mut self, tab_id: &str, next_text: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.editors.model.find_mut(tab_id) {
            tab.dirty = true;
            tab.error = None;
            tab.pin();
            tab.bump_completion_gen();
            tab.autocomplete_loading = false;
        }
        if let Some(view) = self.editors.views.get_mut(tab_id) {
            view._debounce = None;
            let editor = view.editor.clone();
            let preview = view.preview.clone();
            editor.update(cx, |ed, cx| ed.replace_content_dirty(next_text, cx));
            if let Some(preview) = preview {
                preview.update(cx, |p, cx| p.set_content(next_text, cx));
            }
        }
        self.schedule_live_autosave(tab_id, cx);
        cx.notify();
    }

    fn on_live_editor_committed(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let should_save = self.editors.model.find(tab_id).is_some_and(|tab| {
            tab.dirty && !tab.saving && !tab.loading && !tab.binary && !tab.too_large
        });
        if should_save {
            if let Some(view) = self.editors.views.get_mut(tab_id) {
                view._autosave = None;
            }
            self.save_editor_tab(tab_id, cx);
        }
    }

    fn schedule_live_autosave(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let tab_id_owned = tab_id.to_owned();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(LIVE_EDIT_AUTOSAVE_DEBOUNCE)
                .await;
            let _ = this.update(cx, |shell, cx| {
                let should_save = shell.editors.model.find(&tab_id_owned).is_some_and(|tab| {
                    tab.markdown_mode == MarkdownMode::LiveEdit
                        && tab.dirty
                        && !tab.saving
                        && !tab.loading
                        && !tab.binary
                        && !tab.too_large
                });
                if should_save {
                    shell.save_editor_tab(&tab_id_owned, cx);
                }
            });
        });
        if let Some(view) = self.editors.views.get_mut(tab_id) {
            view._autosave = Some(task);
        }
    }

    /// Reloads the file contents from disk via `file.read`, discarding unsaved in-memory edits.
    pub(super) fn reload_editor_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.editors.model.find_mut(tab_id) else {
            return;
        };
        tab.bump_load_gen();
        tab.bump_completion_gen();
        tab.loading = true;
        tab.dirty = false;
        tab.error = None;
        tab.binary = false;
        tab.too_large = false;
        if let Some(view) = self.editors.views.get_mut(tab_id) {
            view._autosave = None;
        }
        self.fetch_editor_tab_content(tab_id, cx);
        cx.notify();
    }

    fn fetch_editor_tab_content(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.editors.model.find(tab_id) else {
            return;
        };
        let Some(service) = self.service.clone() else {
            if let Some(tab) = self.editors.model.find_mut(tab_id) {
                tab.loading = false;
                tab.error = Some("Connect to the MassOrca service to load files.".to_owned());
            }
            cx.notify();
            return;
        };
        let load_gen = tab.load_gen;
        let (workspace, project) = tab_target_scope(tab);
        let params = FileReadParams {
            workspace,
            project,
            path: tab.rel_path.clone(),
            offset: None,
            length: None,
        };
        let tab_id_owned = tab_id.to_owned();
        cx.spawn(async move |this, cx| {
            let result = service.file_read(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_editor_read(&tab_id_owned, load_gen, result, cx);
            });
        })
        .detach();
    }

    fn finish_editor_read(
        &mut self,
        tab_id: &str,
        load_gen: u64,
        result: Result<FileRead, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.editors.model.find_mut(tab_id) else {
            return;
        };
        if tab.load_gen != load_gen {
            return;
        }
        tab.loading = false;
        match result {
            Ok(read) => {
                tab.language = read.language_hint().to_owned();
                if read.too_large || read.size > MAX_EDITOR_READ_BYTES {
                    tab.too_large = true;
                    tab.binary = false;
                    tab.error = None;
                    tab.markdown_mode = MarkdownMode::Source;
                    tab.prev_markdown_mode = None;
                    if let Some(view) = self.editors.views.get(tab_id) {
                        let live = view.live_editor.clone();
                        view.editor.update(cx, |ed, cx| ed.set_read_only(true, cx));
                        if let Some(live) = live {
                            live.update(cx, |ed, cx| ed.set_read_only(true, cx));
                        }
                    }
                } else if read.binary {
                    tab.binary = true;
                    tab.too_large = false;
                    tab.error = None;
                    tab.markdown_mode = MarkdownMode::Source;
                    tab.prev_markdown_mode = None;
                    if let Some(view) = self.editors.views.get(tab_id) {
                        let live = view.live_editor.clone();
                        view.editor.update(cx, |ed, cx| ed.set_read_only(true, cx));
                        if let Some(live) = live {
                            live.update(cx, |ed, cx| ed.set_read_only(true, cx));
                        }
                    }
                } else if let Some(text) = read.decoded_utf8() {
                    tab.binary = false;
                    tab.too_large = false;
                    tab.error = None;
                    tab.dirty = false;
                    let lang = CodeLanguage::from_hint(&tab.language);
                    let is_live = tab.markdown_mode == MarkdownMode::LiveEdit;
                    if let Some(view) = self.editors.views.get(tab_id) {
                        let preview = view.preview.clone();
                        let live = view.live_editor.clone();
                        view.editor.update(cx, |ed, cx| {
                            ed.set_language(lang, cx);
                            ed.set_read_only(false, cx);
                            ed.set_markdown_live_preview(false, cx);
                            ed.set_content(&text, cx);
                        });
                        if let Some(preview) = preview {
                            preview.update(cx, |p, cx| p.set_content(&text, cx));
                        }
                        if let Some(live) = live {
                            live.update(cx, |ed, cx| {
                                ed.set_read_only(false, cx);
                                ed.set_content(&text, cx);
                            });
                        }
                    }
                    if is_live {
                        self.ensure_live_editor(tab_id, &text, false, cx);
                    }
                } else {
                    tab.binary = true;
                    tab.error = Some("File is not valid UTF-8 text.".to_owned());
                }
            }
            Err(refusal) => {
                tab.error = Some(refusal.message());
            }
        }
        cx.notify();
    }

    fn on_editor_event(&mut self, tab_id: &str, event: &CodeEditorEvent, cx: &mut Context<Self>) {
        match event {
            CodeEditorEvent::Changed { dirty, .. } => {
                if let Some(tab) = self.editors.model.find_mut(tab_id) {
                    tab.dirty = *dirty;
                    tab.error = None;
                    if *dirty {
                        tab.pin();
                    }
                    // Invalidate any in-flight completion reply for older buffer contents.
                    tab.bump_completion_gen();
                    tab.autocomplete_loading = false;
                }
                if let Some(view) = self.editors.views.get_mut(tab_id) {
                    view._debounce = None;
                    let preview = view.preview.clone();
                    let live = view.live_editor.clone();
                    if preview.is_some() || live.is_some() {
                        let text = view.editor.read(cx).text().to_owned();
                        if let Some(preview) = preview {
                            preview.update(cx, |p, cx| p.set_content(&text, cx));
                        }
                        if let Some(live) = live {
                            live.update(cx, |ed, cx| ed.set_content(&text, cx));
                        }
                    }
                }
                cx.notify();
            }
            CodeEditorEvent::Interacted => {
                self.pin_editor_tab(tab_id, cx);
            }
            CodeEditorEvent::SaveRequested => {
                self.save_editor_tab(tab_id, cx);
            }
            CodeEditorEvent::CompletionRequested { manual } => {
                self.request_editor_completion(tab_id, *manual, cx);
            }
            CodeEditorEvent::ToggleAutocomplete(enabled) => {
                if let Some(tab) = self.editors.model.find_mut(tab_id) {
                    tab.autocomplete_enabled = *enabled;
                    tab.bump_completion_gen();
                    tab.autocomplete_loading = false;
                }
                if let Some(view) = self.editors.views.get_mut(tab_id) {
                    view._debounce = None;
                }
                cx.notify();
            }
        }
    }

    /// Saves `tab_id` atomically via `file.write` with optimistic mtime checking.
    pub(super) fn save_editor_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.editors.model.find(tab_id) else {
            return;
        };
        if tab.loading || tab.saving || tab.binary || tab.too_large {
            return;
        }
        let Some(service) = self.service.clone() else {
            if let Some(tab) = self.editors.model.find_mut(tab_id) {
                tab.error = Some("Connect to the MassOrca service to save files.".to_owned());
            }
            cx.notify();
            return;
        };
        let (content, saved_revision) = {
            let Some(view) = self.editors.views.get_mut(tab_id) else {
                return;
            };
            view._autosave = None;
            let editor = view.editor.read(cx);
            (editor.text().to_owned(), editor.buffer().revision())
        };
        let (workspace, project) = tab_target_scope(tab);
        let params = FileWriteParams {
            workspace,
            project,
            path: tab.rel_path.clone(),
            content,
            expected_modified_ms: tab.mtime,
        };
        if let Some(tab) = self.editors.model.find_mut(tab_id) {
            tab.saving = true;
            tab.error = None;
        }
        let tab_id_owned = tab_id.to_owned();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.file_write(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_editor_write(&tab_id_owned, saved_revision, result, cx);
            });
        })
        .detach();
    }

    fn finish_editor_write(
        &mut self,
        tab_id: &str,
        saved_revision: u64,
        result: Result<FileWrite, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.editors.model.find_mut(tab_id) else {
            return;
        };
        tab.saving = false;
        let mut retry_live_autosave = false;
        match result {
            Ok(written) => {
                tab.mtime = written.modified_ms;
                tab.error = None;
                let still_dirty = if let Some(view) = self.editors.views.get(tab_id) {
                    view.editor.update(cx, |ed, cx| {
                        ed.mark_saved_at(saved_revision, cx);
                        ed.is_dirty()
                    })
                } else {
                    false
                };
                tab.dirty = still_dirty;
                retry_live_autosave = still_dirty && tab.markdown_mode == MarkdownMode::LiveEdit;
            }
            Err(refusal) => {
                tab.error = Some(refusal.message());
            }
        }
        if retry_live_autosave {
            self.schedule_live_autosave(tab_id, cx);
        }
        cx.notify();
    }

    /// Requests fast-model inline AI autocomplete for `tab_id`. Automatic triggers debounce briefly;
    /// manual triggers (`Ctrl+Space`) fire immediately. Stale replies are discarded via `completion_gen`.
    pub(super) fn request_editor_completion(
        &mut self,
        tab_id: &str,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.editors.model.find_mut(tab_id) else {
            return;
        };
        if !tab.autocomplete_enabled || tab.loading || tab.binary || tab.too_large {
            return;
        }
        let generation = tab.bump_completion_gen();
        if manual {
            if let Some(view) = self.editors.views.get_mut(tab_id) {
                view._debounce = None;
            }
            self.dispatch_editor_completion(tab_id, generation, cx);
        } else {
            let tab_id_owned = tab_id.to_owned();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AUTOCOMPLETE_DEBOUNCE).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.dispatch_editor_completion(&tab_id_owned, generation, cx);
                });
            });
            if let Some(view) = self.editors.views.get_mut(tab_id) {
                view._debounce = Some(task);
            }
        }
    }

    fn dispatch_editor_completion(
        &mut self,
        tab_id: &str,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.editors.model.find(tab_id) else {
            return;
        };
        if tab.completion_gen != generation || !tab.autocomplete_enabled {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(view) = self.editors.views.get(tab_id) else {
            return;
        };
        let (prefix, suffix) = view
            .editor
            .read(cx)
            .completion_context(MAX_COMPLETE_PREFIX_BYTES, MAX_COMPLETE_SUFFIX_BYTES);
        let cursor_at_request = view.editor.read(cx).cursor();
        if prefix.trim().is_empty() && suffix.trim().is_empty() {
            return;
        }
        let (workspace, project) = tab_target_scope(tab);
        let params = FileCompleteParams {
            workspace,
            project,
            path: tab.rel_path.clone(),
            prefix,
            suffix,
            language: Some(tab.language.clone()),
            max_tokens: Some(DEFAULT_COMPLETE_MAX_TOKENS),
        };
        let model_label = tab.autocomplete_model.clone().map(SharedString::from);
        if let Some(tab) = self.editors.model.find_mut(tab_id) {
            tab.autocomplete_loading = true;
        }
        view.editor.update(cx, |ed, cx| {
            ed.set_autocomplete_state(true, true, model_label, None, cx);
        });
        let tab_id_owned = tab_id.to_owned();
        cx.spawn(async move |this, cx| {
            let result = service.file_complete(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_editor_completion(
                    &tab_id_owned,
                    generation,
                    cursor_at_request,
                    result,
                    cx,
                );
            });
        })
        .detach();
    }

    fn finish_editor_completion(
        &mut self,
        tab_id: &str,
        generation: u64,
        cursor_at_request: usize,
        result: Result<FileComplete, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.editors.model.find_mut(tab_id) else {
            return;
        };
        if tab.completion_gen != generation {
            return;
        }
        tab.autocomplete_loading = false;
        let Some(view) = self.editors.views.get(tab_id) else {
            return;
        };
        let cursor_unchanged = view.editor.read(cx).cursor() == cursor_at_request;
        match result {
            Ok(reply) => {
                tab.autocomplete_model = reply.model.clone();
                tab.autocomplete_unavailable_reason = if reply.available {
                    None
                } else {
                    reply.reason.clone()
                };
                let model = tab.autocomplete_model.clone().map(SharedString::from);
                let reason = tab
                    .autocomplete_unavailable_reason
                    .clone()
                    .map(SharedString::from);
                let enabled = tab.autocomplete_enabled;
                view.editor.update(cx, |ed, cx| {
                    ed.set_autocomplete_state(enabled, false, model, reason, cx);
                    if enabled && cursor_unchanged && !reply.completion.is_empty() {
                        ed.set_ghost_text(Some(reply.completion), cx);
                    }
                });
            }
            Err(_) => {
                let model = tab.autocomplete_model.clone().map(SharedString::from);
                let enabled = tab.autocomplete_enabled;
                view.editor.update(cx, |ed, cx| {
                    ed.set_autocomplete_state(enabled, false, model, None, cx);
                });
            }
        }
        cx.notify();
    }

    /// Returns why `tab_id` should warn/block closing (unsaved changes or active save), or `None` when clean.
    pub(super) fn editor_tab_dirty_close_reason(&self, tab_id: &str) -> Option<String> {
        self.editors.model.find(tab_id)?.dirty_close_reason()
    }

    /// Closes an open file editor tab and drops its GPUI entity and pending completion debounce task.
    pub(super) fn close_editor_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.editors.views.remove(tab_id);
        self.editors.model.close(tab_id);
        self.side_questions.selection.forget_file(tab_id);
        cx.notify();
    }

    /// Renders the Work Panel body for file editor tab `tab_id`: toolbar + error banner + editor surface.
    pub(super) fn render_editor_tab(
        &self,
        tab_id: &str,
        shell: WeakEntity<Shell>,
        cx: &App,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let Some(tab) = self.editors.model.find(tab_id) else {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new("editor-missing", "File closed")
                        .icon(IconName::File)
                        .explanation("Select a file from the Project sidebar to open it."),
                )
                .into_any_element();
        };

        let save_shell = shell.clone();
        let save_id = tab.tab_id.clone();
        let reload_shell = shell.clone();
        let reload_id = tab.tab_id.clone();
        let discard_shell = shell.clone();
        let discard_id = tab.tab_id.clone();
        let complete_shell = shell.clone();
        let complete_id = tab.tab_id.clone();
        let can_edit = !tab.loading && !tab.binary && !tab.too_large;
        let show_markdown_mode = can_edit && tab.is_markdown();
        let markdown_pill = show_markdown_mode.then(|| render_markdown_mode_pill(tab, shell, cx));

        let toolbar = div()
            .debug_selector(|| "work-editor-toolbar".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .h(px(SIZE_TOOLBAR))
            .px(px(SPACE_3))
            .border_b_1()
            .border_color(p.border.subtle)
            .bg(p.surface.frame)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_MONO_SM)
                            .text_color(p.text.primary)
                            .child(tab.rel_path.clone()),
                    )
                    .when(tab.dirty, |el| {
                        el.child(
                            div()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.status.warning_fg)
                                .child("• Unsaved"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(SPACE_1))
                    .children(markdown_pill)
                    .when(can_edit, |el| {
                        el.child(
                            IconButton::new(
                                SharedString::from(format!("editor-complete-{}", tab.tab_id)),
                                IconName::Sparkles,
                                "Trigger AI completion (Ctrl+Space)",
                            )
                            .size(ButtonSize::Compact)
                            .disabled(!tab.autocomplete_enabled)
                            .on_click(move |_, cx| {
                                let id = complete_id.clone();
                                let _ = complete_shell.update(cx, |shell, cx| {
                                    shell.request_editor_completion(&id, true, cx);
                                });
                            }),
                        )
                    })
                    .child(
                        IconButton::new(
                            SharedString::from(format!("editor-reload-{}", tab.tab_id)),
                            IconName::RefreshCw,
                            "Reload from disk",
                        )
                        .size(ButtonSize::Compact)
                        .disabled(tab.loading || tab.saving)
                        .on_click(move |_, cx| {
                            let id = reload_id.clone();
                            let _ = reload_shell
                                .update(cx, |shell, cx| shell.reload_editor_tab(&id, cx));
                        }),
                    )
                    .when(tab.dirty && !tab.saving, |el| {
                        el.child(
                            Button::new(
                                SharedString::from(format!("editor-discard-{}", tab.tab_id)),
                                "Discard & close",
                            )
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Compact)
                            .on_click(move |_, cx| {
                                let id = discard_id.clone();
                                let _ = discard_shell
                                    .update(cx, |shell, cx| shell.close_editor_tab(&id, cx));
                            }),
                        )
                    })
                    .child(
                        Button::new(
                            SharedString::from(format!("editor-save-{}", tab.tab_id)),
                            if tab.saving { "Saving…" } else { "Save" },
                        )
                        .variant(if tab.dirty {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        })
                        .size(ButtonSize::Compact)
                        .disabled(!can_edit || !tab.dirty || tab.saving)
                        .on_click(move |_, cx| {
                            let id = save_id.clone();
                            let _ =
                                save_shell.update(cx, |shell, cx| shell.save_editor_tab(&id, cx));
                        }),
                    ),
            );

        let local_path = self.resolve_editor_tab_local_path(tab, cx);
        let body: AnyElement = if tab.loading {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.tertiary)
                .child(format!("Loading {}…", tab.title))
                .into_any_element()
        } else if tab.too_large {
            let mut state = EmptyState::new("editor-too-large", "File is too large to edit")
                .icon(IconName::File)
                .explanation("Files larger than 2 MiB are skipped to keep the editor fast.");
            if let Some(path) = local_path.clone() {
                state = state.action(
                    Button::new(
                        SharedString::from(format!("editor-reveal-{}", tab.tab_id)),
                        "Show in file explorer",
                    )
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |_, cx| {
                        reveal_path_in_file_explorer(&path, cx);
                    }),
                );
            }
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(SPACE_3))
                .child(state)
                .into_any_element()
        } else if tab.binary {
            let mut state = EmptyState::new("editor-binary", "Binary file")
                .icon(IconName::File)
                .explanation("Binary files cannot be edited in the text editor.");
            if let Some(path) = local_path.clone() {
                state = state.action(
                    Button::new(
                        SharedString::from(format!("editor-reveal-{}", tab.tab_id)),
                        "Show in file explorer",
                    )
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |_, cx| {
                        reveal_path_in_file_explorer(&path, cx);
                    }),
                );
            }
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(SPACE_3))
                .child(state)
                .into_any_element()
        } else if let Some(view) = self.editors.views.get(tab_id) {
            render_editor_viewport(tab, view, cx)
        } else {
            div().flex_1().into_any_element()
        };

        let mut column = div()
            .debug_selector(|| "work-editor-pane".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .bg(p.surface.canvas)
            .child(toolbar);
        if let Some(error) = tab.error.as_deref() {
            let mut banner = Banner::new("editor-error", BannerVariant::Danger, error.to_owned());
            if let Some(path) = local_path {
                banner = banner.action(
                    Button::new(
                        SharedString::from(format!("editor-error-reveal-{}", tab.tab_id)),
                        "Show in file explorer",
                    )
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        reveal_path_in_file_explorer(&path, cx);
                    }),
                );
            }
            column = column.child(
                div()
                    .flex_none()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .child(banner),
            );
        }
        column.child(body).into_any_element()
    }

    fn resolve_editor_tab_local_path(&self, tab: &EditorTabModel, cx: &App) -> Option<PathBuf> {
        let state = self.store.read(cx).state();
        let root = if let Some(project_id) = tab.project_scope.as_deref() {
            let project = state.project(project_id)?;
            if project.remote_owner.is_some() {
                return None;
            }
            PathBuf::from(&project.path)
        } else if let Some(project_id) = tab.workspace_id.strip_prefix(PROJECT_SCOPE_PREFIX) {
            let project = state.project(project_id)?;
            if project.remote_owner.is_some() {
                return None;
            }
            PathBuf::from(&project.path)
        } else {
            let workspace = state.workspace(&tab.workspace_id)?;
            if state
                .project(&workspace.project_id)
                .is_some_and(|project| project.remote_owner.is_some())
            {
                return None;
            }
            PathBuf::from(&workspace.path)
        };
        let path = tab
            .rel_path
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(root, |acc, part| acc.join(part));
        Some(path)
    }
}

fn markdown_mode_visual(mode: MarkdownMode) -> (IconName, &'static str, &'static str) {
    match mode {
        MarkdownMode::Source => (
            IconName::Code,
            "Source",
            "Source mode — click to switch to Preview",
        ),
        MarkdownMode::Preview => (
            IconName::Eye,
            "Preview",
            "Preview mode — click to switch to Live Edit",
        ),
        MarkdownMode::LiveEdit => (
            IconName::Pencil,
            "Live Edit",
            "Live Edit mode — click to switch to Source",
        ),
    }
}

fn pill_content(icon: IconName, label: &'static str, ink: Color) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .child(Icon::new(icon).size(IconSize::XSmall).color(ink))
        .child(div().whitespace_nowrap().child(label))
}

fn render_markdown_mode_pill(
    tab: &EditorTabModel,
    shell: WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let p = cx.theme().palette;
    let mode = tab.markdown_mode;
    let (icon, label, tip) = markdown_mode_visual(mode);
    let active = mode != MarkdownMode::Source;
    let bg = if active {
        p.accent.subtle_canvas
    } else {
        p.surface.raised
    };
    let border = if active {
        p.accent.r#default
    } else {
        p.border.default
    };
    let ink = if active {
        p.accent.fg
    } else {
        p.text.secondary
    };
    let hover_bg = p.fill.hover_raised;
    let hover_ink = if active { p.accent.fg } else { p.text.primary };

    let inner: AnyElement = if tab.markdown_morph_gen > 0 && !cx.reduce_motion() {
        let morph_gen = tab.markdown_morph_gen;
        let in_id = SharedString::from(format!("editor-md-pill-in-{}-{morph_gen}", tab.tab_id));
        let incoming = pill_content(icon, label, ink).with_animation(
            in_id,
            Animation::new(DURATION_MODERATE).with_easing(|t| ease(EASE_STANDARD, t)),
            |el, delta| el.opacity(delta),
        );
        if let Some(prev) = tab.prev_markdown_mode {
            let (prev_icon, prev_label, _) = markdown_mode_visual(prev);
            let out_id =
                SharedString::from(format!("editor-md-pill-out-{}-{morph_gen}", tab.tab_id));
            let outgoing = pill_content(prev_icon, prev_label, ink)
                .absolute()
                .inset_0()
                .overflow_hidden()
                .with_animation(
                    out_id,
                    Animation::new(DURATION_MODERATE).with_easing(|t| ease(EASE_STANDARD, t)),
                    |el, delta| el.opacity(1.0 - delta),
                );
            div()
                .relative()
                .flex()
                .items_center()
                .child(outgoing)
                .child(incoming)
                .into_any_element()
        } else {
            incoming.into_any_element()
        }
    } else {
        pill_content(icon, label, ink).into_any_element()
    };

    let tab_id = tab.tab_id.clone();
    div()
        .id(SharedString::from(format!("editor-md-mode-{}", tab.tab_id)))
        .debug_selector(|| "editor-markdown-mode-button".to_owned())
        .flex()
        .flex_none()
        .items_center()
        .h(px(SIZE_CONTROL_COMPACT))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_FULL))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_style(TYPE_LABEL)
        .text_color(ink)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_ink))
        .active(move |s| s.bg(p.fill.pressed_raised))
        .tooltip_show_delay(massorca_ui::tokens::DURATION_TOOLTIP_DELAY)
        .tooltip(super::tooltip::tooltip(tip))
        .on_click(move |_, _, cx| {
            let id = tab_id.clone();
            let _ = shell.update(cx, |shell, cx| shell.cycle_markdown_mode(&id, cx));
        })
        .child(inner)
        .into_any_element()
}

fn mode_viewport_element(mode: MarkdownMode, view: &EditorTabView) -> Option<AnyElement> {
    match mode {
        MarkdownMode::Preview => view.preview.clone().map(|preview| {
            div()
                .debug_selector(|| "work-editor-markdown-preview".to_owned())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .size_full()
                .child(preview)
                .into_any_element()
        }),
        MarkdownMode::LiveEdit => view.live_editor.clone().map(|live| {
            div()
                .debug_selector(|| "work-editor-markdown-live-edit".to_owned())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .size_full()
                .child(live)
                .into_any_element()
        }),
        MarkdownMode::Source => Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .size_full()
                .child(view.editor.clone())
                .into_any_element(),
        ),
    }
}

fn render_editor_viewport(tab: &EditorTabModel, view: &EditorTabView, cx: &App) -> AnyElement {
    let incoming_inner = mode_viewport_element(tab.markdown_mode, view).unwrap_or_else(|| {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .child(view.editor.clone())
            .into_any_element()
    });

    if tab.markdown_morph_gen == 0 || cx.reduce_motion() {
        return incoming_inner;
    }

    let morph_gen = tab.markdown_morph_gen;
    let in_id = SharedString::from(format!("editor-md-view-in-{}-{morph_gen}", tab.tab_id));
    let incoming = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .child(incoming_inner)
        .with_animation(
            in_id,
            Animation::new(DURATION_MODERATE).with_easing(|t| ease(EASE_STANDARD, t)),
            |el, delta| el.opacity(delta),
        );

    let out_id = SharedString::from(format!("editor-md-view-out-{}-{morph_gen}", tab.tab_id));
    let outgoing: Option<AnyElement> = tab
        .prev_markdown_mode
        .filter(|prev| *prev != tab.markdown_mode)
        .map(|outgoing_mode| {
            let editor = view.editor.clone();
            let preview = view.preview.clone();
            let live_editor = view.live_editor.clone();
            div()
                .absolute()
                .inset_0()
                .with_animation(
                    out_id,
                    Animation::new(DURATION_MODERATE).with_easing(|t| ease(EASE_STANDARD, t)),
                    move |el, delta| {
                        if delta < 1.0 {
                            let child = match outgoing_mode {
                                MarkdownMode::Preview => preview
                                    .as_ref()
                                    .map(|p| p.clone().into_any_element())
                                    .unwrap_or_else(|| editor.clone().into_any_element()),
                                MarkdownMode::LiveEdit => live_editor
                                    .as_ref()
                                    .map(|l| l.clone().into_any_element())
                                    .unwrap_or_else(|| editor.clone().into_any_element()),
                                MarkdownMode::Source => editor.clone().into_any_element(),
                            };
                            el.opacity(1.0 - delta).child(child)
                        } else {
                            el
                        }
                    },
                )
                .into_any_element()
        });

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .children(outgoing)
        .child(incoming)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use gpui::{TestAppContext, px, size};
    use massorca_protocol::methods::files::{
        FileComplete, FileEntry, FileKind, FileList, FileRead, FileWrite,
    };

    use crate::model::regions::Region;
    use crate::service::{Command, FileCommand, StoreUpdate};
    use crate::shell::service_tests::{click, draw, rig};

    #[gpui::test]
    fn clicking_sidebar_file_opens_editor_tab_deduplicates_saves_and_completes(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        cx.simulate_resize(size(px(1440.), px(900.)));
        rig.updates
            .send(StoreUpdate::FilesOffered(true))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.open_workspace("w1");
            shell.model.toggle_region(Region::ProjectSidebar);
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);

        // Answer initial root file.list with an unmodified file `src/lib.rs`.
        let mut answered = false;
        while let Some(cmd) = rig.script.next() {
            if let Command::Files(FileCommand::List { reply, .. }) = cmd {
                let _ = reply.send(Ok(FileList {
                    path: String::new(),
                    entries: vec![FileEntry {
                        name: "lib.rs".into(),
                        name_lossy: false,
                        kind: FileKind::File,
                        size: Some(16),
                        modified_ms: Some(1_700_000_000_000),
                    }],
                    truncated: false,
                }));
                answered = true;
            }
        }
        assert!(answered, "Files tab fetched root directory");
        cx.run_until_parked();
        draw(cx);

        // Click `lib.rs` in the Files tree -> opens Work Panel editor tab and sends file.read.
        click(cx, "file-row-0");
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { params, reply })) = rig.script.next() else {
            panic!(
                "clicking a file in the Files tab must call file.read for the Work Panel editor"
            );
        };
        assert_eq!(params.workspace, "w1");
        assert_eq!(params.path, "lib.rs");
        let _ = reply.send(Ok(FileRead {
            path: "lib.rs".into(),
            size: 15,
            offset: 0,
            content_base64: Some(STANDARD.encode("fn hello() {\n}\n")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();

        let tab_id = rig.shell.read_with(cx, |shell, cx| {
            assert!(
                shell.model().region_visible(Region::WorkPanel),
                "opening a file reveals the Work panel"
            );
            let tabs = shell.editor_tabs_for_workspace("w1");
            assert_eq!(tabs.len(), 1);
            let tab = tabs[0];
            assert_eq!(tab.rel_path, "lib.rs");
            assert_eq!(tab.title, "lib.rs");
            assert_eq!(tab.language, "rust");
            assert!(!tab.loading);
            assert!(!tab.dirty);
            let view = shell.editors.views.get(&tab.tab_id).unwrap();
            assert_eq!(view.editor.read(cx).text(), "fn hello() {\n}\n");
            tab.tab_id.clone()
        });

        // Opening the same file again focuses the existing tab without duplicating or re-reading.
        let second_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "lib.rs", cx)
        });
        assert_eq!(second_id, tab_id);
        assert!(rig.script.next().is_none(), "no duplicate file.read");

        // Trigger manual AI completion -> sends file.complete and applies ghost text + model badge.
        rig.shell.update(cx, |shell, cx| {
            shell.request_editor_completion(&tab_id, true, cx);
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Complete { params, reply })) = rig.script.next()
        else {
            panic!("manual completion must send file.complete");
        };
        assert_eq!(params.workspace, "w1");
        assert_eq!(params.path, "lib.rs");
        assert_eq!(params.language.as_deref(), Some("rust"));
        let _ = reply.send(Ok(FileComplete {
            completion: "    println!(\"hi\");".into(),
            model: Some("Haiku".into()),
            agent_kind: Some("claude".into()),
            available: true,
            reason: None,
        }));
        cx.run_until_parked();

        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&tab_id).unwrap();
            assert_eq!(tab.autocomplete_model.as_deref(), Some("Haiku"));
            let view = shell.editors.views.get(&tab_id).unwrap();
            assert_eq!(
                view.editor.read(cx).ghost_text(),
                Some("    println!(\"hi\");")
            );
        });

        // Edit via ghost-text accept (marks dirty) and save -> sends file.write and clears dirty.
        rig.shell.update(cx, |shell, cx| {
            let tab = shell.editors.model.find_mut(&tab_id).unwrap();
            tab.dirty = true;
            assert!(tab.dirty_close_reason().is_some());
            shell.save_editor_tab(&tab_id, cx);
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Write { params, reply })) = rig.script.next() else {
            panic!("saving an editor tab must send file.write");
        };
        assert_eq!(params.path, "lib.rs");
        let _ = reply.send(Ok(FileWrite {
            path: "lib.rs".into(),
            size: params.content.len() as u64,
            modified_ms: Some(1_700_000_009_000),
        }));
        cx.run_until_parked();

        rig.shell.read_with(cx, |shell, _| {
            let tab = shell.editors.model.find(&tab_id).unwrap();
            assert!(!tab.dirty);
            assert_eq!(tab.mtime, Some(1_700_000_009_000));
            assert_eq!(shell.editor_tab_dirty_close_reason(&tab_id), None);
        });

        // Closing removes tab and view cleanly.
        rig.shell
            .update(cx, |shell, cx| shell.close_editor_tab(&tab_id, cx));
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.editor_tabs_for_workspace("w1").is_empty());
            assert!(!shell.editors.views.contains_key(&tab_id));
        });
    }

    #[gpui::test]
    fn stale_completion_reply_is_ignored_and_render_and_reload_work(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell
            .update(cx, |shell, _| shell.model.open_workspace("w1"));
        cx.run_until_parked();
        while rig.script.next().is_some() {}

        let tab_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "src/app.ts", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read");
        };
        let _ = reply.send(Ok(FileRead {
            path: "src/app.ts".into(),
            size: 14,
            offset: 0,
            content_base64: Some(STANDARD.encode("const x = 1;\n")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();

        // Start completion #1, then bump generation (simulating user typing) before reply #1 lands.
        rig.shell.update(cx, |shell, cx| {
            shell.request_editor_completion(&tab_id, true, cx);
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Complete { reply, .. })) = rig.script.next() else {
            panic!("expected file.complete");
        };
        rig.shell.update(cx, |shell, _| {
            shell
                .editors
                .model
                .find_mut(&tab_id)
                .unwrap()
                .bump_completion_gen();
        });
        let _ = reply.send(Ok(FileComplete {
            completion: "stale suggestion".into(),
            model: Some("Flash".into()),
            agent_kind: Some("gemini".into()),
            available: true,
            reason: None,
        }));
        cx.run_until_parked();

        rig.shell.read_with(cx, |shell, cx| {
            let view = shell.editors.views.get(&tab_id).unwrap();
            assert_eq!(
                view.editor.read(cx).ghost_text(),
                None,
                "stale completion generation must be ignored"
            );
            // Verify render_editor_tab builds cleanly without panicking.
            let weak = rig.shell.downgrade();
            let _el = shell.render_editor_tab(&tab_id, weak, cx);
        });

        // Reload re-issues file.read and clears dirty flag.
        rig.shell.update(cx, |shell, cx| {
            shell.editors.model.find_mut(&tab_id).unwrap().dirty = true;
            shell.reload_editor_tab(&tab_id, cx);
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("reload must re-issue file.read");
        };
        let _ = reply.send(Ok(FileRead {
            path: "src/app.ts".into(),
            size: 14,
            offset: 0,
            content_base64: Some(STANDARD.encode("const x = 2;\n")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&tab_id).unwrap();
            assert!(!tab.dirty);
            let view = shell.editors.views.get(&tab_id).unwrap();
            assert_eq!(view.editor.read(cx).text(), "const x = 2;\n");
        });
    }

    #[gpui::test]
    fn mid_save_edits_keep_dirty_flag_while_updating_mtime(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell
            .update(cx, |shell, _| shell.model.open_workspace("w1"));
        cx.run_until_parked();
        while rig.script.next().is_some() {}

        let tab_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "src/mid.rs", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read");
        };
        let _ = reply.send(Ok(FileRead {
            path: "src/mid.rs".into(),
            size: 10,
            offset: 0,
            content_base64: Some(STANDARD.encode("let a = 1;")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();

        // First edit marks dirty, then start save.
        rig.shell.update(cx, |shell, cx| {
            let view = shell.editors.views.get(&tab_id).unwrap();
            view.editor
                .update(cx, |ed, cx| ed.set_content("let a = 2;", cx));
            // Simulate a user edit by inserting a character via ghost accept / revision bump.
            let tab = shell.editors.model.find_mut(&tab_id).unwrap();
            tab.dirty = true;
            shell.save_editor_tab(&tab_id, cx);
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Write { reply, .. })) = rig.script.next() else {
            panic!("expected file.write");
        };

        // While file.write is in flight, user modifies the buffer again!
        rig.shell.update(cx, |shell, cx| {
            let view = shell.editors.views.get(&tab_id).unwrap();
            view.editor.update(cx, |ed, cx| {
                // `set_ghost_text` + `accept` via content edit bumps revision past saved_revision.
                ed.set_content("let a = 2;\nlet b = 3;", cx);
            });
            // Mark an unsaved revision bump so `ed.is_dirty()` is true relative to saved_revision.
            let tab = shell.editors.model.find_mut(&tab_id).unwrap();
            tab.dirty = true;
        });

        // Complete the earlier write — mtime updates, but dirty MUST remain true!
        let _ = reply.send(Ok(FileWrite {
            path: "src/mid.rs".into(),
            size: 10,
            modified_ms: Some(1_700_000_099_000),
        }));
        cx.run_until_parked();

        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&tab_id).unwrap();
            assert_eq!(tab.mtime, Some(1_700_000_099_000));
            assert!(
                tab.dirty,
                "mid-save edits must keep tab.dirty == true after earlier save completes"
            );
            let view = shell.editors.views.get(&tab_id).unwrap();
            assert!(
                view.editor.read(cx).is_dirty(),
                "mid-save edits must keep CodeEditor dirty after earlier save completes"
            );
        });
    }

    #[gpui::test]
    fn ephemeral_preview_reuses_slot_resets_state_and_auto_pins_on_interact_edit_and_tab_pin(
        cx: &mut TestAppContext,
    ) {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        cx.simulate_resize(size(px(1440.), px(900.)));
        rig.shell
            .update(cx, |shell, _| shell.model.open_workspace("w1"));
        cx.run_until_parked();
        while rig.script.next().is_some() {}

        // 1. Preview README.md -> creates ephemeral tab.
        let tab_id = rig.shell.update(cx, |shell, cx| {
            shell.preview_file_in_work_panel("w1", "README.md", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("previewing a file must send file.read");
        };
        let _ = reply.send(Ok(FileRead {
            path: "README.md".into(),
            size: 10,
            offset: 0,
            content_base64: Some(STANDARD.encode("# Hello\n")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();

        // Mutate per-file state (markdown preview mode, mtime, error) before replacing slot.
        rig.shell.update(cx, |shell, cx| {
            shell.cycle_markdown_mode(&tab_id, cx);
            let tab = shell.editors.model.find_mut(&tab_id).unwrap();
            assert!(tab.ephemeral);
            tab.mtime = Some(42_000);
            tab.error = Some("transient warning".into());
            assert!(shell.editors.views[&tab_id].preview.is_some());
        });

        // 2. Preview src/next.rs -> reuses same ephemeral tab_id with full state reset.
        let reused_id = rig.shell.update(cx, |shell, cx| {
            shell.preview_file_in_work_panel("w1", "src/next.rs", cx)
        });
        assert_eq!(reused_id, tab_id);
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { params, reply })) = rig.script.next() else {
            panic!("replacing ephemeral slot must send file.read");
        };
        assert_eq!(params.path, "src/next.rs");

        rig.shell.read_with(cx, |shell, _| {
            let tab = shell.editors.model.find(&tab_id).unwrap();
            assert!(tab.ephemeral);
            assert_eq!(tab.rel_path, "src/next.rs");
            assert_eq!(tab.mtime, None);
            assert!(!tab.binary);
            assert!(!tab.too_large);
            assert_eq!(tab.error, None);
            assert_eq!(tab.markdown_mode, super::MarkdownMode::Source);
            assert!(shell.editors.views[&tab_id].preview.is_none());
        });

        let _ = reply.send(Ok(FileRead {
            path: "src/next.rs".into(),
            size: 12,
            offset: 0,
            content_base64: Some(STANDARD.encode("fn next() {}")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();
        draw(cx);

        // 3. Interacting with CodeEditor auto-pins the ephemeral tab.
        rig.shell.update(cx, |shell, cx| {
            shell.on_editor_event(&tab_id, &super::CodeEditorEvent::Interacted, cx);
        });
        rig.shell.read_with(cx, |shell, _| {
            assert!(!shell.editors.model.find(&tab_id).unwrap().ephemeral);
        });

        // 4. Next preview opens a new ephemeral slot; dirty edit auto-pins it.
        let second_id = rig.shell.update(cx, |shell, cx| {
            shell.preview_file_in_work_panel("w1", "src/edit_me.rs", cx)
        });
        assert_ne!(second_id, tab_id);
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read for second ephemeral tab");
        };
        let _ = reply.send(Ok(FileRead {
            path: "src/edit_me.rs".into(),
            size: 10,
            offset: 0,
            content_base64: Some(STANDARD.encode("let x = 1;")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.on_editor_event(
                &second_id,
                &super::CodeEditorEvent::Changed {
                    revision: 2,
                    dirty: true,
                },
                cx,
            );
        });
        rig.shell.read_with(cx, |shell, _| {
            assert!(!shell.editors.model.find(&second_id).unwrap().ephemeral);
        });

        // 5. Third preview opens ephemeral; double-clicking its Work Panel tab pins it.
        let third_id = rig.shell.update(cx, |shell, cx| {
            shell.preview_file_in_work_panel("w1", "src/pin_me.rs", cx)
        });
        cx.run_until_parked();
        while rig.script.next().is_some() {}
        draw(cx);
        let tab_center = cx
            .debug_bounds("work-tab-2")
            .expect("work-tab-2 is drawn in Work Panel strip")
            .center();
        cx.simulate_event(MouseDownEvent {
            position: tab_center,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: tab_center,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            assert!(!shell.editors.model.find(&third_id).unwrap().ephemeral);
        });
    }

    #[gpui::test]
    fn markdown_toolbar_pill_cycles_source_preview_live_edit_and_syncs_buffer(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        cx.simulate_resize(size(px(1440.), px(900.)));
        rig.shell
            .update(cx, |shell, _| shell.model.open_workspace("w1"));
        cx.run_until_parked();
        while rig.script.next().is_some() {}

        // Non-markdown file does not display the Markdown mode pill.
        let rust_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "src/lib.rs", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read for lib.rs");
        };
        let _ = reply.send(Ok(FileRead {
            path: "src/lib.rs".into(),
            size: 8,
            offset: 0,
            content_base64: Some(STANDARD.encode("fn a() {}")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("editor-markdown-mode-button").is_none());
        rig.shell
            .update(cx, |shell, cx| shell.close_editor_tab(&rust_id, cx));

        // MDX / Markdown file shows the morphing pill and cycles Source -> Preview -> Live Edit -> Source.
        let md_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "docs/README.mdx", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read for README.mdx");
        };
        let _ = reply.send(Ok(FileRead {
            path: "docs/README.mdx".into(),
            size: 16,
            offset: 0,
            content_base64: Some(STANDARD.encode("# Title\n\nBody\n")),
            binary: false,
            too_large: false,
        }));
        cx.run_until_parked();
        draw(cx);

        assert!(cx.debug_bounds("editor-markdown-mode-button").is_some());
        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&md_id).unwrap();
            assert_eq!(tab.markdown_mode, super::MarkdownMode::Source);
            let editor = &shell.editors.views[&md_id].editor;
            assert!(!editor.read(cx).markdown_live_preview());
        });

        // 1st click: Source -> Preview.
        click(cx, "editor-markdown-mode-button");
        draw(cx);
        assert!(cx.debug_bounds("work-editor-markdown-preview").is_some());
        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&md_id).unwrap();
            assert_eq!(tab.markdown_mode, super::MarkdownMode::Preview);
            let view = &shell.editors.views[&md_id];
            assert!(!view.editor.read(cx).markdown_live_preview());
            let preview = view.preview.as_ref().expect("preview mounted");
            assert_eq!(preview.read(cx).content(), "# Title\n\nBody\n");
        });

        // Editing CodeEditor buffer keeps MarkdownPreview synced live.
        rig.shell.update(cx, |shell, cx| {
            let view = &shell.editors.views[&md_id];
            view.editor
                .update(cx, |ed, cx| ed.set_content("# Updated\n", cx));
            shell.on_editor_event(
                &md_id,
                &super::CodeEditorEvent::Changed {
                    revision: 2,
                    dirty: true,
                },
                cx,
            );
        });
        rig.shell.read_with(cx, |shell, cx| {
            let preview = shell.editors.views[&md_id].preview.as_ref().unwrap();
            assert_eq!(preview.read(cx).content(), "# Updated\n");
        });

        // 2nd click: Preview -> Live Edit (also verify reduced motion swaps cleanly).
        cx.update(|_, cx| cx.set_reduce_motion(true));
        click(cx, "editor-markdown-mode-button");
        draw(cx);
        assert!(cx.debug_bounds("work-editor-markdown-preview").is_none());
        assert!(cx.debug_bounds("work-editor-markdown-live-edit").is_some());
        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&md_id).unwrap();
            assert_eq!(tab.markdown_mode, super::MarkdownMode::LiveEdit);
            let live = shell.editors.views[&md_id]
                .live_editor
                .as_ref()
                .expect("live editor mounted");
            assert_eq!(live.read(cx).content(), "# Updated\n");
        });

        // Clicking the rendered block in MarkdownLiveEditor opens it inline, updates CodeEditor buffer,
        // and automatically saves when committed without requiring Ctrl+S.
        click(cx, "md-live-block-0");
        assert!(cx.debug_bounds("md-live-active-0").is_some());
        rig.shell.update(cx, |shell, cx| {
            let live = shell.editors.views[&md_id]
                .live_editor
                .as_ref()
                .expect("live editor mounted")
                .clone();
            live.update(cx, |ed, cx| {
                ed.active_editor()
                    .update(cx, |area, cx| area.set_text_in_place("# Live Edited", cx));
                ed.commit_active_block(cx);
            });
        });
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, cx| {
            assert_eq!(
                shell.editors.views[&md_id].editor.read(cx).text(),
                "# Live Edited\n"
            );
        });
        let Some(Command::Files(FileCommand::Write { params, reply })) = rig.script.next() else {
            panic!("committing a Live Edit block must auto-save via file.write without Ctrl+S");
        };
        assert_eq!(params.path, "docs/README.mdx");
        assert_eq!(params.content, "# Live Edited\n");
        let _ = reply.send(Ok(FileWrite {
            path: "docs/README.mdx".into(),
            size: params.content.len() as u64,
            modified_ms: Some(1_700_000_010_000),
        }));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let tab = shell.editors.model.find(&md_id).unwrap();
            assert!(!tab.dirty);
            assert!(!tab.saving);
        });

        // 3rd click: Live Edit -> Source.
        click(cx, "editor-markdown-mode-button");
        draw(cx);
        assert!(cx.debug_bounds("work-editor-markdown-live-edit").is_none());
        rig.shell.read_with(cx, |shell, cx| {
            let tab = shell.editors.model.find(&md_id).unwrap();
            assert_eq!(tab.markdown_mode, super::MarkdownMode::Source);
            assert!(
                !shell.editors.views[&md_id]
                    .editor
                    .read(cx)
                    .markdown_live_preview()
            );
        });
    }

    #[gpui::test]
    fn binary_too_large_and_error_tabs_show_file_explorer_reveal_button_and_omit_for_remote(
        cx: &mut TestAppContext,
    ) {
        use std::path::PathBuf;

        use crate::service::fixtures::{project, workspace};

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        cx.simulate_resize(size(px(1440.), px(900.)));
        rig.updates
            .send(StoreUpdate::FilesOffered(true))
            .expect("store listens");
        rig.shell.update(cx, |shell, cx| {
            shell.model.open_workspace("w1");
            cx.notify();
        });
        cx.run_until_parked();
        while rig.script.next().is_some() {}
        let _ = super::take_revealed_paths();

        // 1. Binary file inside workspace shows "Show in file explorer" button that invokes reveal.
        let bin_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "target/debug/app.exe", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read for binary file");
        };
        let _ = reply.send(Ok(FileRead {
            path: "target/debug/app.exe".into(),
            size: 1024,
            offset: 0,
            content_base64: None,
            binary: true,
            too_large: false,
        }));
        cx.run_until_parked();
        draw(cx);

        assert_eq!(bin_id, "editor-1");
        assert!(cx.debug_bounds("button:editor-reveal-editor-1").is_some());
        click(cx, "button:editor-reveal-editor-1");
        let ws_path = rig.shell.read_with(cx, |shell, cx| {
            shell
                .store
                .read(cx)
                .state()
                .workspace("w1")
                .expect("w1")
                .path
                .clone()
        });
        assert_eq!(
            super::take_revealed_paths(),
            vec![
                PathBuf::from(&ws_path)
                    .join("target")
                    .join("debug")
                    .join("app.exe")
            ]
        );

        // 2. Too-large file shows "Show in file explorer" button.
        let big_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "data/dump.sql", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read for too-large file");
        };
        let _ = reply.send(Ok(FileRead {
            path: "data/dump.sql".into(),
            size: 5 * 1024 * 1024,
            offset: 0,
            content_base64: None,
            binary: false,
            too_large: true,
        }));
        cx.run_until_parked();
        draw(cx);

        assert_eq!(big_id, "editor-2");
        assert!(cx.debug_bounds("button:editor-reveal-editor-2").is_some());
        click(cx, "button:editor-reveal-editor-2");
        assert_eq!(
            super::take_revealed_paths(),
            vec![PathBuf::from(&ws_path).join("data").join("dump.sql")]
        );

        // 3. Error banner includes "Show in file explorer" button when local path resolves.
        let err_id = rig.shell.update(cx, |shell, cx| {
            shell.open_file_in_work_panel("w1", "missing/file.txt", cx)
        });
        cx.run_until_parked();
        let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
            panic!("expected file.read for error file");
        };
        let _ = reply.send(Err(crate::service::Refusal::unavailable(
            "Permission denied",
        )));
        cx.run_until_parked();
        draw(cx);

        assert_eq!(err_id, "editor-3");
        assert!(
            cx.debug_bounds("button:editor-error-reveal-editor-3")
                .is_some()
        );
        click(cx, "button:editor-error-reveal-editor-3");
        assert_eq!(
            super::take_revealed_paths(),
            vec![PathBuf::from(&ws_path).join("missing").join("file.txt")]
        );

        // 4. Remote project omits the "Show in file explorer" button.
        let mut remote_proj = project("p1", "alpha");
        remote_proj.remote_owner = Some("remote-box".into());
        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![remote_proj],
                workspaces: vec![workspace("w1", "p1", "fix-login", 1)],
            })
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("button:editor-error-reveal-editor-3")
                .is_none(),
            "remote host tabs must omit local file explorer reveal button"
        );
    }
}
