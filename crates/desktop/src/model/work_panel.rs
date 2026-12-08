//! The Work panel's terminal tabs as plain data (WorkPanelTabs.md, D-SH-17): the tabs a workspace's
//! strip lists, the tab selected in it, what closing a tab asks, and what a pane says about its
//! terminal. Free of GPUI, so the rules test without a window.

use std::collections::BTreeMap;

use massorca_protocol::methods::browser::BrowserTab;
use massorca_protocol::methods::files::{FileDiffTarget, FileTab, FileTabKind};
use massorca_protocol::methods::git::diff::DiffTarget;
use massorca_ui::components::browser_chrome::{AddressIntent, SiteSecurity};

use super::terminals::{
    TerminalStatus, may_run, status_of, tab_title, unverifiable_text, workspace_terminals,
};
use crate::service::StoreState;

/// The size a new terminal starts at until its pane reports the size it has (TERM-01).
pub const NEW_TERMINAL_COLS: u16 = 120;
pub const NEW_TERMINAL_ROWS: u16 = 40;

/// The grid a new Work panel terminal opens at, from the first source that has one: the grid its pane fits now
/// (`measured`), else the grid the last Work panel pane applied, else the fixed size.
pub fn new_terminal_grid(measured: Option<(u16, u16)>, applied: Option<(u16, u16)>) -> (u16, u16) {
    measured
        .or(applied)
        .unwrap_or((NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS))
}

/// Why the kinds of the empty state that have no layer yet are off (A43).
pub const MARKDOWN_LATER: &str = "Markdown tabs come later.";
pub const MOBILE_LATER: &str = "Mobile emulators come later.";

/// Why "New terminal" is off, if it is: no workspace to open it in, or no service to ask.
pub fn terminal_unavailable(has_workspace: bool, connected: bool) -> Option<&'static str> {
    if !has_workspace {
        Some("Choose a workspace first.")
    } else if !connected {
        Some("The service is not connected.")
    } else {
        None
    }
}

/// The terminal each workspace's strip has selected. Window state only: the store holds the
/// terminals themselves (decision 0033).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalSelection {
    by_workspace: BTreeMap<String, String>,
}

impl TerminalSelection {
    pub fn select(&mut self, workspace: &str, terminal: &str) {
        self.by_workspace
            .insert(workspace.to_owned(), terminal.to_owned());
    }

    /// Drops every selection of a terminal that is gone.
    pub fn forget(&mut self, terminal: &str) {
        self.by_workspace.retain(|_, selected| selected != terminal);
    }

    pub fn selected(&self, workspace: &str) -> Option<&str> {
        self.by_workspace.get(workspace).map(String::as_str)
    }
}

/// One tab of a workspace's strip, as the store and the selection give it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTab {
    pub id: String,
    pub title: String,
    pub status: TerminalStatus,
}

/// A workspace's strip: its terminals in store order, and the index of the selected one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalStrip {
    pub tabs: Vec<TerminalTab>,
    /// The chosen terminal while it is still listed, else the first; `None` without tabs.
    pub selected: Option<usize>,
}

/// The strip of `workspace`, from the terminals the store holds.
pub fn terminal_strip(
    state: &StoreState,
    workspace: &str,
    selection: &TerminalSelection,
) -> TerminalStrip {
    let tabs: Vec<TerminalTab> = workspace_terminals(state, workspace)
        .into_iter()
        .map(|terminal| TerminalTab {
            id: terminal.id.clone(),
            title: tab_title(terminal),
            status: status_of(terminal),
        })
        .collect();
    let chosen = selection
        .selected(workspace)
        .and_then(|id| tabs.iter().position(|tab| tab.id == id));
    let selected = chosen.or((!tabs.is_empty()).then_some(0));
    TerminalStrip { tabs, selected }
}

/// What closing a tab does: a terminal that has ended is forgotten at once, one that may still run
/// asks first (X-DLG-01, D-TM-04).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseStep {
    Forget,
    AskWhetherToStop,
}

pub fn close_step(status: TerminalStatus) -> CloseStep {
    if may_run(status) {
        CloseStep::AskWhetherToStop
    } else {
        CloseStep::Forget
    }
}

/// The banner a pane shows for its status: an unverifiable terminal may still run, and the banner
/// never says it ended (terminals.md).
pub fn status_banner(status: TerminalStatus) -> Option<&'static str> {
    matches!(status, TerminalStatus::Unverifiable).then(unverifiable_text)
}

/// What a selected tab without a pane says: its terminal runs on in the service, or it has ended.
pub fn detached_text(status: TerminalStatus) -> &'static str {
    if may_run(status) {
        "This terminal keeps running in the background."
    } else {
        "This terminal has exited."
    }
}

/// Logical pixel rectangle of the browser page slot inside the window client area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl LogicalRect {
    pub fn is_non_empty(self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        self.is_non_empty()
            && x >= self.x
            && x < self.x + self.width
            && y >= self.y
            && y < self.y + self.height
    }
}

