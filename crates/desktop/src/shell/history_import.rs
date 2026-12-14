//! State and actions behind the project-level local conversation history import modal (HIST-18).

use gpui::{AppContext, Context, Entity, Subscription};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    HistoryImportResult, HistoryList, HistoryListParams, HistoryShow, HistoryShowParams,
};
use massorca_protocol::methods::projects::ProjectFolderList;
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_ui::IconName;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};

use super::Shell;
use crate::model::history_import::{
    AgentFilter, HistoryImportModel, ProjectWorkspaceTarget, ScopeFilter,
};
use crate::service::Refusal;

/// State of the open History Import dialog on the shell.
#[derive(Debug)]
pub(super) struct HistoryImportDialog {
    pub(super) model: HistoryImportModel,
    pub(super) search: Entity<TextField>,
    pub(super) title: Entity<TextField>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    /// Opens the project-scoped History Import modal from `workspace_id`, fetching local
    /// conversations via `history.list` and any additional registered project folders.
    pub(super) fn open_history_import(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        let project_id = {
            let state = self.store.read(cx).state();
            let Some(ws) = state.workspace(&workspace_id) else {
                return;
            };
            ws.project_id.clone()
        };
        self.open_history_import_scoped(project_id, Some(workspace_id), cx);
    }

    /// Opens the project-scoped History Import modal from `project_id`, even when the project
    /// currently has zero registered workspaces.
    pub(super) fn open_history_import_for_project(
        &mut self,
        project_id: String,
        cx: &mut Context<Self>,
    ) {
        let default_workspace_id = self.project_sidebar_workspace(cx).filter(|ws_id| {
            self.store
                .read(cx)
                .state()
                .workspace(ws_id)
                .is_some_and(|ws| ws.project_id == project_id)
        });
        self.open_history_import_scoped(project_id, default_workspace_id, cx);
    }

