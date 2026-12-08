//! Per-workspace browser tabs (`browser.open`, `browser.list`, `browser.switch`, `browser.close`), offered with
//! `browser-tabs/1` (CLI-15, BRW-07, decision 0254).

pub(super) mod commands;

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use massorca_core_store::now_ms;
use massorca_protocol::methods::browser::{
    self, BrowserCloseParams, BrowserClosed, BrowserList, BrowserListParams, BrowserOpenParams,
    BrowserSwitchParams, BrowserTab, MAX_TABS_PER_WORKSPACE, MAX_URL_BYTES,
};
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_BROWSER_TABS_CHANGED};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceState};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::port_urls::{WorktreePreviewBook, guessed_url};
use crate::features::workspace_domain::{blocking, shared};
use crate::owner::Owner;
use crate::permission::{Permission, require_run_scope};
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::BROWSER_TABS, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            browser::OPEN,
            capabilities::BROWSER_TABS,
            Permission::Workspace,
            open,
        )?,
        registries.methods.register(
            Owner::Core,
            browser::LIST,
            capabilities::BROWSER_TABS,
            Permission::Read,
            list,
        )?,
        registries.methods.register(
            Owner::Core,
            browser::SWITCH,
            capabilities::BROWSER_TABS,
            Permission::Workspace,
            switch,
        )?,
        registries.methods.register(
            Owner::Core,
            browser::CLOSE,
            capabilities::BROWSER_TABS,
            Permission::Workspace,
            close,
        )?,
    ])
}

/// In-memory per-workspace browser tab registry and worktree preview host mapper.
#[derive(Debug, Default)]
pub(crate) struct BrowserTabBook {
    next_id: AtomicU64,
    previews: WorktreePreviewBook,
    inner: Mutex<BrowserTabState>,
}

#[derive(Debug, Default)]
struct BrowserTabState {
    /// Keyed by workspace id in deterministic order for cross-workspace listing.
    workspaces: BTreeMap<String, WorkspaceBrowserTabs>,
    /// Tab id -> workspace id for O(1) switch/close lookup.
    tab_index: HashMap<String, String>,
}

#[derive(Debug, Default)]
struct WorkspaceBrowserTabs {
    tabs: Vec<BrowserTab>,
    active_tab_id: Option<String>,
}

impl BrowserTabBook {
    fn next_tab_id(&self) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        format!("btab-{seq}")
    }

    fn insert_tab(&self, workspace_id: &str, mut tab: BrowserTab) -> Result<BrowserTab, ErrorBody> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = self.next_tab_id();
        tab.id = id.clone();
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if ws.tabs.len() >= MAX_TABS_PER_WORKSPACE {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                format!(
                    "workspace already has {MAX_TABS_PER_WORKSPACE} open browser tabs; close one first"
                ),
            ));
        }
        if tab.active {
            for existing in &mut ws.tabs {
                existing.active = false;
            }
            ws.active_tab_id = Some(id.clone());
        }
        ws.tabs.push(tab.clone());
        guard.tab_index.insert(id, workspace_id.to_owned());
        Ok(tab)
    }

    /// Opens or updates an HTML preview browser tab created by `file.open --preview` (CLI-09).
    pub(crate) fn upsert_file_preview(
        &self,
        workspace_id: &str,
        source_path: &str,
        file_url: &str,
        title: Option<String>,
        activate: bool,
    ) -> Result<BrowserTab, ErrorBody> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_ms();
        let existing_id = guard.workspaces.get(workspace_id).and_then(|ws| {
            ws.tabs
                .iter()
                .find(|tab| tab.preview && tab.source_path.as_deref() == Some(source_path))
                .map(|tab| tab.id.clone())
        });
        if let Some(tab_id) = existing_id {
            let ws = guard
                .workspaces
                .get_mut(workspace_id)
                .expect("workspace entry exists");
            if activate {
                for other in &mut ws.tabs {
                    other.active = other.id == tab_id;
                }
                ws.active_tab_id = Some(tab_id.clone());
            }
            let tab = ws
                .tabs
                .iter_mut()
                .find(|tab| tab.id == tab_id)
                .expect("tab exists");
            tab.url = file_url.to_owned();
            if title.is_some() {
                tab.title = title;
            }
            tab.updated_at_ms = now;
            return Ok(tab.clone());
        }
        drop(guard);
        let tab = BrowserTab {
            id: String::new(),
            workspace_id: workspace_id.to_owned(),
            url: file_url.to_owned(),
            title,
            active: activate,
            preview: true,
            target_url: None,
            preview_host: None,
            source_path: Some(source_path.to_owned()),
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.insert_tab(workspace_id, tab)
    }

    fn list_workspace(&self, workspace_id: &str) -> BrowserList {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.workspaces.get(workspace_id) {
            Some(ws) => BrowserList {
                tabs: ws.tabs.clone(),
                active_tab_id: ws.active_tab_id.clone(),
            },
            None => BrowserList::default(),
        }
    }

    fn list_all(&self) -> Vec<BrowserTab> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .workspaces
            .values()
            .flat_map(|ws| ws.tabs.iter().cloned())
            .collect()
    }

    fn workspace_of(&self, tab_id: &str) -> Option<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.tab_index.get(tab_id).cloned()
    }

    fn switch_tab(&self, workspace_id: &str, tab_id: &str) -> Option<BrowserTab> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ws = guard.workspaces.get_mut(workspace_id)?;
        let mut switched = None;
        let now = now_ms();
        for tab in &mut ws.tabs {
            if tab.id == tab_id {
                tab.active = true;
                tab.updated_at_ms = now;
                switched = Some(tab.clone());
            } else {
                tab.active = false;
            }
        }
        if switched.is_some() {
            ws.active_tab_id = Some(tab_id.to_owned());
        }
        switched
    }

    fn close_tab(&self, workspace_id: &str, tab_id: &str) -> Option<BrowserClosed> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (active_tab_id, empty) = {
            let ws = guard.workspaces.get_mut(workspace_id)?;
            let pos = ws.tabs.iter().position(|tab| tab.id == tab_id)?;
            let removed = ws.tabs.remove(pos);
            if removed.active || ws.active_tab_id.as_deref() == Some(tab_id) {
                let next_active = if ws.tabs.is_empty() {
                    None
                } else {
                    let next_idx = pos.min(ws.tabs.len() - 1);
                    ws.tabs[next_idx].active = true;
                    Some(ws.tabs[next_idx].id.clone())
                };
                ws.active_tab_id = next_active;
            }
            (ws.active_tab_id.clone(), ws.tabs.is_empty())
        };
        guard.tab_index.remove(tab_id);
        if empty {
            guard.workspaces.remove(workspace_id);
        }
        Some(BrowserClosed {
            tab_id: tab_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            active_tab_id,
        })
    }

    /// Removes all browser tabs and preview host reservations belonging to `workspace_id`.
    /// Returns `true` if any tabs were removed.
    pub(crate) fn remove_workspace(&self, workspace_id: &str) -> bool {
        self.previews.remove_workspace(workspace_id);
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(removed) = guard.workspaces.remove(workspace_id) else {
            return false;
        };
        for tab in &removed.tabs {
            guard.tab_index.remove(&tab.id);
        }
        !removed.tabs.is_empty()
    }
}

