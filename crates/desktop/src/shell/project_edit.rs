//! The "Edit project" modal: rename, icon picker (Lucide or PNG upload), local or paired-host
//! additional folders, the per-project GitHub account, per-project Marketplace component
//! toggles, and Delete project.

use gpui::{
    AnyElement, App, AppContext, Context, Entity, Focusable, SharedString, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::hosted_review::HostedReviewSignedIn;
use massorca_protocol::methods::hosted_services::{GhAccount, GhAccountsStatus};
use massorca_protocol::methods::projects::{
    GithubAccountRef, ProjectComponentKind, ProjectFolder, ProjectGithubAccount,
    ProjectGithubAccountSetParams, ProjectIcon,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::dialog::{Dialog, DialogWidth};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::picker::{
    PickerEvent, PickerItem, PickerState, PickerStatus, PickerView,
};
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
use super::workspace_dialogs::next_dialog_instance;
use crate::model::project_edit::{ProjectComponentEntry, ProjectEditForm};
use crate::model::project_icon::ProjectGlyph;
use crate::model::workspace_flow::{DialogCopy, DialogKind};

/// The clear choice of the GitHub account picker (SW-10): the project keeps no account, and
/// operations use whatever `git` and `gh` would use on their own (decision 0262).
const NO_GITHUB_ACCOUNT: &str = "edit-project-no-github-account";

/// The per-project GitHub account of the "Edit project" modal (SW-10): the account the project
/// keeps, the signed-in `gh` accounts that can replace it, and the flags of their loads. It
/// never holds a token; the accounts are names and hosts only (decision 0262).
#[derive(Debug, Default)]
pub(super) struct ProjectGithubState {
    /// The project's account, from `project.github_account.get`.
    pub current: Option<GithubAccountRef>,
    /// The host's signed-in `gh` accounts, from `marketplace.service.gh_accounts`.
    pub accounts: Vec<GhAccount>,
    /// Whether `project.github_account.get` is still on its way.
    pub current_loading: bool,
    /// Whether `marketplace.service.gh_accounts` is still on its way.
    pub accounts_loading: bool,
    /// Whether the account-list load failed; a later current-account answer must not clear it.
    pub accounts_failed: bool,
    /// Whether a `project.github_account.set` is in flight.
    pub busy: bool,
    /// The last refusal, shown inline until the next choice or retry.
    pub error: Option<String>,
}

/// The "Edit project" modal state held by [`Shell`].
#[derive(Debug)]
pub(super) struct ProjectEditDialog {
    pub form: ProjectEditForm,
    pub name: Entity<TextField>,
    pub folder_path: Entity<TextField>,
    pub folder_label: Entity<TextField>,
    pub host_select: Entity<SelectView>,
    pub host_options: Vec<Option<String>>,
    /// The GitHub account row's state (SW-10).
    pub github: ProjectGithubState,
    /// The GitHub account picker: the signed-in `gh` accounts, the kept account when the host
    /// does not list it, and the clear row.
    pub github_account: Entity<PickerView>,
    /// Which open of the dialog this is ([`next_dialog_instance`]): a GitHub answer of a closed
    /// dialog never reaches one opened after it, even for the same project.
    instance: u64,
    _subscriptions: Vec<Subscription>,
}

impl ProjectEditDialog {
    /// Whether a call is out that the dialog must stay open for: the save, or the GitHub account's.
    fn busy(&self) -> bool {
        self.form.busy || self.github.busy
    }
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
        let github_account = cx.new(|cx| {
            PickerView::new(
                "edit-project-github-account",
                "GitHub account",
                "Loading the GitHub account…",
                PickerState::new("accounts", Vec::new()),
                cx,
            )
            .layer(OverlayLayer::Dialog)
            .searchable(false)
            .trigger_selector("edit-project-github-account")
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
        let sub_github_account = cx.subscribe_in(
            &github_account,
            window,
            |shell, _, event: &PickerEvent, _, cx| match event {
                PickerEvent::Chosen(key) => {
                    shell.choose_edit_project_github_account(key.as_ref(), cx)
                }
                PickerEvent::Retry => shell.retry_edit_project_github_accounts(cx),
                _ => {}
            },
        );

        self.project_edit = Some(ProjectEditDialog {
            form,
            name,
            folder_path,
            folder_label,
            host_select,
            host_options,
            github: ProjectGithubState {
                current_loading: true,
                accounts_loading: true,
                ..ProjectGithubState::default()
            },
            github_account,
            instance: next_dialog_instance(),
            _subscriptions: vec![
                sub_name,
                sub_folder_path,
                sub_folder_label,
                sub_host,
                sub_github_account,
            ],
        });
        cx.notify();
        self.sync_edit_project_github_picker(PickerStatus::Loading, cx);

        let Some(service) = self.service.clone() else {
            if let Some(dialog) = self.project_edit.as_mut() {
                dialog.form.folders_loading = false;
                dialog.form.components_loading = false;
                dialog.github.current_loading = false;
                dialog.github.accounts_loading = false;
            }
            self.sync_edit_project_github_picker(PickerStatus::Ready, cx);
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

        let project_for_github = project.id.clone();
        let service_github = service.clone();
        let instance = self
            .project_edit
            .as_ref()
            .map_or(0, |dialog| dialog.instance);
        cx.spawn(async move |this, cx| {
            let result = service_github
                .project_github_account_get(project_for_github)
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_load_project_github_account(instance, result, cx);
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

        self.load_edit_project_github_accounts(cx);
    }

    /// Reads the host's signed-in `gh` accounts for the account picker (SW-10). Tokens stay in
    /// the service; the answer holds names and hosts only. The account load and its retry share
    /// this one path.
    fn load_edit_project_github_accounts(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some(dialog)) = (self.service.clone(), self.project_edit.as_mut())
        else {
            return;
        };
        if dialog.github.busy {
            return;
        }
        let instance = dialog.instance;
        dialog.github.accounts_loading = true;
        dialog.github.accounts_failed = false;
        dialog.github.error = None;
        dialog.github_account.update(cx, |picker, cx| {
            picker.set_status(PickerStatus::Loading, cx)
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.gh_accounts(None, false).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_load_edit_github_accounts(instance, result, cx);
            });
        })
        .detach();
    }

    /// Retry in the account picker's error state: reads the accounts again (SW-10).
    fn retry_edit_project_github_accounts(&mut self, cx: &mut Context<Self>) {
        self.load_edit_project_github_accounts(cx);
    }

    /// The account the project keeps, once `project.github_account.get` answers (SW-10). The
    /// answer of a closed dialog, or of one opened before this one, is dropped.
    fn finish_load_project_github_account(
        &mut self,
        instance: u64,
        result: Result<ProjectGithubAccount, crate::service::Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        if dialog.instance != instance {
            return;
        }
        match result {
            Ok(account) => {
                dialog.github.current = account.account;
                dialog.github.current_loading = false;
            }
            Err(refusal) => {
                dialog.github.current_loading = false;
                dialog.github.error = Some(refusal.message());
            }
        }
        let status = if dialog.github.accounts_loading {
            PickerStatus::Loading
        } else if dialog.github.accounts_failed {
            PickerStatus::Error
        } else {
            PickerStatus::Ready
        };
        self.sync_edit_project_github_picker(status, cx);
    }

    /// The signed-in `gh` accounts, once `marketplace.service.gh_accounts` answers (SW-10). Only
    /// the signed-in ones are kept; the answer of a closed dialog, or of one opened before this
    /// one, is dropped.
    fn finish_load_edit_github_accounts(
        &mut self,
        instance: u64,
        result: Result<GhAccountsStatus, crate::service::Refusal>,
        cx: &mut Context<Self>,
    ) {
        let status = {
            let Some(dialog) = self.project_edit.as_mut() else {
                return;
            };
            if dialog.instance != instance {
                return;
            }
            match result {
                Ok(list) => {
                    dialog.github.accounts = list
                        .accounts
                        .into_iter()
                        .filter(|account| account.signed_in == HostedReviewSignedIn::Yes)
                        .collect();
                    dialog.github.accounts_loading = false;
                    dialog.github.accounts_failed = false;
                    if dialog.github.current_loading || dialog.github.busy {
                        PickerStatus::Loading
                    } else {
                        PickerStatus::Ready
                    }
                }
                Err(refusal) => {
                    dialog.github.accounts_loading = false;
                    dialog.github.accounts_failed = true;
                    dialog.github.error = Some(refusal.message());
                    PickerStatus::Error
                }
            }
        };
        self.sync_edit_project_github_picker(status, cx);
    }

    /// A chosen account (SW-10): the picker already shows the choice, and `project.github_account.set`
    /// saves it — `NO_GITHUB_ACCOUNT` clears the account. Until the answer the picker is disabled
    /// and saving; on a refusal the saved account stays and the picker's selection returns to it.
    fn choose_edit_project_github_account(&mut self, key: &str, cx: &mut Context<Self>) {
        let (Some(service), Some(dialog)) = (self.service.clone(), self.project_edit.as_mut())
        else {
            return;
        };
        if dialog.github.busy || dialog.github.current_loading || dialog.github.accounts_loading {
            return;
        }
        let account = if key == NO_GITHUB_ACCOUNT {
            None
        } else {
            let Some((host, login)) = key.split_once('/') else {
                return;
            };
            Some(GithubAccountRef {
                host: host.to_owned(),
                login: login.to_owned(),
            })
        };
        let (project_id, instance) = (dialog.form.project_id.clone(), dialog.instance);
        dialog.github.busy = true;
        dialog.github.error = None;
        dialog.github_account.update(cx, |picker, cx| {
            picker.set_disabled(true, Some(SharedString::from("Saving…")), cx);
            picker.set_status(PickerStatus::Loading, cx);
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service
                .project_github_account_set(ProjectGithubAccountSetParams {
                    project: project_id,
                    account,
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_set_edit_project_github_account(instance, result, cx);
            });
        })
        .detach();
    }

    /// The answer of `project.github_account.set` (SW-10): `Ok` keeps the saved account, `Err`
    /// keeps the one before and shows the refusal inline. The answer of a closed dialog, or of one
    /// opened before this one, is dropped.
    fn finish_set_edit_project_github_account(
        &mut self,
        instance: u64,
        result: Result<ProjectGithubAccount, crate::service::Refusal>,
        cx: &mut Context<Self>,
    ) {
        let status = {
            let Some(dialog) = self.project_edit.as_mut() else {
                return;
            };
            if dialog.instance != instance {
                return;
            }
            dialog.github.busy = false;
            match result {
                Ok(account) => {
                    dialog.github.current = account.account;
                    dialog.github.error = None;
                }
                Err(refusal) => {
                    // The saved account stays; the sync below restores the picker's selection to it.
                    dialog.github.error = Some(refusal.message());
                }
            }
            if dialog.github.current_loading || dialog.github.accounts_loading {
                PickerStatus::Loading
            } else if dialog.github.accounts_failed {
                PickerStatus::Error
            } else {
                PickerStatus::Ready
            }
        };
        self.sync_edit_project_github_picker(status, cx);
    }

    /// Refreshes the GitHub account picker from the dialog's state after each load and set (SW-10):
    /// the items (the signed-in accounts, the kept account when the host does not list it, and the
    /// clear row), the selection (the kept account, or the clear row), the status, and the busy
    /// state.
    fn sync_edit_project_github_picker(&mut self, status: PickerStatus, cx: &mut Context<Self>) {
        let Some(dialog) = self.project_edit.as_mut() else {
            return;
        };
        let items = edit_github_picker_items(&dialog.github);
        let selected = if dialog.github.current_loading || dialog.github.accounts_loading {
            None
        } else {
            Some(edit_github_selected_key(&dialog.github))
        };
        let busy = dialog.github.busy;
        let loading = dialog.github.current_loading || dialog.github.accounts_loading;
        let reason = if busy {
            Some(SharedString::from("Saving…"))
        } else if loading {
            Some(SharedString::from("Loading…"))
        } else {
            None
        };
        dialog.github_account.update(cx, |picker, cx| {
            picker.set_items(items, cx);
            picker.set_status(status, cx);
            picker.set_selected(selected.as_deref(), cx);
            picker.set_disabled(busy || loading, reason, cx);
        });
        cx.notify();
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
        if dialog.github.busy {
            // The account's save is out: the dialog stays open for its answer.
            return;
        }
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
            .is_some_and(|dialog| !dialog.busy())
        {
            self.project_edit = None;
            cx.notify();
        }
    }

    pub(super) fn delete_from_edit_project(&mut self, cx: &mut Context<Self>) {
        let Some(project_id) = self
            .project_edit
            .as_ref()
            .filter(|dialog| !dialog.busy())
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
        .disabled(dialog.busy())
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
    .action_disabled(!dialog.form.can_submit() || dialog.github.busy)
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

    let github_section = github_account_section(dialog, &theme);
    let folders_section = folders_section(dialog, shell, &theme);
    let components_section = components_section(form, shell, &theme);

    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(identity_row)
        .child(github_section)
        .child(folders_section)
        .child(components_section)
        .into_any_element()
}

/// The GitHub account row of the "Edit project" modal (SW-10): the account the project keeps,
/// chosen from the host's signed-in `gh` accounts, with a clear choice.
fn github_account_section(dialog: &ProjectEditDialog, theme: &massorca_ui::Theme) -> AnyElement {
    let github = &dialog.github;
    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(section_heading("GITHUB ACCOUNT", theme))
        .child(dialog.github_account.clone());

    if github.busy {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Saving…"),
        );
    } else if github.current_loading {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Loading the project's GitHub account…"),
        );
    }
    if github.accounts_loading {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Loading GitHub accounts…"),
        );
    }

    if let Some(error) = &github.error {
        section = section.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.status.danger_fg)
                .child(error.clone()),
        );
    }

    section.into_any_element()
}