/// Physical pixel rectangle passed to `wry::WebView` after applying the window's DPI scale factor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Converts logical GPUI window bounds to physical pixel coordinates for the child WebView.
pub fn scale_rect_to_physical(bounds: LogicalRect, scale_factor: f32) -> PhysicalRect {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    PhysicalRect {
        x: (bounds.x * scale).round() as i32,
        y: (bounds.y * scale).round() as i32,
        width: (bounds.width.max(0.0) * scale).round() as u32,
        height: (bounds.height.max(0.0) * scale).round() as u32,
    }
}

/// Returns whether two non-empty rectangles intersect.
pub fn rects_overlap(a: LogicalRect, b: LogicalRect) -> bool {
    a.is_non_empty()
        && b.is_non_empty()
        && a.x < b.x + b.width
        && a.x + a.width > b.x
        && a.y < b.y + b.height
        && a.y + a.height > b.y
}

/// Inputs that govern whether the native child WebView can stay visible (ADR 0026).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WebViewVisibilityInput {
    pub work_panel_visible: bool,
    pub browser_tab_selected: bool,
    pub palette_open: bool,
    pub modal_dialog_open: bool,
    pub occluding_region_overlay: bool,
    pub popover_over_page: bool,
    pub toast_overlaps_page: bool,
    pub bounds_non_empty: bool,
}

/// Visibility state of the browser page's native child WebView.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebViewVisibility {
    /// Native child WebView is shown and synced to the page rectangle.
    Visible,
    /// Modal overlay or occlusion covers the page rectangle: hide WebView and show `surface.sunken`.
    HiddenPlaceholder,
    /// Work panel or browser tab is not active: hide WebView without drawing a placeholder.
    HiddenInactive,
}

/// Resolves whether the child WebView must be shown, hidden behind a `surface.sunken` placeholder,
/// or hidden because the tab/panel is inactive.
pub fn resolve_webview_visibility(input: WebViewVisibilityInput) -> WebViewVisibility {
    if !input.work_panel_visible || !input.browser_tab_selected {
        return WebViewVisibility::HiddenInactive;
    }
    if input.palette_open
        || input.modal_dialog_open
        || input.occluding_region_overlay
        || input.popover_over_page
        || input.toast_overlaps_page
        || !input.bounds_non_empty
    {
        return WebViewVisibility::HiddenPlaceholder;
    }
    WebViewVisibility::Visible
}

/// Where the Canvas toast stack anchors so toasts never cover the browser page rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToastPlacement {
    /// Default `Toast.md` corner: bottom-right of the Canvas.
    BottomRight,
    /// Moved away from the browser tab on the right: bottom-left of the Canvas.
    BottomLeft {
        lane_width: f32,
        overlaps_browser: bool,
    },
}

/// Chooses toast placement on the Canvas: bottom-right unless an active browser tab is visible,
/// in which case toasts move to the left side away from the browser page rectangle.
pub fn toast_placement(
    browser_page_visible: bool,
    left_clearance: Option<f32>,
    toast_width: f32,
    toast_min_width: f32,
    margin: f32,
) -> ToastPlacement {
    if !browser_page_visible {
        return ToastPlacement::BottomRight;
    }
    let max_lane = toast_width + margin * 2.0;
    let lane_width = left_clearance.map_or(max_lane, |avail| avail.max(0.0).min(max_lane));
    let overlaps_browser = left_clearance.is_some_and(|avail| avail < toast_min_width + margin);
    ToastPlacement::BottomLeft {
        lane_width,
        overlaps_browser,
    }
}

/// Plain state of one browser tab in the Work panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserTabModel {
    pub id: String,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub zoom_percent: u32,
    pub error: Option<String>,
    pub preview: bool,
    pub preview_host: Option<String>,
    pub target_url: Option<String>,
    pub source_path: Option<String>,
    pub service_synced: bool,
    history: Vec<String>,
    history_index: Option<usize>,
}

