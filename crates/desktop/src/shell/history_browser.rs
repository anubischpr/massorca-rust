//! State and service calls for the dedicated Past Sessions browser page (HIST-01, decisions 0157, 0246).

use gpui::{App, AppContext, Context, Entity, Subscription, WeakEntity};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    HistoryImportResult, HistoryList, HistoryListParams, HistoryShowParams,
};
use massorca_ui::components::search_field::{SearchField, SearchFieldEvent};

use super::Shell;
use super::history_browser_views::HistoryBrowserFrame;
use crate::model::canvas::Canvas;
use crate::model::history_browser::{
    HistoryBrowserModel, HistoryGroupBy, HistoryScopeContext, HistorySortBy, ScopeFilter,
    ScopeProject,
};
use crate::model::history_import::AgentFilter;
use crate::model::navigation::Page;
use crate::service::Refusal;

/// Shell state backing the dedicated Past Sessions browser full page (`Page::History`).
#[derive(Debug)]
pub(super) struct HistoryBrowserState {
    pub(super) model: HistoryBrowserModel,
    pub(super) search: Entity<SearchField>,
    _search_sub: Subscription,
    loaded: bool,
    on_screen: bool,
}

impl HistoryBrowserState {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let search =
            cx.new(|cx| SearchField::new("Filter past sessions by title, folder, or agent", cx));
        let _search_sub = cx.subscribe(&search, |shell, _, event: &SearchFieldEvent, cx| {
            if let SearchFieldEvent::Search(query) = event {
                shell.set_history_browser_query(query.to_string(), cx);
            }
        });
        Self {
            model: HistoryBrowserModel::new(),
            search,
            _search_sub,
            loaded: false,
            on_screen: false,
        }
    }
}

