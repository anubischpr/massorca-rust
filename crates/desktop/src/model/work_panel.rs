//! The Work panel's terminal tabs as plain data (WorkPanelTabs.md, D-SH-17): the tabs a workspace's
//! strip lists, the tab selected in it, what closing a tab asks, and what a pane says about its
//! terminal. Free of GPUI, so the rules test without a window.

use std::collections::BTreeMap;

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
        }
    }
}

/// Identifies a tab in the combined Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkTabId {
    Terminal(String),
    Browser(String),
}

/// One item in the combined Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkPanelTab {
    Terminal(TerminalTab),
    Browser(BrowserTabModel),
}

/// Combined strip of terminal and browser tabs for the selected workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkPanelStrip {
    pub tabs: Vec<WorkPanelTab>,
    pub selected: Option<usize>,
}

/// Builds the combined Work panel tab strip from terminal tabs and browser tabs.
pub fn work_panel_strip(
    terminals: &TerminalStrip,
    browsers: &[BrowserTabModel],
    selected: Option<&WorkTabId>,
) -> WorkPanelStrip {
    let mut tabs = Vec::with_capacity(terminals.tabs.len() + browsers.len());
    tabs.extend(terminals.tabs.iter().cloned().map(WorkPanelTab::Terminal));
    tabs.extend(browsers.iter().cloned().map(WorkPanelTab::Browser));

    let chosen = selected.and_then(|id| match id {
        WorkTabId::Terminal(term_id) => terminals.tabs.iter().position(|tab| tab.id == *term_id),
        WorkTabId::Browser(browser_id) => browsers
            .iter()
            .position(|tab| tab.id == *browser_id)
            .map(|idx| terminals.tabs.len() + idx),
    });
    let fallback = terminals
        .selected
        .or_else(|| (!browsers.is_empty()).then_some(terminals.tabs.len()));
    WorkPanelStrip {
        tabs,
        selected: chosen.or(fallback),
    }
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
        if matches!(host, "localhost" | "127.0.0.1" | "::1") {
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
}