impl BrowserTabModel {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: "New browser tab".to_owned(),
            url: String::new(),
            loading: false,
            can_back: false,
            can_forward: false,
            zoom_percent: 100,
            error: None,
            preview: false,
            preview_host: None,
            target_url: None,
            source_path: None,
            service_synced: false,
            history: Vec::new(),
            history_index: None,
        }
    }

    /// Builds a Work panel browser tab model from a service-tracked `BrowserTab` (`browser-tabs/1`).
    pub fn from_service(tab: &BrowserTab) -> Self {
        let mut model = Self::new(tab.id.clone());
        model.service_synced = true;
        model.preview = tab.preview;
        model.preview_host = tab.preview_host.clone();
        model.target_url = tab.target_url.clone();
        model.source_path = tab.source_path.clone();
        if !tab.url.trim().is_empty() && !tab.url.trim().eq_ignore_ascii_case("about:blank") {
            model.navigate(&tab.url);
            model.loading = false;
        } else {
            model.url = tab.url.clone();
        }
        model.title = service_browser_title(tab);
        model
    }

    /// Reconciles metadata and server-initiated URL changes onto an existing browser tab model.
    pub fn sync_from_service(&mut self, tab: &BrowserTab) {
        self.service_synced = true;
        self.preview = tab.preview;
        self.preview_host = tab.preview_host.clone();
        self.target_url = tab.target_url.clone();
        self.source_path = tab.source_path.clone();
        if let Some(title) = tab
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            self.title = title.to_owned();
        } else if self.title == "New browser tab" || self.title.is_empty() {
            self.title = service_browser_title(tab);
        }
        let trimmed = tab.url.trim();
        if !trimmed.is_empty()
            && !trimmed.eq_ignore_ascii_case("about:blank")
            && trimmed != self.url
        {
            self.record_engine_navigation(trimmed);
        }
    }

    /// Stable worktree preview label shown as a badge when `preview` is enabled (BRW-07, CLI-09).
    pub fn preview_badge_text(&self) -> Option<String> {
        if !self.preview {
            return None;
        }
        if let Some(host) = &self.preview_host {
            return Some(host.clone());
        }
        if let Some(path) = &self.source_path {
            return Some(format!("Preview · {path}"));
        }
        Some("Worktree preview".to_owned())
    }

    /// Tooltip text shown on tab hover.
    pub fn tooltip_text(&self) -> String {
        if self.preview {
            if let Some(target) = &self.target_url {
                return format!("{} (preview for {target})", self.url);
            }
            if let Some(path) = &self.source_path {
                return format!("{path} ({})", self.url);
            }
        }
        if self.url.is_empty() {
            self.title.clone()
        } else {
            self.url.clone()
        }
    }

    /// Starts navigating to `url`, truncating any forward history entries beyond the active entry.
    pub fn navigate(&mut self, url: impl Into<String>) {
        let url = url.into();
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
            return;
        }
        let target = trimmed.to_owned();
        self.push_history(&target);
        self.url = target.clone();
        self.title = target;
        self.loading = true;
        self.error = None;
        self.sync_history_flags();
    }

    /// Records a URL reported by the WebView engine (link click, redirect, or history step).
    pub fn record_engine_navigation(&mut self, url: &str) {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
            return;
        }
        let prev_url = self.url.clone();
        if let Some(idx) = self.history_index {
            if idx > 0 && self.history[idx - 1] == trimmed {
                self.history_index = Some(idx - 1);
            } else if idx + 1 < self.history.len() && self.history[idx + 1] == trimmed {
                self.history_index = Some(idx + 1);
            } else if self.history[idx] != trimmed {
                self.push_history(trimmed);
            }
        } else {
            self.push_history(trimmed);
        }
        self.url = trimmed.to_owned();
        if self.title == "New browser tab" || self.title.is_empty() || self.title == prev_url {
            self.title = trimmed.to_owned();
        }
        self.sync_history_flags();
    }

    /// Steps back in the tab's recorded history, returning the target URL when available.
    pub fn go_back(&mut self) -> Option<String> {
        let idx = self.history_index?;
        if idx == 0 {
            return None;
        }
        let next = idx - 1;
        self.history_index = Some(next);
        let target = self.history[next].clone();
        let prev_url = std::mem::replace(&mut self.url, target.clone());
        if self.title == prev_url || self.title.is_empty() {
            self.title = target.clone();
        }
        self.error = None;
        self.sync_history_flags();
        Some(target)
    }

    /// Steps forward in the tab's recorded history, returning the target URL when available.
    pub fn go_forward(&mut self) -> Option<String> {
        let idx = self.history_index?;
        if idx + 1 >= self.history.len() {
            return None;
        }
        let next = idx + 1;
        self.history_index = Some(next);
        let target = self.history[next].clone();
        let prev_url = std::mem::replace(&mut self.url, target.clone());
        if self.title == prev_url || self.title.is_empty() {
            self.title = target.clone();
        }
        self.error = None;
        self.sync_history_flags();
        Some(target)
    }

    /// Applies authoritative back/forward availability reported by the native WebView.
    pub fn apply_engine_history_flags(&mut self, can_back: bool, can_forward: bool) {
        self.can_back = can_back;
        self.can_forward = can_forward;
    }

    fn push_history(&mut self, url: &str) {
        if let Some(idx) = self.history_index {
            self.history.truncate(idx + 1);
            if self.history.last().map(String::as_str) == Some(url) {
                return;
            }
        }
        self.history.push(url.to_owned());
        self.history_index = Some(self.history.len() - 1);
    }

    fn sync_history_flags(&mut self) {
        self.can_back = self.history_index.is_some_and(|idx| idx > 0);
        self.can_forward = self
            .history_index
            .is_some_and(|idx| idx + 1 < self.history.len());
    }
}

/// Plain state of one file or diff tab in the Work panel (`file-tabs/1`, decision 0254).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTabModel {
    pub id: String,
    pub workspace_id: String,
    pub kind: FileTabKind,
    pub path: String,
    pub title: String,
    pub preview: bool,
    pub focus: bool,
    pub active: bool,
    pub diff_target: Option<FileDiffTarget>,
    pub browser_tab_id: Option<String>,
    pub preview_url: Option<String>,
    pub updated_at_ms: i64,
}

