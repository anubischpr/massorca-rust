//! The Work panel's strip and panes on the Canvas (D-SH-17, WorkPanelTabs.md, TerminalSurface.md).
//! The strip lists the terminals the store holds for the selected workspace. A selected terminal
//! with a view shows its TerminalSurface, attached through the bridge. Closing a running terminal's
//! tab asks first; "Keep running" drops the view and the process goes on in the service (decision
//! 0033), so its tab stays and "Show terminal" attaches it again.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, Context, ElementId, Entity, Focusable, Subscription, Task,
    WeakEntity, Window, div, px,
};
use massorca_client::AttachUpdate;
use massorca_protocol::methods::browser::{
    BrowserCloseParams, BrowserOpenParams, BrowserSwitchParams, BrowserTab,
};
use massorca_protocol::methods::files::{FileRead, FileReadParams, FileTabKind};
use massorca_protocol::methods::git::diff::{GitDiffFile, GitDiffFileParams};
use massorca_protocol::methods::terminals::Terminal;
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::browser_chrome::{BrowserAction, BrowserChrome, resolve_address};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::dialog::{Dialog, DialogVariant};
use massorca_ui::components::diff_view::{DiffAction, DiffModel, DiffStatus, DiffView, FileStatus};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::terminal_surface::TerminalSurface;
use massorca_ui::components::terminal_surface::feed::FeedOutcome;
use massorca_ui::components::terminal_surface::grid_paint;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::components::work_panel_tabs::{
    WorkPanelTabs, WorkTab, WorkTabKind, WorkTabsAction,
};
use massorca_ui::tokens::{
    LAYOUT_WORKPANEL_DEFAULT, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use super::Shell;
use super::session_grid::pane_grid;
#[cfg(target_os = "windows")]
use super::webview_host::{EnvApplier, capture_windows_env};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::webview_host::{HostWindowHandle, MAX_RECYCLED_WEBVIEWS, defer_drop_webview};
use crate::model::regions::Region;
use crate::model::session_ended::is_agent_run_terminal;
use crate::model::source_control_diff::{diff_status, parse_patch};
use crate::model::terminals::{new_terminal_params, shell_setting};
#[cfg(target_os = "macos")]
use crate::model::work_panel::profile_data_store_id;
use crate::model::work_panel::{
    BrowserTabModel, CloseStep, FileTabModel, LogicalRect, MARKDOWN_LATER, MOBILE_LATER,
    NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS, PhysicalRect, TerminalStrip, WebViewVisibility,
    WebViewVisibilityInput, WorkPanelTab, WorkTabId, active_service_browser_tab_id,
    active_service_file_tab_id, close_step, detached_text, is_allowed_webview_navigation,
    navigation_url, new_terminal_grid, next_selection_after_browser_close,
    next_selection_after_file_close, popup_target_url, reorder_browser_tabs,
    resolve_webview_visibility, scale_rect_to_physical, site_security, status_banner,
    terminal_strip, terminal_unavailable, work_panel_strip_with_files, workspace_file_tabs,
};
use crate::service::{
    AttachRole, ConnectionState, Refusal, ServiceHandle, StoreState, StreamEnd, TerminalStream,
    TerminalStreamItem, feed_events,
};

/// The shell new terminals start (SET-01); empty uses the host default.
const TERMINAL_SHELL_KEY: &str = "terminal.shell";

/// One terminal's view: its surface, and the task that follows it through the bridge. Dropping
/// the view detaches; the terminal keeps running.
#[derive(Debug)]
pub(super) struct TerminalView {
    pub(super) surface: Entity<TerminalSurface>,
    _follow: Task<()>,
    /// Why the attach was refused; the pane offers Retry until an attach works.
    pub(super) failure: Option<String>,
}

/// Async notifications coming from a `wry::WebView` back to `Shell`.
#[derive(Clone, Debug)]
pub(super) enum BrowserEngineEvent {
    TitleChanged(String),
    LoadStarted(String),
    LoadFinished(String),
    OpenTabRequested(String),
}

/// Rebindable event sender passed into a mounted child `wry::WebView` so recycled hosts can
/// route callbacks to a newly opened browser tab without recreating the WebView.
pub(super) type BrowserEventSink = Rc<RefCell<UnboundedSender<BrowserEngineEvent>>>;

/// A detached `wry::WebView` kept in the warm pool after its tab closes so reopening skips
/// WebView2 environment/controller creation and avoids nested message-pump re-entrancy.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) struct RecycledBrowserWebView {
    pub(super) webview: wry::WebView,
    pub(super) events_sink: BrowserEventSink,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
impl std::fmt::Debug for RecycledBrowserWebView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecycledBrowserWebView")
            .finish_non_exhaustive()
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) type RemovedBrowserWebViews = Vec<RecycledBrowserWebView>;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(super) type RemovedBrowserWebViews = ();

struct BrowserMountPlan {
    data_directory: Option<PathBuf>,
    #[cfg(target_os = "windows")]
    cached_env: Option<EnvApplier>,
}

/// Synchronized state of a child WebView host, shared between prepaint and `Shell` overlay/focus rules.
#[derive(Default)]
pub(super) struct BrowserHostSync {
    pub(super) last_logical_bounds: Option<LogicalRect>,
    pub(super) last_physical_bounds: Option<PhysicalRect>,
    pub(super) last_scale_factor: Option<f32>,
    pub(super) visible: bool,
    pub(super) mounted: bool,
    pub(super) mounting: bool,
    pub(super) mount_error: Option<String>,
    pub(super) focus_returned_count: u32,
    pub(super) focus_page_count: u32,
    pub(super) back_count: u32,
    pub(super) forward_count: u32,
    pub(super) reload_count: u32,
    pub(super) stop_count: u32,
    pub(super) loaded_urls: Vec<String>,
    pending_url: Option<String>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    mounted_host: Option<RecycledBrowserWebView>,
}

impl std::fmt::Debug for BrowserHostSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserHostSync")
            .field("last_logical_bounds", &self.last_logical_bounds)
            .field("last_physical_bounds", &self.last_physical_bounds)
            .field("last_scale_factor", &self.last_scale_factor)
            .field("visible", &self.visible)
            .field("mounted", &self.mounted)
            .field("mounting", &self.mounting)
            .field("mount_error", &self.mount_error)
            .field("focus_returned_count", &self.focus_returned_count)
            .field("focus_page_count", &self.focus_page_count)
            .field("back_count", &self.back_count)
            .field("forward_count", &self.forward_count)
            .field("reload_count", &self.reload_count)
            .field("stop_count", &self.stop_count)
            .field("loaded_urls", &self.loaded_urls)
            .finish_non_exhaustive()
    }
}

impl BrowserHostSync {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    fn webview(&self) -> Option<&wry::WebView> {
        self.mounted_host.as_ref().map(|host| &host.webview)
    }

    fn hide_and_return_focus(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.set_visible(false);
            let _ = webview.focus_parent();
        }
        if self.visible {
            self.visible = false;
            self.focus_returned_count += 1;
        }
    }

    fn return_focus_to_parent(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.focus_parent();
        }
        self.focus_returned_count += 1;
    }

    fn focus_page(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.focus();
        }
        self.focus_page_count += 1;
    }

    fn load_url(&mut self, url: &str) {
        self.loaded_urls.push(url.to_owned());
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.load_url(url);
            return;
        }
        self.pending_url = Some(url.to_owned());
    }

    fn go_back(&mut self) {
        self.back_count += 1;
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.go_back();
        }
    }

    fn go_forward(&mut self) {
        self.forward_count += 1;
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.go_forward();
        }
    }

    fn reload(&mut self) {
        self.reload_count += 1;
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.reload();
        }
    }

    fn stop(&mut self) {
        self.stop_count += 1;
        self.eval_script("window.stop();");
    }

    fn history_state(&self) -> Option<(bool, bool)> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let can_back = webview.can_go_back().unwrap_or(false);
            let can_forward = webview.can_go_forward().unwrap_or(false);
            return Some((can_back, can_forward));
        }
        None
    }

    fn eval_script(&self, script: &str) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.evaluate_script(script);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = script;
    }

    fn set_zoom(&self, zoom_percent: u32) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.zoom(f64::from(zoom_percent) / 100.0);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = zoom_percent;
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    fn take_for_recycle(&mut self) -> Option<RecycledBrowserWebView> {
        self.hide_and_return_focus();
        self.mounted = false;
        self.mounting = false;
        self.pending_url = None;
        let recycled = self.mounted_host.take()?;
        let _ = recycled.webview.load_url("about:blank");
        Some(recycled)
    }
}

/// One browser tab's live view state in `Shell`.
#[derive(Debug)]
pub(super) struct BrowserView {
    pub(super) address: Entity<TextField>,
    pub(super) host_sync: Rc<RefCell<BrowserHostSync>>,
    pub(super) events_tx: UnboundedSender<BrowserEngineEvent>,
    _address_sub: Subscription,
    _events_task: Task<()>,
}

/// Per-workspace browser tabs and their live WebView hosts owned by `Shell`.
#[derive(Default)]
pub(super) struct BrowserTabsState {
    next_id: u64,
    pub(super) tabs_by_workspace: BTreeMap<String, Vec<BrowserTabModel>>,
    pub(super) selected_by_workspace: BTreeMap<String, WorkTabId>,
    pub(super) last_service_active: BTreeMap<String, String>,
    pub(super) pending_closes: std::collections::BTreeSet<String>,
    pub(super) views: BTreeMap<String, BrowserView>,
    pub(super) active_page_rect: Rc<Cell<Option<LogicalRect>>>,
    pub(super) active_browser_id: Option<String>,
    pub(super) data_directory: Option<PathBuf>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub(super) recycled_webviews: Vec<RecycledBrowserWebView>,
    #[cfg(target_os = "windows")]
    pub(super) cached_env: Option<EnvApplier>,
}

impl std::fmt::Debug for BrowserTabsState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTabsState")
            .field("next_id", &self.next_id)
            .field("tabs_by_workspace", &self.tabs_by_workspace)
            .field("selected_by_workspace", &self.selected_by_workspace)
            .field("last_service_active", &self.last_service_active)
            .field("pending_closes", &self.pending_closes)
            .field("views", &self.views)
            .field("active_browser_id", &self.active_browser_id)
            .field("data_directory", &self.data_directory)
            .finish_non_exhaustive()
    }
}

/// Per-workspace file and diff tabs synced from `file-tabs/1` and their loaded bodies.
#[derive(Debug, Default)]
pub(super) struct FileTabsState {
    pub(super) tabs_by_workspace: BTreeMap<String, Vec<FileTabModel>>,
    pub(super) last_service_active: BTreeMap<String, String>,
    /// Tabs closed locally in the Work panel (`tab_id -> updated_at_ms`), so re-opening surfaces them.
    pub(super) dismissed: BTreeMap<String, i64>,
    pub(super) contents: BTreeMap<String, LoadedFileTab>,
    request_seq: u64,
}

#[derive(Debug)]
pub(super) struct LoadedFileTab {
    pub(super) updated_at_ms: i64,
    pub(super) request_id: u64,
    pub(super) state: FileTabLoad,
}

#[derive(Debug)]
pub(super) enum FileTabLoad {
    Loading,
    FileReady(FileRead),
    DiffReady {
        model: Rc<DiffModel>,
        status: DiffStatus,
        truncated: bool,
    },
    Failed(String),
}

impl BrowserTabsState {
    pub(super) fn set_data_directory(&mut self, dir: Option<PathBuf>) {
        if self.data_directory == dir {
            return;
        }
        self.data_directory = dir;
        #[cfg(target_os = "windows")]
        {
            self.cached_env = None;
        }
    }
}

