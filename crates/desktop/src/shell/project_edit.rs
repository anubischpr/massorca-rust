//! The "Edit project" modal: rename, icon picker (Lucide or PNG upload), local or paired-host
//! additional folders, per-project Marketplace component toggles, and Delete project.

use gpui::{
    AnyElement, App, AppContext, Context, Entity, Focusable, SharedString, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::projects::{ProjectComponentKind, ProjectFolder, ProjectIcon};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::dialog::{Dialog, DialogWidth};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::project_icon_popover::{ProjectIconChoice, ProjectIconControl};
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::switch::Switch;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{
    RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_CAPTION, TYPE_MONO, TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

use super::Shell;
use super::path_field::PickKind;
use super::project_icon::read_icon_file;
use super::project_mark::project_mark;
use super::workspace_dialog_views::flow_dialog;
use crate::model::project_edit::{ProjectComponentEntry, ProjectEditForm};
use crate::model::project_icon::ProjectGlyph;
use crate::model::workspace_flow::{DialogCopy, DialogKind};

/// The "Edit project" modal state held by [`Shell`].
#[derive(Debug)]
pub(super) struct ProjectEditDialog {
    pub form: ProjectEditForm,
    pub name: Entity<TextField>,
    pub folder_path: Entity<TextField>,
    pub folder_label: Entity<TextField>,
    pub host_select: Entity<SelectView>,
    pub host_options: Vec<Option<String>>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    /// Opens the "Edit project" modal for `project_id`, fetching folders and component overrides.
    pub(super) fn open_project_edit(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_edit.is_some() {
            return;
        }
        self.hide_browser_webviews_for_overlay();
        let (project, host_names, form) = {
            let store = self.store.read(cx);
            let state = store.state();
            let Some(project) = state.project(project_id).cloned() else {
                return;
            };
            let host_names: Vec<String> = state
                .hosts
                .iter()
                .map(|entry| entry.record.name.clone())
                .collect();
            let form = ProjectEditForm::new(&project, state);
            (project, host_names, form)
        };

        let name = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .label("Project name")
                .placeholder("Project name");
            field.set_text(&project.name, window, cx);
            field
        });
        let folder_path = cx.new(|cx| {
            TextField::new(cx)
                .label("Folder path")
                .placeholder("Path on selected host")
        });
        let folder_label = cx.new(|cx| {
            TextField::new(cx)
                .label("Label (optional)")
                .placeholder("Optional label")
        });

        let mut select_labels = vec!["This computer".to_owned()];
        let mut host_options = vec![None];
        for host in host_names {
            select_labels.push(host.clone());
            host_options.push(Some(host));
        }
        let host_select = cx.new(|cx| {
            SelectView::new(select_labels, cx)
                .label("Location")
                .selected(Some(0))
                .layer(OverlayLayer::Dialog)
        });

        let focus = name.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        let sub_name =
            cx.subscribe_in(
                &name,
                window,
                |shell, _, event: &TextFieldEvent, _, cx| match event {
                    TextFieldEvent::Changed => shell.sync_edit_project_fields(cx),
                    TextFieldEvent::Submitted => shell.submit_edit_project(cx),
                },
            );
        let sub_folder_path = cx.subscribe_in(
            &folder_path,
            window,
            |shell, _, event: &TextFieldEvent, _, cx| match event {
                TextFieldEvent::Changed => shell.sync_edit_project_fields(cx),
                TextFieldEvent::Submitted => shell.add_edit_project_folder(cx),
            },
        );
        let sub_folder_label = cx.subscribe_in(
            &folder_label,
            window,
            |shell, _, event: &TextFieldEvent, _, cx| {
                if matches!(event, TextFieldEvent::Changed) {
                    shell.sync_edit_project_fields(cx);
                }
            },
        );
        let sub_host = cx.subscribe_in(
            &host_select,
            window,
            |shell, _, event: &SelectEvent, _, cx| {
                let SelectEvent::Changed(index) = event;
                shell.select_edit_project_folder_host(*index, cx);
            },
        );

        self.project_edit = Some(ProjectEditDialog {
            form,
            name,
            folder_path,
            folder_label,
            host_select,
            host_options,
            _subscriptions: vec![sub_name, sub_folder_path, sub_folder_label, sub_host],
        });
        cx.notify();

        let Some(service) = self.service.clone() else {
            if let Some(dialog) = self.project_edit.as_mut() {
                dialog.form.folders_loading = false;
                dialog.form.components_loading = false;
            }
            return;
        };
        let project_for_folders = project.id.clone();
        let service_folders = service.clone();
        cx.spawn(async move |this, cx| {
            let result = service_folders
                .project_folders_list(project_for_folders.clone())
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_load_project_folders(&project_for_folders, result, cx);
            });
        })
        .detach();

        let project_for_components = project.id;
        cx.spawn(async move |this, cx| {
            let result = service
                .project_components_list(project_for_components.clone())
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_load_project_components(&project_for_components, result, cx);
            });
        })
        .detach();
    }

    fn sync_edit_project_fields(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        dialog.form.name = dialog.name.read(cx).text().to_owned();
        dialog.form.folder_path = dialog.folder_path.read(cx).text().to_owned();
        dialog.form.folder_label = dialog.folder_label.read(cx).text().to_owned();
        dialog.form.error = None;
        dialog.form.folder_error = None;
        cx.notify();
    }

    fn select_edit_project_folder_host(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        dialog.form.folder_host_id = dialog.host_options.get(index).cloned().flatten();
        dialog.form.folder_error = None;
        cx.notify();
    }

    fn finish_load_project_folders(
        &mut self,
        project_id: &str,
        result: Result<
            massorca_protocol::methods::projects::ProjectFolderList,
            crate::service::Refusal,
        >,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        if dialog.form.project_id != project_id {
            return;
        }
        match result {
            Ok(list) => dialog.form.apply_folders(list.folders),
            Err(refusal) => {
                dialog.form.folders_loading = false;
                dialog.form.folder_error = Some(refusal.message());
            }
        }
        cx.notify();
    }

    fn finish_load_project_components(
        &mut self,
        project_id: &str,
        result: Result<
            massorca_protocol::methods::projects::ProjectComponentOverrideList,
            crate::service::Refusal,
        >,
        cx: &mut Context<Self>,
    ) {
        let overrides = match result {
            Ok(list) => Some(list.overrides),
            Err(refusal) => {
                if let Some(dialog) = self.project_edit.as_mut()
                    && dialog.form.project_id == project_id
                {
                    dialog.form.components_loading = false;
                    dialog.form.component_error = Some(refusal.message());
                    cx.notify();
                }
                return;
            }
        };
        let state = self.store.read(cx).state().clone();
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        if dialog.form.project_id != project_id {
            return;
        }
        if let Some(overrides) = overrides {
            dialog.form.apply_overrides(&state, &overrides);
        }
        cx.notify();
    }

    pub(super) fn set_edit_project_icon_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = self.project_edit.as_mut() {
            dialog.form.set_icon_open(open);
            cx.notify();
        }
    }

    pub(super) fn choose_edit_project_icon(
        &mut self,
        choice: ProjectIconChoice,
        cx: &mut Context<Self>,
    ) {
        match choice {
            ProjectIconChoice::Lucide(name) => {
                if let Some(dialog) = self.project_edit.as_mut() {
                    dialog.form.choose_icon(Some(ProjectIcon::Lucide {
                        name: name.to_owned(),
                        color: None,
                    }));
                    cx.notify();
                }
            }
            ProjectIconChoice::Reset => {
                if let Some(dialog) = self.project_edit.as_mut() {
                    dialog.form.choose_icon(None);
                    cx.notify();
                }
            }
            ProjectIconChoice::Upload => self.upload_edit_project_icon(cx),
        }
    }

    fn upload_edit_project_icon(&self, cx: &mut Context<Self>) {
        let picked = self.path_picker.pick(PickKind::File, cx);
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else {
                return;
            };
            let outcome = read_icon_file(&path);
            let _ = this.update(cx, |shell, cx| {
                let Some(dialog) = shell.project_edit.as_mut() else {
                    return;
                };
                match outcome {
                    Ok(icon) => dialog.form.choose_icon(Some(icon)),
                    Err(reason) => dialog.form.refuse_icon(reason),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn browse_edit_project_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self
            .project_edit
            .as_ref()
            .filter(|d| d.form.folder_host_id.is_none())
            .map(|d| d.folder_path.clone())
        else {
            return;
        };
        self.browse_into(field, PickKind::Folder, window, cx);
    }

    pub(super) fn add_edit_project_folder(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some(dialog)) = (self.service.clone(), self.project_edit.as_mut())
        else {
            return;
        };
        let Some(params) = dialog.form.add_folder_params() else {
            return;
        };
        let project_id = dialog.form.project_id.clone();
        dialog.form.folder_busy = true;
        dialog.form.folder_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.project_folders_add(params).await;
            let _ = this.update(cx, |shell, cx| {
                let Some(dialog) = shell.project_edit.as_mut() else {
                    return;
                };
                if dialog.form.project_id != project_id {
                    return;
                }
                match result {
                    Ok(folder) => dialog.form.apply_folder_added(folder),
                    Err(refusal) => {
                        dialog.form.folder_busy = false;
                        dialog.form.folder_error = Some(refusal.message());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remove_edit_project_folder(&mut self, folder_id: String, cx: &mut Context<Self>) {
        let (Some(service), Some(dialog)) = (self.service.clone(), self.project_edit.as_mut())
        else {
            return;
        };
        if dialog.form.folder_busy {
            return;
        }
        let params = dialog.form.remove_folder_params(&folder_id);
        let project_id = dialog.form.project_id.clone();
        dialog.form.folder_busy = true;
        dialog.form.folder_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.project_folders_remove(params).await;
            let _ = this.update(cx, |shell, cx| {
                let Some(dialog) = shell.project_edit.as_mut() else {
                    return;
                };
                if dialog.form.project_id != project_id {
                    return;
                }
                match result {
                    Ok(list) => dialog.form.apply_folders(list.folders),
                    Err(refusal) => {
                        dialog.form.folder_busy = false;
                        dialog.form.folder_error = Some(refusal.message());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_edit_project_component(
        &mut self,
        kind: ProjectComponentKind,
        component_id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(service), Some(dialog)) = (self.service.clone(), self.project_edit.as_mut())
        else {
            return;
        };
        if dialog.form.component_busy.is_some() {
            return;
        }
        let params = dialog
            .form
            .set_component_params(kind, &component_id, enabled);
        let project_id = dialog.form.project_id.clone();
        dialog.form.component_busy = Some((kind, component_id));
        dialog.form.component_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.project_components_set(params).await;
            let _ = this.update(cx, |shell, cx| {
                let Some(dialog) = shell.project_edit.as_mut() else {
                    return;
                };
                if dialog.form.project_id != project_id {
                    return;
                }
                match result {
                    Ok(updated) => dialog.form.apply_component_override(&updated),
                    Err(refusal) => {
                        dialog.form.component_busy = None;
                        dialog.form.component_error = Some(refusal.message());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn submit_edit_project(&mut self, cx: &mut Context<Self>) {
        self.sync_edit_project_fields(cx);
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        let Some(params) = dialog.form.update_params() else {
            if dialog.form.can_submit() {
                self.project_edit = None;
                cx.notify();
            }
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        let project_id = dialog.form.project_id.clone();
        dialog.form.begin_save();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.update_project(params).await;
            let _ = this.update(cx, |shell, cx| {
                let Some(dialog) = shell.project_edit.as_mut() else {
                    return;
                };
                if dialog.form.project_id != project_id {
                    return;
                }
                match result {
                    Ok(updated) => {
                        dialog.form.finish_save_ok(&updated);
                        shell.project_edit = None;
                    }
                    Err(refusal) => dialog.form.finish_save_err(&refusal),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn close_edit_project(&mut self, cx: &mut Context<Self>) {
        if self
            .project_edit
            .as_ref()
            .is_some_and(|dialog| !dialog.form.busy)
        {
            self.project_edit = None;
            cx.notify();
        }
    }

    pub(super) fn delete_from_edit_project(&mut self, cx: &mut Context<Self>) {
        let Some(project_id) = self
            .project_edit
            .as_ref()
            .filter(|dialog| !dialog.form.busy)
            .map(|dialog| dialog.form.project_id.clone())
        else {
            return;
        };
        self.project_edit = None;
        self.open_project_remove(&project_id, cx);
    }
}

/// Renders the "Edit project" modal using [`flow_dialog`].
pub(super) fn edit_project_dialog(
    dialog: &ProjectEditDialog,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let (on_save, on_dismiss, on_delete) = (shell.clone(), shell.clone(), shell.clone());
    let copy = DialogCopy {
        kind: DialogKind::Confirm,
        title: format!("Edit {}", dialog.form.original_name),
        body:
            "Update project name, icon, attached folders, and per-project Marketplace components."
                .to_owned(),
        loss: Vec::new(),
        action: "Save",
    };
    let delete_button = Button::new("edit-project-delete", "Delete project")
        .variant(ButtonVariant::Ghost)
        .leading_icon(IconName::Trash2)
        .disabled(dialog.form.busy)
        .on_click(move |_, cx| {
            let _ = on_delete.update(cx, |shell, cx| shell.delete_from_edit_project(cx));
        });
    flow_dialog(
        "edit-project",
        copy,
        dialog.form.busy,
        dialog.form.error.as_deref(),
        cx,
        (
            move |_, cx| {
                let _ = on_save.update(cx, |shell, cx| shell.submit_edit_project(cx));
            },
            move |_, cx| {
                let _ = on_dismiss.update(cx, |shell, cx| shell.close_edit_project(cx));
            },
        ),
        Some(edit_project_body(dialog, shell, cx)),
    )
    .width(DialogWidth::Large)
    .closable()
    .action_disabled(!dialog.form.can_submit())
    .field(dialog.name.read(cx).focus_handle(cx))
    .leading(delete_button)
}

fn edit_project_body(
    dialog: &ProjectEditDialog,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let theme = *cx.theme();
    let form = &dialog.form;
    let current_icon = match &form.icon {
        Some(ProjectIcon::Lucide { name, .. }) => Some(name.clone()),
        _ => None,
    };
    let (on_icon_open, on_icon_choose) = (shell.clone(), shell.clone());
    let icon_control = ProjectIconControl::new(
        "edit-project-icon",
        project_mark(&ProjectGlyph::of(form.icon.as_ref())),
        form.icon_open,
        move |open, _, cx| {
            let _ = on_icon_open.update(cx, |shell, cx| shell.set_edit_project_icon_open(open, cx));
        },
        move |choice, _, cx| {
            let _ =
                on_icon_choose.update(cx, |shell, cx| shell.choose_edit_project_icon(choice, cx));
        },
    )
    .current(current_icon.as_deref())
    .refusal(form.icon_refusal.clone().map(SharedString::from))
    .reset_label("Reset to folder")
    .layer(OverlayLayer::Dialog);

    let identity_row = div()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(SPACE_3))
        .child(icon_control)
        .child(div().flex_1().min_w_0().child(dialog.name.clone()));

    let folders_section = folders_section(dialog, shell, &theme);
    let components_section = components_section(form, shell, &theme);

    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(identity_row)
        .child(folders_section)
        .child(components_section)
        .into_any_element()
}

fn folders_section(
    dialog: &ProjectEditDialog,
    shell: &WeakEntity<Shell>,
    theme: &massorca_ui::Theme,
) -> AnyElement {
    let form = &dialog.form;
    let (on_browse, on_add) = (shell.clone(), shell.clone());
    let local_selected = form.folder_host_id.is_none();

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(primary_folder_row(&form.project_path, theme));

    if form.folders_loading {
        list = list.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Loading attached folders…"),
        );
    } else {
        for folder in &form.folders {
            list = list.child(attached_folder_row(folder, form.folder_busy, shell, theme));
        }
    }

    let add_row = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(SPACE_2))
                .child(div().w(px(148.0)).child(dialog.host_select.clone()))
                .child(div().flex_1().min_w_0().child(dialog.folder_path.clone()))
                .when(local_selected, |row| {
                    row.child(
                        Button::new("edit-project-folder-browse", "Browse…")
                            .variant(ButtonVariant::Secondary)
                            .disabled(form.folder_busy)
                            .on_click(move |window, cx| {
                                let _ = on_browse.update(cx, |shell, cx| {
                                    shell.browse_edit_project_folder(window, cx);
                                });
                            }),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(SPACE_2))
                .child(div().flex_1().min_w_0().child(dialog.folder_label.clone()))
                .child(
                    Button::new("edit-project-folder-add", "Add folder")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Default)
                        .disabled(!form.can_add_folder())
                        .on_click(move |_, cx| {
                            let _ =
                                on_add.update(cx, |shell, cx| shell.add_edit_project_folder(cx));
                        }),
                ),
        );

    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(section_heading("PROJECT FOLDERS", theme))
        .child(list)
        .child(add_row);

    if let Some(error) = &form.folder_error {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.status.danger_fg)
                .child(error.clone()),
        );
    }

    section.into_any_element()
}

fn primary_folder_row(path: &str, theme: &massorca_ui::Theme) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .bg(theme.palette.surface.sunken)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TYPE_MONO)
                .text_color(theme.palette.text.secondary)
                .truncate()
                .child(path.to_owned()),
        )
        .child(Badge::text("Primary").tone(BadgeTone::Neutral))
        .into_any_element()
}

fn attached_folder_row(
    folder: &ProjectFolder,
    busy: bool,
    shell: &WeakEntity<Shell>,
    theme: &massorca_ui::Theme,
) -> AnyElement {
    let folder_id = folder.id.clone();
    let remove_shell = shell.clone();
    let host_label = folder
        .host_id
        .clone()
        .unwrap_or_else(|| "This computer".to_owned());
    let title = folder.label.as_deref().map_or_else(
        || folder.path.clone(),
        |label| format!("{label} — {}", folder.path),
    );
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .bg(theme.palette.surface.sunken)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TYPE_MONO)
                .text_color(theme.palette.text.primary)
                .truncate()
                .child(title),
        )
        .child(Badge::text(host_label).tone(BadgeTone::Neutral))
        .child(
            IconButton::new(
                SharedString::from(format!("edit-project-folder-remove-{}", folder.id)),
                IconName::Trash2,
                "Remove folder",
            )
            .size(ButtonSize::Compact)
            .disabled(busy)
            .on_click(move |_, cx| {
                let id = folder_id.clone();
                let _ = remove_shell.update(cx, |shell, cx| {
                    shell.remove_edit_project_folder(id, cx);
                });
            }),
        )
        .into_any_element()
}

fn components_section(
    form: &ProjectEditForm,
    shell: &WeakEntity<Shell>,
    theme: &massorca_ui::Theme,
) -> AnyElement {
    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(section_heading("MARKETPLACE COMPONENTS", theme));

    if form.components_loading {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Loading project overrides…"),
        );
    }

    if form.components.is_empty() {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("No installed plugins, MCP servers, skills, or agents found."),
        );
    } else {
        for (kind, heading) in [
            (ProjectComponentKind::Plugin, "Plugins"),
            (ProjectComponentKind::Mcp, "MCP servers"),
            (ProjectComponentKind::Skill, "Skills"),
            (ProjectComponentKind::Agent, "Agents"),
        ] {
            let group: Vec<&ProjectComponentEntry> = form
                .components
                .iter()
                .filter(|entry| entry.kind == kind)
                .collect();
            if group.is_empty() {
                continue;
            }
            let mut group_col = div().flex().flex_col().gap(px(SPACE_1)).child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.secondary)
                    .child(heading),
            );
            for entry in group {
                let busy = form
                    .component_busy
                    .as_ref()
                    .is_some_and(|(k, id)| *k == entry.kind && id == &entry.id);
                group_col = group_col.child(component_row(entry, busy, shell, theme));
            }
            section = section.child(group_col);
        }
    }

    if let Some(error) = &form.component_error {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.status.danger_fg)
                .child(error.clone()),
        );
    }

    section.into_any_element()
}

fn component_row(
    entry: &ProjectComponentEntry,
    busy: bool,
    shell: &WeakEntity<Shell>,
    theme: &massorca_ui::Theme,
) -> AnyElement {
    let kind = entry.kind;
    let component_id = entry.id.clone();
    let toggle_shell = shell.clone();
    let checked = entry.effective_enabled();
    let switch_id = SharedString::from(format!("edit-project-comp-{}-{}", kind.as_str(), entry.id));
    let subtitle = match (&entry.detail, entry.override_enabled) {
        (Some(detail), Some(ov)) => {
            format!("{detail} · override: {}", if ov { "on" } else { "off" })
        }
        (Some(detail), None) => detail.clone(),
        (None, Some(ov)) => format!("override: {}", if ov { "on" } else { "off" }),
        (None, None) => "inherited".to_owned(),
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .bg(theme.palette.surface.sunken)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(theme.palette.text.primary)
                        .truncate()
                        .child(entry.label.clone()),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(theme.palette.text.tertiary)
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            Switch::new(switch_id, checked)
                .accessible_name(entry.label.clone())
                .disabled(busy)
                .on_change(move |enabled, _, cx| {
                    let id = component_id.clone();
                    let _ = toggle_shell.update(cx, |shell, cx| {
                        shell.toggle_edit_project_component(kind, id, enabled, cx);
                    });
                }),
        )
        .into_any_element()
}

fn section_heading(label: &'static str, theme: &massorca_ui::Theme) -> AnyElement {
    div()
        .text_style(TYPE_OVERLINE)
        .text_color(theme.palette.text.secondary)
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{ClipboardItem, TestAppContext};
    use massorca_protocol::methods::projects::{
        ProjectComponentKind, ProjectComponentOverride, ProjectComponentOverrideList,
        ProjectFolder, ProjectFolderList, ProjectIcon,
    };

    use super::super::service_tests::{click, draw, rig};
    use super::super::workspace_dialogs::{MenuTarget, ProjectContextAction};
    use crate::service::Command;
    use crate::service::fixtures::project;

    #[gpui::test]
    fn sidebar_new_project_button_opens_add_project_dialog(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        click(cx, "icon-button:sidebar-new-project");
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                shell.dialogs.add_project.is_some(),
                "clicking + New Project opens Add a project"
            );
        });
    }

    #[gpui::test]
    fn project_context_new_session_preselects_the_project(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_context_menu("p1".to_owned(), window, cx);
        });
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            let open = shell.dialogs.menu.take().expect("project context menu");
            shell.menu_chosen_for_test(open.target, 0, window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        assert_eq!(
            rig.shell
                .read_with(cx, |shell, _| shell.home_project.clone()),
            Some(super::super::ProjectChoice::Project("p1".to_owned()))
        );
        assert!(
            cx.debug_bounds("home-start-column").is_some(),
            "the same create screen as + Create opens"
        );
    }

    #[gpui::test]
    fn project_context_menu_copies_name_opens_edit_and_opens_delete(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_context_menu("p1".to_owned(), window, cx);
        });
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let target = &shell
                .dialogs
                .menu
                .as_ref()
                .expect("project context menu open")
                .target;
            match target {
                MenuTarget::ProjectContext { id, name, rows, .. } => {
                    assert_eq!(id, "p1");
                    assert_eq!(name, "alpha");
                    assert_eq!(
                        rows,
                        &vec![
                            Some(ProjectContextAction::NewSession),
                            Some(ProjectContextAction::CopyName),
                            Some(ProjectContextAction::Edit),
                            Some(ProjectContextAction::ShowInExplorer),
                            None,
                            Some(ProjectContextAction::Delete),
                        ]
                    );
                }
                other => panic!("unexpected menu target: {other:?}"),
            }
        });

        // Choosing Copy name writes the project name to the clipboard.
        cx.write_to_clipboard(ClipboardItem::new_string("stale".to_owned()));
        rig.shell.update_in(cx, |shell, window, cx| {
            if let Some(open) = shell.dialogs.menu.take() {
                shell.menu_chosen_for_test(open.target, 1, window, cx);
            }
        });
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("alpha")
        );

        // Choosing Edit opens the Edit Project modal and sends folders.list + components.list.
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_context_menu("p1".to_owned(), window, cx);
        });
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            if let Some(open) = shell.dialogs.menu.take() {
                shell.menu_chosen_for_test(open.target, 2, window, cx);
            }
        });
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.project_edit.is_some(), "Edit Project modal is open");
        });

        // Answer the two initial loads from the scripted service.
        let mut saw_folders = false;
        let mut saw_components = false;
        while let Some(cmd) = rig.script.next() {
            match cmd {
                Command::ProjectFoldersList { project, reply } => {
                    assert_eq!(project, "p1");
                    let _ = reply.send(Ok(ProjectFolderList {
                        project: "p1".to_owned(),
                        folders: vec![ProjectFolder {
                            id: "f1".to_owned(),
                            project_id: "p1".to_owned(),
                            path: "/tmp/extra".to_owned(),
                            host_id: None,
                            label: Some("Extra".to_owned()),
                            added_at_ms: 1,
                        }],
                    }));
                    saw_folders = true;
                }
                Command::ProjectComponentsList { project, reply } => {
                    assert_eq!(project, "p1");
                    let _ = reply.send(Ok(ProjectComponentOverrideList {
                        project: "p1".to_owned(),
                        overrides: vec![ProjectComponentOverride {
                            project_id: "p1".to_owned(),
                            kind: ProjectComponentKind::Plugin,
                            component_id: "acme.demo".to_owned(),
                            enabled: false,
                            updated_at_ms: 1,
                        }],
                    }));
                    saw_components = true;
                }
                _ => {}
            }
            if saw_folders && saw_components {
                break;
            }
        }
        assert!(saw_folders && saw_components);
        cx.run_until_parked();
        draw(cx);

        // Choose a Lucide icon and rename, then save.
        click(cx, "project-icon-button");
        click(cx, "project-icon-cell-star");
        rig.shell.update_in(cx, |shell, window, cx| {
            let dialog = shell.project_edit.as_ref().expect("modal open");
            dialog
                .name
                .update(cx, |field, cx| field.set_text("beta", window, cx));
        });
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.submit_edit_project(cx);
        });
        cx.run_until_parked();
        let (params, reply) = loop {
            match rig.script.next() {
                Some(Command::UpdateProject { params, reply }) => break (params, reply),
                Some(_) => continue,
                None => panic!("expected Command::UpdateProject"),
            }
        };
        assert_eq!(params.project, "p1");
        assert_eq!(params.name.as_deref(), Some("beta"));
        assert_eq!(
            params.icon,
            Some(Some(ProjectIcon::Lucide {
                name: "star".to_owned(),
                color: None,
            }))
        );
        let _ = reply.send(Ok(project("p1", "beta")));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.project_edit.is_none(), "modal closes after save");
        });

        // Choosing Delete project from context menu opens Remove project confirm.
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_context_menu("p1".to_owned(), window, cx);
        });
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            if let Some(open) = shell.dialogs.menu.take() {
                shell.menu_chosen_for_test(open.target, 5, window, cx);
            }
        });
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                shell.project_remove.is_some(),
                "Delete project dialog opens"
            );
        });
    }
}