impl FileTabModel {
    pub fn from_service(tab: &FileTab) -> Self {
        let base = tab
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| file_name_segment(&tab.path));
        let title = match tab.kind {
            FileTabKind::Diff => format!("{base} (diff)"),
            FileTabKind::File | FileTabKind::Unknown => base,
        };
        Self {
            id: tab.id.clone(),
            workspace_id: tab.workspace_id.clone(),
            kind: tab.kind,
            path: tab.path.clone(),
            title,
            preview: tab.preview,
            focus: tab.focus,
            active: tab.active,
            diff_target: tab.diff_target.clone(),
            browser_tab_id: tab.browser_tab_id.clone(),
            preview_url: tab.preview_url.clone(),
            updated_at_ms: tab.updated_at_ms,
        }
    }

    pub fn tooltip_text(&self) -> String {
        match self.kind {
            FileTabKind::Diff => match &self.diff_target {
                Some(target) => format!("{} ({})", self.path, diff_target_label(target)),
                None => format!("{} (diff)", self.path),
            },
            FileTabKind::File | FileTabKind::Unknown => {
                if self.preview {
                    format!("{} (preview)", self.path)
                } else {
                    self.path.clone()
                }
            }
        }
    }

    pub fn diff_mode_label(&self) -> Option<String> {
        self.diff_target.as_ref().map(diff_target_label)
    }

    pub fn git_diff_target(&self) -> Option<DiffTarget> {
        match self.diff_target.as_ref()? {
            FileDiffTarget::Unstaged => Some(DiffTarget::Worktree),
            FileDiffTarget::Staged => Some(DiffTarget::Staged),
            FileDiffTarget::Head => Some(DiffTarget::Head),
            FileDiffTarget::Range { from, to } => Some(DiffTarget::Range {
                from: from.clone(),
                to: to.clone(),
            }),
            FileDiffTarget::Unknown => None,
        }
    }
}

fn service_browser_title(tab: &BrowserTab) -> String {
    if let Some(title) = tab
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        return title.to_owned();
    }
    if let Some(path) = tab.source_path.as_deref() {
        return file_name_segment(path);
    }
    if let Some(host) = tab.preview_host.as_deref() {
        return host.to_owned();
    }
    let trimmed = tab.url.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        "New browser tab".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn file_name_segment(path: &str) -> String {
    path.rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_owned()
}

pub fn diff_target_label(target: &FileDiffTarget) -> String {
    match target {
        FileDiffTarget::Unstaged => "unstaged".to_owned(),
        FileDiffTarget::Staged => "staged".to_owned(),
        FileDiffTarget::Head => "head".to_owned(),
        FileDiffTarget::Range { from, to: Some(to) } => format!("{from}..{to}"),
        FileDiffTarget::Range { from, to: None } => from.clone(),
        FileDiffTarget::Unknown => "unknown".to_owned(),
    }
}

/// Identifies a tab in the combined Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkTabId {
    Terminal(String),
    Browser(String),
    File(String),
}

/// One item in the combined Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkPanelTab {
    Terminal(TerminalTab),
    Browser(BrowserTabModel),
    File(FileTabModel),
}

/// Combined strip of terminal, browser, and file/diff tabs for the selected workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkPanelStrip {
    pub tabs: Vec<WorkPanelTab>,
    pub selected: Option<usize>,
}

/// Builds the combined Work panel tab strip from terminal and browser tabs.
pub fn work_panel_strip(
    terminals: &TerminalStrip,
    browsers: &[BrowserTabModel],
    selected: Option<&WorkTabId>,
) -> WorkPanelStrip {
    work_panel_strip_with_files(terminals, browsers, &[], selected)
}

/// Builds the combined Work panel tab strip from terminal, browser, and file/diff tabs.
pub fn work_panel_strip_with_files(
    terminals: &TerminalStrip,
    browsers: &[BrowserTabModel],
    files: &[FileTabModel],
    selected: Option<&WorkTabId>,
) -> WorkPanelStrip {
    let mut tabs = Vec::with_capacity(terminals.tabs.len() + browsers.len() + files.len());
    tabs.extend(terminals.tabs.iter().cloned().map(WorkPanelTab::Terminal));
    tabs.extend(browsers.iter().cloned().map(WorkPanelTab::Browser));
    tabs.extend(files.iter().cloned().map(WorkPanelTab::File));

    let chosen = selected.and_then(|id| match id {
        WorkTabId::Terminal(term_id) => terminals.tabs.iter().position(|tab| tab.id == *term_id),
        WorkTabId::Browser(browser_id) => browsers
            .iter()
            .position(|tab| tab.id == *browser_id)
            .map(|idx| terminals.tabs.len() + idx),
        WorkTabId::File(file_id) => files
            .iter()
            .position(|tab| tab.id == *file_id)
            .map(|idx| terminals.tabs.len() + browsers.len() + idx),
    });
    let fallback = terminals
        .selected
        .or_else(|| (!browsers.is_empty()).then_some(terminals.tabs.len()))
        .or_else(|| (!files.is_empty()).then_some(terminals.tabs.len() + browsers.len()));
    WorkPanelStrip {
        tabs,
        selected: chosen.or(fallback),
    }
}

/// Browser tabs belonging to `workspace`, in store order.
pub fn workspace_browser_tabs(state: &StoreState, workspace: &str) -> Vec<BrowserTabModel> {
    state
        .browser_tabs
        .iter()
        .filter(|tab| tab.workspace_id == workspace)
        .map(BrowserTabModel::from_service)
        .collect()
}

