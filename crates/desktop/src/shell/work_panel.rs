//! The Work panel's strip and panes on the Canvas (D-SH-17, WorkPanelTabs.md, TerminalSurface.md).
//! The strip lists the terminals the store holds for the selected workspace. A selected terminal
//! with a view shows its TerminalSurface, attached through the bridge. Closing a running terminal's
//! tab asks first; "Keep running" drops the view and the process goes on in the service (decision
//! 0033), so its tab stays and "Show terminal" attaches it again.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, ClipboardItem, Context, ElementId, Entity, Focusable, SharedString,
    Subscription, Task, WeakEntity, Window, div, px,
};
use massorca_client::AttachUpdate;
use massorca_protocol::methods::agents::{ActivityState, AgentSession, AgentStartParams};
use massorca_protocol::methods::browser::{
    BrowserHostCommand, BrowserHostCommandKind, BrowserHostReplyParams, BrowserTabInfo,
    is_allowed_agent_navigation_url,
};
use massorca_protocol::methods::chat::ChatItemBody;
use massorca_protocol::methods::terminals::{Terminal, TerminalState};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::browser_chrome::{BrowserAction, BrowserChrome, resolve_address};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::composer::{
    Composer, ComposerEvent, ElementAnnotation, ElementBounds,
};
use massorca_ui::components::dialog::{Dialog, DialogVariant};
use massorca_ui::components::menu::{MenuEntry, MenuEvent, MenuItem, MenuView};
use massorca_ui::components::model_picker::{Choice, PickerState};
use massorca_ui::components::popover::{OverlayLayer, TriggerBounds};
use massorca_ui::components::queued_message::{QueuedMessages, QueuedMessagesEvent, SendNowPath};
use massorca_ui::components::terminal_surface::TerminalSurface;
use massorca_ui::components::terminal_surface::feed::FeedOutcome;
use massorca_ui::components::terminal_surface::grid_paint;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::components::transcript::{
    QuoteBannerProps, TranscriptAction, TranscriptRow, TranscriptView, clamp_preview,
    quote_banner_view,
};
use massorca_ui::components::work_panel_tabs::{
    WorkPanelTabs, WorkTab, WorkTabKind, WorkTabsAction,
};
use massorca_ui::tokens::{
    LAYOUT_WORKPANEL_DEFAULT, RADIUS_FULL, RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2,
    SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use super::Shell;
use super::session_grid::pane_grid;
use super::session_view::{SessionCall, composer_terms, kind_name};
use super::transcript_rows::{
    QuestionTracking, transcript_rows_for_session, transcript_rows_with_question_state,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::webview_host::{
    BROWSER_BRIDGE_INIT_SCRIPT, HostWindowHandle, MAX_RECYCLED_WEBVIEWS, defer_drop_webview,
};
#[cfg(target_os = "windows")]
use super::webview_host::{EnvApplier, capture_windows_element_preview, capture_windows_env};
use super::webview_host::{
    script_agent_eval, script_agent_inspect, script_clear_annotations, script_clear_find,
    script_find_in_page, script_reload_ignoring_cache, script_set_picker_active,
};
use crate::model::agent_queue::{queued_items, send_now_path};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use crate::model::browser_navigation::parse_browser_ipc_message;
use crate::model::browser_navigation::{
    BrowserIpcMessage, BrowserMoreAction, decode_element_preview_data_url,
};
use crate::model::chat_transcript::ChatTranscript;
use crate::model::regions::Region;
use crate::model::remote_sessions::host_label_of_session;
use crate::model::session_ended::is_agent_run_terminal;
use crate::model::start_page::VOICE_LATER;
use crate::model::terminals::{is_terminal_gone_code, new_terminal_params, shell_setting};
#[cfg(target_os = "macos")]
use crate::model::work_panel::profile_data_store_id;
use crate::model::work_panel::{
    BrowserTabModel, CloseStep, LogicalRect, MARKDOWN_LATER, MOBILE_LATER, NEW_TERMINAL_COLS,
    NEW_TERMINAL_ROWS, PhysicalRect, SideQuestionTab, WebViewVisibility, WebViewVisibilityInput,
    WorkPanelSelection, WorkStrip, WorkStripTab, WorkTabId, close_step, detached_text,
    is_allowed_webview_navigation, navigation_url, new_terminal_grid,
    next_selection_after_browser_close, popup_target_url, reorder_browser_tabs,
    resolve_webview_visibility, scale_rect_to_physical, site_security, status_banner,
    terminal_strip_with_pinned, terminal_unavailable, work_strip_with_files,
    work_strip_with_teamwork,
};
use crate::service::{
    AttachRole, BrowserBridgeHandle, ConnectionState, ForgetSessionParams, Refusal, ServiceHandle,
    StoreState, StoreUpdate, StreamEnd, TerminalStream, TerminalStreamItem, feed_events,
    profile_from_browser_dir,
};

/// The shell new terminals start (SET-01); empty uses the host default.
const TERMINAL_SHELL_KEY: &str = "terminal.shell";
const SIDE_QUESTION_PREVIEW_MAX_LINES: usize = 3;
const SIDE_QUESTION_PREVIEW_MAX_CHARS: usize = 180;
const SIDE_QUESTION_RECENT_MESSAGES: usize = 8;
const SIDE_QUESTION_MESSAGE_MAX_CHARS: usize = 280;
const SIDE_QUESTION_EXCERPT_MAX_CHARS: usize = 1200;
const SIDE_QUESTION_PROMPT_MAX_BYTES: usize = 4096;

/// One ephemeral side-question tab hosted in the Work panel.
#[derive(Debug)]
pub(super) struct SideQuestionSession {
    pub(super) tab_id: String,
    pub(super) workspace_id: String,
    pub(super) parent_session_id: String,
    pub(super) kind: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) title: String,
    pub(super) assistant_name: String,
    pub(super) excerpt_speaker: String,
    pub(super) excerpt_preview: String,
    pub(super) pending_context: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) starting: bool,
    pub(super) notice: Option<String>,
    pub(super) composer: Entity<Composer>,
    pub(super) dock: Entity<QueuedMessages>,
    /// The message or excerpt quoted for the next question, shown above the composer until it is sent or cancelled.
    pub(super) reply: Option<super::session_view::PendingSessionQuote>,
    /// A request to scroll the transcript to a message: a counter, so the same message can be asked for twice.
    jump_request: Option<(u64, SharedString)>,
    jump_gen: u64,
    /// Set once a frame carried `jump_request` to the transcript, so it is dropped rather than replayed when the
    /// transcript's own state is recreated (the tab was hidden and shown again).
    jump_delivered: Cell<bool>,
    /// Files and images picked for the next question. They outlive a rebuilt composer and are staged on send.
    pub(super) attachments: Rc<RefCell<super::composer_attachments::PendingComposerAttachments>>,
    queueing: bool,
    _events: Subscription,
    _dock_events: Subscription,
}

#[cfg(test)]
impl SideQuestionSession {
    pub(super) fn jump_request_for_test(&self) -> Option<&(u64, SharedString)> {
        self.jump_request.as_ref()
    }
}

/// Shell-owned ephemeral side-question tabs and active tab override per workspace.
#[derive(Debug, Default)]
pub(super) struct SideQuestionsState {
    pub(super) sessions: Vec<SideQuestionSession>,
    pub(super) selection: WorkPanelSelection,
    next_id: u64,
}

impl SideQuestionsState {
    fn next_tab_id(&mut self) -> String {
        self.next_id = self.next_id.wrapping_add(1);
        format!("sq-{}", self.next_id)
    }

    fn tabs(&self) -> Vec<SideQuestionTab> {
        self.sessions
            .iter()
            .map(|sq| SideQuestionTab {
                id: sq.tab_id.clone(),
                workspace_id: sq.workspace_id.clone(),
                parent_session_id: sq.parent_session_id.clone(),
                title: sq.title.clone(),
                loading: sq.starting,
            })
            .collect()
    }

    /// The attachments picked in the side-question tab whose chat session is `session_id`.
    pub(super) fn attachments_of_session(
        &self,
        session_id: &str,
    ) -> Option<Rc<RefCell<super::composer_attachments::PendingComposerAttachments>>> {
        self.sessions
            .iter()
            .find(|sq| sq.session_id.as_deref() == Some(session_id))
            .map(|sq| sq.attachments.clone())
    }

    /// The quote waiting in the side-question tab whose chat session is `session_id`.
    pub(super) fn reply_of_session(
        &self,
        session_id: &str,
    ) -> Option<&super::session_view::PendingSessionQuote> {
        self.sessions
            .iter()
            .find(|sq| sq.session_id.as_deref() == Some(session_id))
            .and_then(|sq| sq.reply.as_ref())
    }

    /// Drops the quote of the side-question tab whose chat session is `session_id`, once its prompt is accepted.
    pub(super) fn clear_reply_of_session(&mut self, session_id: &str) {
        if let Some(sq) = self
            .sessions
            .iter_mut()
            .find(|sq| sq.session_id.as_deref() == Some(session_id))
        {
            sq.reply = None;
            sq.jump_request = None;
        }
    }

    /// The workspace of the side-question tab whose chat session is `session_id`.
    pub(super) fn workspace_of_session(&self, session_id: &str) -> Option<&str> {
        self.sessions
            .iter()
            .find(|sq| sq.session_id.as_deref() == Some(session_id))
            .map(|sq| sq.workspace_id.as_str())
    }

    pub(super) fn find(&self, tab_id: &str) -> Option<&SideQuestionSession> {
        self.sessions.iter().find(|sq| sq.tab_id == tab_id)
    }

    fn find_mut(&mut self, tab_id: &str) -> Option<&mut SideQuestionSession> {
        self.sessions.iter_mut().find(|sq| sq.tab_id == tab_id)
    }
}

/// Async notifications coming from a `wry::WebView` back to `Shell`.
#[derive(Clone, Debug)]
pub(super) enum BrowserEngineEvent {
    TitleChanged(String),
    LoadStarted(String),
    LoadFinished(String),
    OpenTabRequested(String),
    Ipc(Box<BrowserIpcMessage>),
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
    pub(super) scripts_run: Vec<String>,
    pub(super) picker_active: bool,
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
            .field("scripts_run", &self.scripts_run.len())
            .field("picker_active", &self.picker_active)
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

    fn reload_ignoring_cache(&mut self) {
        self.reload_count += 1;
        let script = script_reload_ignoring_cache();
        self.eval_script(&script);
    }

    fn set_picker_active(&mut self, active: bool) {
        self.picker_active = active;
        let script = script_set_picker_active(active);
        self.eval_script(&script);
    }

    fn find_in_page(&mut self, query: &str, direction: i32) {
        let script = script_find_in_page(query, direction);
        self.eval_script(&script);
    }

    fn clear_find(&mut self) {
        let script = script_clear_find();
        self.eval_script(&script);
    }