impl Shell {
    /// Opens the dedicated Past Sessions browser full page (`Page::History`) and refreshes the list if connected.
    pub(super) fn open_history_browser(&mut self, cx: &mut Context<Self>) {
        self.model.open_page(Page::History);
        let offered = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.history_offered
        };
        if offered && self.service.is_some() {
            self.reload_history_browser_list(cx);
        }
        cx.notify();
    }

    /// Loads `history.list` automatically when `Page::History` enters view and has not loaded yet.
    pub(super) fn ensure_history_browser_loaded(&mut self, cx: &mut Context<Self>) {
        let visible = self.model.canvas() == Canvas::Page(Page::History);
        let entered = visible && !self.history_browser.on_screen;
        self.history_browser.on_screen = visible;
        if !visible {
            return;
        }
        let offered = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.history_offered
        };
        if (entered || !self.history_browser.loaded)
            && offered
            && self.service.is_some()
            && !self.history_browser.model.loading_list
        {
            self.reload_history_browser_list(cx);
        }
    }

    /// Re-fetches `history.list` for the dedicated Past Sessions browser.
    pub(super) fn reload_history_browser_list(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let offered = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.history_offered
        };
        if !offered {
            return;
        }
        self.history_browser.model.loading_list = true;
        self.history_browser.model.list_error = None;
        self.history_browser.loaded = true;
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.history_list(HistoryListParams::default()).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_history_browser_list(result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_history_browser_list(
        &mut self,
        result: Result<HistoryList, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let scope_ctx = self.history_browser_scope_context(cx);
        let fetch = self
            .history_browser
            .model
            .set_list_result(result, &scope_ctx);
        if let Some(id) = fetch {
            self.fetch_history_browser_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_browser_scope(&mut self, scope: ScopeFilter, cx: &mut Context<Self>) {
        let scope_ctx = self.history_browser_scope_context(cx);
        if let Some(id) = self.history_browser.model.set_scope(scope, &scope_ctx) {
            self.fetch_history_browser_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_browser_agent(&mut self, agent: AgentFilter, cx: &mut Context<Self>) {
        let scope_ctx = self.history_browser_scope_context(cx);
        if let Some(id) = self
            .history_browser
            .model
            .set_agent_filter(agent, &scope_ctx)
        {
            self.fetch_history_browser_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_browser_group(
        &mut self,
        group: HistoryGroupBy,
        cx: &mut Context<Self>,
    ) {
        self.history_browser.model.set_group_by(group);
        cx.notify();
    }

    pub(super) fn set_history_browser_sort(&mut self, sort: HistorySortBy, cx: &mut Context<Self>) {
        let scope_ctx = self.history_browser_scope_context(cx);
        if let Some(id) = self.history_browser.model.set_sort_by(sort, &scope_ctx) {
            self.fetch_history_browser_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn set_history_browser_query(&mut self, query: String, cx: &mut Context<Self>) {
        let scope_ctx = self.history_browser_scope_context(cx);
        if let Some(id) = self.history_browser.model.set_query(&query, &scope_ctx) {
            self.fetch_history_browser_preview(&id, cx);
        }
        cx.notify();
    }

    pub(super) fn select_history_browser_conversation(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(fetch_id) = self.history_browser.model.select(&id) {
            self.fetch_history_browser_preview(&fetch_id, cx);
        }
        cx.notify();
    }

    fn fetch_history_browser_preview(&self, id: &str, cx: &mut Context<Self>) {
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
                shell.history_browser.model.set_show_result(&id, result);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn import_from_history_browser(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let scope_ctx = self.history_browser_scope_context(cx);
        let Some(workspace_id) = scope_ctx.workspace_id.as_deref() else {
            return;
        };
        let Some(params) = self
            .history_browser
            .model
            .import_params(workspace_id, &scope_ctx)
        else {
            return;
        };
        if !self
            .history_browser
            .model
            .begin_import(Some(workspace_id), &scope_ctx)
        {
            return;
        }
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.history_import(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_history_browser_import(result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_history_browser_import(
        &mut self,
        result: Result<HistoryImportResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(imported) => {
                self.note_refusal(None);
                self.history_browser.model.import_succeeded();
                if imported.session.run == RunType::Chat {
                    self.focus_started_chat = Some(imported.session.id.clone());
                }
                self.model.open_page(Page::Home);
                self.model.open_started_session(imported.session.id);
            }
            Err(refusal) => {
                self.note_refusal(Some(&refusal));
                self.history_browser.model.import_failed(&refusal);
            }
        }
        cx.notify();
    }

    pub(super) fn history_browser_scope_context(&self, cx: &App) -> HistoryScopeContext {
        let state = self.store.read(cx).state();
        let active_ws_id = self
            .model
            .current_workspace()
            .map(str::to_owned)
            .or_else(|| state.workspaces.first().map(|ws| ws.id.clone()));
        let active_ws = active_ws_id
            .as_deref()
            .and_then(|id| state.workspaces.iter().find(|ws| ws.id == id));
        let active_project =
            active_ws.and_then(|ws| state.projects.iter().find(|p| p.id == ws.project_id));
        let project_workspace_paths = active_project
            .map(|proj| {
                state
                    .workspaces
                    .iter()
                    .filter(|ws| ws.project_id == proj.id)
                    .map(|ws| ws.path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let projects = state
            .projects
            .iter()
            .map(|proj| ScopeProject {
                id: proj.id.clone(),
                name: proj.name.clone(),
                root: proj.path.clone(),
                workspace_paths: state
                    .workspaces
                    .iter()
                    .filter(|ws| ws.project_id == proj.id)
                    .map(|ws| ws.path.clone())
                    .collect(),
            })
            .collect();
        HistoryScopeContext {
            workspace_id: active_ws.map(|ws| ws.id.clone()),
            workspace_name: active_ws.map(|ws| ws.name.clone()),
            workspace_path: active_ws.map(|ws| ws.path.clone()),
            project_id: active_project.map(|p| p.id.clone()),
            project_name: active_project.map(|p| p.name.clone()),
            project_root: active_project.map(|p| p.path.clone()),
            project_workspace_paths,
            projects,
        }
    }

    pub(super) fn history_browser_frame(
        &self,
        shell: &WeakEntity<Shell>,
        cx: &App,
    ) -> HistoryBrowserFrame {
        let state = self.store.read(cx).state();
        let scope_context = self.history_browser_scope_context(cx);
        HistoryBrowserFrame {
            model: self.history_browser.model.clone(),
            search: self.history_browser.search.clone(),
            scope_context,
            connected: state.connection.is_connected(),
            history_offered: state.history_offered,
            history_import_offered: state.history_import_offered,
            shell: shell.clone(),
        }
    }
}
