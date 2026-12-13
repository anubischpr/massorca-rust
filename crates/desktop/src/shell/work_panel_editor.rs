//! Work Panel code editor tabs: file open/reload (`file.read`), atomic save (`file.write`),
//! debounced fast-model inline AI autocomplete (`file.complete`), and tab rendering.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, SharedString, Subscription, Task, WeakEntity, div, px,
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
use massorca_ui::tokens::{SIZE_TOOLBAR, SPACE_1, SPACE_2, SPACE_3, TYPE_CAPTION, TYPE_MONO_SM};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

use super::Shell;
use crate::model::editor_tab::{EditorTabModel, EditorTabsModel, OpenEditorOutcome};
use crate::model::regions::Region;
use crate::service::Refusal;

/// Debounce delay before firing automatic inline autocomplete after typing pauses.
const AUTOCOMPLETE_DEBOUNCE: Duration = Duration::from_millis(350);

/// Live GPUI view state for one open editor tab in `Shell`.
#[derive(Debug)]
pub(super) struct EditorTabView {
    pub(super) editor: Entity<CodeEditor>,
    _events: Subscription,
    _debounce: Option<Task<()>>,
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

    /// Opens `rel_path` in a Work Panel code editor tab for `workspace_id`, focusing the existing tab
    /// if the file is already open rather than creating a duplicate. Returns the tab id.
    pub(super) fn open_file_in_work_panel(
        &mut self,
        workspace_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> String {
        let outcome = self.editors.model.open_or_focus(workspace_id, rel_path);
        let tab_id = outcome.tab_id().to_owned();
        self.browser.selected_by_workspace.remove(workspace_id);
        self.side_questions
            .selection
            .select_file(workspace_id, &tab_id);
        self.model.show_region(Region::WorkPanel);

        if matches!(outcome, OpenEditorOutcome::CreatedNew(_)) {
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
                    _events: sub,
                    _debounce: None,
                },
            );
            self.fetch_editor_tab_content(&tab_id, cx);
        }
        cx.notify();
        tab_id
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
        let params = FileReadParams {
            workspace: tab.workspace_id.clone(),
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
                    if let Some(view) = self.editors.views.get(tab_id) {
                        view.editor.update(cx, |ed, cx| ed.set_read_only(true, cx));
                    }
                } else if read.binary {
                    tab.binary = true;
                    tab.too_large = false;
                    tab.error = None;
                    if let Some(view) = self.editors.views.get(tab_id) {
                        view.editor.update(cx, |ed, cx| ed.set_read_only(true, cx));
                    }
                } else if let Some(text) = read.decoded_utf8() {
                    tab.binary = false;
                    tab.too_large = false;
                    tab.error = None;
                    tab.dirty = false;
                    let lang = CodeLanguage::from_hint(&tab.language);
                    if let Some(view) = self.editors.views.get(tab_id) {
                        view.editor.update(cx, |ed, cx| {
                            ed.set_language(lang, cx);
                            ed.set_read_only(false, cx);
                            ed.set_content(&text, cx);
                        });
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
                    // Invalidate any in-flight completion reply for older buffer contents.
                    tab.bump_completion_gen();
                    tab.autocomplete_loading = false;
                }
                if let Some(view) = self.editors.views.get_mut(tab_id) {
                    view._debounce = None;
                }
                cx.notify();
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
        let Some(view) = self.editors.views.get(tab_id) else {
            return;
        };
        let (content, saved_revision) = {
            let editor = view.editor.read(cx);
            (editor.text().to_owned(), editor.buffer().revision())
        };
        let params = FileWriteParams {
            workspace: tab.workspace_id.clone(),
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
            }
            Err(refusal) => {
                tab.error = Some(refusal.message());
            }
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
        let params = FileCompleteParams {
            workspace: tab.workspace_id.clone(),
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
        let complete_shell = shell;
        let complete_id = tab.tab_id.clone();
        let can_edit = !tab.loading && !tab.binary && !tab.too_large;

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
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(SPACE_3))
                .child(
                    EmptyState::new("editor-too-large", "File is too large to edit")
                        .icon(IconName::File)
                        .explanation(
                            "Files larger than 2 MiB are skipped to keep the editor fast.",
                        ),
                )
                .into_any_element()
        } else if tab.binary {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(SPACE_3))
                .child(
                    EmptyState::new("editor-binary", "Binary file")
                        .icon(IconName::File)
                        .explanation("Binary files cannot be edited in the text editor."),
                )
                .into_any_element()
        } else if let Some(view) = self.editors.views.get(tab_id) {
            view.editor.clone().into_any_element()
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
            column = column.child(div().flex_none().px(px(SPACE_3)).py(px(SPACE_2)).child(
                Banner::new("editor-error", BannerVariant::Danger, error.to_owned()),
            ));
        }
        column.child(body).into_any_element()
    }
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
}