    fn open_history_import_scoped(
        &mut self,
        project_id: String,
        preferred_workspace_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.service.is_none() {
            return;
        }
        let (project_id, project_name, default_workspace_id, project_paths, workspaces, offered) = {
            let state = self.store.read(cx).state();
            let offered = state.connection.is_connected()
                && state.history_offered
                && state.history_import_offered;
            let project = state.project(&project_id);
            let preferred_ws = preferred_workspace_id
                .as_deref()
                .and_then(|id| state.workspace(id));
            if project.is_none() && preferred_ws.is_none() {
                return;
            }
            let project_name = project
                .map(|p| p.name.clone())
                .or_else(|| preferred_ws.map(|ws| ws.name.clone()))
                .unwrap_or_else(|| project_id.clone());
            let mut project_paths = Vec::new();
            if let Some(p) = project {
                if !p.path.trim().is_empty() {
                    project_paths.push(p.path.clone());
                }
                if !p.workspaces_root.trim().is_empty() {
                    project_paths.push(p.workspaces_root.clone());
                }
            }
            let mut workspaces = Vec::new();
            for candidate in state
                .workspaces
                .iter()
                .filter(|candidate| candidate.project_id == project_id)
            {
                if !candidate.path.trim().is_empty() {
                    project_paths.push(candidate.path.clone());
                }
                workspaces.push(ProjectWorkspaceTarget {
                    id: candidate.id.clone(),
                    name: candidate.name.clone(),
                    path: candidate.path.clone(),
                    in_place: candidate.in_place,
                });
            }
            if workspaces.is_empty()
                && let Some(ws) = preferred_ws
            {
                if !ws.path.trim().is_empty() {
                    project_paths.push(ws.path.clone());
                }
                workspaces.push(ProjectWorkspaceTarget {
                    id: ws.id.clone(),
                    name: ws.name.clone(),
                    path: ws.path.clone(),
                    in_place: ws.in_place,
                });
            }
            let default_workspace_id = preferred_workspace_id
                .or_else(|| {
                    workspaces
                        .iter()
                        .find(|ws| ws.in_place)
                        .or_else(|| workspaces.first())
                        .map(|ws| ws.id.clone())
                })
                .unwrap_or_default();
            (
                project_id,
                project_name,
                default_workspace_id,
                project_paths,
                workspaces,
                offered,
            )
        };
        if !offered {
            return;
        }
        let search = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Filter by title, folder, or agent")
                .leading_icon(IconName::Search)
        });
        let title = cx.new(|cx| {
            TextField::new(cx)
                .label("Session title")
                .placeholder("Optional: keep conversation title")
        });
        let search_sub = cx.subscribe(&search, |shell, field, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Changed) {
                let query = field.read(cx).text().to_owned();
                shell.set_history_import_query(query, cx);
            }
        });
        let title_sub = cx.subscribe(&title, |shell, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Submitted) {
                shell.submit_history_import(cx);
            }
        });
        let folders_project_id = project_id.clone();
        self.history_import = Some(HistoryImportDialog {
            model: HistoryImportModel::for_project(
                project_id,
                project_name,
                default_workspace_id,
                project_paths,
                workspaces,
            ),
            search,
            title,
            _subscriptions: vec![search_sub, title_sub],
        });
        self.reload_history_list(cx);
        self.load_history_project_folders(folders_project_id, cx);
        cx.notify();
    }

    /// Opens the History Import modal for the currently active workspace or project, if any.
    pub(super) fn open_history_import_for_current_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(workspace_id) = self.model.current_workspace().map(str::to_owned) {
            self.open_history_import(workspace_id, cx);
            return;
        }
        if let Some(project_id) = self.project_sidebar_project(cx) {
            self.open_history_import_for_project(project_id, cx);
        }
    }

    pub(super) fn close_history_import(&mut self, cx: &mut Context<Self>) {
        self.history_import = None;
        cx.notify();
    }

    fn load_history_project_folders(&self, project_id: String, cx: &mut Context<Self>) {
        if project_id.is_empty() {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.project_folders_list(project_id.clone()).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_history_project_folders(&project_id, result, cx);
            });
        })
        .detach();
    }

    fn finish_history_project_folders(
        &mut self,
        project_id: &str,
        result: Result<ProjectFolderList, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Ok(list) = result else {
            return;
        };
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            if dialog.model.project_id != project_id {
                return;
            }
            let local_paths = list
                .folders
                .into_iter()
                .filter(|folder| folder.host_id.is_none())
                .map(|folder| folder.path);
            dialog.model.add_project_paths(local_paths)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn reload_history_list(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if let Some(dialog) = self.history_import.as_mut() {
            dialog.model.loading_list = true;
            dialog.model.list_error = None;
        } else {
            return;
        }
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.history_list(HistoryListParams::default()).await;
            let _ = shell.update(cx, |shell, cx| shell.finish_history_list(result, cx));
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_history_list(
        &mut self,
        result: Result<HistoryList, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            dialog.model.set_list_result(result)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_import_scope(&mut self, scope: ScopeFilter, cx: &mut Context<Self>) {
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            dialog.model.set_scope(scope)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_import_filter(
        &mut self,
        filter: AgentFilter,
        cx: &mut Context<Self>,
    ) {
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            dialog.model.set_filter(filter)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_import_query(&mut self, query: String, cx: &mut Context<Self>) {
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            dialog.model.set_query(&query)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn select_history_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            dialog.model.select(&id)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_history_conversation_checked(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let fetch = {
            let Some(dialog) = self.history_import.as_mut() else {
                return;
            };
            dialog.model.toggle_checked(&id)
        };
        if let Some(id) = fetch {
            self.fetch_history_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_select_all_history_conversations(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.history_import.as_mut() {
            dialog.model.toggle_select_all_visible();
            cx.notify();
        }
    }

    pub(super) fn clear_history_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.history_import.as_mut() {
            dialog.model.clear_checked();
            cx.notify();
        }
    }

    fn fetch_history_preview(&self, id: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let id = id.to_owned();
        let params = HistoryShowParams {
            id: id.clone(),
            offset: None,
            limit: Some(50),
        };
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.history_show(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_history_show(&id, result, cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_history_show(
        &mut self,
        id: &str,
        result: Result<HistoryShow, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = self.history_import.as_mut() {
            dialog.model.set_show_result(id, result);
            cx.notify();
        }
    }

    pub(super) fn submit_history_import(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(dialog) = self.history_import.as_mut() else {
            return;
        };
        let project_id = dialog.model.project_id.clone();
        let title_input = dialog.title.read(cx).text().to_owned();
        let mut params_list = dialog.model.import_params_batch(&title_input);
        let total = params_list.len();
        if total == 0 || !dialog.model.begin_import(total) {
            return;
        }
        let needs_workspace = params_list.iter().any(|params| params.workspace.is_empty());
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let mut succeeded_ids = Vec::new();
            let mut last_imported: Option<HistoryImportResult> = None;
            let mut first_error: Option<Refusal> = None;

            if needs_workspace {
                let create_params = WorkspaceCreateParams {
                    project: project_id,
                    name: String::new(),
                    branch: None,
                    base: None,
                    existing_branch: false,
                    refresh_base: false,
                    path: None,
                    request_id: None,
                    no_setup: true,
                    unique_name: false,
                    name_generated: false,
                    in_place: true,
                    startup_agent: None,
                };
                match service.create_workspace(create_params).await {
                    Ok(ws) => {
                        for params in &mut params_list {
                            if params.workspace.is_empty() {
                                params.workspace = ws.id.clone();
                            }
                        }
                    }
                    Err(refusal) => {
                        first_error = Some(refusal);
                    }
                }
            }

            if first_error.is_none() {
                for (index, params) in params_list.into_iter().enumerate() {
                    let conv_id = params.id.clone();
                    match service.history_import(params).await {
                        Ok(imported) => {
                            succeeded_ids.push(conv_id);
                            last_imported = Some(imported);
                            let completed = index + 1;
                            let _ = shell.update(cx, |shell, cx| {
                                if let Some(dialog) = shell.history_import.as_mut() {
                                    dialog.model.advance_import_progress(completed, total);
                                    cx.notify();
                                }
                            });
                        }
                        Err(refusal) => {
                            first_error = Some(refusal);
                            break;
                        }
                    }
                }
            }

            let _ = shell.update(cx, |shell, cx| {
                shell.finish_history_import_batch(
                    succeeded_ids,
                    last_imported,
                    first_error,
                    total,
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_history_import_batch(
        &mut self,
        succeeded_ids: Vec<String>,
        last_imported: Option<HistoryImportResult>,
        first_error: Option<Refusal>,
        total: usize,
        cx: &mut Context<Self>,
    ) {
        match first_error {
            None => {
                self.note_refusal(None);
                self.history_import = None;
                // Idempotent imports (`already_imported: true`) and fresh imports both open the
                // resulting session without duplicating it in the store.
                if let Some(imported) = last_imported {
                    if imported.session.run == RunType::Chat {
                        self.focus_started_chat = Some(imported.session.id.clone());
                    }
                    self.model.open_started_session(imported.session.id);
                }
            }
            Some(refusal) => {
                self.note_refusal(Some(&refusal));
                let message = if succeeded_ids.is_empty() {
                    refusal.sentence()
                } else {
                    format!(
                        "Imported {} of {total} conversations before an error: {}",
                        succeeded_ids.len(),
                        refusal.sentence()
                    )
                };
                if let Some(dialog) = self.history_import.as_mut() {
                    dialog.model.batch_import_failed(&succeeded_ids, message);
                }
            }
        }
        cx.notify();
    }
}