/// File and diff tabs belonging to `workspace`, in store order.
pub fn workspace_file_tabs(state: &StoreState, workspace: &str) -> Vec<FileTabModel> {
    state
        .file_tabs
        .iter()
        .filter(|tab| tab.workspace_id == workspace)
        .map(FileTabModel::from_service)
        .collect()
}

/// Active service-reported browser tab id for `workspace`, if any.
pub fn active_service_browser_tab_id<'a>(
    state: &'a StoreState,
    workspace: &str,
) -> Option<&'a str> {
    state
        .browser_tabs
        .iter()
        .find(|tab| tab.workspace_id == workspace && tab.active)
        .map(|tab| tab.id.as_str())
}

/// Active service-reported file/diff tab id for `workspace`, if any.
pub fn active_service_file_tab_id<'a>(state: &'a StoreState, workspace: &str) -> Option<&'a str> {
    state
        .file_tabs
        .iter()
        .find(|tab| tab.workspace_id == workspace && tab.active)
        .map(|tab| tab.id.as_str())
}

/// Chooses the file tab to keep selected after closing the selected file tab at `closed_index`.
pub fn next_selection_after_file_close(
    remaining_files: &[FileTabModel],
    closed_index: usize,
) -> Option<WorkTabId> {
    if remaining_files.is_empty() {
        return None;
    }
    let next_index = closed_index.min(remaining_files.len() - 1);
    Some(WorkTabId::File(remaining_files[next_index].id.clone()))
}