async fn resolve_workspace(ctx: &RequestCtx, selector: String) -> Result<Workspace, ErrorBody> {
    let domain = shared(ctx);
    let workspace = blocking(move || domain.show_workspace(&selector)).await?;
    if workspace.state == WorkspaceState::Removing {
        return Err(ErrorBody::new(
            codes::WORKSPACE_NOT_FOUND,
            format!("workspace `{}` is being removed", workspace.name),
        ));
    }
    Ok(workspace)
}

async fn open(ctx: RequestCtx, params: BrowserOpenParams) -> Result<BrowserTab, ErrorBody> {
    let workspace = resolve_workspace(&ctx, params.workspace).await?;
    require_run_scope(
        &ctx.principal,
        browser::OPEN,
        Some(&workspace.id),
        Some(&workspace.project_id),
    )?;
    if params.port == Some(0) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "port 0 is not valid for a browser tab",
        ));
    }
    let title = sanitize_title(params.title)?;
    let (url, target_url, preview_host) = resolve_open_target(
        &ctx.state.browser_tabs.previews,
        &workspace,
        params.url.as_deref(),
        params.port,
        params.preview,
    )?;
    let now = now_ms();
    let tab = ctx.state.browser_tabs.insert_tab(
        &workspace.id,
        BrowserTab {
            id: String::new(),
            workspace_id: workspace.id.clone(),
            url,
            title,
            active: params.activate,
            preview: params.preview,
            target_url,
            preview_host,
            source_path: None,
            created_at_ms: now,
            updated_at_ms: now,
        },
    )?;
    publish_tabs_changed(&ctx, &workspace.id);
    Ok(tab)
}

async fn list(ctx: RequestCtx, params: BrowserListParams) -> Result<BrowserList, ErrorBody> {
    if let Some(selector) = params.workspace {
        let workspace = resolve_workspace(&ctx, selector).await?;
        require_run_scope(
            &ctx.principal,
            browser::LIST,
            Some(&workspace.id),
            Some(&workspace.project_id),
        )?;
        return Ok(ctx.state.browser_tabs.list_workspace(&workspace.id));
    }
    let mut tabs = ctx.state.browser_tabs.list_all();
    if ctx.principal.run().is_some() {
        let domain = shared(&ctx);
        let mut allowed_ws: HashMap<String, bool> = HashMap::new();
        let mut filtered = Vec::with_capacity(tabs.len());
        for tab in tabs {
            let ok = if let Some(&cached) = allowed_ws.get(&tab.workspace_id) {
                cached
            } else {
                let ws_id = tab.workspace_id.clone();
                let d = domain.clone();
                let project_id = blocking(move || d.show_workspace(&ws_id))
                    .await
                    .ok()
                    .map(|ws| ws.project_id);
                let ok = require_run_scope(
                    &ctx.principal,
                    browser::LIST,
                    Some(&tab.workspace_id),
                    project_id.as_deref(),
                )
                .is_ok();
                allowed_ws.insert(tab.workspace_id.clone(), ok);
                ok
            };
            if ok {
                filtered.push(tab);
            }
        }
        tabs = filtered;
    }
    Ok(BrowserList {
        tabs,
        active_tab_id: None,
    })
}