    fn clear_annotations(&mut self) {
        self.picker_active = false;
        let script = script_clear_annotations();
        self.eval_script(&script);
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

    fn eval_script(&mut self, script: &str) {
        self.scripts_run.push(script.to_owned());
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = self.webview() {
            let _ = webview.evaluate_script(script);
        }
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
    pub(super) find_input: Entity<TextField>,
    pub(super) more_trigger: TriggerBounds,
    pub(super) more_menu: Option<(Entity<MenuView>, Subscription)>,
    pub(super) host_sync: Rc<RefCell<BrowserHostSync>>,
    pub(super) events_tx: UnboundedSender<BrowserEngineEvent>,
    _address_sub: Subscription,
    _find_sub: Subscription,
    _events_task: Task<()>,
}

/// Per-workspace browser tabs and their live WebView hosts owned by `Shell`.
#[derive(Default)]
pub(super) struct BrowserTabsState {
    next_id: u64,
    pub(super) tabs_by_workspace: BTreeMap<String, Vec<BrowserTabModel>>,
    pub(super) selected_by_workspace: BTreeMap<String, WorkTabId>,
    pub(super) views: BTreeMap<String, BrowserView>,
    pub(super) active_page_rect: Rc<Cell<Option<LogicalRect>>>,
    pub(super) active_browser_id: Option<String>,
    pub(super) data_directory: Option<PathBuf>,
    pub(super) bridge: Option<BrowserBridgeHandle>,
    bridge_task: Option<Task<()>>,
    pub(super) pending_host_requests: BTreeMap<String, String>,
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
            .field("views", &self.views)
            .field("active_browser_id", &self.active_browser_id)
            .field("data_directory", &self.data_directory)
            .finish_non_exhaustive()
    }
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

/// One terminal's view: its surface, and the task that follows it through the bridge. Dropping
/// the view detaches; the terminal keeps running.
#[derive(Debug)]
pub(super) struct TerminalView {
    pub(super) surface: Entity<TerminalSurface>,
    _follow: Task<()>,
    /// Why the attach was refused; the pane offers Retry until an attach works.
    pub(super) failure: Option<String>,
    /// The protocol error code for `failure`, if the refusal carried one.
    pub(super) failure_code: Option<String>,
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
    /// No terminal to show: the strip alone, with its empty state when it has no tabs.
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
    /// The selected terminal is currently mounted in the active `Canvas::Session` view, so the
    /// Work panel avoids mounting the same `Entity<TerminalSurface>` concurrently.
    ShownInSession { size: Rc<Cell<Option<(f32, f32)>>> },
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
    Browser(Box<BrowserFrame>),
    /// An ephemeral read-only side-question chat session opened from a main transcript selection.
    SideQuestion(Box<SideQuestionFrame>),
    /// Live Workspace Swarm panel (`Overview | Board | Members`) for `/massorca:swarm`.
    Swarm(AnyElement),
    /// Live Teamwork Mode panel (`Overview | Milestones | Board | Gates | Artifacts`).
    Teamwork(AnyElement),
    /// Fast lightweight code editor tab opened from a workspace file.
    Editor(AnyElement),
}

struct BrowserFrame {
    tab: BrowserTabModel,
    address: Entity<TextField>,
    find_input: Entity<TextField>,
    more_trigger: TriggerBounds,
    more_menu: Option<Entity<MenuView>>,
    host_sync: Rc<RefCell<BrowserHostSync>>,
    events_tx: UnboundedSender<BrowserEngineEvent>,
    visibility: WebViewVisibility,
    page_rect: Rc<Cell<Option<LogicalRect>>>,
    pane_size: Rc<Cell<Option<(f32, f32)>>>,
}

struct SideQuestionFrame {
    tab_id: String,
    session_id: Option<String>,
    assistant_name: String,
    excerpt_speaker: String,
    excerpt_preview: String,
    rows: Vec<TranscriptRow>,
    starting: bool,
    notice: Option<String>,
    composer: Entity<Composer>,
    queue: Option<Entity<QueuedMessages>>,
    reply: Option<super::session_view::PendingSessionQuote>,
    jump_request: Option<(u64, SharedString)>,
    host_unreachable: bool,
    host_label: String,
    agent_descriptions: Vec<(String, String)>,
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
    /// Returns the set of agent-run terminal IDs explicitly pinned in the Work panel.
    fn pinned_terminal_ids(&self) -> BTreeSet<String> {
        self.pinned_session_terminals.keys().cloned().collect()
    }

    fn work_panel_file_scope(&self, cx: &App) -> Option<String> {
        if let Some(workspace) = self.model.current_workspace() {
            return Some(workspace.to_owned());
        }
        match self.project_files_target(cx)? {
            super::source_control::FilesTarget::Workspace(workspace) => Some(workspace),
            super::source_control::FilesTarget::Project(project) => {
                Some(super::work_panel_editor::project_scope_key(&project))
            }
        }
    }

    fn project_files_work_strip(&self, cx: &App) -> WorkStrip {
        let Some(scope) = self.work_panel_file_scope(cx) else {
            return WorkStrip::default();
        };
        let editor_tabs: Vec<_> = self
            .editor_tabs_for_workspace(&scope)
            .into_iter()
            .cloned()
            .collect();
        if editor_tabs.is_empty() {
            return WorkStrip::default();
        }
        work_strip_with_files(
            &crate::model::work_panel::TerminalStrip::default(),
            &[],
            &[],
            &[],
            &editor_tabs,
            &scope,
            &self.side_questions.selection,
        )
    }

    fn workspace_work_strip(&self, state: &StoreState, workspace: Option<&str>) -> WorkStrip {
        let pinned = self.pinned_terminal_ids();
        let Some(workspace) = workspace else {
            return WorkStrip::default();
        };
        let terminals =
            terminal_strip_with_pinned(state, workspace, self.model.terminal_selection(), &pinned);
        let browsers = self
            .browser
            .tabs_by_workspace
            .get(workspace)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let side_tabs = self.side_questions.tabs();
        let swarm_tabs = self.workspace_swarm_tabs(state, workspace);
        let teamwork_tabs = self.workspace_teamwork_tabs(state, workspace);
        let editor_tabs: Vec<_> = self
            .editor_tabs_for_workspace(workspace)
            .into_iter()
            .cloned()
            .collect();
        work_strip_with_teamwork(
            &terminals,
            browsers,
            &side_tabs,
            &swarm_tabs,
            &teamwork_tabs,
            &editor_tabs,
            workspace,
            &self.side_questions.selection,
        )
    }

    /// Whether the Work panel is currently visible with a browser tab selected.
    pub(super) fn has_active_browser_tab(&self, cx: &App) -> Option<String> {
        if !self.model.region_visible(Region::WorkPanel) || self.pane_waits > 0 {
            return None;
        }
        let workspace = self.model.current_workspace()?;
        let state = self.store.read(cx).state();
        let strip = self.workspace_work_strip(state, Some(workspace));
        match strip.selected.and_then(|idx| strip.tabs.get(idx)) {
            Some(WorkStripTab::Browser(tab)) => Some(tab.id.clone()),
            _ => None,
        }
    }

    /// Hides every child WebView that is not the active visible tab (for overlay occlusion or tab/panel switches).
    pub(super) fn sync_browser_visibility(
        browser: &mut BrowserTabsState,
        active_browser_id: Option<&str>,
        occluded: bool,
    ) {
        let more_menu_open = active_browser_id
            .and_then(|id| browser.views.get(id))
            .is_some_and(|view| view.more_menu.is_some());
        let occluded = occluded || more_menu_open;
        browser.active_browser_id = if occluded {
            None
        } else {
            active_browser_id.map(str::to_owned)
        };
        if active_browser_id.is_none() || occluded {
            browser.active_page_rect.set(None);
        }
        for (id, view) in &mut browser.views {
            if active_browser_id != Some(id.as_str()) {
                view.more_menu = None;
            }
            if occluded || active_browser_id != Some(id.as_str()) {
                view.host_sync.borrow_mut().hide_and_return_focus();
            }
        }
    }

    /// Immediately hides all native child WebViews before opening a modal overlay like the Command Palette.
    pub(super) fn hide_browser_webviews_for_overlay(&mut self) {
        self.browser.active_browser_id = None;
        self.browser.active_page_rect.set(None);
        for view in self.browser.views.values_mut() {
            view.more_menu = None;
            view.host_sync.borrow_mut().hide_and_return_focus();
        }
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
    }

    /// The Work panel as this frame draws it: the selected workspace's strip, and the body of its
    /// selected terminal, browser tab, side question, or Swarm panel.
    pub(super) fn work_frame(
        &self,
        shell: WeakEntity<Shell>,
        overlay_visibility: WebViewVisibilityInput,
        cx: &App,
    ) -> WorkFrame {
        let state = self.store.read(cx).state();
        let workspace = self.model.current_workspace().map(str::to_owned);
        let strip = match workspace.as_deref() {
            Some(ws) => self.workspace_work_strip(state, Some(ws)),
            None => self.project_files_work_strip(cx),
        };
        let has_side_question_parent = workspace
            .as_deref()
            .and_then(|ws| self.active_side_question_parent(ws, cx))
            .is_some();
        let unavailable = work_tab_unavailable_with_session(
            workspace.is_some(),
            state.connection.is_connected(),
            has_side_question_parent,
        );
        let session_terminal = self.session_mounted_terminal(cx);
        let body = if self.pane_waits > 0 {
            WorkBody::Measuring {
                size: self.work_panel_size.clone(),
            }
        } else {
            match (
                workspace,
                strip.selected.and_then(|index| strip.tabs.get(index)),
            ) {
                (Some(_), Some(WorkStripTab::Terminal(tab)))
                    if session_terminal.as_deref() == Some(tab.id.as_str()) =>
                {
                    WorkBody::ShownInSession {
                        size: self.work_panel_size.clone(),
                    }
                }
                (Some(workspace), Some(WorkStripTab::Terminal(tab))) => {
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
                (Some(_), Some(WorkStripTab::Browser(tab))) => {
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
                                popover_over_page: overlay_visibility.popover_over_page
                                    || view.more_menu.is_some(),
                                bounds_non_empty,
                                ..overlay_visibility
                            });
                            WorkBody::Browser(Box::new(BrowserFrame {
                                tab: tab.clone(),
                                address: view.address.clone(),
                                find_input: view.find_input.clone(),
                                more_trigger: view.more_trigger.clone(),
                                more_menu: view.more_menu.as_ref().map(|(menu, _)| menu.clone()),
                                host_sync: view.host_sync.clone(),
                                events_tx: view.events_tx.clone(),
                                visibility,
                                page_rect: self.browser.active_page_rect.clone(),
                                pane_size: self.work_panel_size.clone(),
                            }))
                        }
                        None => WorkBody::Empty,
                    }
                }
                (Some(_), Some(WorkStripTab::SideQuestion(tab))) => {
                    match self.side_questions.find(&tab.id) {
                        Some(sq) => {
                            let rows = sq
                                .session_id
                                .as_deref()
                                .map(|session_id| {
                                    let session_working = state
                                        .agents
                                        .iter()
                                        .find(|session| session.id == session_id)
                                        .is_some_and(|session| {
                                            session.execution.state != TerminalState::Exited
                                                && matches!(
                                                    session
                                                        .activity
                                                        .as_ref()
                                                        .map(|activity| activity.state),
                                                    Some(
                                                        ActivityState::Working
                                                            | ActivityState::Waiting
                                                    )
                                                )
                                        });
                                    let tracking = QuestionTracking {
                                        session_id,
                                        sending: &self.question_sending,
                                        answered: &self.question_answered,
                                    };
                                    self.chat_transcripts
                                        .get(session_id)
                                        .or_else(|| state.chat.get(session_id))
                                        .map(|transcript| {
                                            // The tab's workspace locates sent attachments for their thumbnails.
                                            transcript_rows_for_session(
                                                transcript,
                                                &[],
                                                session_working,
                                                tracking,
                                                state
                                                    .workspace(&sq.workspace_id)
                                                    .map(|workspace| workspace.path.as_str()),
                                            )
                                        })
                                        .unwrap_or_else(|| {
                                            transcript_rows_with_question_state(
                                                &ChatTranscript::default(),
                                                &[],
                                                session_working,
                                                tracking,
                                            )
                                        })
                                })
                                .unwrap_or_default();
                            let queue = sq.session_id.as_deref().and_then(|session_id| {
                                state
                                    .agent_queues
                                    .as_ref()
                                    .and_then(|queues| queues.get(session_id))
                                    .filter(|prompts| !prompts.is_empty())
                                    .map(|_| sq.dock.clone())
                            });
                            let notice = sq.notice.clone().or_else(|| {
                                sq.session_id
                                    .as_deref()
                                    .and_then(|id| self.session_notices.get(id).cloned())
                            });
                            let host_label = sq
                                .session_id
                                .as_deref()
                                .map(|id| host_label_of_session(state, id))
                                .unwrap_or_else(|| "this PC".to_owned());
                            let agent_descriptions = state
                                .agent_kinds
                                .iter()
                                .filter_map(|kind| {
                                    kind.description
                                        .as_ref()
                                        .map(|desc| (kind.id.clone(), desc.clone()))
                                })
                                .collect();
                            WorkBody::SideQuestion(Box::new(SideQuestionFrame {
                                tab_id: sq.tab_id.clone(),
                                session_id: sq.session_id.clone(),
                                assistant_name: sq.assistant_name.clone(),
                                excerpt_speaker: sq.excerpt_speaker.clone(),
                                excerpt_preview: sq.excerpt_preview.clone(),
                                rows,
                                starting: sq.starting,
                                notice,
                                composer: sq.composer.clone(),
                                queue,
                                reply: sq.reply.clone(),
                                jump_request: {
                                    if sq.jump_request.is_some() {
                                        sq.jump_delivered.set(true);
                                    }
                                    sq.jump_request.clone()
                                },
                                host_unreachable: self.service.is_none(),
                                host_label,
                                agent_descriptions,
                            }))
                        }
                        None => WorkBody::Empty,
                    }
                }
                (Some(_), Some(WorkStripTab::Swarm(tab))) => {
                    WorkBody::Swarm(self.render_workspace_swarm_panel(
                        &tab.mission_id,
                        &tab.coordinator_session_id,
                        shell.clone(),
                        cx,
                    ))
                }
                (Some(_), Some(WorkStripTab::Teamwork(tab))) => WorkBody::Teamwork(
                    self.render_work_panel_teamwork(&tab.run_id, shell.clone(), cx),
                ),
                (_, Some(WorkStripTab::File(tab))) => {
                    WorkBody::Editor(self.render_editor_tab(&tab.tab_id, shell.clone(), cx))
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
                    WorkStripTab::Terminal(tab) => {
                        WorkTab::new(WorkTabKind::Terminal, tab.title.clone())
                    }
                    WorkStripTab::Browser(tab) => {
                        WorkTab::new(WorkTabKind::Browser, tab.title.clone()).loading(tab.loading)
                    }
                    WorkStripTab::SideQuestion(tab) => {
                        WorkTab::new(WorkTabKind::SideQuestion, tab.title.clone())
                            .loading(tab.loading)
                    }
                    WorkStripTab::Swarm(tab) => {
                        let mut work_tab =
                            WorkTab::new(WorkTabKind::Swarm, tab.title.clone()).loading(tab.active);
                        if let Some(reason) = self.swarm_tab_close_reason(&tab.mission_id, cx) {
                            work_tab = work_tab.close_disabled_reason(reason);
                        }
                        work_tab
                    }
                    WorkStripTab::Teamwork(tab) => {
                        let mut work_tab = WorkTab::new(WorkTabKind::Teamwork, tab.title.clone())
                            .loading(tab.active)
                            .badge_count(u32::try_from(tab.pending_gates).unwrap_or(u32::MAX));
                        if let Some(reason) = crate::model::work_panel::teamwork_tab_close_reason(
                            tab.active,
                            tab.pending_gates,
                        ) {
                            work_tab = work_tab.close_disabled_reason(reason);
                        }
                        work_tab
                    }
                    WorkStripTab::File(tab) => {
                        let mut work_tab = WorkTab::new(WorkTabKind::File, tab.title.clone())
                            .path(tab.rel_path.clone())
                            .dirty(tab.dirty)
                            .loading(tab.loading)
                            .ephemeral(tab.ephemeral);
                        if let Some(reason) = self.editor_tab_dirty_close_reason(&tab.tab_id) {
                            work_tab = work_tab.close_disabled_reason(reason);
                        }
                        work_tab
                    }
                })
                .collect(),
            selected: strip.selected.unwrap_or(0),
            unavailable,
            body,
            notice: self.terminal_notice.clone(),
        }
    }

    /// Finds the active (or most recent) non-unlisted session to scope a clean side question to.
    pub(super) fn active_side_question_parent(&self, workspace: &str, cx: &App) -> Option<String> {
        let state = self.store.read(cx).state();
        if let Some(active) = self.model.snapshot().active_session.as_deref()
            && state
                .agents
                .iter()
                .any(|session| session.id == active && !session.unlisted)
        {
            return Some(active.to_owned());
        }
        state
            .agents
            .iter()
            .rev()
            .find(|session| session.workspace_id == workspace && !session.unlisted)
            .map(|session| session.id.clone())
    }

    /// Opens a blank ephemeral read-only side-question tab in the Work panel inheriting `kind`, `model`,
    /// `effort`, and `workspace` from `parent_session_id`. The backend chat session starts lazily on the first
    /// user question so no priming turn or context dump appears in the transcript.
    pub(super) fn open_side_question(
        &mut self,
        parent_session_id: &str,
        speaker: String,
        excerpt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = excerpt.trim();
        if trimmed.is_empty() {
            return;
        }
        self.open_side_question_tab(
            parent_session_id,
            Some((speaker, trimmed.to_owned())),
            window,
            cx,
        );
    }

    /// Opens a clean ephemeral read-only side-question tab scoped to `parent_session_id` without a pre-selected excerpt.
    pub(super) fn open_clean_side_question(
        &mut self,
        parent_session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_side_question_tab(parent_session_id, None, window, cx);
    }

    fn open_side_question_tab(
        &mut self,
        parent_session_id: &str,
        excerpt: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (
            workspace_id,
            kind,
            model,
            effort,
            assistant_name,
            parent_label,
            pending_context,
            queueing,
        ) = {
            let state = self.store.read(cx).state();
            let Some(parent) = state
                .agents
                .iter()
                .find(|session| session.id == parent_session_id)
            else {
                return;
            };
            let transcript = self
                .chat_transcripts
                .get(parent_session_id)
                .or_else(|| state.chat.get(parent_session_id));
            let assistant = kind_name(&parent.kind, &state.agent_kinds);
            let parent_label = parent
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map_or_else(|| assistant.clone(), str::to_owned);
            let context = build_side_question_context(
                transcript,
                excerpt
                    .as_ref()
                    .map(|(speaker, text)| (speaker.as_str(), text.as_str())),
            );
            (
                parent.workspace_id.clone(),
                parent.kind.clone(),
                parent.meta.model.clone(),
                parent.meta.effort.clone(),
                assistant,
                parent_label,
                context,
                state.agent_queues.is_some(),
            )
        };
        let tab_id = self.side_questions.next_tab_id();
        let (excerpt_speaker, excerpt_preview) = match excerpt {
            Some((speaker, text)) => (
                speaker,
                clamp_preview(
                    &text,
                    SIDE_QUESTION_PREVIEW_MAX_LINES,
                    SIDE_QUESTION_PREVIEW_MAX_CHARS,
                ),
            ),
            None => (parent_label, String::new()),
        };
        let attachments = Rc::new(RefCell::new(
            super::composer_attachments::PendingComposerAttachments::default(),
        ));
        let (composer, dock, events, dock_events) =
            self.build_side_question_composer(&tab_id, queueing, attachments.clone(), cx);
        let has_service = self.service.is_some();
        let notice = (!has_service).then(|| "The service is not connected.".to_owned());
        self.side_questions.sessions.push(SideQuestionSession {
            tab_id: tab_id.clone(),
            workspace_id: workspace_id.clone(),
            parent_session_id: parent_session_id.to_owned(),
            kind,
            model,
            effort,
            title: "Side question".to_owned(),
            assistant_name,
            excerpt_speaker,
            excerpt_preview,
            pending_context: Some(pending_context),
            session_id: None,
            starting: false,
            notice,
            composer: composer.clone(),
            dock,
            reply: None,
            jump_request: None,
            jump_gen: 0,
            jump_delivered: Cell::new(false),
            attachments,
            queueing,
            _events: events,
            _dock_events: dock_events,
        });
        self.model.show_region(Region::WorkPanel);
        self.side_questions
            .selection
            .select_side_question(&workspace_id, &tab_id);
        self.sync_side_questions(cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// Quotes a message or a selected excerpt of a side question's own transcript for its next question.
    pub(super) fn set_side_question_quote(
        &mut self,
        tab_id: &str,
        quote: super::session_view::PendingSessionQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = quote.preview.trim();
        if trimmed.is_empty() {
            return;
        }
        let preview = clamp_preview(
            trimmed,
            super::session_view::SESSION_REPLY_PREVIEW_MAX_LINES,
            super::session_view::SESSION_REPLY_PREVIEW_MAX_CHARS,
        );
        let Some(sq) = self.side_questions.find_mut(tab_id) else {
            return;
        };
        sq.reply = Some(super::session_view::PendingSessionQuote { preview, ..quote });
        let composer = sq.composer.clone();
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// Drops the quote waiting in a side-question tab.
    pub(super) fn cancel_side_question_quote(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(sq) = self.side_questions.find_mut(tab_id)
            && sq.reply.take().is_some()
        {
            sq.jump_request = None;
            cx.notify();
        }
    }

    /// Scrolls a side question's transcript to the message its waiting quote comes from.
    pub(super) fn jump_to_side_question_quote(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(sq) = self.side_questions.find_mut(tab_id) else {
            return;
        };
        let Some(target) = sq.reply.as_ref().map(|reply| reply.message_id.clone()) else {
            return;
        };
        sq.jump_gen = sq.jump_gen.wrapping_add(1);
        sq.jump_request = Some((sq.jump_gen, target.into()));
        sq.jump_delivered.set(false);
        cx.notify();
    }

    /// Starts the lazy side-question chat session on the user's first question, keeping only the user's clean
    /// question in the transcript while sending `pending_context` + question over `wire_prompt`.
    fn start_side_question_with_question(
        &mut self,
        tab_id: &str,
        question: String,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        // A question may be only its attachments, as in a session composer.
        let has_attachments = self
            .side_questions
            .find(tab_id)
            .is_some_and(|sq| !sq.attachments.borrow().is_empty());
        if question.trim().is_empty() && !has_attachments {
            return;
        }
        let Some(service) = self.service.clone() else {
            composer.update(cx, |composer, cx| {
                composer.set_error(Some("The service is not connected.".into()), cx);
            });
            return;
        };
        // Stage the picked files before anything is marked as starting, so a refusal leaves the tab as it was.
        let staged = {
            let Some(sq) = self.side_questions.find(tab_id) else {
                return;
            };
            if sq.starting || sq.session_id.is_some() {
                return;
            }
            let pending = sq.attachments.borrow().items().to_vec();
            if pending.is_empty() {
                Vec::new()
            } else {
                let root = self.workspace_root_for_id(&sq.workspace_id, cx);
                match super::composer_attachments::stage_attachments_into_or_fallback(
                    &pending,
                    root.as_deref(),
                ) {
                    Ok(paths) => paths,
                    Err(reason) => {
                        composer.update(cx, |composer, cx| {
                            composer.set_error(Some(reason.into()), cx);
                        });
                        return;
                    }
                }
            }
        };
        let params = {
            let Some(sq) = self.side_questions.find_mut(tab_id) else {
                return;
            };
            if sq.starting || sq.session_id.is_some() {
                return;
            }
            let wire_prompt = sq.pending_context.as_deref().map(|context| {
                // A question that is only its attachments still needs words after the label.
                let asked = if question.trim().is_empty() {
                    "(See the attached files.)"
                } else {
                    question.as_str()
                };
                let suffix = format!("\n\nUser question:\n{asked}");
                let max_context = massorca_protocol::methods::agents::MAX_PROMPT_BYTES
                    .saturating_sub(suffix.len());
                let bounded_context = if context.len() > max_context {
                    truncate_utf8_bytes(context, max_context)
                } else {
                    context
                };
                format!("{bounded_context}{suffix}")
            });
            sq.starting = true;
            sq.notice = None;
            AgentStartParams {
                workspace: Some(sq.workspace_id.clone()),
                kind: sq.kind.clone(),
                prompt: Some(question),
                args: Vec::new(),
                env: BTreeMap::new(),
                read_only: true,
                title: Some("Side question".to_owned()),
                cols: None,
                rows: None,
                request_id: None,
                permission_mode: None,
                model: sq.model.clone(),
                effort: sq.effort.clone(),
                fast: None,
                account: None,
                trust_vendor_home: None,
                unlisted: true,
                side_question_of: Some(sq.parent_session_id.clone()),
                wire_prompt,
            }
        };
        composer.update(cx, |composer, cx| {
            composer.set_error(None, cx);
        });
        self.sync_side_questions(cx);
        let tab_id = tab_id.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = if staged.is_empty() {
                service.agent_chat_start(params).await
            } else {
                service
                    .agent_chat_start_with_attachments(params, staged)
                    .await
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_start_side_question(&tab_id, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn build_side_question_composer(
        &mut self,
        tab_id: &str,
        queueing: bool,
        attachments: Rc<RefCell<super::composer_attachments::PendingComposerAttachments>>,
        cx: &mut Context<Self>,
    ) -> (
        Entity<Composer>,
        Entity<QueuedMessages>,
        Subscription,
        Subscription,
    ) {
        let picker = PickerState::new(
            Vec::new(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        let composer = cx.new(|cx| {
            Composer::new(picker, Vec::new(), cx)
                .voice_unavailable(VOICE_LATER)
                .attach(true)
                .model_picker(false)
                .queueing(queueing)
        });
        if !attachments.borrow().is_empty() {
            attachments.borrow().sync_to_composer(&composer, cx);
        }
        let id = tab_id.to_owned();
        let events = cx.subscribe(
            &composer,
            move |shell, composer, event: &ComposerEvent, cx| match event {
                ComposerEvent::Send(text) => {
                    if let Some((session_id, starting)) = shell
                        .side_questions
                        .find(&id)
                        .map(|sq| (sq.session_id.clone(), sq.starting))
                    {
                        if let Some(session_id) = session_id {
                            shell.send_prompt(&session_id, text.clone(), composer.clone(), cx);
                        } else if !starting {
                            shell.start_side_question_with_question(
                                &id,
                                text.clone(),
                                composer.clone(),
                                cx,
                            );
                        }
                    }
                }
                ComposerEvent::Queue(text) => {
                    if let Some(session_id) = shell
                        .side_questions
                        .find(&id)
                        .and_then(|sq| sq.session_id.clone())
                    {
                        shell.queue_prompt(&session_id, text.clone(), composer.clone(), cx);
                    }
                }
                ComposerEvent::RetrySend => {
                    if let Some((session_id, starting)) = shell
                        .side_questions
                        .find(&id)
                        .map(|sq| (sq.session_id.clone(), sq.starting))
                    {
                        let text = composer.read(cx).composed_draft(cx);
                        if let Some(session_id) = session_id {
                            shell.send_prompt(&session_id, text, composer.clone(), cx);
                        } else if !starting {
                            shell.start_side_question_with_question(
                                &id,
                                text,
                                composer.clone(),
                                cx,
                            );
                        }
                    }
                }
                ComposerEvent::Stop => {
                    if let Some(session_id) = shell
                        .side_questions
                        .find(&id)
                        .and_then(|sq| sq.session_id.clone())
                    {
                        shell.stop_session(&session_id, cx);
                    }
                }
                ComposerEvent::AttachFiles => {
                    shell.attach_bucket_files(attachments.clone(), composer.clone(), cx);
                }
                ComposerEvent::PasteFromClipboard => {
                    Shell::attach_bucket_clipboard(&attachments, &composer, cx);
                }
                ComposerEvent::DroppedFiles(paths) => {
                    Shell::attach_bucket_paths(&attachments, paths, &composer, cx);
                }
                ComposerEvent::RemoveAttachment(attachment_id) => {
                    Shell::remove_bucket_attachment(&attachments, *attachment_id, &composer, cx);
                }
                ComposerEvent::MentionQuery(query) => {
                    // The tab's workspace is the authority for files: the store can drop the unlisted
                    // side-question session for a while (a resync lists listed sessions only).
                    let Some(target) = shell.side_questions.find(&id).map(|sq| {
                        super::composer_mentions::ComposerMentionTarget::Workspace(
                            sq.workspace_id.clone(),
                        )
                    }) else {
                        return;
                    };
                    shell.handle_composer_mention_query(
                        &target,
                        composer.clone(),
                        query.clone(),
                        cx,
                    );
                }
                _ => {}
            },
        );
        // Edit brings a queued question back to this tab's composer rather than editing it inline above it.
        let dock = cx.new(|_| QueuedMessages::new().edit_in_composer(true));
        let id = tab_id.to_owned();
        let dock_events = cx.subscribe(&dock, move |shell, _, event: &QueuedMessagesEvent, cx| {
            if let Some(session_id) = shell
                .side_questions
                .find(&id)
                .and_then(|sq| sq.session_id.clone())
            {
                shell.on_queue_event(&session_id, event, cx);
            }
        });
        (composer, dock, events, dock_events)
    }

    fn finish_start_side_question(
        &mut self,
        tab_id: &str,
        answer: Result<AgentSession, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(sq) = self.side_questions.find_mut(tab_id) else {
            // The tab was already closed before start completed: clean up the orphaned session.
            if let Ok(started) = answer
                && let Some(service) = self.service.clone()
            {
                spawn_forget_side_question(service, started.id, cx);
            }
            return;
        };
        sq.starting = false;
        let composer = sq.composer.clone();
        match answer {
            Ok(started) => {
                sq.session_id = Some(started.id.clone());
                sq.pending_context = None;
                sq.notice = None;
                sq.attachments.borrow_mut().clear();
                composer.update(cx, |composer, cx| {
                    composer.set_disabled_reason(None, cx);
                    composer.set_error(None, cx);
                    composer.set_draft("", cx);
                    composer.set_attachments(Vec::new(), cx);
                });
                if let Some(service) = &self.service {
                    service.watch_chat(&started.id);
                }
            }
            Err(refusal) => {
                let sentence = refusal.sentence();
                sq.notice = Some(format!("Could not start side question: {sentence}"));
                composer.update(cx, |composer, cx| {
                    composer.set_error(Some(sentence.into()), cx);
                });
            }
        }
        self.sync_side_questions(cx);
        cx.notify();
    }

    /// Keeps each side-question composer and queue dock synced with the store's session state.
    pub(super) fn sync_side_questions(&mut self, cx: &mut Context<Self>) {
        if self.side_questions.sessions.is_empty() {
            return;
        }
        let queueing = self.store.read(cx).state().agent_queues.is_some();
        for index in 0..self.side_questions.sessions.len() {
            if self.side_questions.sessions[index].queueing != queueing {
                let tab_id = self.side_questions.sessions[index].tab_id.clone();
                let draft = self.side_questions.sessions[index]
                    .composer
                    .read(cx)
                    .composed_draft(cx);
                let attachments = self.side_questions.sessions[index].attachments.clone();
                let (composer, dock, events, dock_events) =
                    self.build_side_question_composer(&tab_id, queueing, attachments, cx);
                composer.update(cx, |c, cx| c.set_draft(&draft, cx));
                let sq = &mut self.side_questions.sessions[index];
                sq.composer = composer;
                sq.dock = dock;
                sq.queueing = queueing;
                sq._events = events;
                sq._dock_events = dock_events;
            }
        }
        // A jump the transcript already received is not kept for a later frame.
        for sq in &mut self.side_questions.sessions {
            if sq.jump_delivered.replace(false) {
                sq.jump_request = None;
            }
        }
        // A file dialog opened on a composer that was rebuilt since returns its files to the bucket only:
        // show them on the composer the tab holds now.
        for sq in &self.side_questions.sessions {
            let in_sync = {
                let bucket = sq.attachments.borrow();
                let picked = bucket.items().iter().map(|item| item.id);
                let shown = sq
                    .composer
                    .read(cx)
                    .attachments()
                    .iter()
                    .map(|chip| chip.id);
                picked.eq(shown)
            };
            if !in_sync {
                sq.attachments.borrow().sync_to_composer(&sq.composer, cx);
            }
        }
        let has_service = self.service.is_some();
        struct SideQuestionSnapshot {
            composer: Entity<Composer>,
            dock: Entity<QueuedMessages>,
            starting: bool,
            session_id: Option<String>,
            pending_ready: bool,
        }
        let snapshots: Vec<SideQuestionSnapshot> = self
            .side_questions
            .sessions
            .iter()
            .map(|sq| SideQuestionSnapshot {
                composer: sq.composer.clone(),
                dock: sq.dock.clone(),
                starting: sq.starting,
                session_id: sq.session_id.clone(),
                pending_ready: sq.pending_context.is_some(),
            })
            .collect();
        for SideQuestionSnapshot {
            composer,
            dock,
            starting,
            session_id,
            pending_ready,
        } in snapshots
        {
            let mut live = false;
            let mut path = SendNowPath::default();
            let (busy, reason, queue_items, runs) = if starting {
                (false, Some("Starting…"), None, false)
            } else if let Some(session_id) = session_id.as_deref() {
                let call = self.session_calls.get(session_id).copied();
                let state = self.store.read(cx).state();
                let session = state.agents.iter().find(|s| s.id == session_id);
                let queue = state
                    .agent_queues
                    .as_ref()
                    .and_then(|queues| queues.get(session_id).cloned());
                match session {
                    Some(session) => {
                        let terms = composer_terms(session, false, call);
                        let runs = session.execution.state != TerminalState::Exited;
                        live = terms.live;
                        path = send_now_path(session);
                        (terms.busy, terms.reason, queue, runs)
                    }
                    None => {
                        let reason = match call {
                            Some(SessionCall::Sending) => Some("Sending…"),
                            Some(SessionCall::Queueing) => Some("Queueing…"),
                            _ => None,
                        };
                        (false, reason, queue, true)
                    }
                }
            } else if !has_service {
                (false, Some("The service is not connected."), None, false)
            } else if pending_ready {
                (false, None, None, false)
            } else {
                (false, Some("Side question unavailable."), None, false)
            };
            composer.update(cx, |composer, cx| {
                composer.set_busy(busy, cx);
                composer.set_live_input(live, cx);
                composer.set_disabled_reason(reason.map(SharedString::from), cx);
                composer.set_resume_offered(false, cx);
            });
            if let Some(prompts) = queue_items {
                dock.update(cx, |dock, cx| {
                    dock.set_items(queued_items(&prompts), cx);
                    dock.set_send_now_enabled(runs, cx);
                    dock.set_send_now_path(path, cx);
                });
            }
        }
    }

    /// Closes an ephemeral side-question tab and stops/forgets its unlisted session.
    pub(super) fn close_side_question(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(pos) = self
            .side_questions
            .sessions
            .iter()
            .position(|sq| sq.tab_id == tab_id)
        else {
            return;
        };
        let removed = self.side_questions.sessions.remove(pos);
        self.side_questions.selection.forget_side_question(tab_id);
        if let Some(session_id) = removed.session_id {
            self.session_calls.remove(&session_id);
            self.session_notices.remove(&session_id);
            self.chat_transcripts.remove(&session_id);
            self.chat_history_pending.remove(&session_id);
            if let Some(service) = self.service.clone() {
                service.unwatch_chat(&session_id);
                spawn_forget_side_question(service, session_id, cx);
            }
        }
        cx.notify();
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
        let seen = self
            .store
            .read(cx)
            .state()
            .terminals
            .iter()
            .any(|item| item.id == terminal);
        self.pinned_session_terminals
            .insert(terminal.to_owned(), seen);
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
        let (is_agent, seen) = {
            let state = self.store.read(cx).state();
            (
                is_agent_run_terminal(&state.agents, terminal),
                state.terminals.iter().any(|item| item.id == terminal),
            )
        };
        if is_agent {
            self.pinned_session_terminals
                .insert(terminal.to_owned(), seen);
        }
        self.side_questions.selection.clear_workspace(workspace);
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
                failure_code: None,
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
        let current_workspace = self.model.current_workspace().map(str::to_owned);
        let Some(scope) = self.work_panel_file_scope(cx) else {
            return;
        };
        let strip = match current_workspace.as_deref() {
            Some(ws) => self.workspace_work_strip(self.store.read(cx).state(), Some(ws)),
            None => self.project_files_work_strip(cx),
        };
        match action {
            WorkTabsAction::Select(index) => match strip.tabs.get(index) {
                Some(WorkStripTab::Terminal(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let terminal = tab.id.clone();
                        self.select_terminal(&workspace, &terminal, window, cx);
                    }
                }
                Some(WorkStripTab::Browser(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let tab_id = tab.id.clone();
                        self.side_questions
                            .selection
                            .select_browser(&workspace, &tab_id);
                        self.browser
                            .selected_by_workspace
                            .insert(workspace, WorkTabId::Browser(tab_id));
                        self.terminal_notice = None;
                        self.publish_browser_tabs_snapshot(cx);
                    }
                }
                Some(WorkStripTab::SideQuestion(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let tab_id = tab.id.clone();
                        self.side_questions
                            .selection
                            .select_side_question(&workspace, &tab_id);
                        self.browser.selected_by_workspace.remove(&workspace);
                        if let Some(sq) = self.side_questions.find(&tab_id) {
                            let composer = sq.composer.clone();
                            composer.update(cx, |composer, cx| composer.focus(window, cx));
                        }
                    }
                }
                Some(WorkStripTab::Swarm(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let mission_id = tab.mission_id.clone();
                        self.browser.selected_by_workspace.remove(&workspace);
                        self.select_workspace_swarm_tab(&workspace, &mission_id, cx);
                    }
                }
                Some(WorkStripTab::Teamwork(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let run_id = tab.run_id.clone();
                        self.browser.selected_by_workspace.remove(&workspace);
                        self.select_teamwork_tab(&workspace, &run_id, cx);
                    }
                }
                Some(WorkStripTab::File(tab)) => {
                    let id = tab.tab_id.clone();
                    self.browser.selected_by_workspace.remove(&scope);
                    self.select_editor_tab(&scope, &id, cx);
                    self.side_questions.selection.select_file(&scope, &id);
                }
                None => {}
            },
            WorkTabsAction::Pin(index) => {
                if let Some(WorkStripTab::File(tab)) = strip.tabs.get(index) {
                    let id = tab.tab_id.clone();
                    self.pin_editor_tab(&id, cx);
                }
            }
            WorkTabsAction::Close(index) => match strip.tabs.get(index) {
                Some(WorkStripTab::Terminal(tab)) => {
                    let attach_not_found = self
                        .terminal_views
                        .get(&tab.id)
                        .and_then(|view| view.failure_code.as_deref())
                        .is_some_and(is_terminal_gone_code);
                    if attach_not_found {
                        self.close_terminal(&tab.id, cx);
                    } else {
                        match close_step(tab.status) {
                            CloseStep::Forget => self.close_terminal(&tab.id, cx),
                            CloseStep::AskWhetherToStop => self.stop_prompt = Some(tab.id.clone()),
                        }
                    }
                }
                Some(WorkStripTab::Browser(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let tab_id = tab.id.clone();
                        self.close_browser_tab(&workspace, &tab_id, cx);
                    }
                }
                Some(WorkStripTab::SideQuestion(tab)) => {
                    let tab_id = tab.id.clone();
                    self.close_side_question(&tab_id, cx);
                }
                Some(WorkStripTab::Swarm(tab)) => {
                    if let Some(workspace) = current_workspace {
                        let mission_id = tab.mission_id.clone();
                        self.close_workspace_swarm_tab(&workspace, &mission_id, cx);
                    }
                }
                Some(WorkStripTab::Teamwork(tab)) => {
                    let run_id = tab.run_id.clone();
                    self.close_teamwork_tab(&run_id, cx);
                }
                Some(WorkStripTab::File(tab)) => {
                    let id = tab.tab_id.clone();
                    self.close_editor_tab(&id, cx);
                    self.side_questions.selection.forget_file(&id);
                }
                None => {}
            },
            WorkTabsAction::Add => {
                self.open_work_add_menu(window, cx);
            }
            WorkTabsAction::New(WorkTabKind::Terminal) => {
                if let Some(workspace) = current_workspace {
                    self.create_terminal(workspace, window, cx);
                }
            }
            WorkTabsAction::New(WorkTabKind::Browser) => {
                if let Some(workspace) = current_workspace {
                    self.open_browser_tab(&workspace, None, window, cx);
                }
            }
            WorkTabsAction::New(WorkTabKind::SideQuestion) => {
                if let Some(workspace) = current_workspace
                    && let Some(parent_id) = self.active_side_question_parent(&workspace, cx)
                {
                    self.open_clean_side_question(&parent_id, window, cx);
                }
            }
            WorkTabsAction::Move { from, to } => {
                if let Some(workspace) = current_workspace {
                    let terminal_count = strip
                        .tabs
                        .iter()
                        .filter(|tab| matches!(tab, WorkStripTab::Terminal(_)))
                        .count();
                    if let Some(browsers) = self.browser.tabs_by_workspace.get_mut(&workspace) {
                        reorder_browser_tabs(browsers, terminal_count, from, to);
                    }
                }
            }
            WorkTabsAction::New(_) => {}
        }
        cx.notify();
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
        let mut host_sync = BrowserHostSync::default();
        if let Some(url) = initial_url.filter(|u| !u.trim().is_empty()) {
            model.navigate(url);
            host_sync.loaded_urls.push(model.url.clone());
        }
        let address = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .borderless()
                .placeholder("Search or enter an address");
            if !model.url.is_empty() {
                field.set_text(&model.url, window, cx);
            }
            field
        });
        let find_input = cx.new(|cx| {
            TextField::new(cx)
                .borderless()
                .search()
                .placeholder("Find in page")
        });
        if model.url.is_empty() {
            let focus = address.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        let submit_tab_id = id.clone();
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
        let find_tab_id = id.clone();
        let find_sub = cx.subscribe_in(
            &find_input,
            window,
            move |shell, field, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Changed => {
                    let query = field.read(cx).text().to_owned();
                    shell.update_browser_find_query(&find_tab_id, query, cx);
                }
                TextFieldEvent::Submitted => {
                    shell.browser_action(&find_tab_id, BrowserAction::FindNext, window, cx);
                }
            },
        );
        let (events_tx, mut events_rx) = unbounded_channel();
        let tab_id = id.clone();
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
        self.browser.views.insert(
            id.clone(),
            BrowserView {
                address,
                find_input,
                more_trigger: TriggerBounds::default(),
                more_menu: None,
                host_sync: Rc::new(RefCell::new(host_sync)),
                events_tx,
                _address_sub: address_sub,
                _find_sub: find_sub,
                _events_task: events_task,
            },
        );
        self.browser
            .tabs_by_workspace
            .entry(workspace.to_owned())
            .or_default()
            .push(model);
        self.side_questions.selection.select_browser(workspace, &id);
        self.browser
            .selected_by_workspace
            .insert(workspace.to_owned(), WorkTabId::Browser(id));
        self.terminal_notice = None;
        self.ensure_browser_bridge(window, cx);
        self.publish_browser_tabs_snapshot(cx);
        cx.notify();
    }

    /// Attaches a live or test [`BrowserBridgeHandle`] and starts forwarding incoming agent browser
    /// commands onto this `Shell` window.
    pub(super) fn attach_browser_bridge(
        &mut self,
        handle: BrowserBridgeHandle,
        mut commands_rx: tokio::sync::mpsc::UnboundedReceiver<BrowserHostCommand>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browser.bridge = Some(handle);
        let window_handle = window.window_handle();
        let task = cx.spawn(async move |shell, cx| {
            while let Some(cmd) = commands_rx.recv().await {
                let updated = cx
                    .update_window(window_handle, |_, window, cx| {
                        shell.update(cx, |shell, cx| {
                            shell.handle_browser_host_command(cmd, window, cx);
                        })
                    })
                    .is_ok_and(|inner| inner.is_ok());
                if !updated {
                    break;
                }
            }
        });
        self.browser.bridge_task = Some(task);
        self.publish_browser_tabs_snapshot(cx);
    }

    fn ensure_browser_bridge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.browser.bridge.is_some() || self.service.is_none() {
            return;
        }
        self.ensure_browser_web_context(cx);
        let Some(profile) = self
            .browser
            .data_directory
            .as_deref()
            .and_then(profile_from_browser_dir)
        else {
            return;
        };
        if let Ok((handle, commands_rx)) = BrowserBridgeHandle::start(profile) {
            self.attach_browser_bridge(handle, commands_rx, window, cx);
        }
    }

    /// Publishes the current embedded browser tab snapshot to the service bridge.
    pub(super) fn publish_browser_tabs_snapshot(&self, cx: &App) {
        let Some(bridge) = &self.browser.bridge else {
            return;
        };
        let active_tab = self
            .has_active_browser_tab(cx)
            .or_else(|| self.browser.active_browser_id.clone());
        let mut tabs = Vec::new();
        for (workspace, list) in &self.browser.tabs_by_workspace {
            let session_id = self.active_side_question_parent(workspace, cx);
            for tab in list {
                tabs.push(BrowserTabInfo {
                    tab_id: tab.id.clone(),
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                    active: active_tab.as_deref() == Some(tab.id.as_str()),
                    workspace_id: Some(workspace.clone()),
                    session_id: session_id.clone(),
                });
            }
        }
        bridge.publish_tabs(tabs);
    }

    /// Executes an agent-initiated `browser.navigate`, `browser.eval`, or `browser.inspect`
    /// command directly against the target embedded browser tab.
    pub(super) fn handle_browser_host_command(
        &mut self,
        cmd: BrowserHostCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let BrowserHostCommand {
            request_id,
            tab_id,
            command,
        } = cmd;
        let tab_exists = self
            .browser
            .tabs_by_workspace
            .values()
            .any(|tabs| tabs.iter().any(|tab| tab.id == tab_id));
        if !tab_exists || !self.browser.views.contains_key(&tab_id) {
            if let Some(bridge) = &self.browser.bridge {
                bridge.reply(BrowserHostReplyParams {
                    request_id,
                    ok: false,
                    result: None,
                    error: Some(format!("embedded browser tab '{tab_id}' is no longer open")),
                });
            }
            return;
        }
        match command {
            BrowserHostCommandKind::Navigate { url } => {
                let target = url.trim().to_owned();
                if !is_allowed_agent_navigation_url(&target) {
                    if let Some(bridge) = &self.browser.bridge {
                        bridge.reply(BrowserHostReplyParams {
                            request_id,
                            ok: false,
                            result: None,
                            error: Some(
                                "only http://, https://, and about:blank URLs are allowed"
                                    .to_owned(),
                            ),
                        });
                    }
                    return;
                }
                let mut title = target.clone();
                if let Some(tab) = self.find_browser_tab_mut(&tab_id) {
                    if target.eq_ignore_ascii_case("about:blank") {
                        tab.url = target.clone();
                        tab.title = "New browser tab".to_owned();
                        tab.loading = false;
                    } else {
                        tab.navigate(&target);
                    }
                    title = tab.title.clone();
                }
                if let Some(view) = self.browser.views.get(&tab_id) {
                    view.address
                        .update(cx, |field, cx| field.set_text(&target, window, cx));
                    view.host_sync.borrow_mut().load_url(&target);
                }
                self.publish_browser_tabs_snapshot(cx);
                if let Some(bridge) = &self.browser.bridge {
                    bridge.reply(BrowserHostReplyParams {
                        request_id,
                        ok: true,
                        result: Some(serde_json::json!({
                            "tab_id": tab_id,
                            "url": target,
                            "title": title,
                        })),
                        error: None,
                    });
                }
                cx.notify();
            }
            BrowserHostCommandKind::Eval { script } => {
                let wrapped = script_agent_eval(&request_id, &script);
                self.browser
                    .pending_host_requests
                    .insert(request_id, tab_id.clone());
                if let Some(view) = self.browser.views.get(&tab_id) {
                    view.host_sync.borrow_mut().eval_script(&wrapped);
                }
            }
            BrowserHostCommandKind::Inspect { selector } => {
                let wrapped = script_agent_inspect(&request_id, selector.as_deref());
                self.browser
                    .pending_host_requests
                    .insert(request_id, tab_id.clone());
                if let Some(view) = self.browser.views.get(&tab_id) {
                    view.host_sync.borrow_mut().eval_script(&wrapped);
                }
            }
        }
    }

    fn close_browser_tab(&mut self, workspace: &str, tab_id: &str, cx: &mut Context<Self>) {
        let mut next_selected = None;
        let mut remove_workspace = false;
        if let Some(tabs) = self.browser.tabs_by_workspace.get_mut(workspace)
            && let Some(closed_idx) = tabs.iter().position(|tab| tab.id == tab_id)
        {
            tabs.remove(closed_idx);
            next_selected = next_selection_after_browser_close(tabs, closed_idx);
            remove_workspace = tabs.is_empty();
        }
        if remove_workspace {
            self.browser.tabs_by_workspace.remove(workspace);
        }
        if let Some(view) = self.browser.views.remove(tab_id) {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            if let Some(recycled) = view.host_sync.borrow_mut().take_for_recycle() {
                self.recycle_or_drop_webview(recycled, cx);
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            view.host_sync.borrow_mut().hide_and_return_focus();
        }
        if self.browser.active_browser_id.as_deref() == Some(tab_id) {
            self.browser.active_browser_id = None;
            self.browser.active_page_rect.set(None);
        }
        if self.side_questions.selection.selected_browser(workspace) == Some(tab_id) {
            match next_selected {
                Some(WorkTabId::Browser(next_id)) => {
                    self.side_questions
                        .selection
                        .select_browser(workspace, &next_id);
                    self.browser
                        .selected_by_workspace
                        .insert(workspace.to_owned(), WorkTabId::Browser(next_id));
                }
                _ => {
                    self.side_questions.selection.forget_browser(tab_id);
                    self.browser.selected_by_workspace.remove(workspace);
                }
            }
        }
        let orphaned: Vec<String> = self
            .browser
            .pending_host_requests
            .iter()
            .filter(|(_, pending_tab)| pending_tab.as_str() == tab_id)
            .map(|(req_id, _)| req_id.clone())
            .collect();
        for req_id in orphaned {
            self.browser.pending_host_requests.remove(&req_id);
            if let Some(bridge) = &self.browser.bridge {
                bridge.reply(BrowserHostReplyParams {
                    request_id: req_id,
                    ok: false,
                    result: None,
                    error: Some("browser tab was closed before command completed".to_owned()),
                });
            }
        }
        self.publish_browser_tabs_snapshot(cx);
        cx.notify();
    }

    pub(super) fn browser_action(
        &mut self,
        tab_id: &str,
        action: BrowserAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(action, BrowserAction::More) {
            self.toggle_browser_more_menu(tab_id, window, cx);
            return;
        }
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
        let Some(view) = views.get_mut(tab_id) else {
            return;
        };
        view.more_menu = None;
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
            BrowserAction::Find => {
                if tab.find_open {
                    tab.find_open = false;
                    tab.find_match_current = 0;
                    tab.find_match_total = 0;
                    let mut sync = view.host_sync.borrow_mut();
                    sync.clear_find();
                    sync.focus_page();
                } else {
                    tab.find_open = true;
                    view.host_sync.borrow_mut().return_focus_to_parent();
                    let query = view.find_input.read(cx).text().to_owned();
                    view.find_input.update(cx, |field, cx| {
                        field.select_all_text(cx);
                        field.focus(window, cx);
                    });
                    if !query.trim().is_empty() {
                        tab.find_query = query.clone();
                        view.host_sync.borrow_mut().find_in_page(&query, 0);
                    }
                }
            }
            BrowserAction::FindNext => {
                let query = view.find_input.read(cx).text().to_owned();
                tab.find_query = query.clone();
                if !query.trim().is_empty() {
                    view.host_sync.borrow_mut().find_in_page(&query, 1);
                }
            }
            BrowserAction::FindPrev => {
                let query = view.find_input.read(cx).text().to_owned();
                tab.find_query = query.clone();
                if !query.trim().is_empty() {
                    view.host_sync.borrow_mut().find_in_page(&query, -1);
                }
            }
            BrowserAction::CloseFind => {
                tab.find_open = false;
                tab.find_match_current = 0;
                tab.find_match_total = 0;
                let mut sync = view.host_sync.borrow_mut();
                sync.clear_find();
                sync.focus_page();
            }
            BrowserAction::Grab => {
                tab.picker_active = !tab.picker_active;
                let mut sync = view.host_sync.borrow_mut();
                sync.set_picker_active(tab.picker_active);
                if tab.picker_active {
                    sync.focus_page();
                }
            }
            BrowserAction::More | BrowserAction::TakeOver => {}
        }
        self.publish_browser_tabs_snapshot(cx);
        cx.notify();
    }

    fn update_browser_find_query(&mut self, tab_id: &str, query: String, cx: &mut Context<Self>) {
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
        tab.find_query = query.clone();
        if query.trim().is_empty() {
            tab.find_match_current = 0;
            tab.find_match_total = 0;
            view.host_sync.borrow_mut().clear_find();
        } else {
            view.host_sync.borrow_mut().find_in_page(&query, 0);
        }
        cx.notify();
    }

    fn toggle_browser_more_menu(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_open = self
            .browser
            .views
            .get(tab_id)
            .is_some_and(|view| view.more_menu.is_some());
        if already_open {
            if let Some(view) = self.browser.views.get_mut(tab_id) {
                view.more_menu = None;
            }
            cx.notify();
            return;
        }
        let Some((url, picker_active)) = self
            .browser
            .tabs_by_workspace
            .values()
            .find_map(|tabs| tabs.iter().find(|tab| tab.id == tab_id))
            .map(|tab| (tab.url.clone(), tab.picker_active))
        else {
            return;
        };
        let pane_width = self
            .work_panel_size
            .get()
            .map_or(LAYOUT_WORKPANEL_DEFAULT, |(width, _)| width);
        let compact = pane_width < 400.0;
        let (entries, actions) = browser_more_menu_entries(&url, compact, picker_active);
        let menu = cx.new(|cx| MenuView::new(entries, window, cx));
        let target_tab_id = tab_id.to_owned();
        let sub = cx.subscribe_in(
            &menu,
            window,
            move |shell, _, event: &MenuEvent, window, cx| {
                if let Some(view) = shell.browser.views.get_mut(&target_tab_id) {
                    view.more_menu = None;
                }
                if let MenuEvent::Chosen(choice) = event
                    && let Some(action) = actions.get(choice.row).copied().flatten()
                {
                    shell.run_browser_more_action(&target_tab_id, action, window, cx);
                }
                cx.notify();
            },
        );
        if let Some(view) = self.browser.views.get_mut(tab_id) {
            view.host_sync.borrow_mut().hide_and_return_focus();
            view.more_menu = Some((menu, sub));
        }
        cx.notify();
    }

    pub(super) fn run_browser_more_action(
        &mut self,
        tab_id: &str,
        action: BrowserMoreAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            BrowserMoreAction::FindInPage => {
                self.browser_action(tab_id, BrowserAction::Find, window, cx);
            }
            BrowserMoreAction::ToggleElementPicker => {
                self.browser_action(tab_id, BrowserAction::Grab, window, cx);
            }
            BrowserMoreAction::OpenExternal => {
                if let Some(url) = self
                    .find_browser_tab_mut(tab_id)
                    .map(|tab| tab.url.clone())
                    .filter(|url| !url.trim().is_empty())
                {
                    cx.open_url(&url);
                }
            }
            BrowserMoreAction::CopyUrl => {
                if let Some(url) = self
                    .find_browser_tab_mut(tab_id)
                    .map(|tab| tab.url.clone())
                    .filter(|url| !url.trim().is_empty())
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                }
            }
            BrowserMoreAction::ReloadIgnoringCache => {
                let BrowserTabsState {
                    tabs_by_workspace,
                    views,
                    ..
                } = &mut self.browser;
                if let Some(tab) = tabs_by_workspace
                    .values_mut()
                    .find_map(|tabs| tabs.iter_mut().find(|tab| tab.id == tab_id))
                    && !tab.url.trim().is_empty()
                    && let Some(view) = views.get(tab_id)
                {
                    tab.loading = true;
                    tab.error = None;
                    view.host_sync.borrow_mut().reload_ignoring_cache();
                }
            }
            BrowserMoreAction::ClearAnnotations => {
                let workspace = self.workspace_of_browser_tab(tab_id).map(str::to_owned);
                if let Some(tab) = self.find_browser_tab_mut(tab_id) {
                    tab.picker_active = false;
                }
                if let Some(view) = self.browser.views.get(tab_id) {
                    view.host_sync.borrow_mut().clear_annotations();
                }
                if let Some(workspace) = workspace
                    && let Some(composer) = self.target_composer_for_annotation(&workspace, cx)
                {
                    composer.update(cx, |composer, cx| {
                        composer.clear_element_annotations(cx);
                    });
                }
            }
        }
        cx.notify();
    }

    /// Resolves the active session's chat composer (or workspace start composer) that should receive
    /// DOM element annotations captured from the Work panel browser.
    pub(super) fn target_composer_for_annotation(
        &mut self,
        workspace: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Composer>> {
        if let Some(session_id) = self.open_chat_session(cx) {
            return Some(self.session_composer(&session_id, cx));
        }
        if let Some(active_session) = self.model.snapshot().active_session.clone() {
            let exists = self
                .store
                .read(cx)
                .state()
                .agents
                .iter()
                .any(|session| session.id == active_session);
            if exists {
                return Some(self.session_composer(&active_session, cx));
            }
        }
        if let Some(start) = self.start_composers.get(workspace) {
            return Some(start.entity.clone());
        }
        let fallback_session = self
            .store
            .read(cx)
            .state()
            .agents
            .iter()
            .rev()
            .find(|session| session.workspace_id == workspace && !session.unlisted)
            .map(|session| session.id.clone());
        fallback_session.map(|id| self.session_composer(&id, cx))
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
        if let BrowserEngineEvent::Ipc(msg) = event {
            self.apply_browser_ipc(tab_id, *msg, window, cx);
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
        let mut rerun_find: Option<String> = None;
        match event {
            BrowserEngineEvent::TitleChanged(title) => {
                if !title.trim().is_empty() {
                    tab.title = title;
                }
            }
            BrowserEngineEvent::LoadStarted(url) => {
                tab.record_engine_navigation(&url);
                tab.loading = true;
                tab.picker_active = false;
            }
            BrowserEngineEvent::LoadFinished(url) => {
                tab.record_engine_navigation(&url);
                tab.loading = false;
                tab.picker_active = false;
                if tab.find_open && !tab.find_query.trim().is_empty() {
                    rerun_find = Some(tab.find_query.clone());
                }
            }
            BrowserEngineEvent::OpenTabRequested(_) | BrowserEngineEvent::Ipc(_) => return,
        }
        if let Some((can_back, can_forward)) = history_state {
            tab.apply_engine_history_flags(can_back, can_forward);
        }
        let next_url = tab.url.clone();
        if let Some(view) = self.browser.views.get(tab_id) {
            if let Some(query) = rerun_find {
                view.host_sync.borrow_mut().find_in_page(&query, 0);
            }
            if !next_url.is_empty() && next_url != previous_url {
                let is_focused = view.address.read(cx).focus_handle(cx).is_focused(window);
                let field_text = view.address.read(cx).text().to_owned();
                if !is_focused || field_text == previous_url || field_text.is_empty() {
                    view.address
                        .update(cx, |field, cx| field.set_text(&next_url, window, cx));
                }
            }
        }
        self.publish_browser_tabs_snapshot(cx);
        cx.notify();
    }

    fn apply_browser_ipc(
        &mut self,
        tab_id: &str,
        msg: BrowserIpcMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match msg {
            BrowserIpcMessage::ElementAnnotated {
                tag,
                selector,
                element_id,
                classes,
                display_name,
                text_snippet,
                x,
                y,
                width,
                height,
                page_url,
                page_title,
                comment,
                preview_data_url,
                preview_width: _,
                preview_height: _,
            } => {
                let workspace = self.workspace_of_browser_tab(tab_id).map(str::to_owned);
                let (fallback_url, fallback_title) = match self.find_browser_tab_mut(tab_id) {
                    Some(tab) => {
                        tab.picker_active = false;
                        (tab.url.clone(), tab.title.clone())
                    }
                    None => return,
                };
                let bounds = ElementBounds {
                    x,
                    y,
                    width,
                    height,
                };
                let mut preview = preview_data_url
                    .as_deref()
                    .and_then(decode_element_preview_data_url);
                if let Some(view) = self.browser.views.get(tab_id) {
                    let mut sync = view.host_sync.borrow_mut();
                    #[cfg(target_os = "windows")]
                    if preview.is_none()
                        && sync.mounted
                        && let Some(logical) = sync.last_logical_bounds
                    {
                        preview = capture_windows_element_preview(
                            window,
                            logical,
                            sync.last_scale_factor.unwrap_or(1.0),
                            bounds,
                        );
                    }
                    sync.picker_active = false;
                    sync.return_focus_to_parent();
                }
                let annotation = ElementAnnotation {
                    id: 0,
                    tab_id: Some(tab_id.to_owned().into()),
                    tag: tag.into(),
                    selector: selector.into(),
                    element_id: element_id.filter(|s| !s.trim().is_empty()).map(Into::into),
                    classes: classes.into_iter().map(Into::into).collect(),
                    display_name: display_name.into(),
                    text_snippet: text_snippet.into(),
                    bounds,
                    page_url: if page_url.trim().is_empty() {
                        fallback_url.into()
                    } else {
                        page_url.into()
                    },
                    page_title: if page_title.trim().is_empty() {
                        fallback_title.into()
                    } else {
                        page_title.into()
                    },
                    comment: comment.into(),
                    preview,
                };
                if let Some(workspace) = workspace
                    && let Some(composer) = self.target_composer_for_annotation(&workspace, cx)
                {
                    composer.update(cx, |composer, cx| {
                        composer.add_element_annotation(annotation, cx);
                        composer.focus(window, cx);
                    });
                }
            }
            BrowserIpcMessage::PickerCancelled => {
                if let Some(tab) = self.find_browser_tab_mut(tab_id) {
                    tab.picker_active = false;
                }
                if let Some(view) = self.browser.views.get(tab_id) {
                    view.host_sync.borrow_mut().picker_active = false;
                }
            }
            BrowserIpcMessage::FindResult { current, total } => {
                if let Some(tab) = self.find_browser_tab_mut(tab_id) {
                    tab.find_match_current = current;
                    tab.find_match_total = total;
                }
            }
            BrowserIpcMessage::UrlChanged { url, title } => {
                let history_state = self
                    .browser
                    .views
                    .get(tab_id)
                    .and_then(|view| view.host_sync.borrow().history_state());
                let Some(tab) = self.find_browser_tab_mut(tab_id) else {
                    return;
                };
                let previous_url = tab.url.clone();
                tab.record_engine_navigation(&url);
                if !title.trim().is_empty() {
                    tab.title = title;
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
                self.publish_browser_tabs_snapshot(cx);
            }
            BrowserIpcMessage::HostCommandResult {
                request_id,
                ok,
                mut result,
                error,
            } => {
                let pending_tab = self.browser.pending_host_requests.remove(&request_id);
                let resolved_tab_id = pending_tab.unwrap_or_else(|| tab_id.to_owned());
                if ok && let Some(serde_json::Value::Object(map)) = result.as_mut() {
                    map.entry("tab_id".to_owned())
                        .or_insert_with(|| serde_json::Value::String(resolved_tab_id.clone()));
                    if let Some(tab) = self.find_browser_tab_mut(&resolved_tab_id) {
                        if let Some(url) = map
                            .get("url")
                            .and_then(serde_json::Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            tab.record_engine_navigation(url);
                        } else {
                            map.insert(
                                "url".to_owned(),
                                serde_json::Value::String(tab.url.clone()),
                            );
                        }
                        if let Some(title) = map
                            .get("title")
                            .and_then(serde_json::Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            tab.title = title.to_owned();
                        }
                    }
                }
                if let Some(bridge) = &self.browser.bridge {
                    bridge.reply(BrowserHostReplyParams {
                        request_id,
                        ok,
                        result,
                        error,
                    });
                }
                self.publish_browser_tabs_snapshot(cx);
            }
            BrowserIpcMessage::PreviewRequest {
                request_id,
                x,
                y,
                width,
                height,
            } => {
                #[cfg(target_os = "windows")]
                let data_url = self.browser.views.get(tab_id).and_then(|view| {
                    let sync = view.host_sync.borrow();
                    if !sync.mounted {
                        return None;
                    }
                    let logical = sync.last_logical_bounds?;
                    let bounds = ElementBounds {
                        x: x.round() as i32,
                        y: y.round() as i32,
                        width: width.round() as i32,
                        height: height.round() as i32,
                    };
                    let preview = capture_windows_element_preview(
                        window,
                        logical,
                        sync.last_scale_factor.unwrap_or(1.0),
                        bounds,
                    )?;
                    Some(
                        crate::model::browser_navigation::encode_element_preview_data_url(&preview),
                    )
                });
                #[cfg(not(target_os = "windows"))]
                let data_url: Option<String> = {
                    let _ = (x, y, width, height);
                    None
                };
                if let Some(view) = self.browser.views.get(tab_id) {
                    let script = super::webview_host::script_deliver_preview(
                        &request_id,
                        data_url.as_deref(),
                    );
                    view.host_sync.borrow_mut().eval_script(&script);
                }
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

    /// Opens the "+" menu of core Work panel tab kinds anchored at the pointer.
    fn open_work_add_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connected = self.store.read(cx).state().connection.is_connected();
        let has_workspace = self.model.current_workspace().is_some();
        let has_session = self
            .model
            .current_workspace()
            .and_then(|ws| self.active_side_question_parent(ws, cx))
            .is_some();
        let entries = work_add_menu_entries(&work_tab_unavailable_with_session(
            has_workspace,
            connected,
            has_session,
        ));
        self.open_menu(
            entries,
            super::workspace_dialogs::MenuTarget::WorkAdd(WorkTabKind::ALL.to_vec()),
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// Removes local Work panel view, pin, selection, and notice state for a closed terminal.
    fn clear_closed_terminal(&mut self, terminal: &str) {
        self.terminal_views.remove(terminal);
        self.pinned_session_terminals.remove(terminal);
        self.model.forget_terminal(terminal);
        self.terminal_notice = None;
        if self.stop_prompt.as_deref() == Some(terminal) {
            self.stop_prompt = None;
        }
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
                        shell.clear_closed_terminal(&terminal);
                    }
                    Err(refusal) if refusal.code().is_some_and(is_terminal_gone_code) => {
                        shell.clear_closed_terminal(&terminal);
                        shell.store.update(cx, |store, cx| {
                            store.apply(vec![StoreUpdate::TerminalGone(terminal.clone())], cx);
                        });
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
        self.pinned_session_terminals.retain(|id, seen| {
            if state.terminals.iter().any(|terminal| terminal.id == *id) {
                *seen = true;
                true
            } else if *seen {
                false
            } else {
                state
                    .agents
                    .iter()
                    .any(|session| session.terminal_id.as_deref() == Some(id.as_str()))
            }
        });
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
                refuse_view(&this, &terminal, &refusal, cx);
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
                refuse_view(this, terminal, &refusal, cx);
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
fn refuse_view(this: &WeakEntity<Shell>, terminal: &str, refusal: &Refusal, cx: &mut AsyncApp) {
    let detail = refusal.message();
    let code = refusal.code().map(str::to_owned);
    let _ = this.update(cx, |shell, cx| {
        if let Some(view) = shell.terminal_views.get_mut(terminal) {
            view.failure = Some(detail);
            view.failure_code = code;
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
        WorkBody::ShownInSession { size } => pane
            .child(measured_pane(
                size,
                div()
                    .debug_selector(|| "work-shown-in-session".to_owned())
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SPACE_4))
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.tertiary)
                    .child("This terminal is shown in the active session view."),
            ))
            .into_any_element(),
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
        WorkBody::SideQuestion(sq) => side_question_body(*sq, shell, theme),
        WorkBody::Swarm(panel) => panel,
        WorkBody::Teamwork(panel) => panel,
        WorkBody::Editor(editor) => editor,
        WorkBody::Browser(frame) => {
            let BrowserFrame {
                tab,
                address,
                find_input,
                more_trigger,
                more_menu,
                host_sync,
                events_tx,
                visibility,
                page_rect,
                pane_size,
            } = *frame;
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
            let mut chrome = BrowserChrome::new(
                ElementId::Name(format!("browser-chrome-{}", tab.id).into()),
                address,
                tab.url.clone(),
            )
            .security(site_security(&tab.url))
            .loading(tab.loading, None)
            .history(tab.can_back, tab.can_forward)
            .zoom(tab.zoom_percent)
            .compact(compact)
            .picker_active(tab.picker_active)
            .more_trigger(more_trigger)
            .more_menu(more_menu)
            .content(page_slot)
            .on_action(move |action, window, cx| {
                let _ = action_shell.update(cx, |shell, cx| {
                    shell.browser_action(&tab_id, action, window, cx);
                });
            });
            if tab.find_open {
                chrome = chrome.find_bar(find_input, tab.find_match_current, tab.find_match_total);
            }
            pane.child(chrome).into_any_element()
        }
    }
}

/// The page rectangle below `BrowserChrome`: syncs bounds, DPI scale, and visibility on every prepaint,
/// and shows a static `surface.sunken` placeholder whenever an overlay covers it (ADR 0258).
#[expect(
    clippy::too_many_arguments,
    reason = "browser_page_slot threads GPUI handles and sync cells directly into prepaint"
)]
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
        .overflow_hidden()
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

/// Shared child WebView bounds, DPI, visibility, and focus-return synchronization (ADR 0258).
#[expect(
    clippy::too_many_arguments,
    reason = "sync helper updates explicit state references without allocating a transient struct"
)]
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
#[expect(
    clippy::too_many_arguments,
    reason = "builder wrapper passes platform webview configuration directly to wry"
)]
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
    let ipc_sink = Rc::clone(events_sink);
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
        .with_initialization_script(BROWSER_BRIDGE_INIT_SCRIPT)
        .with_ipc_handler(move |request| {
            if let Some(msg) = parse_browser_ipc_message(request.body()) {
                let _ = ipc_sink
                    .borrow()
                    .send(BrowserEngineEvent::Ipc(Box::new(msg)));
            }
        })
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

/// Stops and forgets an ephemeral side-question session via `agent_forget` (with `agent_stop` fallback).
fn spawn_forget_side_question(service: ServiceHandle, session_id: String, cx: &mut Context<Shell>) {
    cx.spawn(async move |_, _| {
        let answer = service
            .agent_forget(ForgetSessionParams {
                session: session_id.clone(),
                remove_workspace: false,
                force: false,
                stop_if_running: true,
            })
            .await;
        if answer.is_err() {
            let _ = service.agent_stop(&session_id).await;
        }
    })
    .detach();
}

/// Truncates `text` to at most `max_bytes` on a valid UTF-8 character boundary.
fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Builds a bounded read-only context block containing recent main-session messages plus an optional selected excerpt.
pub(super) fn build_side_question_context(
    transcript: Option<&ChatTranscript>,
    excerpt: Option<(&str, &str)>,
) -> String {
    let mut recent: Vec<String> = Vec::new();
    if let Some(transcript) = transcript {
        let mut collected: Vec<(&'static str, String)> = Vec::new();
        for item in transcript.items().iter().rev() {
            let entry = match &item.body {
                ChatItemBody::UserMessage { text, .. } if !text.trim().is_empty() => Some((
                    "User",
                    clamp_preview(text, 4, SIDE_QUESTION_MESSAGE_MAX_CHARS),
                )),
                ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => Some((
                    "Assistant",
                    clamp_preview(text, 4, SIDE_QUESTION_MESSAGE_MAX_CHARS),
                )),
                _ => None,
            };
            if let Some(entry) = entry {
                collected.push(entry);
                if collected.len() >= SIDE_QUESTION_RECENT_MESSAGES {
                    break;
                }
            }
        }
        collected.reverse();
        for (role, text) in collected {
            recent.push(format!("- {role}: {text}"));
        }
    }

    let mut prompt = String::from(
        "You are answering a read-only ephemeral side question about a separate main conversation.\n\
         Do not edit files, run mutating commands, or modify the workspace. Answer concisely based on the context below.\n",
    );
    if !recent.is_empty() {
        prompt.push_str("\nRecent main conversation context:\n");
        for line in recent {
            prompt.push_str(&line);
            prompt.push('\n');
        }
    }
    if let Some((speaker, text)) = excerpt
        && !text.trim().is_empty()
    {
        let bounded_excerpt = clamp_preview(text, 12, SIDE_QUESTION_EXCERPT_MAX_CHARS);
        prompt.push_str(&format!(
            "\nSelected excerpt (from {speaker}):\n{bounded_excerpt}"
        ));
    }
    if prompt.len() > SIDE_QUESTION_PROMPT_MAX_BYTES {
        let trimmed = truncate_utf8_bytes(&prompt, SIDE_QUESTION_PROMPT_MAX_BYTES);
        return trimmed.to_owned();
    }
    prompt
}

fn side_question_body(
    sq: SideQuestionFrame,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let tab_id = sq.tab_id.clone();
    let context_banner = div()
        .debug_selector(|| "work-side-question-context".to_owned())
        .flex_none()
        .flex()
        .items_stretch()
        .gap(px(SPACE_2))
        .mx(px(SPACE_3))
        .mt(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .w(px(3.0))
                .flex_none()
                .rounded(px(RADIUS_FULL))
                .bg(p.accent.default),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(p.accent.fg)
                                .child(sq.excerpt_speaker),
                        )
                        .child(Badge::tag("Side question").tone(BadgeTone::Info)),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(if sq.excerpt_preview.is_empty() {
                            "Read-only side conversation — won't modify the main thread.".to_owned()
                        } else {
                            sq.excerpt_preview
                        }),
                ),
        );

    let host = sq
        .host_unreachable
        .then(|| SharedString::from(sq.host_label));
    let transcript_el = if sq.starting && sq.rows.is_empty() {
        div()
            .debug_selector(|| "work-side-question-starting".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .px(px(SPACE_4))
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.tertiary)
            .child("Starting side question…")
            .into_any_element()
    } else {
        let mut view =
            TranscriptView::new(format!("work-side-question-transcript-{tab_id}"), sq.rows)
                .assistant_name(sq.assistant_name)
                .agent_descriptions(sq.agent_descriptions)
                .host_unreachable(host)
                .jump_to(sq.jump_request);
        if let Some(session_id) = sq.session_id {
            let answers = shell.clone();
            let older = shell.clone();
            let for_answers = session_id.clone();
            let quote_tab = tab_id.clone();
            view = view
                .on_action(move |action, window, cx| match action {
                    TranscriptAction::Answer { .. }
                    | TranscriptAction::Secret { .. }
                    | TranscriptAction::AnswerQuestion { .. }
                    | TranscriptAction::OpenFile { .. }
                    | TranscriptAction::OpenAttachment { .. } => {
                        let _ = answers.update(cx, |shell, cx| {
                            shell.answer_transcript(&for_answers, action, window, cx)
                        });
                    }
                    TranscriptAction::Reply {
                        message_id,
                        speaker,
                        text,
                        is_excerpt,
                    } => {
                        let quote = super::session_view::PendingSessionQuote {
                            message_id: message_id.to_string(),
                            author: speaker.to_string(),
                            preview: text.to_string(),
                            is_excerpt,
                        };
                        let _ = answers.update(cx, |shell, cx| {
                            shell.set_side_question_quote(&quote_tab, quote, window, cx)
                        });
                    }
                    // A side question of a side question is ignored: the tab is already one.
                    TranscriptAction::SideQuestion { .. } => {}
                })
                .on_reach_top(move |_, cx| {
                    let _ = older.update(cx, |shell, cx| shell.load_older_chat(&session_id, cx));
                });
        }
        div().flex_1().min_h_0().child(view).into_any_element()
    };

    let reply_banner = sq.reply.map(|reply| {
        let (jump_shell, jump_tab) = (shell.clone(), tab_id.clone());
        let (cancel_shell, cancel_tab) = (shell.clone(), tab_id.clone());
        quote_banner_view(
            QuoteBannerProps {
                banner_selector: "work-side-question-replying",
                bar_selector: Some("work-side-question-reply-bar"),
                jump_id: "work-side-question-reply-jump",
                jump_selector: Some("work-side-question-reply-jump"),
                author_selector: Some("work-side-question-reply-author"),
                preview_selector: Some("work-side-question-reply-preview"),
                cancel_id: "work-side-question-reply-cancel",
                cancel_tooltip: "Cancel reply",
                author: reply.author.into(),
                preview: reply.preview.into(),
                badge: None,
                bar_color: p.accent.default,
                author_color: p.accent.fg,
                on_jump: Some(Rc::new(move |_, cx| {
                    let _ = jump_shell.update(cx, |shell, cx| {
                        shell.jump_to_side_question_quote(&jump_tab, cx)
                    });
                })),
                on_cancel: Rc::new(move |_, cx| {
                    let _ = cancel_shell.update(cx, |shell, cx| {
                        shell.cancel_side_question_quote(&cancel_tab, cx)
                    });
                }),
            },
            p,
        )
    });

    div()
        .debug_selector(move || format!("work-side-question-{tab_id}"))
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(context_banner)
        .when_some(sq.notice, |col, notice| {
            col.child(
                div()
                    .debug_selector(|| "work-side-question-notice".to_owned())
                    .flex_none()
                    .px(px(SPACE_3))
                    .pt(px(SPACE_2))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(notice),
            )
        })
        .child(transcript_el)
        .when_some(sq.queue, |col, dock| {
            col.child(
                div()
                    .debug_selector(|| "work-side-question-queue".to_owned())
                    .flex_none()
                    .px(px(SPACE_2))
                    .pb(px(SPACE_1))
                    .child(dock),
            )
        })
        .when_some(reply_banner, |col, banner| {
            col.child(
                div()
                    .flex_none()
                    .px(px(SPACE_2))
                    .pb(px(SPACE_2))
                    .child(banner),
            )
        })
        .child(
            div()
                .debug_selector(|| "work-side-question-composer".to_owned())
                .flex_none()
                .px(px(SPACE_2))
                .pb(px(SPACE_2))
                .child(sq.composer),
        )
        .into_any_element()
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
        .min_w_0()
        .overflow_hidden()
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

/// Builds the rows and action mapping for the browser toolbar's overflow (`...`) menu.
pub(super) fn browser_more_menu_entries(
    url: &str,
    compact: bool,
    picker_active: bool,
) -> (Vec<MenuEntry>, Vec<Option<BrowserMoreAction>>) {
    let mut entries = Vec::new();
    let mut actions = Vec::new();
    if compact {
        entries.push(MenuItem::new("Find in page").icon(IconName::Search).into());
        actions.push(Some(BrowserMoreAction::FindInPage));
        let picker_label = if picker_active {
            "Cancel element picker"
        } else {
            "Pick element to annotate"
        };
        entries.push(MenuItem::new(picker_label).icon(IconName::Crosshair).into());
        actions.push(Some(BrowserMoreAction::ToggleElementPicker));
        entries.push(MenuEntry::Separator);
        actions.push(None);
    }
    let has_url = !url.trim().is_empty();
    let open_external = MenuItem::new("Open in external browser").icon(IconName::ExternalLink);
    entries.push(
        if has_url {
            open_external
        } else {
            open_external.disabled("Open a page first.")
        }
        .into(),
    );
    actions.push(Some(BrowserMoreAction::OpenExternal));

    let copy_url = MenuItem::new("Copy URL").icon(IconName::Copy);
    entries.push(
        if has_url {
            copy_url
        } else {
            copy_url.disabled("Open a page first.")
        }
        .into(),
    );
    actions.push(Some(BrowserMoreAction::CopyUrl));

    let hard_reload = MenuItem::new("Reload ignoring cache").icon(IconName::RefreshCw);
    entries.push(
        if has_url {
            hard_reload
        } else {
            hard_reload.disabled("Open a page first.")
        }
        .into(),
    );
    actions.push(Some(BrowserMoreAction::ReloadIgnoringCache));

    entries.push(MenuEntry::Separator);
    actions.push(None);

    entries.push(
        MenuItem::new("Clear annotations")
            .icon(IconName::Trash2)
            .into(),
    );
    actions.push(Some(BrowserMoreAction::ClearAnnotations));
    (entries, actions)
}

/// The unavailable Work panel tab kinds and the reason each is disabled.
#[cfg(test)]
pub(super) fn work_tab_unavailable(
    has_workspace: bool,
    connected: bool,
) -> Vec<(WorkTabKind, &'static str)> {
    work_tab_unavailable_with_session(has_workspace, connected, has_workspace && connected)
}

/// The unavailable Work panel tab kinds, factoring in whether an active session exists for side questions.
pub(super) fn work_tab_unavailable_with_session(
    has_workspace: bool,
    connected: bool,
    has_session: bool,
) -> Vec<(WorkTabKind, &'static str)> {
    let mut unavailable = Vec::new();
    if let Some(reason) = terminal_unavailable(has_workspace, connected) {
        unavailable.push((WorkTabKind::Terminal, reason));
    }
    if !has_workspace {
        unavailable.push((WorkTabKind::Browser, "Choose a workspace first."));
    }
    if !has_workspace {
        unavailable.push((WorkTabKind::SideQuestion, "Choose a workspace first."));
    } else if !connected {
        unavailable.push((WorkTabKind::SideQuestion, "The service is not connected."));
    } else if !has_session {
        unavailable.push((WorkTabKind::SideQuestion, "Open a session first."));
    }
    unavailable.extend([
        (WorkTabKind::Markdown, MARKDOWN_LATER),
        (WorkTabKind::MobileEmulator, MOBILE_LATER),
    ]);
    unavailable
}

/// Builds the "+" menu rows in `WorkTabKind::ALL` order, disabling any unavailable kinds with their reason.
pub(super) fn work_add_menu_entries(unavailable: &[(WorkTabKind, &'static str)]) -> Vec<MenuEntry> {
    WorkTabKind::ALL
        .iter()
        .map(|&kind| {
            let mut item = MenuItem::new(kind.label()).icon(kind.icon());
            if let Some((_, reason)) = unavailable.iter().find(|(k, _)| *k == kind) {
                item = item.disabled(*reason);
            }
            MenuEntry::from(item)
        })
        .collect()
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
