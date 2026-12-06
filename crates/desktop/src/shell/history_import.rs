//! State and actions behind the local conversation history import modal (HIST-18).

use gpui::{App, Context, Entity, Subscription, WeakEntity};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    HistoryImportResult, HistoryList, HistoryListParams, HistoryShow, HistoryShowParams,
};
use massorca_ui::IconName;
use massorca_ui::components::dialog::Dialog;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};

use super::Shell;
use crate::model::history_import::{AgentFilter, HistoryImportModel};
use crate::service::Refusal;

/// State of the open History Import dialog on the shell.
#[derive(Debug)]
pub(super) struct HistoryImportDialog {
    pub(super) model: HistoryImportModel,
    pub(super) search: Entity<TextField>,
    pub(super) title: Entity<TextField>,
    _subscriptions: Vec<Subscription>,
}

pub(in crate::shell) fn dialog(
    _shell: &Shell,
    _weak: &WeakEntity<Shell>,
    _cx: &App,
) -> Option<Dialog> {
    None
}

impl Shell {
    /// Opens the History Import modal for `workspace_id`, fetching local conversations via `history.list`.
    pub(super) fn open_history_import(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        if self.service.is_none() {
            return;
        }
        let (workspace_name, offered) = {
            let state = self.store.read(cx).state();
            let Some(ws) = state.workspace(&workspace_id) else {
                return;
            };
            (
                ws.name.clone(),
                state.connection.is_connected()
                    && state.history_offered
                    && state.history_import_offered,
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
        self.history_import = Some(HistoryImportDialog {
            model: HistoryImportModel::new(workspace_id, workspace_name),
            search,
            title,
            _subscriptions: vec![search_sub, title_sub],
        });
        self.reload_history_list(cx);
        cx.notify();
    }

    /// Opens the History Import modal for the currently active workspace, if any.
    pub(super) fn open_history_import_for_current_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.model.current_workspace().map(str::to_owned) else {
            return;
        };
        self.open_history_import(workspace_id, cx);
    }

    pub(super) fn close_history_import(&mut self, cx: &mut Context<Self>) {
        self.history_import = None;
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
        let title_input = dialog.title.read(cx).text().to_owned();
        let Some(params) = dialog.model.import_params(&title_input) else {
            return;
        };
        if !dialog.model.begin_import() {
            return;
        }
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.history_import(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_history_import(result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_history_import(
        &mut self,
        result: Result<HistoryImportResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(imported) => {
                self.note_refusal(None);
                self.history_import = None;
                // Idempotent imports (`already_imported: true`) and fresh imports both open the
                // resulting session in the workspace without duplicating it in the store.
                if imported.session.run == RunType::Chat {
                    self.focus_started_chat = Some(imported.session.id.clone());
                }
                self.model.open_started_session(imported.session.id);
            }
            Err(refusal) => {
                self.note_refusal(Some(&refusal));
                if let Some(dialog) = self.history_import.as_mut() {
                    dialog.model.import_failed(&refusal);
                }
            }
        }
        cx.notify();
    }
}