/// Maps a URL to the `BrowserChrome` security indicator.
pub fn site_security(url: &str) -> SiteSecurity {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed == "about:blank" {
        return SiteSecurity::Local;
    }
    if trimmed.starts_with("https://") {
        return SiteSecurity::Secure;
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = if authority.starts_with('[') {
            authority
                .split(']')
                .next()
                .map(|s| s.trim_start_matches('['))
                .unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if host == "localhost"
            || host.ends_with(".localhost")
            || matches!(host, "127.0.0.1" | "::1")
        {
            return SiteSecurity::Local;
        }
        return SiteSecurity::NotSecure;
    }
    SiteSecurity::Local
}

/// Turns an address-bar intent into a navigable URL.
pub fn navigation_url(intent: &AddressIntent) -> String {
    match intent {
        AddressIntent::Open(url) => url.clone(),
        AddressIntent::Search(query) => {
            let mut encoded = String::with_capacity(query.len());
            for byte in query.bytes() {
                match byte {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        encoded.push(byte as char);
                    }
                    b' ' => encoded.push('+'),
                    other => {
                        encoded.push('%');
                        encoded.push(hex_upper(other >> 4));
                        encoded.push(hex_upper(other & 0x0f));
                    }
                }
            }
            format!("https://duckduckgo.com/?q={encoded}")
        }
    }
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

/// Filters `window.open` / external-target URLs before opening a new browser tab in the Work panel.
/// Only `http://` and `https://` destinations open new tabs; `about:blank`, empty, and script schemes are denied.
pub fn popup_target_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Whether a top-level WebView navigation URL may load inside a Work panel browser tab.
pub fn is_allowed_webview_navigation(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "about:blank"
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
}

/// Chooses the browser tab to keep selected after closing the selected browser tab at `closed_index`.
pub fn next_selection_after_browser_close(
    remaining_browsers: &[BrowserTabModel],
    closed_index: usize,
) -> Option<WorkTabId> {
    if remaining_browsers.is_empty() {
        return None;
    }
    let next_index = closed_index.min(remaining_browsers.len() - 1);
    Some(WorkTabId::Browser(
        remaining_browsers[next_index].id.clone(),
    ))
}

/// Reorders a browser tab inside `browsers` when both strip indices `from` and `to` fall in the browser slice.
pub fn reorder_browser_tabs(
    browsers: &mut Vec<BrowserTabModel>,
    terminal_count: usize,
    from: usize,
    to: usize,
) -> bool {
    let Some(from_idx) = from.checked_sub(terminal_count) else {
        return false;
    };
    let Some(to_idx) = to.checked_sub(terminal_count) else {
        return false;
    };
    if from_idx >= browsers.len() || to_idx >= browsers.len() || from_idx == to_idx {
        return false;
    }
    let tab = browsers.remove(from_idx);
    browsers.insert(to_idx, tab);
    true
}

/// Derives a deterministic 16-byte identifier from `browser_dir` for WebView data-store isolation on macOS.
pub fn profile_data_store_id(browser_dir: &std::path::Path) -> [u8; 16] {
    let bytes = browser_dir.to_string_lossy();
    let lo = fnv1a_64(0xcbf2_9ce4_8422_2325, bytes.as_bytes());
    let hi = fnv1a_64(0xaf63_bd4c_8601_b7df, bytes.as_bytes());
    let mut id = [0_u8; 16];
    id[..8].copy_from_slice(&lo.to_le_bytes());
    id[8..].copy_from_slice(&hi.to_le_bytes());
    id
}

fn fnv1a_64(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::terminals::{
        ExitReason, Terminal, TerminalExit, TerminalState,
    };

    use super::*;

    #[test]
    fn a_new_terminal_opens_at_the_grid_its_pane_fits_else_the_last_applied_else_the_fixed_size() {
        assert_eq!(
            new_terminal_grid(Some((100, 30)), Some((80, 24))),
            (100, 30)
        );
        assert_eq!(new_terminal_grid(None, Some((80, 24))), (80, 24));
        assert_eq!(
            new_terminal_grid(None, None),
            (NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS)
        );
    }

    fn terminal(id: &str, workspace: &str, state: TerminalState) -> Terminal {
        Terminal {
            id: id.to_owned(),
            workspace_id: workspace.to_owned(),
            state,
            cwd: "/repos/oppm".to_owned(),
            ..crate::service::fixtures::base_terminal()
        }
    }

    fn state_with(terminals: Vec<Terminal>) -> StoreState {
        StoreState {
            terminals,
            ..StoreState::default()
        }
    }

    fn two_in_w1() -> StoreState {
        state_with(vec![
            terminal("t1", "w1", TerminalState::Live),
            terminal("t2", "w2", TerminalState::Live),
            terminal("t3", "w1", TerminalState::Unverifiable),
        ])
    }

    fn ended(code: Option<i64>, reason: ExitReason) -> TerminalStatus {
        TerminalStatus::Exited { reason, code }
    }

    #[test]
    fn a_strip_lists_only_its_workspace_terminals_in_store_order() {
        let strip = terminal_strip(&two_in_w1(), "w1", &TerminalSelection::default());
        let ids: Vec<&str> = strip.tabs.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "t3"]);
        assert_eq!(strip.tabs[0].title, "zsh, oppm");
        assert_eq!(strip.tabs[1].status, TerminalStatus::Unverifiable);
        assert_eq!(
            strip.selected,
            Some(0),
            "without a choice the first tab is selected"
        );
    }

    #[test]
    fn the_chosen_terminal_is_selected_while_it_is_listed() {
        let mut selection = TerminalSelection::default();
        selection.select("w1", "t3");
        let strip = terminal_strip(&two_in_w1(), "w1", &selection);
        assert_eq!(strip.selected, Some(1));
        let other = terminal_strip(&two_in_w1(), "w2", &selection);
        assert_eq!(other.selected, Some(0), "w2 has its own strip");
    }

    #[test]
    fn a_chosen_terminal_that_is_gone_falls_back_to_the_first_tab() {
        let mut selection = TerminalSelection::default();
        selection.select("w1", "gone");
        let strip = terminal_strip(&two_in_w1(), "w1", &selection);
        assert_eq!(strip.selected, Some(0));
    }

    #[test]
    fn a_workspace_without_terminals_has_no_selection() {
        let strip = terminal_strip(&StoreState::default(), "w1", &TerminalSelection::default());
        assert!(strip.tabs.is_empty());
        assert_eq!(strip.selected, None);
    }

    #[test]
    fn forgetting_a_terminal_drops_only_the_selections_of_it() {
        let mut selection = TerminalSelection::default();
        selection.select("w1", "t1");
        selection.select("w2", "t2");
        selection.forget("t1");
        assert_eq!(selection.selected("w1"), None);
        assert_eq!(selection.selected("w2"), Some("t2"));
    }

    #[test]
    fn closing_a_tab_asks_only_when_its_process_may_still_run() {
        assert_eq!(
            close_step(TerminalStatus::Live),
            CloseStep::AskWhetherToStop
        );
        assert_eq!(
            close_step(TerminalStatus::Unverifiable),
            CloseStep::AskWhetherToStop
        );
        assert_eq!(
            close_step(ended(Some(0), ExitReason::Exited)),
            CloseStep::Forget
        );
        assert_eq!(
            close_step(ended(None, ExitReason::Killed)),
            CloseStep::Forget
        );
    }

    #[test]
    fn an_unverifiable_pane_says_it_may_still_run_and_never_that_it_ended() {
        let banner = status_banner(TerminalStatus::Unverifiable).expect("a banner");
        assert!(banner.contains("may still be running"));
        assert!(!banner.to_lowercase().contains("exited"));
        assert_eq!(status_banner(TerminalStatus::Live), None);
        assert_eq!(status_banner(ended(Some(1), ExitReason::Exited)), None);
    }

    #[test]
    fn a_detached_tab_says_whether_its_terminal_still_runs() {
        assert!(detached_text(TerminalStatus::Live).contains("keeps running"));
        assert!(detached_text(ended(None, ExitReason::Killed)).contains("has exited"));
    }

    #[test]
    fn a_new_terminal_needs_a_workspace_and_a_connection() {
        assert_eq!(
            terminal_unavailable(false, true),
            Some("Choose a workspace first.")
        );
        assert_eq!(
            terminal_unavailable(true, false),
            Some("The service is not connected.")
        );
        assert_eq!(terminal_unavailable(true, true), None);
    }

    #[test]
    fn an_exit_record_does_not_change_which_tab_is_listed() {
        let mut done = terminal("t9", "w1", TerminalState::Exited);
        done.exit = Some(TerminalExit {
            code: Some(0),
            ..crate::service::fixtures::base_terminal_exit()
        });
        let state = state_with(vec![done]);
        let strip = terminal_strip(&state, "w1", &TerminalSelection::default());
        assert_eq!(strip.tabs[0].status, ended(Some(0), ExitReason::Exited));
    }

    #[test]
    fn scale_rect_to_physical_respects_dpi_and_sanitizes_invalid_scales() {
        let logical = LogicalRect {
            x: 100.5,
            y: 42.0,
            width: 480.25,
            height: 300.5,
        };
        assert_eq!(
            scale_rect_to_physical(logical, 1.5),
            PhysicalRect {
                x: 151,
                y: 63,
                width: 720,
                height: 451,
            }
        );
        assert_eq!(
            scale_rect_to_physical(logical, 0.0),
            PhysicalRect {
                x: 101,
                y: 42,
                width: 480,
                height: 301,
            }
        );
        assert_eq!(
            scale_rect_to_physical(
                LogicalRect {
                    x: 10.0,
                    y: 20.0,
                    width: -5.0,
                    height: 0.0,
                },
                2.0
            ),
            PhysicalRect {
                x: 20,
                y: 40,
                width: 0,
                height: 0,
            }
        );
    }

    #[test]
    fn overlay_rule_hides_webview_for_palette_dialogs_occlusions_and_empty_bounds() {
        let base = WebViewVisibilityInput {
            work_panel_visible: true,
            browser_tab_selected: true,
            palette_open: false,
            modal_dialog_open: false,
            occluding_region_overlay: false,
            popover_over_page: false,
            toast_overlaps_page: false,
            bounds_non_empty: true,
        };
        assert_eq!(resolve_webview_visibility(base), WebViewVisibility::Visible);
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                palette_open: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                modal_dialog_open: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                occluding_region_overlay: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                popover_over_page: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                toast_overlaps_page: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                bounds_non_empty: false,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                work_panel_visible: false,
                ..base
            }),
            WebViewVisibility::HiddenInactive
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                browser_tab_selected: false,
                ..base
            }),
            WebViewVisibility::HiddenInactive
        );
    }

    #[test]
    fn toasts_move_to_the_left_lane_when_a_browser_tab_is_visible() {
        assert_eq!(
            toast_placement(false, Some(500.0), 360.0, 320.0, 16.0),
            ToastPlacement::BottomRight
        );
        assert_eq!(
            toast_placement(true, Some(500.0), 360.0, 320.0, 16.0),
            ToastPlacement::BottomLeft {
                lane_width: 392.0,
                overlaps_browser: false,
            }
        );
        assert_eq!(
            toast_placement(true, Some(280.0), 360.0, 320.0, 16.0),
            ToastPlacement::BottomLeft {
                lane_width: 280.0,
                overlaps_browser: true,
            }
        );
    }

    #[test]
    fn browser_tabs_join_the_strip_after_terminals_and_keep_selection() {
        let strip = terminal_strip(&two_in_w1(), "w1", &TerminalSelection::default());
        let browsers = vec![BrowserTabModel::new("b1")];
        let combined = work_panel_strip(&strip, &browsers, Some(&WorkTabId::Browser("b1".into())));
        assert_eq!(combined.tabs.len(), 3);
        assert_eq!(combined.selected, Some(2));

        let fallback =
            work_panel_strip(&strip, &browsers, Some(&WorkTabId::Browser("gone".into())));
        assert_eq!(fallback.selected, Some(0));
    }

    #[test]
    fn site_security_distinguishes_local_https_and_plain_http() {
        assert_eq!(site_security(""), SiteSecurity::Local);
        assert_eq!(
            site_security("http://localhost:3000/app"),
            SiteSecurity::Local
        );
        assert_eq!(site_security("http://127.0.0.1:8080"), SiteSecurity::Local);
        assert_eq!(site_security("https://example.com"), SiteSecurity::Secure);
        assert_eq!(
            site_security("http://example.com/login"),
            SiteSecurity::NotSecure
        );
        assert_eq!(
            navigation_url(&AddressIntent::Search("rust wry".into())),
            "https://duckduckgo.com/?q=rust+wry"
        );
    }

    #[test]
    fn browser_tab_history_tracks_back_forward_and_truncates_on_new_navigation() {
        let mut tab = BrowserTabModel::new("b1");
        assert!(!tab.can_back);
        assert!(!tab.can_forward);

        tab.navigate("https://example.com");
        assert_eq!(tab.url, "https://example.com");
        assert!(!tab.can_back);
        assert!(!tab.can_forward);

        tab.navigate("https://example.com/docs");
        assert!(tab.can_back);
        assert!(!tab.can_forward);

        assert_eq!(tab.go_back().as_deref(), Some("https://example.com"));
        assert!(!tab.can_back);
        assert!(tab.can_forward);

        assert_eq!(
            tab.go_forward().as_deref(),
            Some("https://example.com/docs")
        );
        assert!(tab.can_back);
        assert!(!tab.can_forward);

        // Stepping back then navigating to a new page drops the forward entry.
        assert_eq!(tab.go_back().as_deref(), Some("https://example.com"));
        tab.navigate("https://example.com/other");
        assert!(tab.can_back);
        assert!(!tab.can_forward);
        assert_eq!(tab.go_forward(), None);
    }

    #[test]
    fn popup_and_navigation_filters_allow_web_urls_and_reject_unsafe_schemes() {
        assert_eq!(
            popup_target_url(" https://example.com/oauth "),
            Some("https://example.com/oauth".to_owned())
        );
        assert_eq!(
            popup_target_url("http://localhost:3000/callback"),
            Some("http://localhost:3000/callback".to_owned())
        );
        assert_eq!(popup_target_url(""), None);
        assert_eq!(popup_target_url("about:blank"), None);
        assert_eq!(popup_target_url("javascript:alert(1)"), None);

        assert!(is_allowed_webview_navigation("https://example.com"));
        assert!(is_allowed_webview_navigation("about:blank"));
        assert!(is_allowed_webview_navigation("data:text/html,hi"));
        assert!(!is_allowed_webview_navigation("javascript:alert(1)"));
        assert!(!is_allowed_webview_navigation("file:///etc/passwd"));
    }

    #[test]
    fn closing_and_reordering_browser_tabs_preserve_expected_order_and_selection() {
        let mut browsers = vec![
            BrowserTabModel::new("b1"),
            BrowserTabModel::new("b2"),
            BrowserTabModel::new("b3"),
        ];
        assert!(!reorder_browser_tabs(&mut browsers, 1, 0, 2));
        assert!(reorder_browser_tabs(&mut browsers, 1, 1, 3));
        let ids: Vec<&str> = browsers.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(ids, vec!["b2", "b3", "b1"]);

        browsers.remove(1);
        assert_eq!(
            next_selection_after_browser_close(&browsers, 1),
            Some(WorkTabId::Browser("b1".to_owned()))
        );
        browsers.remove(1);
        assert_eq!(
            next_selection_after_browser_close(&browsers, 1),
            Some(WorkTabId::Browser("b2".to_owned()))
        );
        browsers.clear();
        assert_eq!(next_selection_after_browser_close(&browsers, 0), None);
    }

    #[test]
    fn profile_data_store_id_is_deterministic_and_distinct_per_directory() {
        let a = std::path::Path::new("/tmp/profiles/default/desktop/browser");
        let b = std::path::Path::new("/tmp/profiles/work/desktop/browser");
        assert_eq!(profile_data_store_id(a), profile_data_store_id(a));
        assert_ne!(profile_data_store_id(a), profile_data_store_id(b));
    }

    #[test]
    fn worktree_preview_urls_are_local_and_carry_stable_preview_badge() {
        assert_eq!(
            site_security("http://feature.orca.localhost:5173/"),
            SiteSecurity::Local
        );
        let tab = BrowserTab {
            id: "btab-1".to_owned(),
            workspace_id: "w1".to_owned(),
            url: "http://feature.orca.localhost:5173/".to_owned(),
            title: None,
            active: true,
            preview: true,
            target_url: Some("http://localhost:5173/".to_owned()),
            preview_host: Some("feature.orca.localhost".to_owned()),
            source_path: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        let model = BrowserTabModel::from_service(&tab);
        assert!(model.preview);
        assert!(model.service_synced);
        assert_eq!(model.title, "feature.orca.localhost");
        assert_eq!(
            model.preview_badge_text().as_deref(),
            Some("feature.orca.localhost")
        );
        assert!(model.tooltip_text().contains("http://localhost:5173/"));
    }

    #[test]
    fn file_and_diff_tabs_join_strip_and_map_diff_targets() {
        let file = FileTab {
            id: "ftab-1".to_owned(),
            workspace_id: "w1".to_owned(),
            kind: FileTabKind::File,
            path: "out/report.html".to_owned(),
            title: None,
            preview: true,
            focus: false,
            active: false,
            diff_target: None,
            browser_tab_id: Some("btab-1".to_owned()),
            preview_url: Some("file:///tmp/report.html".to_owned()),
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        let diff = FileTab {
            id: "ftab-2".to_owned(),
            workspace_id: "w1".to_owned(),
            kind: FileTabKind::Diff,
            path: "src/lib.rs".to_owned(),
            title: Some("lib.rs".to_owned()),
            preview: true,
            focus: true,
            active: true,
            diff_target: Some(FileDiffTarget::Staged),
            browser_tab_id: None,
            preview_url: None,
            created_at_ms: 2,
            updated_at_ms: 2,
        };
        let file_model = FileTabModel::from_service(&file);
        let diff_model = FileTabModel::from_service(&diff);
        assert_eq!(file_model.title, "report.html");
        assert_eq!(diff_model.title, "lib.rs (diff)");
        assert_eq!(diff_model.git_diff_target(), Some(DiffTarget::Staged));
        assert_eq!(diff_model.diff_mode_label().as_deref(), Some("staged"));

        let strip = work_panel_strip_with_files(
            &TerminalStrip::default(),
            &[],
            &[file_model, diff_model],
            Some(&WorkTabId::File("ftab-2".to_owned())),
        );
        assert_eq!(strip.tabs.len(), 2);
        assert_eq!(strip.selected, Some(1));
    }
}