async fn switch(ctx: RequestCtx, params: BrowserSwitchParams) -> Result<BrowserTab, ErrorBody> {
    let workspace =
        resolve_tab_workspace(&ctx, browser::SWITCH, &params.tab, params.workspace).await?;
    let tab = ctx
        .state
        .browser_tabs
        .switch_tab(&workspace.id, &params.tab)
        .ok_or_else(|| tab_not_found(&params.tab))?;
    publish_tabs_changed(&ctx, &workspace.id);
    Ok(tab)
}

async fn close(ctx: RequestCtx, params: BrowserCloseParams) -> Result<BrowserClosed, ErrorBody> {
    let workspace =
        resolve_tab_workspace(&ctx, browser::CLOSE, &params.tab, params.workspace).await?;
    let closed = ctx
        .state
        .browser_tabs
        .close_tab(&workspace.id, &params.tab)
        .ok_or_else(|| tab_not_found(&params.tab))?;
    publish_tabs_changed(&ctx, &workspace.id);
    Ok(closed)
}

async fn resolve_tab_workspace(
    ctx: &RequestCtx,
    method: &str,
    tab_id: &str,
    expected_workspace: Option<String>,
) -> Result<Workspace, ErrorBody> {
    let Some(ws_id) = ctx.state.browser_tabs.workspace_of(tab_id) else {
        return Err(tab_not_found(tab_id));
    };
    if let Some(selector) = expected_workspace {
        let expected = resolve_workspace(ctx, selector).await?;
        if expected.id != ws_id {
            return Err(tab_not_found(tab_id));
        }
        require_run_scope(
            &ctx.principal,
            method,
            Some(&expected.id),
            Some(&expected.project_id),
        )?;
        return Ok(expected);
    }
    let workspace = resolve_workspace(ctx, ws_id).await?;
    require_run_scope(
        &ctx.principal,
        method,
        Some(&workspace.id),
        Some(&workspace.project_id),
    )?;
    Ok(workspace)
}

fn tab_not_found(tab_id: &str) -> ErrorBody {
    ErrorBody::new(
        codes::BROWSER_TAB_NOT_FOUND,
        format!("no browser tab with id `{tab_id}`"),
    )
}

fn publish_tabs_changed(ctx: &RequestCtx, workspace_id: &str) {
    ctx.state.events.publish(ChangeEvent {
        topic: TOPIC_BROWSER_TABS_CHANGED.to_owned(),
        id: workspace_id.to_owned(),
    });
}

fn resolve_open_target(
    previews: &WorktreePreviewBook,
    workspace: &Workspace,
    url: Option<&str>,
    port: Option<u16>,
    preview: bool,
) -> Result<(String, Option<String>, Option<String>), ErrorBody> {
    if preview {
        return match (url, port) {
            (Some(raw), None) => {
                let (preview_url, preview_host, target_url) =
                    previews.rewrite_localhost_url(&workspace.id, &workspace.name, raw)?;
                Ok((preview_url, Some(target_url), Some(preview_host)))
            }
            (None, Some(port)) => {
                let (preview_url, preview_host, target_url) =
                    previews.preview_url_for_port(&workspace.id, &workspace.name, port);
                Ok((preview_url, Some(target_url), Some(preview_host)))
            }
            (Some(raw), Some(_)) => {
                let (preview_url, preview_host, target_url) =
                    previews.rewrite_localhost_url(&workspace.id, &workspace.name, raw)?;
                Ok((preview_url, Some(target_url), Some(preview_host)))
            }
            (None, None) => Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                "preview browser tabs require --port or a localhost URL",
            )),
        };
    }

    match (url, port) {
        (Some(raw), None) => Ok((validate_web_url(raw)?, None, None)),
        (None, Some(port)) => Ok((guessed_url("localhost", port), None, None)),
        (Some(_), Some(_)) => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "specify either url or port, not both",
        )),
        (None, None) => Ok(("about:blank".to_owned(), None, None)),
    }
}

fn validate_web_url(raw: &str) -> Result<String, ErrorBody> {
    if raw.is_empty() || raw.len() > MAX_URL_BYTES {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the browser URL is empty or exceeds the maximum length",
        ));
    }
    if raw.chars().any(char::is_control) || raw.chars().any(char::is_whitespace) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the browser URL must not contain whitespace or control characters",
        ));
    }
    if raw == "about:blank" {
        return Ok(raw.to_owned());
    }
    let rest = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))
        .ok_or_else(|| {
            ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                "browser.open accepts only http://, https://, or about:blank URLs",
            )
        })?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the browser URL is missing a host",
        ));
    }
    Ok(raw.to_owned())
}

fn sanitize_title(title: Option<String>) -> Result<Option<String>, ErrorBody> {
    let Some(title) = title else {
        return Ok(None);
    };
    if title.chars().any(char::is_control) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the tab title must not contain control characters",
        ));
    }
    let trimmed = title.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}