/// The key of a GitHub account in the edit-project picker: `host/login`, such as
/// `github.com/octocat`.
fn github_account_key(host: &str, login: &str) -> String {
    format!("{host}/{login}")
}

fn github_account_picker_item(key: &str, login: &str, host: &str) -> PickerItem {
    PickerItem::new(key, format!("{login} ({host})"))
}

/// The picker's rows (SW-10): the kept account when the host does not list it, the signed-in
/// accounts, and the clear row last.
fn edit_github_picker_items(github: &ProjectGithubState) -> Vec<PickerItem> {
    let mut items: Vec<PickerItem> = Vec::new();
    if let Some(current) = &github.current {
        let key = github_account_key(&current.host, &current.login);
        if !github
            .accounts
            .iter()
            .any(|account| github_account_key(&account.host, &account.login) == key)
        {
            items.push(github_account_picker_item(
                &key,
                &current.login,
                &current.host,
            ));
        }
    }
    for account in &github.accounts {
        items.push(github_account_picker_item(
            &github_account_key(&account.host, &account.login),
            &account.login,
            &account.host,
        ));
    }
    items.push(PickerItem::new(
        NO_GITHUB_ACCOUNT,
        "No GitHub account / host default",
    ));
    items
}

/// The picker's selection (SW-10): the kept account, or the clear row when the project keeps none.
fn edit_github_selected_key(github: &ProjectGithubState) -> String {
    match &github.current {
        Some(account) => github_account_key(&account.host, &account.login),
        None => NO_GITHUB_ACCOUNT.to_owned(),
    }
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
    use massorca_protocol::methods::hosted_review::{HostedReviewProgram, HostedReviewSignedIn};
    use massorca_protocol::methods::hosted_services::{GhAccount, GhAccountsStatus};
    use massorca_protocol::methods::projects::{
        GithubAccountRef, ProjectComponentKind, ProjectComponentOverride,
        ProjectComponentOverrideList, ProjectFolder, ProjectFolderList, ProjectGithubAccount,
        ProjectIcon,
    };
    use massorca_ui::components::picker::PickerEvent;

    use super::super::service_tests::{click, draw, rig};
    use super::super::workspace_dialogs::{MenuTarget, ProjectContextAction};
    use crate::service::fixtures::project;
    use crate::service::{Command, Refusal, ServicesCommand};

    fn edit_github_account(login: &str) -> GhAccount {
        GhAccount {
            host: "github.com".into(),
            login: login.into(),
            protocol: Some("https".into()),
            active: false,
            signed_in: HostedReviewSignedIn::Yes,
            scopes: Vec::new(),
        }
    }

    #[gpui::test]
    fn edit_project_github_account_loads_changes_clears_and_restores_on_error(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_edit("p1", window, cx);
        });
        cx.run_until_parked();
        let mut saw_get = false;
        let mut saw_accounts = false;
        while !(saw_get && saw_accounts) {
            match rig.script.next() {
                Some(Command::ProjectGithubAccountGet { project, reply }) => {
                    assert_eq!(project, "p1");
                    let _ = reply.send(Ok(ProjectGithubAccount {
                        project: "p1".into(),
                        account: Some(GithubAccountRef {
                            host: "github.com".into(),
                            login: "octocat".into(),
                        }),
                    }));
                    saw_get = true;
                }
                Some(Command::HostedServices {
                    host: None,
                    command: ServicesCommand::GhAccounts { reply, .. },
                }) => {
                    let _ = reply.send(Ok(GhAccountsStatus {
                        program: HostedReviewProgram::Found,
                        version: None,
                        signed_in: HostedReviewSignedIn::Yes,
                        accounts: vec![
                            edit_github_account("octocat"),
                            edit_github_account("hubot"),
                        ],
                        diagnostic: String::new(),
                    }));
                    saw_accounts = true;
                }
                Some(_) => {}
                None => panic!("expected GitHub account loads"),
            }
        }
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("edit-project-github-account").is_some());
        rig.shell.read_with(cx, |shell, _| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert_eq!(
                dialog.github.current.as_ref().map(|a| a.login.as_str()),
                Some("octocat")
            );
            assert_eq!(dialog.github.accounts.len(), 2);
        });

        rig.shell.update(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            dialog.github_account.update(cx, |_, cx| {
                cx.emit(PickerEvent::Chosen("github.com/hubot".into()));
            });
        });
        cx.run_until_parked();
        match rig.script.next() {
            Some(Command::ProjectGithubAccountSet { params, reply }) => {
                assert_eq!(params.project, "p1");
                assert_eq!(
                    params.account.as_ref().map(|a| a.login.as_str()),
                    Some("hubot")
                );
                let _ = reply.send(Ok(ProjectGithubAccount {
                    project: "p1".into(),
                    account: params.account,
                }));
            }
            _ => panic!("expected account change"),
        }
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert_eq!(
                dialog.github.current.as_ref().map(|a| a.login.as_str()),
                Some("hubot")
            );
        });

        rig.shell.update(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            dialog.github_account.update(cx, |_, cx| {
                cx.emit(PickerEvent::Chosen(super::NO_GITHUB_ACCOUNT.into()));
            });
        });
        cx.run_until_parked();
        match rig.script.next() {
            Some(Command::ProjectGithubAccountSet { params, reply }) => {
                assert_eq!(params.account, None);
                let _ = reply.send(Ok(ProjectGithubAccount {
                    project: "p1".into(),
                    account: None,
                }));
            }
            _ => panic!("expected account clear"),
        }
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            dialog.github_account.update(cx, |_, cx| {
                cx.emit(PickerEvent::Chosen("github.com/octocat".into()));
            });
        });
        cx.run_until_parked();
        match rig.script.next() {
            Some(Command::ProjectGithubAccountSet { reply, .. }) => {
                let _ = reply.send(Err(Refusal::unavailable("Could not update the account.")));
            }
            _ => panic!("expected account change that fails"),
        }
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert_eq!(
                dialog.github.current, None,
                "failed set keeps the saved value"
            );
            assert_eq!(
                dialog.github.error.as_deref(),
                Some("Could not update the account.")
            );
            assert!(!dialog.github.busy);
        });
    }

    #[gpui::test]
    fn edit_project_github_account_loads_keep_the_picker_disabled_until_ready(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_edit("p1", window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        // While the account and its list are still loading, the trigger cannot open the picker.
        click(cx, "edit-project-github-account");
        rig.shell.read_with(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert!(dialog.github.current_loading);
            assert!(dialog.github.accounts_loading);
            assert!(
                !dialog.github_account.read(cx).is_open(),
                "the picker stays disabled while its loads are out"
            );
        });

        // A choice that arrives anyway is not saved: no project.github_account.set is sent.
        rig.shell.update(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            dialog.github_account.update(cx, |_, cx| {
                cx.emit(PickerEvent::Chosen("github.com/octocat".into()));
            });
        });
        cx.run_until_parked();
        let mut account_get = None;
        let mut accounts = None;
        while let Some(command) = rig.script.next() {
            match command {
                Command::ProjectGithubAccountSet { .. } => {
                    panic!("a load-time choice must not be saved")
                }
                Command::ProjectGithubAccountGet { reply, .. } => account_get = Some(reply),
                Command::HostedServices {
                    command: ServicesCommand::GhAccounts { reply, .. },
                    ..
                } => accounts = Some(reply),
                _ => {}
            }
        }

        // Once both loads answer, the picker is ready and opens again.
        let _ = account_get
            .expect("the project's account is loaded")
            .send(Ok(ProjectGithubAccount {
                project: "p1".into(),
                account: None,
            }));
        let _ = accounts
            .expect("the host's accounts are loaded")
            .send(Ok(GhAccountsStatus {
                program: HostedReviewProgram::Found,
                version: None,
                signed_in: HostedReviewSignedIn::Yes,
                accounts: vec![edit_github_account("octocat")],
                diagnostic: String::new(),
            }));
        cx.run_until_parked();
        draw(cx);
        click(cx, "edit-project-github-account");
        rig.shell.read_with(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert!(
                dialog.github_account.read(cx).is_open(),
                "the picker is enabled once its loads have answered"
            );
        });
    }

    /// The GitHub loads of the next command, answered by `get` and `accounts` replies left out.
    fn edit_github_loads(
        rig: &mut super::super::service_tests::Rig,
    ) -> (
        tokio::sync::oneshot::Sender<Result<ProjectGithubAccount, Refusal>>,
        tokio::sync::oneshot::Sender<Result<GhAccountsStatus, Refusal>>,
    ) {
        let (mut get, mut accounts) = (None, None);
        while let Some(command) = rig.script.next() {
            match command {
                Command::ProjectGithubAccountGet { reply, .. } => get = Some(reply),
                Command::HostedServices {
                    command: ServicesCommand::GhAccounts { reply, .. },
                    ..
                } => accounts = Some(reply),
                _ => {}
            }
        }
        (
            get.expect("project.github_account.get"),
            accounts.expect("gh accounts"),
        )
    }

    fn edit_accounts(logins: &[&str]) -> GhAccountsStatus {
        GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: logins
                .iter()
                .map(|login| edit_github_account(login))
                .collect(),
            diagnostic: String::new(),
        }
    }

    /// SW-10: the GitHub loads a closed Edit dialog left out answer into nothing, even when the
    /// same project's dialog is open again.
    #[gpui::test]
    fn a_closed_edit_dialogs_github_answers_cannot_reach_the_reopened_one(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_edit("p1", window, cx);
        });
        cx.run_until_parked();
        let (closed_get, closed_accounts) = edit_github_loads(&mut rig);
        rig.shell
            .update(cx, |shell, cx| shell.close_edit_project(cx));
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_edit("p1", window, cx);
        });
        cx.run_until_parked();
        let (get, accounts) = edit_github_loads(&mut rig);

        let _ = closed_get.send(Ok(ProjectGithubAccount {
            project: "p1".into(),
            account: Some(GithubAccountRef {
                host: "github.com".into(),
                login: "stale".into(),
            }),
        }));
        let _ = closed_accounts.send(Ok(edit_accounts(&["stale"])));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert!(
                dialog.github.current_loading,
                "the closed dialog's get is dropped"
            );
            assert!(
                dialog.github.accounts_loading,
                "the closed dialog's list is dropped"
            );
            assert_eq!(dialog.github.current, None);
            assert!(dialog.github.accounts.is_empty());
        });

        let _ = get.send(Ok(ProjectGithubAccount {
            project: "p1".into(),
            account: None,
        }));
        let _ = accounts.send(Ok(edit_accounts(&["octocat"])));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            assert!(!dialog.github.current_loading && !dialog.github.accounts_loading);
            assert_eq!(dialog.github.accounts, vec![edit_github_account("octocat")]);
        });
    }

    /// SW-10: while `project.github_account.set` is out, the Edit dialog neither closes nor saves,
    /// so its answer always has a dialog to land in.
    #[gpui::test]
    fn the_edit_dialog_stays_open_while_its_github_account_is_saving(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_project_edit("p1", window, cx);
        });
        cx.run_until_parked();
        let (get, accounts) = edit_github_loads(&mut rig);
        let _ = get.send(Ok(ProjectGithubAccount {
            project: "p1".into(),
            account: None,
        }));
        let _ = accounts.send(Ok(edit_accounts(&["octocat"])));
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            let dialog = shell.project_edit.as_ref().expect("edit dialog");
            dialog.github_account.update(cx, |_, cx| {
                cx.emit(PickerEvent::Chosen("github.com/octocat".into()));
            });
        });
        cx.run_until_parked();
        let reply = loop {
            match rig.script.next() {
                Some(Command::ProjectGithubAccountSet { reply, .. }) => break reply,
                Some(_) => {}
                None => panic!("expected project.github_account.set"),
            }
        };

        rig.shell
            .update(cx, |shell, cx| shell.close_edit_project(cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_edit_project(cx));
        rig.shell
            .update(cx, |shell, cx| shell.delete_from_edit_project(cx));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let dialog = shell.project_edit.as_ref().expect("the dialog stays open");
            assert!(dialog.github.busy);
            assert!(shell.project_remove.is_none(), "Delete waits for the save");
        });

        let _ = reply.send(Ok(ProjectGithubAccount {
            project: "p1".into(),
            account: Some(GithubAccountRef {
                host: "github.com".into(),
                login: "octocat".into(),
            }),
        }));
        cx.run_until_parked();
        rig.shell
            .update(cx, |shell, cx| shell.close_edit_project(cx));
        rig.shell
            .read_with(cx, |shell, _| assert!(shell.project_edit.is_none()));
    }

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