/// Returns whether a closed child WebView should be kept in the warm recycling pool.
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) fn should_keep_recycled_webview(pool_len: usize) -> bool {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        pool_len < MAX_RECYCLED_WEBVIEWS
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        pool_len < 2
    }
}

/// What the Work panel draws this frame, gathered by the shell.
pub(super) struct WorkFrame {
    shell: WeakEntity<Shell>,
    tabs: Vec<WorkTab>,
    selected: usize,
    unavailable: Vec<(WorkTabKind, &'static str)>,
    body: WorkBody,
    /// A refused call, under the strip: its title and its reason.
    notice: Option<(String, String)>,
}

/// How many frames a new terminal waits for the Work panel's pane to paint before it opens at the fixed size.
pub(super) const PANE_WAIT_FRAMES: u8 = 3;

/// The body under the strip, for the selected tab.
enum WorkBody {
    /// No terminal or browser tab to show: the strip alone, with its empty state when it has no tabs.
    Empty,
    /// A new terminal waits for the pane to paint its size: a blank pane, measured by the probe.
    Measuring { size: Rc<Cell<Option<(f32, f32)>>> },
    /// The selected terminal has no view; "Show terminal" attaches it.
    Detached {
        workspace: String,
        terminal: String,
        text: &'static str,
        banner: Option<&'static str>,
    },
    /// The selected terminal's pane, or the refusal of its attach.
    Pane {
        workspace: String,
        terminal: String,
        surface: Entity<TerminalSurface>,
        banner: Option<&'static str>,
        failure: Option<String>,
        /// Where the pane records its size as it paints (`Shell::work_panel_size`).
        size: Rc<Cell<Option<(f32, f32)>>>,
    },
    /// The selected browser tab's chrome and `wry` child WebView slot.
    Browser {
        tab: BrowserTabModel,
        address: Entity<TextField>,
        host_sync: Rc<RefCell<BrowserHostSync>>,
        events_tx: UnboundedSender<BrowserEngineEvent>,
        visibility: WebViewVisibility,
        page_rect: Rc<Cell<Option<LogicalRect>>>,
        pane_size: Rc<Cell<Option<(f32, f32)>>>,
    },
    /// The selected file or diff tab from `file-tabs/1`.
    File {
        tab: FileTabModel,
        body: FileTabBody,
    },
}

enum FileTabBody {
    Loading,
    FileText {
        lines: Vec<String>,
        binary: bool,
        too_large: bool,
        size: u64,
    },
    Diff {
        model: Rc<DiffModel>,
        status: DiffStatus,
        truncated: bool,
        connected: bool,
    },
    Failed(String),
}

/// What one attach update left to do.
pub(super) enum Step {
    Continue,
    /// The emulator lost its place (a gap or a broken item): attach again without an offset.
    Reattach,
}

/// How one attach ended.
enum Flow {
    /// The link dropped: attach again once it is back.
    Attach,
    Done,
}

impl Shell {
    /// Whether the Work panel is currently visible with a browser tab selected.
    pub(super) fn has_active_browser_tab(&self, cx: &App) -> Option<String> {
        if !self.model.region_visible(Region::WorkPanel) || self.pane_waits > 0 {
            return None;
        }
        let workspace = self.model.selected_workspace()?;
        let state = self.store.read(cx).state();
        let terminals = terminal_strip(state, workspace, self.model.terminal_selection());
        let browsers = self
            .browser
            .tabs_by_workspace
            .get(workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let files = self
            .file_tabs
            .tabs_by_workspace
            .get(workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let strip = work_panel_strip_with_files(
            &terminals,
            browsers,
            files,
            self.browser.selected_by_workspace.get(workspace),
        );
        match strip.selected.and_then(|idx| strip.tabs.get(idx)) {
            Some(WorkPanelTab::Browser(tab)) => Some(tab.id.clone()),
            _ => None,
        }
    }

    /// Hides every child WebView that is not the active visible tab (for overlay occlusion or tab/panel switches).
    pub(super) fn sync_browser_visibility(
        browser: &mut BrowserTabsState,
        active_browser_id: Option<&str>,
        occluded: bool,
    ) {
        browser.active_browser_id = if occluded {
            None
        } else {
            active_browser_id.map(str::to_owned)
        };
        if active_browser_id.is_none() || occluded {
            browser.active_page_rect.set(None);
        }
        for (id, view) in &browser.views {
            if occluded || active_browser_id != Some(id.as_str()) {
                view.host_sync.borrow_mut().hide_and_return_focus();
            }
        }
    }

    /// Immediately hides all native child WebViews before opening a modal overlay like the Command Palette.
    pub(super) fn hide_browser_webviews_for_overlay(&mut self) {
        self.browser.active_browser_id = None;
        self.browser.active_page_rect.set(None);
        for view in self.browser.views.values() {
            view.host_sync.borrow_mut().hide_and_return_focus();
        }
        self.hide_prototype_webview_for_overlay();
    }

    /// Hands native and GPUI focus back when a pointer down lands outside the active child WebView rectangle.
    pub(super) fn handle_window_mouse_down(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        if let Some(active_id) = self.browser.active_browser_id.as_deref()
            && let Some(page_rect) = self.browser.active_page_rect.get()
            && !page_rect.contains(x, y)
        {
            if let Some(view) = self.browser.views.get(active_id) {
                let mut sync = view.host_sync.borrow_mut();
                if sync.visible {
                    sync.return_focus_to_parent();
                }
            }
            if window.focused(cx).is_none() {
                window.focus(&self.focus, cx);
            }
        }
        self.handle_prototype_window_mouse_down(x, y, window, cx);
    }

    /// The Work panel as this frame draws it: the selected workspace's strip, and the body of its
    /// selected terminal or browser tab.
    pub(super) fn work_frame(
        &self,
        shell: WeakEntity<Shell>,
        overlay_visibility: WebViewVisibilityInput,
        cx: &App,
    ) -> WorkFrame {
        let state = self.store.read(cx).state();
        let workspace = self.model.selected_workspace().map(str::to_owned);
        let terminals = match &workspace {
            Some(id) => terminal_strip(state, id, self.model.terminal_selection()),
            None => TerminalStrip::default(),
        };
        let browsers = workspace
            .as_deref()
            .and_then(|id| self.browser.tabs_by_workspace.get(id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let files = workspace
            .as_deref()
            .and_then(|id| self.file_tabs.tabs_by_workspace.get(id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let selected_id = workspace
            .as_deref()
            .and_then(|id| self.browser.selected_by_workspace.get(id));
        let strip = work_panel_strip_with_files(&terminals, browsers, files, selected_id);
        let mut unavailable = Vec::new();
        if let Some(reason) =
            terminal_unavailable(workspace.is_some(), state.connection.is_connected())
        {
            unavailable.push((WorkTabKind::Terminal, reason));
        }
        if workspace.is_none() {
            unavailable.push((WorkTabKind::Browser, "Choose a workspace first."));
        }
        unavailable.extend([
            (WorkTabKind::Markdown, MARKDOWN_LATER),
            (WorkTabKind::MobileEmulator, MOBILE_LATER),
        ]);
        let body = if self.pane_waits > 0 {
            WorkBody::Measuring {
                size: self.work_panel_size.clone(),
            }
        } else {
            match (
                workspace,
                strip.selected.and_then(|index| strip.tabs.get(index)),
            ) {
                (Some(workspace), Some(WorkPanelTab::Terminal(tab))) => {
                    match self.terminal_views.get(&tab.id) {
                        Some(view) => WorkBody::Pane {
                            workspace,
                            terminal: tab.id.clone(),
                            surface: view.surface.clone(),
                            banner: status_banner(tab.status),
                            failure: view.failure.clone(),
                            size: self.work_panel_size.clone(),
                        },
                        None => WorkBody::Detached {
                            workspace,
                            terminal: tab.id.clone(),
                            text: detached_text(tab.status),
                            banner: status_banner(tab.status),
                        },
                    }
                }
                (Some(_), Some(WorkPanelTab::Browser(tab))) => {
                    match self.browser.views.get(&tab.id) {
                        Some(view) => {
                            let bounds_non_empty = view
                                .host_sync
                                .borrow()
                                .last_logical_bounds
                                .is_none_or(LogicalRect::is_non_empty);
                            let visibility = resolve_webview_visibility(WebViewVisibilityInput {
                                work_panel_visible: true,
                                browser_tab_selected: true,
                                bounds_non_empty,
                                ..overlay_visibility
                            });
                            WorkBody::Browser {
                                tab: tab.clone(),
                                address: view.address.clone(),
                                host_sync: view.host_sync.clone(),
                                events_tx: view.events_tx.clone(),
                                visibility,
                                page_rect: self.browser.active_page_rect.clone(),
                                pane_size: self.work_panel_size.clone(),
                            }
                        }
                        None => WorkBody::Empty,
                    }
                }
                (Some(_), Some(WorkPanelTab::File(tab))) => {
                    let body = self.file_tab_body(tab, state.connection.is_connected());
                    WorkBody::File {
                        tab: tab.clone(),
                        body,
                    }
                }
                _ => WorkBody::Empty,
            }
        };
        WorkFrame {
            shell,
            tabs: strip
                .tabs
                .iter()
                .map(|tab| match tab {
                    WorkPanelTab::Terminal(tab) => {
                        WorkTab::new(WorkTabKind::Terminal, tab.title.clone())
                    }
                    WorkPanelTab::Browser(tab) => {
                        WorkTab::new(WorkTabKind::Browser, tab.title.clone())
                            .loading(tab.loading)
                            .path(tab.tooltip_text())
                    }
                    WorkPanelTab::File(tab) => {
                        WorkTab::new(WorkTabKind::Markdown, tab.title.clone())
                            .path(tab.tooltip_text())
                    }
                })
                .collect(),
            selected: strip.selected.unwrap_or(0),
            unavailable,
            body,
            notice: self.terminal_notice.clone(),
        }
    }

    /// The start page's "Open terminal": shows the Work panel and opens a terminal in `workspace`.
    pub(super) fn open_terminal(
        &mut self,
        workspace: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.show_region(Region::WorkPanel);
        self.create_terminal(workspace, window, cx);
        cx.notify();
    }

    /// "Open in Work panel" (title bar): shows the Work panel with `terminal` of `workspace` selected, leaving the
    /// focus where it is.
    pub(super) fn open_session_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        cx: &mut Context<Self>,
    ) {
        self.model.show_region(Region::WorkPanel);
        self.reveal_terminal(workspace, terminal, cx);
    }

    /// `terminal.create` in `workspace`. The new terminal is selected and focused once the service
    /// answers; a refusal says why under the strip.
    ///
    /// The grid comes from the pane's measured size, which only a paint records. Until the Work
    /// panel has painted once, the create waits for that frame: a ConPTY that grows after its first
    /// draw leaves a gap under a TUI, so the terminal must open at the grid its pane will show.
    fn create_terminal(&mut self, workspace: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.service.is_none() {
            return;
        }
        if self.work_panel_size.get().is_some() {
            self.send_create(workspace, window, cx);
        } else {
            self.pane_waits += 1;
            self.await_pane(workspace, PANE_WAIT_FRAMES, window, cx);
        }
    }

    /// Runs on the next frame, before it draws: sends the create once the pane has a size, or once
    /// `frames` more frames have passed without one (the panel is hidden), which opens it at the fallback grid.
    fn await_pane(
        &mut self,
        workspace: String,
        frames: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let shell = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                if shell.work_panel_size.get().is_some() || frames == 0 {
                    shell.pane_waits -= 1;
                    shell.send_create(workspace, window, cx);
                } else {
                    shell.await_pane(workspace, frames - 1, window, cx);
                }
                cx.notify();
            });
        });
    }

    /// `terminal.create` in `workspace` at the grid `work_panel_grid` gives now.
    fn send_create(&mut self, workspace: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let (cols, rows) = self.work_panel_grid(cx);
        let shell_program = shell_setting(
            self.store
                .read(cx)
                .state()
                .config_value(TERMINAL_SHELL_KEY)
                .map(|config| &config.value),
        );
        let params = new_terminal_params(&workspace, cols, rows, shell_program);
        let window_handle = window.window_handle();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.create_terminal(params).await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.show_created_terminal(&workspace, answer, window, cx);
                });
            });
        })
        .detach();
    }

    /// The grid a new Work panel terminal opens at (`new_terminal_grid`): the grid its pane fits now, else the grid a
    /// Work panel pane last applied, else the fixed size.
    pub(super) fn work_panel_grid(&self, cx: &App) -> (u16, u16) {
        let measured = self.work_panel_size.get().and_then(|(width, height)| {
            let cell = grid_paint::cell_metrics(cx)?;
            Some(pane_grid(width, height, cell))
        });
        new_terminal_grid(measured, self.work_panel_applied)
    }

    /// Remembers the grid a Work panel pane applied, the fallback for a new terminal's grid.
    fn note_work_panel_grid(&mut self, cols: u16, rows: u16) {
        self.work_panel_applied = Some((cols, rows));
    }

    fn show_created_terminal(
        &mut self,
        workspace: &str,
        answer: Result<Terminal, Refusal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(terminal) => self.select_terminal(workspace, &terminal.id, window, cx),
            Err(refusal) => {
                self.terminal_notice =
                    Some(("The terminal did not open.".to_owned(), refusal.message()));
            }
        }
        cx.notify();
    }

    /// Selects `terminal` in `workspace`'s strip, attaches its view when it has none, and focuses
    /// its pane.
    pub(super) fn select_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_terminal(workspace, terminal, cx);
        if let Some(view) = self.terminal_views.get(terminal) {
            let focus = view.surface.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Selects `terminal` in `workspace`'s strip and attaches its view when it has none, without
    /// moving the focus. The tab shows once the store lists the terminal.
    pub(super) fn reveal_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        cx: &mut Context<Self>,
    ) {
        self.model.select_terminal(workspace, terminal);
        self.browser.selected_by_workspace.insert(
            workspace.to_owned(),
            WorkTabId::Terminal(terminal.to_owned()),
        );
        self.terminal_notice = None;
        if !self.terminal_views.contains_key(terminal) {
            self.attach_view(workspace, terminal, cx);
        }
        cx.notify();
    }

    /// Creates the view of `terminal` and starts following it through the bridge.
    pub(super) fn attach_view(&mut self, workspace: &str, terminal: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let shell = cx.entity().downgrade();
        // An agent run's exit is answered by its session view, so its pane offers no Restart.
        let restart = !is_agent_run_terminal(&self.store.read(cx).state().agents, terminal);
        let surface = new_surface(
            shell,
            service.clone(),
            workspace.to_owned(),
            terminal.to_owned(),
            restart,
            cx,
        );
        let (pane, id) = (surface.clone(), terminal.to_owned());
        let follow = cx.spawn(async move |this, cx| {
            follow_terminal(this, pane, service, id, cx).await;
        });
        self.terminal_views.insert(
            terminal.to_owned(),
            TerminalView {
                surface,
                _follow: follow,
                failure: None,
            },
        );
    }

    /// The Work panel's strip asks for an action on one of its tabs (WorkPanelTabs.md).
    pub(super) fn work_action(
        &mut self,
        action: WorkTabsAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.model.selected_workspace().map(str::to_owned) else {
            return;
        };
        let terminals = terminal_strip(
            self.store.read(cx).state(),
            &workspace,
            self.model.terminal_selection(),
        );
        let browsers = self
            .browser
            .tabs_by_workspace
            .get(&workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let files = self
            .file_tabs
            .tabs_by_workspace
            .get(&workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let strip = work_panel_strip_with_files(
            &terminals,
            browsers,
            files,
            self.browser.selected_by_workspace.get(&workspace),
        );
        match action {
            WorkTabsAction::Select(index) => match strip.tabs.get(index) {
                Some(WorkPanelTab::Terminal(tab)) => {
                    let terminal = tab.id.clone();
                    self.select_terminal(&workspace, &terminal, window, cx);
                }
                Some(WorkPanelTab::Browser(tab)) => {
                    let tab_id = tab.id.clone();
                    let service_synced = tab.service_synced;
                    self.browser
                        .selected_by_workspace
                        .insert(workspace.clone(), WorkTabId::Browser(tab_id.clone()));
                    self.terminal_notice = None;
                    if service_synced {
                        self.switch_service_browser_tab(&workspace, &tab_id, cx);
                    }
                }
                Some(WorkPanelTab::File(tab)) => {
                    let tab_model = tab.clone();
                    self.browser
                        .selected_by_workspace
                        .insert(workspace, WorkTabId::File(tab_model.id.clone()));
                    self.terminal_notice = None;
                    self.ensure_file_tab_loaded(&tab_model, cx);
                }
                None => {}
            },
            WorkTabsAction::Close(index) => match strip.tabs.get(index) {
                Some(WorkPanelTab::Terminal(tab)) => match close_step(tab.status) {
                    CloseStep::Forget => self.close_terminal(&tab.id, cx),
                    CloseStep::AskWhetherToStop => self.stop_prompt = Some(tab.id.clone()),
                },
                Some(WorkPanelTab::Browser(tab)) => {
                    self.close_browser_tab(&workspace, &tab.id, cx);
                }
                Some(WorkPanelTab::File(tab)) => {
                    self.close_file_tab(&workspace, &tab.id, tab.updated_at_ms, cx);
                }
                None => {}
            },
            WorkTabsAction::Add | WorkTabsAction::New(WorkTabKind::Terminal) => {
                self.create_terminal(workspace, window, cx);
            }
            WorkTabsAction::New(WorkTabKind::Browser) => {
                self.open_browser_tab(&workspace, None, window, cx);
            }
            WorkTabsAction::Move { from, to } => {
                if let Some(browsers) = self.browser.tabs_by_workspace.get_mut(&workspace) {
                    reorder_browser_tabs(browsers, terminals.tabs.len(), from, to);
                }
            }
            WorkTabsAction::New(_) => {}
        }
        cx.notify();
    }

    /// Synchronizes service-reported browser, file, and diff tabs into the Work panel model,
    /// returning any removed browser WebViews to recycle/drop outside store borrow scopes.
    pub(super) fn sync_store_work_tabs(&mut self, state: &StoreState) -> RemovedBrowserWebViews {
        let workspaces: std::collections::BTreeSet<String> = state
            .workspaces
            .iter()
            .map(|w| w.id.clone())
            .chain(state.browser_tabs.iter().map(|t| t.workspace_id.clone()))
            .chain(state.file_tabs.iter().map(|t| t.workspace_id.clone()))
            .chain(self.browser.tabs_by_workspace.keys().cloned())
            .chain(self.file_tabs.tabs_by_workspace.keys().cloned())
            .collect();
        let selected_workspace = self.model.selected_workspace().map(str::to_owned);
        let mut reveal_work_panel = false;

        for workspace in workspaces {
            let service_browsers: Vec<&BrowserTab> = state
                .browser_tabs
                .iter()
                .filter(|tab| {
                    tab.workspace_id == workspace && !self.browser.pending_closes.contains(&tab.id)
                })
                .collect();
            if state.browser_tabs_offered || !service_browsers.is_empty() {
                let entry = self
                    .browser
                    .tabs_by_workspace
                    .entry(workspace.clone())
                    .or_default();
                entry.retain(|tab| {
                    !tab.service_synced || service_browsers.iter().any(|svc| svc.id == tab.id)
                });
                for svc in &service_browsers {
                    if let Some(existing) = entry.iter_mut().find(|tab| tab.id == svc.id) {
                        existing.sync_from_service(svc);
                    } else {
                        entry.push(BrowserTabModel::from_service(svc));
                    }
                }
                if entry.is_empty() {
                    self.browser.tabs_by_workspace.remove(&workspace);
                }
            }
            let valid_browser_ids: std::collections::BTreeSet<String> = self
                .browser
                .tabs_by_workspace
                .get(&workspace)
                .into_iter()
                .flatten()
                .map(|tab| tab.id.clone())
                .collect();

            let next_browser_active =
                active_service_browser_tab_id(state, &workspace).map(str::to_owned);
            let prev_browser_active = self.browser.last_service_active.get(&workspace).cloned();
            if next_browser_active != prev_browser_active {
                match &next_browser_active {
                    Some(id) if !self.browser.pending_closes.contains(id) => {
                        self.browser
                            .last_service_active
                            .insert(workspace.clone(), id.clone());
                        self.browser
                            .selected_by_workspace
                            .insert(workspace.clone(), WorkTabId::Browser(id.clone()));
                        if selected_workspace.as_deref() == Some(workspace.as_str()) {
                            reveal_work_panel = true;
                        }
                    }
                    _ => {
                        self.browser.last_service_active.remove(&workspace);
                    }
                }
            }

            let files: Vec<FileTabModel> = workspace_file_tabs(state, &workspace)
                .into_iter()
                .filter(|tab| self.file_tabs.dismissed.get(&tab.id) != Some(&tab.updated_at_ms))
                .collect();
            if files.is_empty() {
                self.file_tabs.tabs_by_workspace.remove(&workspace);
            } else {
                self.file_tabs
                    .tabs_by_workspace
                    .insert(workspace.clone(), files);
            }

            let next_file_active = active_service_file_tab_id(state, &workspace).map(str::to_owned);
            let prev_file_active = self.file_tabs.last_service_active.get(&workspace).cloned();
            if next_file_active != prev_file_active {
                match &next_file_active {
                    Some(id) => {
                        self.file_tabs
                            .last_service_active
                            .insert(workspace.clone(), id.clone());
                        if let Some(tab) = self
                            .file_tabs
                            .tabs_by_workspace
                            .get(&workspace)
                            .and_then(|tabs| tabs.iter().find(|t| t.id == *id))
                        {
                            let linked_active = tab
                                .browser_tab_id
                                .as_deref()
                                .filter(|_| tab.preview)
                                .filter(|btab_id| {
                                    next_browser_active.as_deref() == Some(*btab_id)
                                        || valid_browser_ids.contains(*btab_id)
                                });
                            if let Some(btab_id) = linked_active {
                                self.browser.selected_by_workspace.insert(
                                    workspace.clone(),
                                    WorkTabId::Browser(btab_id.to_owned()),
                                );
                            } else {
                                self.browser
                                    .selected_by_workspace
                                    .insert(workspace.clone(), WorkTabId::File(id.clone()));
                            }
                            if selected_workspace.as_deref() == Some(workspace.as_str()) {
                                reveal_work_panel = true;
                            }
                        }
                    }
                    None => {
                        self.file_tabs.last_service_active.remove(&workspace);
                    }
                }
            }

            if let Some(WorkTabId::Browser(sel_id)) =
                self.browser.selected_by_workspace.get(&workspace)
                && !valid_browser_ids.contains(sel_id)
            {
                if let Some(active_id) = &next_browser_active
                    && valid_browser_ids.contains(active_id)
                {
                    self.browser
                        .selected_by_workspace
                        .insert(workspace.clone(), WorkTabId::Browser(active_id.clone()));
                } else {
                    self.browser.selected_by_workspace.remove(&workspace);
                }
            }
            if let Some(WorkTabId::File(sel_id)) =
                self.browser.selected_by_workspace.get(&workspace)
                && !self
                    .file_tabs
                    .tabs_by_workspace
                    .get(&workspace)
                    .is_some_and(|tabs| tabs.iter().any(|t| t.id == *sel_id))
            {
                self.browser.selected_by_workspace.remove(&workspace);
            }
        }

        let live_browser_ids: std::collections::BTreeSet<String> = self
            .browser
            .tabs_by_workspace
            .values()
            .flatten()
            .map(|tab| tab.id.clone())
            .collect();
        let gone_views: Vec<String> = self
            .browser
            .views
            .keys()
            .filter(|id| !live_browser_ids.contains(*id))
            .cloned()
            .collect();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let mut removed_webviews = Vec::new();
        for id in gone_views {
            if let Some(view) = self.browser.views.remove(&id) {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                if let Some(recycled) = view.host_sync.borrow_mut().take_for_recycle() {
                    removed_webviews.push(recycled);
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                view.host_sync.borrow_mut().hide_and_return_focus();
            }
            if self.browser.active_browser_id.as_deref() == Some(id.as_str()) {
                self.browser.active_browser_id = None;
                self.browser.active_page_rect.set(None);
            }
        }

        let live_file_ids: std::collections::BTreeSet<String> =
            state.file_tabs.iter().map(|tab| tab.id.clone()).collect();
        self.file_tabs
            .contents
            .retain(|id, _| live_file_ids.contains(id));
        self.file_tabs
            .dismissed
            .retain(|id, _| live_file_ids.contains(id));

        if reveal_work_panel {
            self.model.show_region(Region::WorkPanel);
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            removed_webviews
        }
    }

    pub(super) fn recycle_browser_webviews(
        &mut self,
        removed: RemovedBrowserWebViews,
        cx: &mut Context<Self>,
    ) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        for recycled in removed {
            self.recycle_or_drop_webview(recycled, cx);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = (removed, cx);
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    fn recycle_or_drop_webview(
        &mut self,
        recycled: RecycledBrowserWebView,
        cx: &mut Context<Self>,
    ) {
        if should_keep_recycled_webview(self.browser.recycled_webviews.len()) {
            self.browser.recycled_webviews.push(recycled);
        } else {
            defer_drop_webview(recycled.webview, cx);
        }
    }

    /// Materializes `BrowserView`s for synced browser tabs and starts loading the selected file or
    /// diff tab's content when needed.
    pub(super) fn sync_work_panel_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_browser_web_context(cx);
        let missing_views: Vec<(String, String)> = self
            .browser
            .tabs_by_workspace
            .values()
            .flatten()
            .filter(|tab| !self.browser.views.contains_key(&tab.id))
            .map(|tab| (tab.id.clone(), tab.url.clone()))
            .collect();
        for (id, url) in missing_views {
            let view = self.create_browser_view(&id, &url, false, window, cx);
            self.browser.views.insert(id, view);
        }

        for tab in self.browser.tabs_by_workspace.values().flatten() {
            if let Some(view) = self.browser.views.get(&tab.id)
                && !tab.url.is_empty()
                && !tab.url.eq_ignore_ascii_case("about:blank")
            {
                let mut sync = view.host_sync.borrow_mut();
                if sync.loaded_urls.last().map(String::as_str) != Some(tab.url.as_str()) {
                    sync.load_url(&tab.url);
                    drop(sync);
                    let is_focused = view.address.read(cx).focus_handle(cx).is_focused(window);
                    if !is_focused {
                        view.address
                            .update(cx, |field, cx| field.set_text(&tab.url, window, cx));
                    }
                }
            }
        }

        let Some(workspace) = self.model.selected_workspace().map(str::to_owned) else {
            return;
        };
        let terminals = terminal_strip(
            self.store.read(cx).state(),
            &workspace,
            self.model.terminal_selection(),
        );
        let browsers = self
            .browser
            .tabs_by_workspace
            .get(&workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let files = self
            .file_tabs
            .tabs_by_workspace
            .get(&workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let strip = work_panel_strip_with_files(
            &terminals,
            browsers,
            files,
            self.browser.selected_by_workspace.get(&workspace),
        );
        if let Some(WorkPanelTab::File(tab)) = strip.selected.and_then(|idx| strip.tabs.get(idx)) {
            let tab = tab.clone();
            self.ensure_file_tab_loaded(&tab, cx);
        }
    }

    fn create_browser_view(
        &self,
        id: &str,
        url: &str,
        focus_when_empty: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BrowserView {
        let mut host_sync = BrowserHostSync::default();
        let trimmed = url.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("about:blank") {
            host_sync.loaded_urls.push(trimmed.to_owned());
        }
        let address = cx.new(|cx| {
            let mut field = TextField::new(cx).placeholder("Search or enter an address");
            if !trimmed.is_empty() {
                field.set_text(trimmed, window, cx);
            }
            field
        });
        if focus_when_empty && trimmed.is_empty() {
            let focus = address.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        let submit_tab_id = id.to_owned();
        let address_sub = cx.subscribe_in(
            &address,
            window,
            move |shell, field, event: &TextFieldEvent, window, cx| {
                if matches!(event, TextFieldEvent::Submitted)
                    && let Some(intent) = resolve_address(field.read(cx).text())
                {
                    shell.browser_action(
                        &submit_tab_id,
                        BrowserAction::Navigate(intent),
                        window,
                        cx,
                    );
                }
            },
        );
        let (events_tx, mut events_rx) = unbounded_channel();
        let tab_id = id.to_owned();
        let window_handle = window.window_handle();
        let events_task = cx.spawn(async move |shell, cx| {
            while let Some(event) = events_rx.recv().await {
                let updated = cx
                    .update_window(window_handle, |_, window, cx| {
                        shell.update(cx, |shell, cx| {
                            shell.apply_browser_event(&tab_id, event, window, cx);
                        })
                    })
                    .is_ok_and(|inner| inner.is_ok());
                if !updated {
                    break;
                }
            }
        });
        BrowserView {
            address,
            host_sync: Rc::new(RefCell::new(host_sync)),
            events_tx,
            _address_sub: address_sub,
            _events_task: events_task,
        }
    }

    pub(super) fn ensure_browser_web_context(&mut self, cx: &App) {
        if self.browser.data_directory.is_none()
            && let Some(dir) = crate::ui_state::browser_data_dir(cx)
        {
            self.browser.set_data_directory(Some(dir));
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    fn prepare_browser_webview_mount(
        &mut self,
        host_sync: &Rc<RefCell<BrowserHostSync>>,
        initial_url: &str,
        events_tx: &UnboundedSender<BrowserEngineEvent>,
        cx: &mut Context<Self>,
    ) -> Option<BrowserMountPlan> {
        let is_live = self
            .browser
            .views
            .values()
            .any(|view| Rc::ptr_eq(&view.host_sync, host_sync));
        if !is_live {
            host_sync.borrow_mut().mounting = false;
            return None;
        }
        if let Some(recycled) = self.browser.recycled_webviews.pop() {
            *recycled.events_sink.borrow_mut() = events_tx.clone();
            let mut sync = host_sync.borrow_mut();
            let pending = sync.pending_url.take();
            let target_url = pending.as_deref().unwrap_or(initial_url);
            if !target_url.is_empty() && !target_url.eq_ignore_ascii_case("about:blank") {
                let _ = recycled.webview.load_url(target_url);
            }
            if let Some(bounds) = sync.last_physical_bounds
                && bounds.width > 0
                && bounds.height > 0
            {
                let _ = recycled.webview.set_bounds(to_wry_rect(bounds));
            }
            let _ = recycled.webview.set_visible(sync.visible);
            sync.mounted_host = Some(recycled);
            sync.mounted = true;
            sync.mounting = false;
            cx.notify();
            return None;
        }
        self.ensure_browser_web_context(cx);
        Some(BrowserMountPlan {
            data_directory: self.browser.data_directory.clone(),
            #[cfg(target_os = "windows")]
            cached_env: self.browser.cached_env.clone(),
        })
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    fn finish_browser_webview_mount(
        &mut self,
        host_sync: &Rc<RefCell<BrowserHostSync>>,
        built: Result<wry::WebView, String>,
        events_sink: BrowserEventSink,
        cx: &mut Context<Self>,
    ) {
        let is_live = self
            .browser
            .views
            .values()
            .any(|view| Rc::ptr_eq(&view.host_sync, host_sync));
        match built {
            Ok(webview) => {
                #[cfg(target_os = "windows")]
                if self.browser.cached_env.is_none() {
                    self.browser.cached_env = Some(capture_windows_env(&webview));
                }
                if !is_live {
                    host_sync.borrow_mut().mounting = false;
                    let _ = webview.set_visible(false);
                    let _ = webview.load_url("about:blank");
                    self.recycle_or_drop_webview(
                        RecycledBrowserWebView {
                            webview,
                            events_sink,
                        },
                        cx,
                    );
                    return;
                }
                let mut sync = host_sync.borrow_mut();
                if let Some(pending) = sync.pending_url.take() {
                    let _ = webview.load_url(&pending);
                }
                if let Some(bounds) = sync.last_physical_bounds
                    && bounds.width > 0
                    && bounds.height > 0
                {
                    let _ = webview.set_bounds(to_wry_rect(bounds));
                }
                let _ = webview.set_visible(sync.visible);
                sync.mounted_host = Some(RecycledBrowserWebView {
                    webview,
                    events_sink,
                });
                sync.mounted = true;
                sync.mounting = false;
                cx.notify();
            }
            Err(error) => {
                let mut sync = host_sync.borrow_mut();
                sync.mounting = false;
                sync.mount_error = Some(error);
                if is_live {
                    cx.notify();
                }
            }
        }
    }

    /// Opens a new browser tab in `workspace`'s Work panel and selects it.
    pub(super) fn open_browser_tab(
        &mut self,
        workspace: &str,
        initial_url: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_browser_web_context(cx);
        self.browser.next_id += 1;
        let id = format!("browser-{}", self.browser.next_id);
        let mut model = BrowserTabModel::new(id.clone());
        if let Some(url) = initial_url.filter(|u| !u.trim().is_empty()) {
            model.navigate(url);
        }
        let view = self.create_browser_view(&id, &model.url, true, window, cx);
        self.browser.views.insert(id.clone(), view);
        self.browser
            .tabs_by_workspace
            .entry(workspace.to_owned())
            .or_default()
            .push(model);
        self.browser
            .selected_by_workspace
            .insert(workspace.to_owned(), WorkTabId::Browser(id.clone()));
        self.terminal_notice = None;
        if let Some(service) = self.service.clone()
            && self.store.read(cx).state().browser_tabs_offered
        {
            let workspace_owned = workspace.to_owned();
            let url = initial_url
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_owned);
            let provisional_id = id;
            cx.spawn(async move |shell, cx| {
                let answer = service
                    .browser_open(BrowserOpenParams {
                        workspace: workspace_owned.clone(),
                        url,
                        title: None,
                        preview: false,
                        port: None,
                        activate: true,
                    })
                    .await;
                if let Ok(tab) = answer {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.promote_provisional_browser_tab(&provisional_id, &tab, cx);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }

    fn promote_provisional_browser_tab(
        &mut self,
        provisional_id: &str,
        tab: &BrowserTab,
        cx: &mut Context<Self>,
    ) {
        let already_synced = self
            .browser
            .tabs_by_workspace
            .get(&tab.workspace_id)
            .is_some_and(|tabs| tabs.iter().any(|existing| existing.id == tab.id));
        if already_synced {
            if let Some(tabs) = self.browser.tabs_by_workspace.get_mut(&tab.workspace_id) {
                tabs.retain(|existing| existing.id != provisional_id);
            }
            if let Some(view) = self.browser.views.remove(provisional_id) {
                if !self.browser.views.contains_key(&tab.id) {
                    self.browser.views.insert(tab.id.clone(), view);
                } else {
                    #[cfg(any(target_os = "windows", target_os = "macos"))]
                    {
                        if let Some(recycled) = view.host_sync.borrow_mut().take_for_recycle() {
                            self.recycle_or_drop_webview(recycled, cx);
                        }
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        let _ = cx;
                        view.host_sync.borrow_mut().hide_and_return_focus();
                    }
                }
            }
        } else {
            if let Some(tabs) = self.browser.tabs_by_workspace.get_mut(&tab.workspace_id)
                && let Some(model) = tabs
                    .iter_mut()
                    .find(|existing| existing.id == provisional_id)
            {
                model.id = tab.id.clone();
                model.sync_from_service(tab);
            }
            if let Some(view) = self.browser.views.remove(provisional_id) {
                self.browser.views.insert(tab.id.clone(), view);
            }
        }
        if self
            .browser
            .selected_by_workspace
            .get(&tab.workspace_id)
            .is_some_and(|sel| matches!(sel, WorkTabId::Browser(id) if id == provisional_id))
        {
            self.browser
                .selected_by_workspace
                .insert(tab.workspace_id.clone(), WorkTabId::Browser(tab.id.clone()));
        }
        if self.browser.active_browser_id.as_deref() == Some(provisional_id) {
            self.browser.active_browser_id = Some(tab.id.clone());
        }
        self.browser
            .last_service_active
            .insert(tab.workspace_id.clone(), tab.id.clone());
    }

    fn switch_service_browser_tab(&self, workspace: &str, tab_id: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if !self.store.read(cx).state().browser_tabs_offered {
            return;
        }
        let params = BrowserSwitchParams {
            tab: tab_id.to_owned(),
            workspace: Some(workspace.to_owned()),
        };
        cx.spawn(async move |_, _| {
            let _ = service.browser_switch(params).await;
        })
        .detach();
    }

    fn close_browser_tab(&mut self, workspace: &str, tab_id: &str, cx: &mut Context<Self>) {
        let mut was_service_synced = false;
        let mut next_selected = None;
        let mut remove_workspace = false;
        if let Some(tabs) = self.browser.tabs_by_workspace.get_mut(workspace)
            && let Some(closed_idx) = tabs.iter().position(|tab| tab.id == tab_id)
        {
            was_service_synced = tabs[closed_idx].service_synced;
            tabs.remove(closed_idx);
            next_selected = next_selection_after_browser_close(tabs, closed_idx);
            remove_workspace = tabs.is_empty();
        }
        if remove_workspace {
            self.browser.tabs_by_workspace.remove(workspace);
        }
        if let Some(view) = self.browser.views.remove(tab_id) {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            {
                if let Some(recycled) = view.host_sync.borrow_mut().take_for_recycle() {
                    self.recycle_or_drop_webview(recycled, cx);
                }
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            view.host_sync.borrow_mut().hide_and_return_focus();
        }
        if self.browser.active_browser_id.as_deref() == Some(tab_id) {
            self.browser.active_browser_id = None;
            self.browser.active_page_rect.set(None);
        }
        if self
            .browser
            .selected_by_workspace
            .get(workspace)
            .is_some_and(|sel| matches!(sel, WorkTabId::Browser(id) if id == tab_id))
        {
            match next_selected {
                Some(next) => {
                    self.browser
                        .selected_by_workspace
                        .insert(workspace.to_owned(), next);
                }
                None => {
                    self.browser.selected_by_workspace.remove(workspace);
                }
            }
        }
        if was_service_synced
            && self.store.read(cx).state().browser_tabs_offered
            && let Some(service) = self.service.clone()
        {
            let closed_id = tab_id.to_owned();
            let ws = workspace.to_owned();
            self.browser.pending_closes.insert(closed_id.clone());
            cx.spawn(async move |shell, cx| {
                let _ = service
                    .browser_close(BrowserCloseParams {
                        tab: closed_id.clone(),
                        workspace: Some(ws),
                    })
                    .await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.browser.pending_closes.remove(&closed_id);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn close_file_tab(
        &mut self,
        workspace: &str,
        tab_id: &str,
        updated_at_ms: i64,
        cx: &mut Context<Self>,
    ) {
        self.file_tabs
            .dismissed
            .insert(tab_id.to_owned(), updated_at_ms);
        self.file_tabs.contents.remove(tab_id);
        let mut next_selected = None;
        let mut remove_workspace = false;
        if let Some(tabs) = self.file_tabs.tabs_by_workspace.get_mut(workspace)
            && let Some(closed_idx) = tabs.iter().position(|tab| tab.id == tab_id)
        {
            tabs.remove(closed_idx);
            next_selected = next_selection_after_file_close(tabs, closed_idx);
            remove_workspace = tabs.is_empty();
        }
        if remove_workspace {
            self.file_tabs.tabs_by_workspace.remove(workspace);
        }
        if self
            .browser
            .selected_by_workspace
            .get(workspace)
            .is_some_and(|sel| matches!(sel, WorkTabId::File(id) if id == tab_id))
        {
            match next_selected {
                Some(next) => {
                    self.browser
                        .selected_by_workspace
                        .insert(workspace.to_owned(), next);
                }
                None => {
                    self.browser.selected_by_workspace.remove(workspace);
                }
            }
        }
        cx.notify();
    }

    fn select_linked_browser_preview(
        &mut self,
        workspace: &str,
        browser_tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.browser.selected_by_workspace.insert(
            workspace.to_owned(),
            WorkTabId::Browser(browser_tab_id.to_owned()),
        );
        self.switch_service_browser_tab(workspace, browser_tab_id, cx);
        cx.notify();
    }

    fn ensure_file_tab_loaded(&mut self, tab: &FileTabModel, cx: &mut Context<Self>) {
        if let Some(loaded) = self.file_tabs.contents.get(&tab.id)
            && loaded.updated_at_ms == tab.updated_at_ms
        {
            return;
        }
        self.reload_file_tab(tab, cx);
    }

    fn reload_file_tab(&mut self, tab: &FileTabModel, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        self.file_tabs.request_seq += 1;
        let request_id = self.file_tabs.request_seq;
        let updated_at_ms = tab.updated_at_ms;
        self.file_tabs.contents.insert(
            tab.id.clone(),
            LoadedFileTab {
                updated_at_ms,
                request_id,
                state: FileTabLoad::Loading,
            },
        );
        let tab_id = tab.id.clone();
        let workspace = tab.workspace_id.clone();
        let path = tab.path.clone();
        match tab.kind {
            FileTabKind::File => {
                cx.spawn(async move |shell, cx| {
                    let answer = service
                        .file_read(FileReadParams {
                            workspace,
                            path,
                            offset: None,
                            length: None,
                        })
                        .await;
                    let _ = shell.update(cx, |shell, cx| {
                        shell.finish_file_tab_read(&tab_id, request_id, answer, cx);
                    });
                })
                .detach();
            }
            FileTabKind::Diff => {
                let Some(target) = tab.git_diff_target() else {
                    self.file_tabs.contents.insert(
                        tab.id.clone(),
                        LoadedFileTab {
                            updated_at_ms,
                            request_id,
                            state: FileTabLoad::Failed("Unsupported diff target.".to_owned()),
                        },
                    );
                    return;
                };
                cx.spawn(async move |shell, cx| {
                    let answer = service
                        .git_diff_file(GitDiffFileParams {
                            workspace,
                            target,
                            path: path.clone(),
                            original_path: None,
                            max_bytes: None,
                        })
                        .await;
                    let _ = shell.update(cx, |shell, cx| {
                        shell.finish_file_tab_diff(&tab_id, &path, request_id, answer, cx);
                    });
                })
                .detach();
            }
            FileTabKind::Unknown => {
                self.file_tabs.contents.insert(
                    tab.id.clone(),
                    LoadedFileTab {
                        updated_at_ms,
                        request_id,
                        state: FileTabLoad::Failed("Unsupported tab kind.".to_owned()),
                    },
                );
            }
        }
    }

    fn finish_file_tab_read(
        &mut self,
        tab_id: &str,
        request_id: u64,
        answer: Result<FileRead, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.file_tabs.contents.get_mut(tab_id) else {
            return;
        };
        if entry.request_id != request_id {
            return;
        }
        entry.state = match answer {
            Ok(read) => FileTabLoad::FileReady(read),
            Err(refusal) => FileTabLoad::Failed(refusal.message()),
        };
        cx.notify();
    }

    fn finish_file_tab_diff(
        &mut self,
        tab_id: &str,
        path: &str,
        request_id: u64,
        answer: Result<GitDiffFile, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.file_tabs.contents.get_mut(tab_id) else {
            return;
        };
        if entry.request_id != request_id {
            return;
        }
        entry.state = match answer {
            Ok(diff) => {
                let status = diff_status(&diff);
                let file_status = match (diff.old_size, diff.new_size) {
                    (None, Some(_)) => FileStatus::Added,
                    (Some(_), None) => FileStatus::Deleted,
                    _ => FileStatus::Modified,
                };
                let patch = diff.patch.as_deref().unwrap_or_default();
                let model = Rc::new(DiffModel::new(parse_patch(path, file_status, patch)));
                FileTabLoad::DiffReady {
                    model,
                    status,
                    truncated: diff.truncated,
                }
            }
            Err(refusal) => FileTabLoad::Failed(refusal.message()),
        };
        cx.notify();
    }

    fn file_tab_body(&self, tab: &FileTabModel, connected: bool) -> FileTabBody {
        let Some(loaded) = self.file_tabs.contents.get(&tab.id) else {
            return FileTabBody::Loading;
        };
        match &loaded.state {
            FileTabLoad::Loading => FileTabBody::Loading,
            FileTabLoad::Failed(message) => FileTabBody::Failed(message.clone()),
            FileTabLoad::FileReady(read) => {
                let lines = if read.too_large || read.binary {
                    Vec::new()
                } else {
                    let bytes = read.decoded().unwrap_or_default();
                    let text = String::from_utf8_lossy(&bytes);
                    text.lines().map(str::to_owned).collect()
                };
                FileTabBody::FileText {
                    lines,
                    binary: read.binary,
                    too_large: read.too_large,
                    size: read.size,
                }
            }
            FileTabLoad::DiffReady {
                model,
                status,
                truncated,
            } => FileTabBody::Diff {
                model: Rc::clone(model),
                status: status.clone(),
                truncated: *truncated,
                connected,
            },
        }
    }

    pub(super) fn browser_action(
        &mut self,
        tab_id: &str,
        action: BrowserAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let BrowserTabsState {
            tabs_by_workspace,
            views,
            ..
        } = &mut self.browser;
        let Some(tab) = tabs_by_workspace
            .values_mut()
            .find_map(|tabs| tabs.iter_mut().find(|tab| tab.id == tab_id))
        else {
            return;
        };
        let Some(view) = views.get(tab_id) else {
            return;
        };
        match action {
            BrowserAction::Navigate(intent) => {
                let target = navigation_url(&intent);
                tab.navigate(&target);
                view.address
                    .update(cx, |field, cx| field.set_text(&target, window, cx));
                view.host_sync.borrow_mut().load_url(&target);
            }
            BrowserAction::Reload => {
                tab.loading = true;
                tab.error = None;
                view.host_sync.borrow_mut().reload();
            }
            BrowserAction::Stop => {
                tab.loading = false;
                view.host_sync.borrow_mut().stop();
            }
            BrowserAction::Back => {
                view.host_sync.borrow_mut().go_back();
                if let Some((can_back, can_forward)) = view.host_sync.borrow().history_state() {
                    tab.apply_engine_history_flags(can_back, can_forward);
                } else if let Some(target) = tab.go_back() {
                    tab.loading = false;
                    view.address
                        .update(cx, |field, cx| field.set_text(&target, window, cx));
                }
            }
            BrowserAction::Forward => {
                view.host_sync.borrow_mut().go_forward();
                if let Some((can_back, can_forward)) = view.host_sync.borrow().history_state() {
                    tab.apply_engine_history_flags(can_back, can_forward);
                } else if let Some(target) = tab.go_forward() {
                    tab.loading = false;
                    view.address
                        .update(cx, |field, cx| field.set_text(&target, window, cx));
                }
            }
            BrowserAction::ResetZoom => {
                tab.zoom_percent = 100;
                view.host_sync.borrow().set_zoom(100);
            }
            BrowserAction::FocusPage => {
                view.host_sync.borrow_mut().focus_page();
            }
            BrowserAction::Find
            | BrowserAction::Grab
            | BrowserAction::More
            | BrowserAction::TakeOver => {}
        }
        cx.notify();
    }

    fn apply_browser_event(
        &mut self,
        tab_id: &str,
        event: BrowserEngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let BrowserEngineEvent::OpenTabRequested(raw_url) = event {
            if let Some(target) = popup_target_url(&raw_url)
                && let Some(workspace) = self.workspace_of_browser_tab(tab_id).map(str::to_owned)
            {
                self.open_browser_tab(&workspace, Some(&target), window, cx);
            }
            return;
        }
        let history_state = self
            .browser
            .views
            .get(tab_id)
            .and_then(|view| view.host_sync.borrow().history_state());
        let Some(tab) = self.find_browser_tab_mut(tab_id) else {
            return;
        };
        let previous_url = tab.url.clone();
        match event {
            BrowserEngineEvent::TitleChanged(title) => {
                if !title.trim().is_empty() {
                    tab.title = title;
                }
            }
            BrowserEngineEvent::LoadStarted(url) => {
                tab.record_engine_navigation(&url);
                tab.loading = true;
            }
            BrowserEngineEvent::LoadFinished(url) => {
                tab.record_engine_navigation(&url);
                tab.loading = false;
            }
            BrowserEngineEvent::OpenTabRequested(_) => return,
        }
        if let Some((can_back, can_forward)) = history_state {
            tab.apply_engine_history_flags(can_back, can_forward);
        }
        let next_url = tab.url.clone();
        if !next_url.is_empty()
            && next_url != previous_url
            && let Some(view) = self.browser.views.get(tab_id)
        {
            let is_focused = view.address.read(cx).focus_handle(cx).is_focused(window);
            let field_text = view.address.read(cx).text().to_owned();
            if !is_focused || field_text == previous_url || field_text.is_empty() {
                view.address
                    .update(cx, |field, cx| field.set_text(&next_url, window, cx));
            }
        }
        cx.notify();
    }

    fn workspace_of_browser_tab(&self, tab_id: &str) -> Option<&str> {
        self.browser
            .tabs_by_workspace
            .iter()
            .find_map(|(workspace, tabs)| {
                tabs.iter()
                    .any(|tab| tab.id == tab_id)
                    .then_some(workspace.as_str())
            })
    }

    fn find_browser_tab_mut(&mut self, tab_id: &str) -> Option<&mut BrowserTabModel> {
        self.browser
            .tabs_by_workspace
            .values_mut()
            .find_map(|tabs| tabs.iter_mut().find(|tab| tab.id == tab_id))
    }

    /// `terminal.close`: the process ends and the terminal is forgotten, so its tab and view go.
    fn close_terminal(&mut self, terminal: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let terminal = terminal.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.close_terminal(&terminal).await;
            let _ = shell.update(cx, |shell, cx| {
                match answer {
                    Ok(_) => {
                        shell.terminal_views.remove(&terminal);
                        shell.model.forget_terminal(&terminal);
                    }
                    Err(refusal) => {
                        shell.terminal_notice =
                            Some(("The terminal did not close.".to_owned(), refusal.message()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The stop question's answer. "Stop process" closes the terminal; "Keep running" drops its
    /// view and leaves the process in the service.
    fn stop_prompt_answered(&mut self, stop: bool, cx: &mut Context<Self>) {
        let Some(terminal) = self.stop_prompt.take() else {
            return;
        };
        if stop {
            self.close_terminal(&terminal, cx);
        } else {
            self.terminal_views.remove(&terminal);
        }
        cx.notify();
    }

    /// Attaches again after a refused attach, from the pane's Retry.
    fn retry_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_views.remove(terminal);
        self.select_terminal(workspace, terminal, window, cx);
    }

    /// Attaches again after a refused attach, from a Retry that leaves the Work panel's selection alone.
    pub(super) fn retry_attach(&mut self, workspace: &str, terminal: &str, cx: &mut Context<Self>) {
        self.terminal_views.remove(terminal);
        self.attach_view(workspace, terminal, cx);
        cx.notify();
    }

    /// Drops the views of terminals the store no longer lists, and a stop question about one.
    pub(super) fn prune_terminal_views(&mut self, state: &StoreState) {
        // A session's terminal stays listed for its view, which the session answer can come before the store.
        let listed = |id: &str| {
            state.terminals.iter().any(|terminal| terminal.id == id)
                || state
                    .agents
                    .iter()
                    .any(|session| session.terminal_id.as_deref() == Some(id))
        };
        self.terminal_views.retain(|id, _| listed(id));
        if self.stop_prompt.as_deref().is_some_and(|id| !listed(id)) {
            self.stop_prompt = None;
        }
    }
}

/// The element ids of a refused attach's banner, so each pane's banner keeps its own test ids.
#[derive(Clone, Copy)]
pub(super) struct AttachFailedIds {
    pub(super) selector: &'static str,
    pub(super) banner: &'static str,
    pub(super) retry: &'static str,
}

pub(super) const WORK_ATTACH_FAILED: AttachFailedIds = AttachFailedIds {
    selector: "work-attach-failed",
    banner: "work-attach-failed-banner",
    retry: "work-retry-attach",
};

pub(super) const SESSION_ATTACH_FAILED: AttachFailedIds = AttachFailedIds {
    selector: "session-attach-failed",
    banner: "session-attach-failed-banner",
    retry: "session-retry-attach",
};

/// The banner of a terminal whose attach was refused, with Retry; `retry` runs when the user asks again.
pub(super) fn attach_failed_banner(
    ids: AttachFailedIds,
    detail: String,
    retry: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .debug_selector(move || ids.selector.to_owned())
        .child(
            Banner::new(
                ids.banner,
                BannerVariant::Danger,
                "This terminal could not be shown.",
            )
            .detail(detail)
            .action(
                Button::new(ids.retry, "Retry")
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |window, cx| retry(window, cx)),
            ),
        )
        .into_any_element()
}

/// A pane for `terminal`: keys and resizes go to the service. With `restart`, the Restart of its exit row creates
/// a new terminal in the same workspace; an agent run has none, since its session view answers its exit.
fn new_surface(
    shell: WeakEntity<Shell>,
    service: ServiceHandle,
    workspace: String,
    terminal: String,
    restart: bool,
    cx: &mut App,
) -> Entity<TerminalSurface> {
    cx.new(|cx| {
        let (typing, typed_into) = (service.clone(), terminal.clone());
        let (sizing, sized) = (service, terminal);
        let noting = shell.clone();
        let surface = TerminalSurface::new(NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS, cx)
            .on_input(move |bytes, _, _| typing.send_terminal_input(&typed_into, bytes.to_vec()))
            .on_resize(move |cols, rows, _, cx| {
                let known = noting
                    .update(cx, |shell, cx| {
                        shell.note_terminal_grid(&sized, cols, rows, cx);
                        shell.note_work_panel_grid(cols, rows);
                        // A pane that fits to the grid the service already reports needs no resize request.
                        shell.terminal_has_grid(&sized, cols, rows, cx)
                    })
                    .unwrap_or(false);
                if known {
                    return;
                }
                let (service, terminal) = (sizing.clone(), sized.clone());
                cx.spawn(async move |_| {
                    let _ = service.resize_terminal(&terminal, cols, rows).await;
                })
                .detach();
            });
        if !restart {
            return surface;
        }
        surface.on_restart(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.create_terminal(workspace.clone(), window, cx);
            });
        })
    })
}

/// Follows one terminal until its stream finishes, its view goes, or its attach is refused. A lost
/// link waits for the service to connect again, then attaches without an offset, which gives a
/// snapshot (0034). A gap in the output attaches again at once the same way.
async fn follow_terminal(
    this: WeakEntity<Shell>,
    surface: Entity<TerminalSurface>,
    service: ServiceHandle,
    terminal: String,
    cx: &mut AsyncApp,
) {
    let mut link = service.watch_connection();
    loop {
        if !wait_until_connected(&mut link).await {
            return;
        }
        // The pane forwards the replies its emulator owes the program, so it declares that it
        // answers the queries; the service then leaves them to it (decision 0036).
        let params = AttachRole::AnswersQueries.attach_params(&terminal, None);
        let mut stream = match service.attach_terminal(params).await {
            Ok(stream) => stream,
            // The call met a link that was not up. Ask again only after the link changes, so a
            // stale "connected" never turns into a loop of refused calls.
            Err(Refusal::Unavailable { .. }) => {
                if link.changed().await.is_err() {
                    return;
                }
                continue;
            }
            Err(refusal) => {
                refuse_view(&this, &terminal, refusal.message(), cx);
                return;
            }
        };
        let flow = read_attach(&mut stream, &this, &surface, &service, &terminal, cx).await;
        if matches!(flow, Flow::Done) {
            return;
        }
    }
}

/// Reads one attach until it ends. Its updates feed the pane; the replies they owe go back to the
/// terminal as input.
async fn read_attach(
    stream: &mut TerminalStream,
    this: &WeakEntity<Shell>,
    surface: &Entity<TerminalSurface>,
    service: &ServiceHandle,
    terminal: &str,
    cx: &mut AsyncApp,
) -> Flow {
    while let Some(item) = stream.next().await {
        match item {
            TerminalStreamItem::Update(update) => {
                if let Step::Reattach = apply_update(surface, service, terminal, &update, cx) {
                    return Flow::Attach;
                }
            }
            TerminalStreamItem::Ended(
                StreamEnd::Lost | StreamEnd::Failed(Refusal::Unavailable { .. }),
            ) => return Flow::Attach,
            TerminalStreamItem::Ended(StreamEnd::Finished) => return Flow::Done,
            TerminalStreamItem::Ended(StreamEnd::Failed(refusal)) => {
                refuse_view(this, terminal, refusal.message(), cx);
                return Flow::Done;
            }
        }
    }
    Flow::Done
}

/// Feeds one attach update to the pane, then forwards the replies it owes the program to the terminal.
pub(super) fn apply_update(
    surface: &Entity<TerminalSurface>,
    service: &ServiceHandle,
    terminal: &str,
    update: &AttachUpdate,
    cx: &mut AsyncApp,
) -> Step {
    apply_update_with(surface, update, cx, |replies| {
        service.send_terminal_input(terminal, replies);
    })
}

/// Feeds one attach update to the pane, then hands the replies it owes the program to `input`: the service's terminal
/// for a local attach, a paired host's for a remote one.
pub(super) fn apply_update_with(
    surface: &Entity<TerminalSurface>,
    update: &AttachUpdate,
    cx: &mut AsyncApp,
    input: impl FnOnce(Vec<u8>),
) -> Step {
    surface.update(cx, |view, cx| {
        let step = feed_update(view, update, cx);
        forward_replies(view, input);
        step
    })
}

fn feed_update(
    view: &mut TerminalSurface,
    update: &AttachUpdate,
    cx: &mut gpui::Context<TerminalSurface>,
) -> Step {
    for event in feed_events(update) {
        match view.apply(event, cx) {
            Ok(FeedOutcome::Gap { .. }) | Err(_) => return Step::Reattach,
            Ok(FeedOutcome::Applied | FeedOutcome::Skipped) => {}
        }
    }
    Step::Continue
}

/// Sends the replies the emulator owes the program to the terminal as input (decision 0034). Every
/// attach passes its replies through here, so the declaration that this client answers the
/// program's queries goes in one place once the service asks for it.
fn forward_replies(view: &mut TerminalSurface, input: impl FnOnce(Vec<u8>)) {
    let replies = view.take_replies();
    if !replies.is_empty() {
        input(replies);
    }
}

/// Shows why a terminal's attach was refused, with Retry, until the user tries again.
fn refuse_view(this: &WeakEntity<Shell>, terminal: &str, detail: String, cx: &mut AsyncApp) {
    let _ = this.update(cx, |shell, cx| {
        if let Some(view) = shell.terminal_views.get_mut(terminal) {
            view.failure = Some(detail);
        }
        cx.notify();
    });
}

/// Waits until the link to the service is connected. False once the bridge has stopped for good.
pub(super) async fn wait_until_connected(link: &mut watch::Receiver<ConnectionState>) -> bool {
    loop {
        if link.borrow_and_update().is_connected() {
            return true;
        }
        if link.changed().await.is_err() {
            return false;
        }
    }
}

/// The Work panel's body: a notice, the strip (or its empty state), and the selected tab's body.
pub(super) fn work_panel(frame: WorkFrame, cx: &mut App) -> AnyElement {
    let theme = *cx.theme();
    let WorkFrame {
        shell,
        tabs,
        selected,
        unavailable,
        body,
        notice,
    } = frame;
    let has_tabs = !tabs.is_empty();
    let strip_shell = shell.clone();
    let strip = unavailable.into_iter().fold(
        WorkPanelTabs::new("work-panel-tabs", tabs)
            .selected(selected)
            .on_action(move |action, window, cx| {
                let _ = strip_shell.update(cx, |shell, cx| shell.work_action(action, window, cx));
            }),
        |strip, (kind, reason)| strip.unavailable(kind, reason),
    );
    let mut column = div().flex_1().min_h_0().min_w_0().flex().flex_col();
    if let Some((title, detail)) = notice {
        column = column.child(
            div()
                .debug_selector(|| "work-panel-notice".to_owned())
                .child(
                    Banner::new("work-panel-notice-banner", BannerVariant::Danger, title)
                        .detail(detail),
                ),
        );
    }
    // While a new terminal waits for its pane, the strip's row is blank so the pane's probe lands where the
    // first terminal's pane will be.
    let measuring = matches!(body, WorkBody::Measuring { .. });
    column = if measuring {
        column.child(div().flex_none().h(px(SIZE_CONTROL_DEFAULT)))
    } else if has_tabs {
        column.child(div().flex_none().child(strip))
    } else {
        column.child(div().flex_1().min_h_0().child(strip))
    };
    if has_tabs || measuring {
        column = column.child(body_element(body, &shell, &theme));
    }
    column.into_any_element()
}

/// The selected tab's body. A terminal with a view shows its pane; one without shows the note
/// that it runs on, with "Show terminal" to attach it.
fn body_element(body: WorkBody, shell: &WeakEntity<Shell>, theme: &Theme) -> AnyElement {
    let pane = div().flex_1().min_h_0().min_w_0().flex().flex_col();
    match body {
        WorkBody::Empty => pane.into_any_element(),
        WorkBody::Measuring { size } => pane.child(measured_pane(size, div())).into_any_element(),
        WorkBody::Detached {
            workspace,
            terminal,
            text,
            banner,
        } => {
            let show = shell.clone();
            pane.when_some(banner, |pane, message| {
                pane.child(unreachable_banner(message))
            })
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(theme.palette.text.tertiary)
                            .child(text),
                    )
                    .child(
                        Button::new("work-show-terminal", "Show terminal")
                            .variant(ButtonVariant::Secondary)
                            .on_click(move |window, cx| {
                                let _ = show.update(cx, |shell, cx| {
                                    shell.select_terminal(&workspace, &terminal, window, cx);
                                });
                            }),
                    ),
            )
            .into_any_element()
        }
        WorkBody::Pane {
            workspace,
            terminal,
            surface,
            banner,
            failure,
            size,
        } => {
            let retry = shell.clone();
            let pane = pane.when_some(banner, |pane, message| {
                pane.child(unreachable_banner(message))
            });
            match failure {
                Some(detail) => pane
                    .child(attach_failed_banner(
                        WORK_ATTACH_FAILED,
                        detail,
                        move |window, cx| {
                            let _ = retry.update(cx, |shell, cx| {
                                shell.retry_terminal(&workspace, &terminal, window, cx);
                            });
                        },
                    ))
                    .into_any_element(),
                None => pane.child(measured_pane(size, surface)).into_any_element(),
            }
        }
        WorkBody::Browser {
            tab,
            address,
            host_sync,
            events_tx,
            visibility,
            page_rect,
            pane_size,
        } => {
            let pane_width = pane_size
                .get()
                .map_or(LAYOUT_WORKPANEL_DEFAULT, |(width, _)| width);
            let compact = pane_width < 400.0;
            let tab_id = tab.id.clone();
            let action_shell = shell.clone();
            let page_slot = browser_page_slot(
                shell.clone(),
                tab.url.clone(),
                host_sync,
                events_tx,
                visibility,
                page_rect,
                pane_size,
                theme,
            );
            let chrome = BrowserChrome::new(
                ElementId::Name(format!("browser-chrome-{}", tab.id).into()),
                address,
                tab.url.clone(),
            )
            .security(site_security(&tab.url))
            .loading(tab.loading, None)
            .history(tab.can_back, tab.can_forward)
            .zoom(tab.zoom_percent)
            .compact(compact)
            .content(page_slot)
            .on_action(move |action, window, cx| {
                let _ = action_shell.update(cx, |shell, cx| {
                    shell.browser_action(&tab_id, action, window, cx);
                });
            });
            let mut pane = pane;
            if let Some(badge_label) = tab.preview_badge_text() {
                pane = pane.child(browser_preview_bar(
                    &badge_label,
                    tab.target_url.as_deref(),
                    tab.source_path.as_deref(),
                    theme,
                ));
            }
            pane.child(chrome).into_any_element()
        }
        WorkBody::File { tab, body } => file_tab_element(tab, body, shell, theme),
    }
}

fn browser_preview_bar(
    badge_label: &str,
    target_url: Option<&str>,
    source_path: Option<&str>,
    theme: &Theme,
) -> AnyElement {
    let detail = target_url
        .map(|url| format!("-> {url}"))
        .or_else(|| source_path.map(str::to_owned));
    div()
        .debug_selector(|| "browser-preview-badge".to_owned())
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .border_b_1()
        .border_color(theme.palette.border.subtle)
        .bg(theme.palette.surface.sunken)
        .child(
            Badge::tag(badge_label.to_owned())
                .tone(BadgeTone::Accent)
                .glyph(IconName::Globe),
        )
        .when_some(detail, |bar, text| {
            bar.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_CAPTION)
                    .text_color(theme.palette.text.secondary)
                    .child(text),
            )
        })
        .into_any_element()
}

fn file_tab_element(
    tab: FileTabModel,
    body: FileTabBody,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let mut header = div()
        .debug_selector(|| "work-file-header".to_owned())
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .border_b_1()
        .border_color(theme.palette.border.subtle)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY_STRONG)
                .text_color(theme.palette.text.primary)
                .child(tab.path.clone()),
        );
    if let Some(mode) = tab.diff_mode_label() {
        header = header.child(Badge::tag(mode).tone(BadgeTone::Neutral));
    }
    if tab.preview {
        header = header.child(Badge::tag("Preview").tone(BadgeTone::Accent));
    }
    if let Some(btab_id) = tab.browser_tab_id.clone() {
        let open_shell = shell.clone();
        let workspace = tab.workspace_id.clone();
        header = header.child(
            Button::new("work-file-open-preview", "Open preview")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = open_shell.update(cx, |shell, cx| {
                        shell.select_linked_browser_preview(&workspace, &btab_id, cx);
                    });
                }),
        );
    }

    let content = match body {
        FileTabBody::Loading => div()
            .debug_selector(|| "work-file-loading".to_owned())
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_style(TYPE_BODY_SM)
            .text_color(theme.palette.text.tertiary)
            .child("Loading…")
            .into_any_element(),
        FileTabBody::Failed(detail) => {
            let retry_shell = shell.clone();
            let retry_tab = tab.clone();
            div()
                .debug_selector(|| "work-file-failed".to_owned())
                .p(px(SPACE_3))
                .child(
                    Banner::new(
                        "work-file-failed-banner",
                        BannerVariant::Danger,
                        "Could not load this tab.",
                    )
                    .detail(detail)
                    .action(
                        Button::new("work-file-retry", "Retry")
                            .variant(ButtonVariant::Secondary)
                            .on_click(move |_, cx| {
                                let _ = retry_shell.update(cx, |shell, cx| {
                                    shell.reload_file_tab(&retry_tab, cx);
                                });
                            }),
                    ),
                )
                .into_any_element()
        }
        FileTabBody::FileText {
            lines,
            binary,
            too_large,
            size,
        } => {
            if too_large {
                div()
                    .debug_selector(|| "work-file-too-large".to_owned())
                    .p(px(SPACE_3))
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.secondary)
                    .child(format!(
                        "This file is {size} bytes, over the read limit for inline preview."
                    ))
                    .into_any_element()
            } else if binary {
                div()
                    .debug_selector(|| "work-file-binary".to_owned())
                    .p(px(SPACE_3))
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.secondary)
                    .child(format!(
                        "Binary file ({size} bytes) cannot be rendered as text."
                    ))
                    .into_any_element()
            } else {
                let mut rows = div()
                    .debug_selector(|| "work-file-content".to_owned())
                    .flex()
                    .flex_col()
                    .p(px(SPACE_2))
                    .text_style(TYPE_MONO_SM)
                    .text_color(theme.palette.text.primary);
                for (idx, line) in lines.into_iter().enumerate() {
                    rows = rows.child(
                        div()
                            .flex()
                            .gap(px(SPACE_3))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(36.0))
                                    .text_color(theme.palette.text.tertiary)
                                    .child(format!("{}", idx + 1)),
                            )
                            .child(div().min_w_0().child(line)),
                    );
                }
                ScrollArea::new(ElementId::Name(
                    format!("work-file-scroll-{}", tab.id).into(),
                ))
                .axis(ScrollAxis::Both)
                .child(rows)
                .into_any_element()
            }
        }
        FileTabBody::Diff {
            model,
            status,
            truncated,
            connected,
        } => {
            let retry_shell = shell.clone();
            let retry_tab = tab.clone();
            let view = DiffView::new(
                ElementId::Name(format!("work-diff-{}", tab.id).into()),
                model,
            )
            .status(status)
            .disconnected(!connected)
            .on_action(move |action, _, cx| {
                if action == DiffAction::Retry {
                    let _ = retry_shell.update(cx, |shell, cx| {
                        shell.reload_file_tab(&retry_tab, cx);
                    });
                }
            });
            div()
                .debug_selector(|| "work-diff-content".to_owned())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .when(truncated, |el| {
                    el.child(Banner::new(
                        "work-diff-truncated",
                        BannerVariant::Warning,
                        "This diff is cut at the size limit.",
                    ))
                })
                .child(view)
                .into_any_element()
        }
    };

    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(header)
        .child(div().flex_1().min_h_0().flex().flex_col().child(content))
        .into_any_element()
}

/// The page rectangle below `BrowserChrome`: syncs bounds, DPI scale, and visibility on every prepaint,
/// and shows a static `surface.sunken` placeholder whenever an overlay covers it (ADR 0026).
#[allow(clippy::too_many_arguments)]
fn browser_page_slot(
    shell: WeakEntity<Shell>,
    initial_url: String,
    host_sync: Rc<RefCell<BrowserHostSync>>,
    events_tx: UnboundedSender<BrowserEngineEvent>,
    visibility: WebViewVisibility,
    page_rect: Rc<Cell<Option<LogicalRect>>>,
    pane_size: Rc<Cell<Option<(f32, f32)>>>,
    theme: &Theme,
) -> AnyElement {
    let should_show = visibility == WebViewVisibility::Visible;
    let mut surface = div().size_full().bg(theme.palette.surface.sunken);
    if visibility == WebViewVisibility::HiddenPlaceholder {
        surface = surface.debug_selector(|| "browser-placeholder".to_owned());
    } else {
        surface = surface.debug_selector(|| "browser-webview-host".to_owned());
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            surface = surface.flex().items_center().justify_center().child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.tertiary)
                    .child("Browser engine requires WebKitGTK on Linux."),
            );
        }
    }
    div()
        .relative()
        .flex_1()
        .size_full()
        .min_h_0()
        .child(
            gpui::canvas(
                move |bounds, window, app| {
                    let logical = LogicalRect {
                        x: f32::from(bounds.origin.x),
                        y: f32::from(bounds.origin.y),
                        width: f32::from(bounds.size.width),
                        height: f32::from(bounds.size.height),
                    };
                    pane_size.set(Some((logical.width, logical.height)));
                    page_rect.set(if should_show && logical.is_non_empty() {
                        Some(logical)
                    } else {
                        None
                    });
                    let scale = window.scale_factor();
                    let physical = scale_rect_to_physical(logical, scale);
                    let mount_request = {
                        let mut sync = host_sync.borrow_mut();
                        sync_webview_in_prepaint(
                            &mut sync,
                            logical,
                            physical,
                            scale,
                            should_show,
                            window,
                        )
                    };
                    #[cfg(any(target_os = "windows", target_os = "macos"))]
                    if let Some(host_handle) = mount_request {
                        let shell = shell.clone();
                        let host_sync = host_sync.clone();
                        let initial_url = initial_url.clone();
                        let events_tx = events_tx.clone();
                        app.spawn(async move |cx| {
                            let Ok(Some(plan)) = shell.update(cx, |shell, cx| {
                                shell.prepare_browser_webview_mount(
                                    &host_sync,
                                    &initial_url,
                                    &events_tx,
                                    cx,
                                )
                            }) else {
                                return;
                            };
                            #[allow(unused_mut)]
                            let mut local_context = plan
                                .data_directory
                                .as_ref()
                                .map(|dir| wry::WebContext::new(Some(dir.clone())));
                            let events_sink = Rc::new(RefCell::new(events_tx));
                            let built = build_child_webview(
                                &host_handle,
                                &initial_url,
                                physical,
                                should_show,
                                &events_sink,
                                plan.data_directory.as_deref(),
                                local_context.as_mut(),
                                #[cfg(target_os = "windows")]
                                plan.cached_env.as_ref(),
                            );
                            let _ = shell.update(cx, |shell, cx| {
                                shell.finish_browser_webview_mount(
                                    &host_sync,
                                    built,
                                    events_sink,
                                    cx,
                                );
                            });
                        })
                        .detach();
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        let _ = (&shell, &initial_url, &events_tx, app, mount_request);
                    }
                },
                |_, (), _, _| (),
            )
            .absolute()
            .size_full(),
        )
        .child(surface)
        .into_any_element()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
type MountRequest = Option<HostWindowHandle>;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
type MountRequest = ();

fn sync_webview_in_prepaint(
    sync: &mut BrowserHostSync,
    logical: LogicalRect,
    physical: PhysicalRect,
    scale_factor: f32,
    should_show: bool,
    window: &Window,
) -> MountRequest {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let mount_request = if sync.mounted_host.is_none()
            && !sync.mounting
            && sync.mount_error.is_none()
            && physical.width > 0
            && physical.height > 0
        {
            match HostWindowHandle::from_window(window) {
                Ok(handle) => {
                    sync.mounting = true;
                    Some(handle)
                }
                Err(error) => {
                    sync.mount_error = Some(error);
                    None
                }
            }
        } else {
            None
        };
        sync_child_webview_geometry_and_visibility(
            sync.mounted_host.as_ref().map(|host| &host.webview),
            logical,
            physical,
            scale_factor,
            should_show,
            &mut sync.last_logical_bounds,
            &mut sync.last_physical_bounds,
            &mut sync.last_scale_factor,
            &mut sync.visible,
            &mut sync.focus_returned_count,
        );
        mount_request
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = window;
        sync_child_webview_geometry_and_visibility(
            logical,
            physical,
            scale_factor,
            should_show,
            &mut sync.last_logical_bounds,
            &mut sync.last_physical_bounds,
            &mut sync.last_scale_factor,
            &mut sync.visible,
            &mut sync.focus_returned_count,
        );
    }
}

/// Shared child WebView bounds, DPI, visibility, and focus-return synchronization (ADR 0026 / 0258).
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_child_webview_geometry_and_visibility(
    #[cfg(any(target_os = "windows", target_os = "macos"))] webview: Option<&wry::WebView>,
    logical: LogicalRect,
    physical: PhysicalRect,
    scale_factor: f32,
    should_show: bool,
    last_logical_bounds: &mut Option<LogicalRect>,
    last_physical_bounds: &mut Option<PhysicalRect>,
    last_scale_factor: &mut Option<f32>,
    visible: &mut bool,
    focus_returned_count: &mut u32,
) {
    let bounds_or_dpi_changed =
        *last_physical_bounds != Some(physical) || *last_scale_factor != Some(scale_factor);
    *last_logical_bounds = Some(logical);
    *last_physical_bounds = Some(physical);
    *last_scale_factor = Some(scale_factor);

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if let Some(webview) = webview {
        if bounds_or_dpi_changed {
            let _ = webview.set_bounds(to_wry_rect(physical));
        }
        if *visible != should_show {
            let _ = webview.set_visible(should_show);
            if !should_show {
                let _ = webview.focus_parent();
                *focus_returned_count += 1;
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = bounds_or_dpi_changed;

    if !should_show && *visible {
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            *focus_returned_count += 1;
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if webview.is_none() {
            *focus_returned_count += 1;
        }
    }
    *visible = should_show;
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn to_wry_rect(physical: PhysicalRect) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(physical.x, physical.y).into(),
        size: wry::dpi::PhysicalSize::new(physical.width, physical.height).into(),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn build_child_webview(
    parent: &HostWindowHandle,
    initial_url: &str,
    physical: PhysicalRect,
    visible: bool,
    events_sink: &BrowserEventSink,
    data_directory: Option<&std::path::Path>,
    web_context: Option<&mut wry::WebContext>,
    #[cfg(target_os = "windows")] cached_env: Option<&EnvApplier>,
) -> Result<wry::WebView, String> {
    let title_sink = Rc::clone(events_sink);
    let load_sink = Rc::clone(events_sink);
    let popup_sink = Rc::clone(events_sink);
    let mut builder = match web_context {
        Some(ctx) => wry::WebViewBuilder::new_with_web_context(ctx),
        None => wry::WebViewBuilder::new(),
    };
    #[cfg(target_os = "windows")]
    if let Some(apply_env) = cached_env {
        builder = apply_env(builder);
    }
    #[cfg(target_os = "macos")]
    if let Some(dir) = data_directory {
        use wry::WebViewBuilderExtDarwin;
        builder = builder.with_data_store_identifier(profile_data_store_id(dir));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = data_directory;
    builder = builder
        .with_bounds(to_wry_rect(physical))
        .with_visible(visible)
        .with_focused(false)
        .with_document_title_changed_handler(move |title| {
            let _ = title_sink
                .borrow()
                .send(BrowserEngineEvent::TitleChanged(title));
        })
        .with_on_page_load_handler(move |event, url| {
            let msg = match event {
                wry::PageLoadEvent::Started => BrowserEngineEvent::LoadStarted(url),
                wry::PageLoadEvent::Finished => BrowserEngineEvent::LoadFinished(url),
            };
            let _ = load_sink.borrow().send(msg);
        })
        .with_navigation_handler(|url| is_allowed_webview_navigation(&url))
        .with_new_window_req_handler(move |url, _features| {
            if let Some(target) = popup_target_url(&url) {
                let _ = popup_sink
                    .borrow()
                    .send(BrowserEngineEvent::OpenTabRequested(target));
            }
            wry::NewWindowResponse::Deny
        });
    if !initial_url.is_empty() {
        builder = builder.with_url(initial_url);
    } else {
        builder = builder.with_html("");
    }
    builder
        .build_as_child(parent)
        .map_err(|err| err.to_string())
}

/// A terminal's pane: `content`, over a probe that records the pane's size as it paints (the probe takes no room).
fn measured_pane(
    size: Rc<Cell<Option<(f32, f32)>>>,
    content: impl IntoElement,
) -> impl IntoElement {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), _, _| {
                    size.set(Some((
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                    )));
                },
            )
            .absolute()
            .size_full(),
        )
        .child(content)
}

/// The banner of a terminal whose host cannot be reached: it may still run, and it never says it
/// ended.
fn unreachable_banner(message: &'static str) -> impl IntoElement {
    div()
        .debug_selector(|| "work-unreachable".to_owned())
        .child(Banner::new(
            "work-unreachable-banner",
            BannerVariant::Unreachable,
            message,
        ))
}

/// The question before closing a terminal that may still run (X-DLG-01, D-TM-04).
pub(super) fn stop_dialog(shell: &WeakEntity<Shell>, cx: &App) -> Dialog {
    let theme = *cx.theme();
    let (stop, keep) = (shell.clone(), shell.clone());
    Dialog::new("stop-terminal", "Stop the process or keep it running?")
        .variant(DialogVariant::Destructive)
        .open(true)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(
                    "Process still running. Keep running hides this view; the process goes on \
                     and its tab stays in the strip.",
                ),
        )
        .action("Stop process")
        .cancel_label("Keep running")
        .on_action(move |_, cx| {
            let _ = stop.update(cx, |shell, cx| shell.stop_prompt_answered(true, cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = keep.update(cx, |shell, cx| shell.stop_prompt_answered(false, cx));
        })
}
