//! The shell's state without GPUI: the page the user is on, the regions they opened, the
//! command palette and the snapshot the views draw. Actions change it through plain methods.

use super::canvas::Canvas;
use super::hosts::HostState;
use super::marketplace::MarketplaceSnapshot;
use super::navigation::{Mode, Navigation, Page};
use super::palette::{Command, PaletteAction, PaletteMode, PaletteModel, palette_items};
use super::palette_recent::RecentActions;
use super::preflight::PreflightNotice;
use super::region_cycle::Zone;
use super::regions::{Placement, Region, RegionState};
use super::remote_sessions::{RemoteSessions, remote_row, session_tree_rows};
use massorca_protocol::methods::teams::{SystemRoleKind, TeamCharacter};
use massorca_protocol::methods::usage::UsageParams;
use massorca_ui::components::splitter::{SplitterLimits, room_beside_conversation};
use massorca_ui::tokens::{
    LAYOUT_SIDEBAR_DEFAULT, LAYOUT_SIDEBAR_MAX, LAYOUT_SIDEBAR_MIN, LAYOUT_WORKPANEL_DEFAULT,
    LAYOUT_WORKPANEL_MIN,
};

use super::shell::{ProjectGroup, SessionRow, ShellSnapshot, find_session};
use super::sidebar::{SessionTeamCharacter, SidebarContent, sidebar_content};
use super::status_items::{StatusItem, StatusItemVisibility};
use super::teams::{
    Team, TeamPage, TeamsSidebar, TeamsState, swarm_to_team_character, teams_sidebar,
};
use super::work_panel::TerminalSelection;

/// The regions that sit inline beside the Conversation, in the order A5 gives them.
const INLINE_ORDER: [Region; 3] = [
    Region::SessionSummary,
    Region::WorkPanel,
    Region::ProjectSidebar,
];

/// What the shell shows and what the user has changed by acting on it.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellModel {
    /// Whether the Session summary is offered (`appearance.session_summary`); the person's open choice is kept apart.
    session_summary_offered: bool,
    /// Preferred inline left sidebar width in logical pixels.
    sidebar_width: f32,
    /// Preferred inline Work panel width in logical pixels.
    work_panel_width: f32,
    /// The paired remote hosts and their states, listed under the projects in the Sidebar (D-HO-01).
    remote_hosts: Vec<(String, HostState)>,
    /// The agent sessions each paired host runs, listed under its row (STAT-16).
    remote_sessions: Vec<(String, RemoteSessions)>,
    /// The remote session the Canvas shows, as (host, session id); None while a session of This PC or none is open.
    open_remote: Option<(String, String)>,
    /// Whether the Sidebar lists archived sessions too (Show archived, decision 0163); off until the person asks.
    show_archived: bool,
    snapshot: ShellSnapshot,
    navigation: Navigation,
    regions: RegionState,
    /// The Bot Teams data the Bot Teams pages and Sidebar show (screens 4).
    teams: TeamsState,
    /// The Marketplace data the Marketplace pages show: the catalogue, accounts and sign-in.
    marketplace: MarketplaceSnapshot,
    /// The text of the catalogue search field.
    marketplace_query: String,
    /// Whether an item page's Advanced Options section is open (collapsed by default).
    marketplace_advanced_open: bool,
    window_width: f32,
    /// Present while the command palette is open.
    palette: Option<PaletteModel>,
    /// The ring whose usage popover is open, by its position in the snapshot.
    usage_popover: Option<usize>,
    /// Whether the open usage popover was opened by a click or a key, so the pointer leaving does not close it.
    usage_pinned: bool,
    /// The usage ring under the pointer, and whether the pointer is over the open popover (A102).
    usage_hover: Option<usize>,
    usage_panel_hover: bool,
    /// The usage refreshes the service has not answered yet, by the account each ring reads (`None` for a ring that is not one).
    usage_refreshing: Vec<UsageParams>,
    /// Whether the Keyboard shortcuts popover is open (A108).
    shortcut_list: bool,
    /// The Status bar items this window hides.
    status_items: StatusItemVisibility,
    /// The commands and workspaces the palette ran last, for its Recent rows.
    recent: RecentActions,
    /// The workspace the Sidebar opened; its start page shows while no session is open.
    selected_workspace: Option<String>,
    /// The terminal each workspace's Work panel shows selected.
    terminal_selection: TerminalSelection,
    /// A session a start has begun; it opens once the Sidebar lists it.
    pending_session: Option<String>,
    /// The preflight notice the person dismissed on this connection; a lost link or a different problem clears it.
    preflight_dismissed: Option<PreflightNotice>,
}

impl ShellModel {
    /// A shell on its home page with the default regions (Sidebar open).
    pub fn new(snapshot: ShellSnapshot, window_width: f32) -> Self {
        Self {
            session_summary_offered: true,
            sidebar_width: LAYOUT_SIDEBAR_DEFAULT,
            work_panel_width: LAYOUT_WORKPANEL_DEFAULT,
            snapshot,
            navigation: Navigation::default(),
            regions: RegionState::default(),
            remote_hosts: Vec::new(),
            remote_sessions: Vec::new(),
            open_remote: None,
            show_archived: false,
            teams: TeamsState::unavailable(),
            marketplace: MarketplaceSnapshot::default(),
            marketplace_query: String::new(),
            marketplace_advanced_open: false,
            window_width,
            palette: None,
            usage_popover: None,
            usage_pinned: false,
            usage_hover: None,
            usage_panel_hover: false,
            usage_refreshing: Vec::new(),
            shortcut_list: false,
            status_items: StatusItemVisibility::default(),
            recent: RecentActions::default(),
            selected_workspace: None,
            terminal_selection: TerminalSelection::default(),
            pending_session: None,
            preflight_dismissed: None,
        }
    }

    pub fn snapshot(&self) -> &ShellSnapshot {
        &self.snapshot
    }

    /// Swaps in a new snapshot from the store. The open session stays open while it still exists.
    pub fn set_snapshot(&mut self, mut snapshot: ShellSnapshot) {
        let open = self
            .snapshot
            .active_session
            .as_deref()
            .and_then(|id| find_session(&snapshot.projects, id))
            .map(|session| (session.title.clone(), session.id.clone()));
        if let Some((title, id)) = open {
            snapshot.session_title = Some(title);
            snapshot.active_session = Some(id);
        }
        self.snapshot = snapshot;
        if self.snapshot.preflight.is_none() {
            // No notice (a lost link, or git fixed) clears the dismissal, so the next connection shows it again if it holds.
            self.preflight_dismissed = None;
        }
        self.open_pending_session();
    }

    pub fn navigation(&self) -> &Navigation {
        &self.navigation
    }

    pub fn regions(&self) -> &RegionState {
        &self.regions
    }

    pub fn teams(&self) -> &TeamsState {
        &self.teams
    }

    pub fn teams_mut(&mut self) -> &mut TeamsState {
        &mut self.teams
    }

    /// Swaps in the Bot Teams data of a source; the shell starts with the source it was given.
    /// The hosts the Marketplace lists while a service answers: This PC and the paired hosts.
    pub fn set_marketplace_hosts(&mut self, hosts: Vec<crate::model::marketplace::Host>) {
        self.marketplace.hosts = hosts;
    }

    /// The paired remote hosts and their states, as the store holds them now.
    pub fn set_remote_hosts(&mut self, hosts: Vec<(String, HostState)>) {
        self.remote_hosts = hosts;
    }

    /// The agent sessions each paired host runs, as the store holds them now.
    pub fn set_remote_sessions(&mut self, sessions: Vec<(String, RemoteSessions)>) {
        self.remote_sessions = sessions;
    }

    pub fn set_teams(&mut self, teams: TeamsState) {
        self.teams = teams;
    }

    /// Swaps in the Bot Teams a service read reports, keeping what the user has open in them.
    pub fn refresh_teams(&mut self, fresh: TeamsState) {
        self.teams = self.teams.refreshed(fresh);
    }

    /// The Marketplace data the Marketplace pages draw.
    pub fn marketplace(&self) -> &MarketplaceSnapshot {
        &self.marketplace
    }

    /// Swaps in the Marketplace data of a source, as `set_teams` does for Bot Teams.
    pub fn set_marketplace(&mut self, snapshot: MarketplaceSnapshot) {
        self.marketplace = snapshot;
    }

    pub fn marketplace_query(&self) -> &str {
        &self.marketplace_query
    }

    pub fn set_marketplace_query(&mut self, query: impl Into<String>) {
        self.marketplace_query = query.into();
    }

    pub fn marketplace_advanced_open(&self) -> bool {
        self.marketplace_advanced_open
    }

    pub fn set_marketplace_advanced_open(&mut self, open: bool) {
        self.marketplace_advanced_open = open;
    }

    /// The Bot Teams Sidebar for the page on screen.
    pub fn bot_teams_sidebar(&self) -> TeamsSidebar {
        teams_sidebar(&self.teams, self.navigation.page)
    }

    pub fn window_width(&self) -> f32 {
        self.window_width
    }

    /// Tracks the window width; regions collapse and reopen as it changes (X1).
    pub fn set_window_width(&mut self, width: f32) {
        self.window_width = width;
        self.regions.reconcile_width(width);
    }

    /// The preferred inline left sidebar width in logical pixels.
    pub fn sidebar_width(&self) -> f32 {
        self.sidebar_width
    }

    /// Sets the preferred inline left sidebar width, clamped to `LAYOUT_SIDEBAR_MIN..=LAYOUT_SIDEBAR_MAX`.
    pub fn set_sidebar_width(&mut self, width: f32) {
        if width.is_finite() {
            self.sidebar_width = width.clamp(LAYOUT_SIDEBAR_MIN, LAYOUT_SIDEBAR_MAX);
        }
    }

    /// Resets the preferred inline left sidebar width to `LAYOUT_SIDEBAR_DEFAULT`.
    pub fn reset_sidebar_width(&mut self) {
        self.sidebar_width = LAYOUT_SIDEBAR_DEFAULT;
    }

    /// The preferred width of `region` in logical pixels.
    pub fn region_width(&self, region: Region) -> f32 {
        match region {
            Region::Sidebar => self.sidebar_width,
            Region::WorkPanel => self.work_panel_width,
            Region::SessionSummary | Region::ProjectSidebar => region.default_width(),
        }
    }

    /// Width bounds for the inline Work panel given the current window width and other open inline regions.
    pub fn work_panel_limits(&self) -> SplitterLimits {
        let sidebar = if self.sidebar_inline() {
            self.sidebar_width
        } else {
            0.0
        };
        let other_inline: f32 = self
            .inline_regions()
            .into_iter()
            .filter(|region| *region != Region::WorkPanel)
            .map(|region| self.region_width(region))
            .sum();
        let room = room_beside_conversation(
            self.window_width - super::regions::RAIL_WIDTH,
            sidebar + other_inline,
        );
        SplitterLimits {
            default: LAYOUT_WORKPANEL_DEFAULT,
            min: LAYOUT_WORKPANEL_MIN,
            max: room.max(LAYOUT_WORKPANEL_MIN),
            room,
        }
    }

    /// The preferred inline Work panel width in logical pixels.
    pub fn work_panel_width(&self) -> f32 {
        self.work_panel_width
    }

    /// Sets the preferred inline Work panel width, clamped between `LAYOUT_WORKPANEL_MIN` and
    /// the room left beside the Conversation and other open inline regions.
    pub fn set_work_panel_width(&mut self, width: f32) {
        if width.is_finite() {
            let limits = self.work_panel_limits();
            self.work_panel_width = width.clamp(limits.min, limits.ceiling());
        }
    }

    /// Resets the preferred inline Work panel width to `LAYOUT_WORKPANEL_DEFAULT`, clamped to available room.
    pub fn reset_work_panel_width(&mut self) {
        let limits = self.work_panel_limits();
        self.work_panel_width = LAYOUT_WORKPANEL_DEFAULT.clamp(limits.min, limits.ceiling());
    }

    pub fn placement(&self, region: Region) -> Placement {
        self.regions.placement(region, self.window_width)
    }

    /// Whether a region is on screen now, inline or as the open overlay. Full pages hide them all.
    pub fn region_visible(&self, region: Region) -> bool {
        if self.navigation.page.is_full_page() {
            return false;
        }
        // Bot Teams has no Workspaces regions: the Sidebar is the only one on screen there.
        if self.navigation.mode == Mode::BotTeams && region != Region::Sidebar {
            return false;
        }
        if region == Region::SessionSummary && !matches!(self.canvas(), Canvas::Session(_)) {
            return false;
        }
        if !self.region_offered(region) {
            return false;
        }
        match self.placement(region) {
            Placement::Inline => true,
            Placement::Collapsed => self.regions.overlay() == Some(region),
            Placement::Closed => false,
        }
    }

    /// Opens or closes a region. A collapsed region toggles the overlay instead (X1).
    /// Whether the settings offer `region`: the Session summary only while `appearance.session_summary` is on.
    pub fn region_offered(&self, region: Region) -> bool {
        region != Region::SessionSummary || self.session_summary_offered
    }

    pub fn set_session_summary_offered(&mut self, offered: bool) {
        self.session_summary_offered = offered;
        if !offered && self.regions.overlay() == Some(Region::SessionSummary) {
            self.regions.close_overlay();
        }
    }

    pub fn toggle_region(&mut self, region: Region) {
        self.regions.toggle(region, self.window_width);
    }

    /// The regions shown inline beside the Conversation, left to right.
    pub fn inline_regions(&self) -> Vec<Region> {
        INLINE_ORDER
            .into_iter()
            .filter(|region| {
                self.region_visible(*region) && self.placement(*region) == Placement::Inline
            })
            .collect()
    }

    /// The region open as an overlay, if one is open, visible on screen, and collapsed.
    pub fn overlay(&self) -> Option<Region> {
        self.regions.overlay().filter(|region| {
            self.region_visible(*region) && self.placement(*region) == Placement::Collapsed
        })
    }

    /// Whether a visible overlay region is currently active on screen.
    pub fn has_overlay(&self) -> bool {
        self.overlay().is_some()
    }

    pub fn close_overlay(&mut self) {
        self.regions.close_overlay();
    }

    /// The Sidebar beside the Canvas, when the window is wide enough and it is open.
    pub fn sidebar_inline(&self) -> bool {
        self.region_visible(Region::Sidebar) && self.placement(Region::Sidebar) == Placement::Inline
    }

    /// The Sidebar as the overlay over the Canvas, when the window is narrow.
    pub fn sidebar_overlay(&self) -> bool {
        self.overlay() == Some(Region::Sidebar)
    }

    /// What the Sidebar lists in the current mode.
    pub fn sidebar(&self) -> SidebarContent {
        let visible =
            (!self.show_archived).then(|| crate::model::sidebar::without_archived(&self.snapshot));
        let snapshot = visible.as_ref().unwrap_or(&self.snapshot);
        let mut content = sidebar_content(snapshot, self.navigation.mode);
        if let SidebarContent::Workspaces { tree, .. } = &mut content {
            let active = self.snapshot.active_session.as_deref();
            for (name, _) in &self.remote_hosts {
                let sessions = self
                    .remote_sessions
                    .iter()
                    .find(|(host, _)| host == name)
                    .map(|(_, sessions)| sessions);
                if let Some(sessions) = sessions {
                    tree.extend(session_tree_rows(name, sessions, active));
                }
            }
        }
        content
    }

    /// Whether the Sidebar lists archived sessions too (decision 0163).
    pub fn show_archived(&self) -> bool {
        self.show_archived
    }

    /// Shows or hides archived sessions in the Sidebar.
    pub fn set_show_archived(&mut self, show: bool) {
        self.show_archived = show;
    }

    /// The Sidebar toggle: shows or hides the Sidebar, inline or as the overlay.
    pub fn toggle_sidebar(&mut self) {
        self.toggle_region(Region::Sidebar);
    }

    /// Resolves the Bot Teams character controlling `session_id` in the Workspaces sessions sidebar,
    /// or `None` when the session is a normal Workspaces session.
    pub fn session_team_character(&self, session_id: &str) -> Option<SessionTeamCharacter> {
        let ctx = find_session_context(&self.snapshot.projects, session_id)?;
        resolve_session_team_character(&self.teams, ctx)
    }

    pub fn open_page(&mut self, page: Page) {
        self.teams.cancel_pick();
        self.navigation.open(page);
    }

    /// Opens a Bot Teams page and makes its team the one the Sidebar lists projects for.
    pub fn open_team_page(&mut self, page: TeamPage) {
        self.teams.cancel_pick();
        self.teams.select(page.team());
        self.navigation.open(Page::Team(page));
    }

    pub fn go_back(&mut self) {
        self.navigation.back();
    }

    pub fn go_forward(&mut self) {
        self.navigation.forward();
    }

    /// The mode button (P6). Returns true when the mode changed.
    pub fn press_mode_switch(&mut self) -> bool {
        self.teams.cancel_pick();
        self.navigation.press_mode_switch()
    }

    /// Makes a session the open one: the title bar and the Sidebar selection follow it.
    pub fn open_session(&mut self, id: &str) {
        self.pending_session = None;
        let found = find_session(&self.snapshot.projects, id)
            .map(|session| (session.title.clone(), session.id.clone()));
        if let Some((title, id)) = found {
            self.open_remote = None;
            self.snapshot.session_title = Some(title);
            self.snapshot.active_session = Some(id);
            return;
        }
        // A session a paired host runs opens in the Canvas too, from the host's own rows (STAT-16).
        if let Some((host, row)) = remote_row(&self.remote_sessions, id) {
            let (title, id) = (row.title.clone(), row.id.clone());
            self.open_remote = Some((host.to_owned(), id.clone()));
            self.snapshot.session_title = Some(title);
            self.snapshot.active_session = Some(id);
        }
    }

    /// The remote session the Canvas shows, as (host, session id), while one is open.
    pub fn open_remote_session(&self) -> Option<(&str, &str)> {
        self.open_remote
            .as_ref()
            .map(|(host, id)| (host.as_str(), id.as_str()))
    }

    /// Opens a session the service has just started. It opens as soon as the Sidebar lists it.
    pub fn open_started_session(&mut self, id: String) {
        self.pending_session = Some(id);
        self.open_pending_session();
    }

    fn open_pending_session(&mut self) {
        let Some(id) = self.pending_session.clone() else {
            return;
        };
        let found = find_session(&self.snapshot.projects, &id)
            .map(|session| (session.title.clone(), session.id.clone()));
        if let Some((title, id)) = found {
            self.snapshot.session_title = Some(title);
            self.snapshot.active_session = Some(id);
            self.pending_session = None;
            if self.session_summary_offered {
                self.regions.ensure_open(Region::SessionSummary);
            }
            self.regions.ensure_open(Region::WorkPanel);
        }
    }

    /// Closes the open session, so a selected workspace shows its start page again.
    pub fn close_session(&mut self) {
        self.pending_session = None;
        self.snapshot.session_title = None;
        self.snapshot.active_session = None;
    }

    /// The Canvas content for the current page, mode and open session. A selected workspace shows
    /// its start page on the Workspaces home until a session opens.
    pub fn canvas(&self) -> Canvas {
        let on_start_page = self.navigation.page == Page::Home
            && self.navigation.mode == Mode::Workspaces
            && self.snapshot.session_title.is_none();
        if let (true, Some(id)) = (on_start_page, &self.selected_workspace) {
            return Canvas::Workspace(id.clone());
        }
        Canvas::of(
            self.navigation.page,
            self.navigation.mode,
            self.snapshot.session_title.as_deref(),
        )
    }

    /// The workspace the Sidebar or the start page chose, if any.
    pub fn selected_workspace(&self) -> Option<&str> {
        self.selected_workspace.as_deref()
    }

    /// The workspace the Title bar's actions act on: the open session's, else the one the start page shows. A
    /// remote session runs on its host, so none.
    pub fn current_workspace(&self) -> Option<&str> {
        if self.open_remote.is_some() {
            return None;
        }
        match self.open_session_row() {
            Some(session) => Some(session.workspace_id.as_str()),
            None => self.selected_workspace(),
        }
    }

    /// The open session of this window's service. A remote session is never this one, even while an earlier
    /// session's id is still held.
    pub fn open_session_row(&self) -> Option<&SessionRow> {
        if self.open_remote.is_some() {
            return None;
        }
        let id = self.snapshot.active_session.as_deref()?;
        find_session(&self.snapshot.projects, id)
    }

    /// The preflight notice the Canvas shows: the service's, unless the person dismissed it on this connection.
    pub fn preflight(&self) -> Option<&PreflightNotice> {
        self.snapshot
            .preflight
            .as_ref()
            .filter(|notice| self.preflight_dismissed.as_ref() != Some(*notice))
    }

    /// Hides the preflight notice for this connection.
    pub fn dismiss_preflight(&mut self) {
        self.preflight_dismissed = self.snapshot.preflight.clone();
    }

    /// A click on a workspace opens its start page, leaving any full page first (D-WS-01).
    pub fn open_workspace(&mut self, id: impl Into<String>) {
        self.selected_workspace = Some(id.into());
        self.navigation.open(Page::Home);
    }

    /// Chooses the workspace whose start page shows, or none for the start page with no workspace.
    pub fn select_workspace(&mut self, id: Option<String>) {
        self.selected_workspace = id;
        self.navigation.open(Page::Home);
    }

    /// Makes the Work panel visible, inline or as the overlay the window width asks for.
    pub fn show_region(&mut self, region: Region) {
        self.regions.show(region, self.window_width);
    }

    /// Collapses `region` if currently open, clearing any active overlay on it.
    pub fn close_region(&mut self, region: Region) {
        if !self.regions.is_open(region) {
            if self.regions.overlay() == Some(region) {
                self.regions.close_overlay();
            }
            return;
        }
        let open: Vec<Region> = self
            .regions
            .open()
            .iter()
            .copied()
            .filter(|item| *item != region)
            .collect();
        let prev_overlay = self.regions.overlay().filter(|item| *item != region);
        self.regions = RegionState::with_open(open);
        if let Some(overlay) = prev_overlay {
            self.regions.show(overlay, self.window_width);
        }
    }

    /// Opens the regions a previous run left open (SET-02); no overlay is restored.
    /// When starting on `+ Create`, `WorkPanel` starts collapsed by default (still openable on demand).
    pub fn restore_open_regions(&mut self, open: Vec<Region>) {
        self.regions = RegionState::with_open(open);
        if matches!(self.canvas(), Canvas::Home(Mode::Workspaces)) {
            self.close_region(Region::WorkPanel);
        }
    }

    /// Opens the Activity rail mode a previous run left (SET-02); its home shows, as after a mode switch.
    pub fn restore_mode(&mut self, mode: Mode) {
        self.navigation.mode = mode;
    }

    /// The terminal each workspace's Work panel has selected.
    pub fn terminal_selection(&self) -> &TerminalSelection {
        &self.terminal_selection
    }

    pub fn select_terminal(&mut self, workspace: &str, terminal: &str) {
        self.terminal_selection.select(workspace, terminal);
    }

    pub fn forget_terminal(&mut self, terminal: &str) {
        self.terminal_selection.forget(terminal);
    }

    /// The zones F6 cycles through now: the frame's parts, and the regions on screen.
    pub fn focus_zones(&self) -> Vec<Zone> {
        Zone::ORDER
            .into_iter()
            .filter(|zone| match zone {
                Zone::Sidebar => self.sidebar_inline() || self.sidebar_overlay(),
                Zone::SessionSummary => self.region_visible(Region::SessionSummary),
                Zone::WorkPanel => self.region_visible(Region::WorkPanel),
                Zone::ProjectSidebar => self.region_visible(Region::ProjectSidebar),
                Zone::TitleBar | Zone::Rail | Zone::Conversation | Zone::StatusBar => true,
            })
            .collect()
    }

    /// Which Status bar items this window shows (StatusBar spec).
    pub fn status_items(&self) -> &StatusItemVisibility {
        &self.status_items
    }

    /// Shows exactly the Status bar items `shown` lists, as the settings do; this window's own toggles start over.
    pub fn set_status_items_shown(&mut self, shown: &[StatusItem]) {
        self.status_items = StatusItemVisibility::showing(shown);
    }

    /// Shows a hidden Status bar item or hides a shown one, as the visibility menu does.
    pub fn toggle_status_item(&mut self, item: StatusItem) {
        self.status_items.toggle(item);
    }

    /// Whether the Keyboard shortcuts popover is open (A108).
    pub fn shortcut_list_open(&self) -> bool {
        self.shortcut_list
    }

    /// Opens the Keyboard shortcuts popover, or closes it when it is open: `Mod+/` and the status item (A108).
    pub fn toggle_shortcut_list(&mut self) {
        self.shortcut_list = !self.shortcut_list;
    }

    /// Closes the Keyboard shortcuts popover, returning whether it was open.
    pub fn close_shortcut_list(&mut self) -> bool {
        std::mem::replace(&mut self.shortcut_list, false)
    }

    /// The ring whose usage popover is open, if it still exists in the snapshot.
    pub fn usage_popover(&self) -> Option<usize> {
        self.usage_popover
            .filter(|&position| position < self.snapshot.usage.len())
    }

    /// Whether the open usage popover is pinned: opened by a click or a key, so the pointer leaving does not close it.
    pub fn usage_pinned(&self) -> bool {
        self.usage_pinned && self.usage_popover().is_some()
    }

    /// A click on a ring: pins its popover open, or closes it when it is already pinned there (D-SH-15, A102).
    pub fn toggle_usage_popover(&mut self, position: usize) {
        if self.usage_popover() == Some(position) && self.usage_pinned {
            self.close_usage_popover();
        } else {
            self.open_usage_popover(position, true);
        }
    }

    /// Enter or Space on a focused ring: opens its popover pinned (A102).
    pub fn pin_usage_popover(&mut self, position: usize) {
        self.open_usage_popover(position, true);
    }

    /// Opens a ring's popover. Only one is open at a time, so this replaces any other.
    fn open_usage_popover(&mut self, position: usize, pinned: bool) {
        self.usage_popover = Some(position);
        self.usage_pinned = pinned;
    }

    /// The pointer entering or leaving a ring. Opening waits for the tooltip delay; see `usage_hover_opens`.
    pub fn hover_usage_ring(&mut self, position: usize, hovered: bool) {
        if hovered {
            self.usage_hover = Some(position);
        } else if self.usage_hover == Some(position) {
            self.usage_hover = None;
        }
    }

    /// The pointer entering or leaving the open popover.
    pub fn hover_usage_panel(&mut self, hovered: bool) {
        self.usage_panel_hover = hovered;
    }

    /// Whether a refresh the ring's params name is waiting for the service (A104). `None` is a ring that names nothing.
    pub fn usage_refreshing(&self, params: Option<&UsageParams>) -> bool {
        params.is_some_and(|params| self.usage_refreshing.contains(params))
    }

    /// A refresh with these params was asked for: the ring shows busy until the service answers (A104).
    pub fn start_usage_refresh(&mut self, params: UsageParams) {
        if !self.usage_refreshing.contains(&params) {
            self.usage_refreshing.push(params);
        }
    }

    /// The service answered the refresh with these params (A104).
    pub fn finish_usage_refresh(&mut self, params: &UsageParams) {
        self.usage_refreshing.retain(|pending| pending != params);
    }

    /// After the tooltip delay: a ring still hovered opens its popover, replacing any other, unless it is already open
    /// (A102). Returns whether the popover changed.
    pub fn usage_hover_opens(&mut self, position: usize) -> bool {
        if self.usage_hover != Some(position) || self.usage_popover() == Some(position) {
            return false;
        }
        self.open_usage_popover(position, false);
        true
    }

    /// After the close delay: a popover opened by hover closes once the pointer has left both its ring and the popover.
    /// A pinned popover stays open (A102). Returns whether the popover changed.
    pub fn usage_hover_closes(&mut self, position: usize) -> bool {
        let left = self.usage_hover != Some(position) && !self.usage_panel_hover;
        if self.usage_popover() != Some(position) || self.usage_pinned || !left {
            return false;
        }
        self.close_usage_popover();
        true
    }

    pub fn close_usage_popover(&mut self) {
        self.usage_popover = None;
        self.usage_pinned = false;
    }

    /// The palette while it is open.
    pub fn palette(&self) -> Option<&PaletteModel> {
        self.palette.as_ref()
    }

    /// Opens the palette over the current snapshot, or closes it when it is open (Mod+K).
    pub fn toggle_palette(&mut self) {
        if self.palette.is_some() {
            self.palette = None;
        } else {
            self.open_palette(PaletteMode::Commands);
        }
    }

    /// Opens the palette in a mode over the current snapshot. The commands come with their Recent
    /// rows; "Go to file" has no files to list yet (D-CP-02).
    pub fn open_palette(&mut self, mode: PaletteMode) {
        let items = match mode {
            PaletteMode::Commands => {
                let mut all = palette_items(&self.snapshot);
                if self.current_workspace().is_none() {
                    for item in &mut all {
                        if item.action == PaletteAction::Command(Command::ImportHistory) {
                            item.disabled_reason = Some("Open a workspace first".to_owned());
                        }
                    }
                }
                let mut items = self.recent.rows(&all);
                items.extend(all);
                items
            }
            PaletteMode::GoToFile => Vec::new(),
        };
        self.palette = Some(PaletteModel::new(items).with_mode(mode));
    }

    pub fn close_palette(&mut self) {
        self.palette = None;
    }

    pub fn set_palette_query(&mut self, query: &str) {
        if let Some(palette) = &mut self.palette {
            palette.set_query(query);
        }
    }

    pub fn disable_command_in_palette(&mut self, command: Command, reason: &str) {
        if let Some(palette) = &mut self.palette {
            palette.disable_command(command, reason);
        }
    }

    pub fn move_palette(&mut self, delta: isize) {
        if let Some(palette) = &mut self.palette {
            palette.move_active(delta);
        }
    }

    pub fn select_palette_row(&mut self, index: usize) {
        if let Some(palette) = &mut self.palette {
            palette.select(index);
        }
    }

    /// Enter: closes the palette and returns the active row's action. A disabled row keeps the
    /// palette open and returns nothing.
    pub fn confirm_palette(&mut self) -> Option<PaletteAction> {
        let action = self.palette.as_ref()?.confirm()?.clone();
        self.recent.record(&action);
        self.palette = None;
        Some(action)
    }

    /// Runs what a palette row does. A workspace page is not built yet, so its row only closes
    /// the palette.
    pub fn run_palette_action(&mut self, action: &PaletteAction) {
        match action {
            PaletteAction::OpenWorkspace(_) => {}
            PaletteAction::OpenSession(id) => self.open_session(id),
            PaletteAction::Command(command) => self.run_command(*command),
        }
    }

    /// Runs a command that changes the shell's own state. The theme is app-wide and flips in
    /// the window layer, so it does nothing here.
    pub fn run_command(&mut self, command: Command) {
        match command {
            Command::ToggleTheme | Command::ImportHistory => {}
            Command::Open(page) => self.open_page(page),
            Command::Toggle(region) => self.toggle_region(region),
        }
    }
}

struct SessionLookupContext<'a> {
    session: &'a SessionRow,
    workspace_name: Option<&'a str>,
    project_id: &'a str,
    project_name: &'a str,
}

fn find_session_context<'a>(
    projects: &'a [ProjectGroup],
    session_id: &str,
) -> Option<SessionLookupContext<'a>> {
    for project in projects {
        for host in &project.hosts {
            if let Some(session) = find_session_in_slice(&host.sessions, session_id) {
                let workspace_name = host
                    .workspaces
                    .iter()
                    .find(|ws| ws.id == session.workspace_id)
                    .map(|ws| ws.name.as_str());
                return Some(SessionLookupContext {
                    session,
                    workspace_name,
                    project_id: &project.id,
                    project_name: &project.name,
                });
            }
        }
    }
    None
}

fn find_session_in_slice<'a>(sessions: &'a [SessionRow], id: &str) -> Option<&'a SessionRow> {
    for session in sessions {
        if session.id == id {
            return Some(session);
        }
        if let Some(child) = find_session_in_slice(&session.children, id) {
            return Some(child);
        }
    }
    None
}

fn team_folder_id(path: Option<&str>) -> Option<&str> {
    let mut parts = path?
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty());
    let last = parts.next_back()?;
    let parent = parts.next_back()?;
    (parent == "bot-teams").then_some(last)
}

fn team_matches_key(team: &Team, key: &str) -> bool {
    team.swarm.as_ref().is_some_and(|s| s.team_id == key)
        || team.id.0.to_string() == key
        || team.name == key
}

fn coordinator_character(team: &Team) -> SessionTeamCharacter {
    let character = team
        .system_role(SystemRoleKind::Coordinator)
        .map(|role| swarm_to_team_character(role.character))
        .filter(|character| *character != TeamCharacter::Unknown)
        .unwrap_or(team.character);
    SessionTeamCharacter {
        character,
        label: "Coordinator".to_owned(),
    }
}

fn monitor_character(team: &Team) -> SessionTeamCharacter {
    let character = team
        .system_role(SystemRoleKind::Monitor)
        .map(|role| swarm_to_team_character(role.character))
        .filter(|character| *character != TeamCharacter::Unknown)
        .unwrap_or(TeamCharacter::Diamond);
    SessionTeamCharacter {
        character,
        label: "Monitor".to_owned(),
    }
}

fn is_coordinator_session_title(title: &str) -> bool {
    matches!(
        title,
        "Routing a Conference room request"
            | "Coordinator classifying Conference room request"
            | "Coordinator"
    )
}

fn is_monitor_session_title(title: &str, in_bot_teams_project: bool) -> bool {
    title == "Monitor" || (in_bot_teams_project && title.starts_with("Monitor "))
}

fn task_team_character(
    team: &Team,
    task: &crate::model::teams::Task,
    fallback_to_team: bool,
) -> Option<SessionTeamCharacter> {
    if let Some(swarm_info) = &task.swarm {
        if let Some(character) = swarm_info.worker_character
            && (swarm_info.worker_name.is_some() || task.bot.is_none())
        {
            let label = swarm_info
                .worker_name
                .clone()
                .unwrap_or_else(|| swarm_info.role.clone());
            return Some(SessionTeamCharacter { character, label });
        }
        if let Some(bot) = task.bot.and_then(|id| team.bot(id)) {
            return Some(SessionTeamCharacter {
                character: bot.character,
                label: bot.name.clone(),
            });
        }
        return Some(SessionTeamCharacter {
            character: swarm_info.worker_character.unwrap_or(team.character),
            label: swarm_info.role.clone(),
        });
    }
    if let Some(bot) = task.bot.and_then(|id| team.bot(id)) {
        return Some(SessionTeamCharacter {
            character: bot.character,
            label: bot.name.clone(),
        });
    }
    fallback_to_team.then(|| SessionTeamCharacter {
        character: coordinator_character(team).character,
        label: team.name.clone(),
    })
}

fn mission_task_team_character(
    team: &Team,
    mt: &massorca_protocol::methods::teams::MissionTask,
) -> SessionTeamCharacter {
    if let Some(character) = mt.worker_character {
        let label = mt.worker_name.clone().unwrap_or_else(|| mt.role.clone());
        return SessionTeamCharacter {
            character: swarm_to_team_character(character),
            label,
        };
    }
    if let Some(bot_name) = mt.bot_name.as_deref()
        && let Some(bot) = team.bots.iter().find(|b| b.name == bot_name)
    {
        return SessionTeamCharacter {
            character: bot.character,
            label: bot.name.clone(),
        };
    }
    SessionTeamCharacter {
        character: team.character,
        label: mt.role.clone(),
    }
}

fn resolve_session_team_character(
    teams: &TeamsState,
    ctx: SessionLookupContext<'_>,
) -> Option<SessionTeamCharacter> {
    let all_teams = teams.teams();
    if all_teams.is_empty() {
        return None;
    }
    let session = ctx.session;
    let folder_key = team_folder_id(session.path.as_deref());
    let in_bot_teams_project = folder_key.is_some()
        || ctx.project_name.eq_ignore_ascii_case("Bot teams")
        || ctx.project_name.eq_ignore_ascii_case("bot-teams");
    let folder_team = folder_key
        .or_else(|| in_bot_teams_project.then_some(ctx.workspace_name).flatten())
        .and_then(|key| all_teams.iter().find(|team| team_matches_key(team, key)))
        .or_else(|| (in_bot_teams_project && all_teams.len() == 1).then_some(&all_teams[0]));

    // 1. Exact ephemeral Swarm worker session id match.
    for team in all_teams {
        if let Some(swarm) = &team.swarm
            && let Some(worker) = swarm
                .active_workers
                .iter()
                .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                .find(|w| w.session_id.as_deref() == Some(session.id.as_str()))
        {
            return Some(SessionTeamCharacter {
                character: swarm_to_team_character(worker.character),
                label: worker.name.clone(),
            });
        }
    }

    // 2. Exact Swarm mission coordinator session id match.
    for team in all_teams {
        if let Some(swarm) = &team.swarm
            && swarm
                .missions
                .iter()
                .any(|m| m.coordinator_session_id.as_deref() == Some(session.id.as_str()))
        {
            return Some(coordinator_character(team));
        }
    }

    // 3. Exact Board task, TaskSwarmInfo, and MissionTask session id match.
    for team in all_teams {
        for task in team
            .tasks
            .iter()
            .chain(team.projects.iter().flat_map(|p| p.tasks.iter()))
        {
            let task_matches = task.session_id.as_deref() == Some(session.id.as_str())
                || task
                    .swarm
                    .as_ref()
                    .is_some_and(|swarm| swarm.session_id.as_deref() == Some(session.id.as_str()));
            if task_matches {
                return task_team_character(team, task, true);
            }
        }
        if let Some(swarm) = &team.swarm
            && let Some(mt) = swarm
                .missions
                .iter()
                .flat_map(|m| m.tasks.iter())
                .chain(swarm.queue.running.iter())
                .chain(swarm.queue.queued.iter())
                .find(|mt| mt.session_id.as_deref() == Some(session.id.as_str()))
        {
            return Some(mission_task_team_character(team, mt));
        }
    }

    // 4. Conference room routing, Coordinator classification, Monitor, or "<Bot> replies in the Conference room".
    if is_coordinator_session_title(&session.title) {
        let team = folder_team
            .or_else(|| {
                all_teams
                    .iter()
                    .find(|t| t.system_role(SystemRoleKind::Coordinator).is_some())
            })
            .unwrap_or(&all_teams[0]);
        return Some(coordinator_character(team));
    }
    if is_monitor_session_title(&session.title, in_bot_teams_project) {
        let team = folder_team
            .or_else(|| {
                all_teams
                    .iter()
                    .find(|t| t.system_role(SystemRoleKind::Monitor).is_some())
            })
            .unwrap_or(&all_teams[0]);
        return Some(monitor_character(team));
    }
    if let Some(bot_name) = session
        .title
        .strip_suffix(" replies in the Conference room")
    {
        let candidate_teams = folder_team.into_iter().chain(
            all_teams
                .iter()
                .filter(move |t| folder_team.is_none_or(|ft| ft.id != t.id)),
        );
        for team in candidate_teams {
            if let Some(bot) = team.bots.iter().find(|bot| bot.name == bot_name) {
                return Some(SessionTeamCharacter {
                    character: bot.character,
                    label: bot.name.clone(),
                });
            }
        }
    }

    // 5. Board task title or routine name fallback (after exact session_id matching).
    for team in all_teams {
        for task in &team.tasks {
            if task.title == session.title
                && let Some(character) = task_team_character(team, task, false)
            {
                return Some(character);
            }
        }
        for project in &team.projects {
            let project_matches = project.source_project.as_deref() == Some(ctx.project_id)
                || project.link.as_deref() == Some(ctx.project_name)
                || in_bot_teams_project
                || (project.source_project.is_none() && project.link.is_none());
            if !project_matches {
                continue;
            }
            for task in &project.tasks {
                if task.title == session.title
                    && let Some(character) = task_team_character(team, task, false)
                {
                    return Some(character);
                }
            }
        }
        if in_bot_teams_project || folder_team.is_some() {
            for routine in &team.routines {
                if routine.name == session.title
                    && let Some(bot) = routine.bot.and_then(|id| team.bot(id))
                {
                    return Some(SessionTeamCharacter {
                        character: bot.character,
                        label: bot.name.clone(),
                    });
                }
            }
        }
    }

    // 6. Bracketed Swarm role prefix ("[Role] ...") or generic bot-teams folder fallback.
    if let Some(rest) = session.title.strip_prefix('[')
        && let Some((role, _)) = rest.split_once("] ")
    {
        for team in all_teams {
            if let Some(swarm) = &team.swarm {
                if let Some(worker) = swarm
                    .active_workers
                    .iter()
                    .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                    .find(|w| w.role.eq_ignore_ascii_case(role))
                {
                    return Some(SessionTeamCharacter {
                        character: swarm_to_team_character(worker.character),
                        label: worker.name.clone(),
                    });
                }
                if let Some(mt) = swarm
                    .missions
                    .iter()
                    .flat_map(|m| m.tasks.iter())
                    .chain(swarm.queue.running.iter())
                    .chain(swarm.queue.queued.iter())
                    .find(|mt| mt.role.eq_ignore_ascii_case(role))
                    && let Some(character) = mt.worker_character
                {
                    return Some(SessionTeamCharacter {
                        character: swarm_to_team_character(character),
                        label: mt.worker_name.clone().unwrap_or_else(|| mt.role.clone()),
                    });
                }
            }
        }
        if in_bot_teams_project && let Some(team) = folder_team.or_else(|| all_teams.first()) {
            return Some(SessionTeamCharacter {
                character: coordinator_character(team).character,
                label: role.to_owned(),
            });
        }
    }

    if in_bot_teams_project && let Some(team) = folder_team {
        return Some(SessionTeamCharacter {
            character: coordinator_character(team).character,
            label: team.name.clone(),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::super::sidebar::TreeRow;
    use super::*;
    use crate::data::{DataSource, SampleDataSource};
    use crate::model::navigation::Mode;
    use crate::model::teams::{SampleTeamsSource, TeamId, TeamPage, TeamsSource};

    fn shell(width: f32) -> ShellModel {
        ShellModel::new(SampleDataSource.snapshot(), width)
    }

    #[test]
    fn a_new_shell_is_on_home_with_only_the_sidebar_open() {
        let model = shell(1440.0);
        assert_eq!(model.navigation().page, Page::Home);
        assert!(model.region_visible(Region::Sidebar));
        assert!(!model.region_visible(Region::WorkPanel));
    }

    #[test]
    fn a_narrow_window_collapses_the_sidebar_into_a_closed_overlay() {
        let model = shell(900.0);
        assert_eq!(model.placement(Region::Sidebar), Placement::Collapsed);
        assert!(!model.region_visible(Region::Sidebar));
    }

    #[test]
    fn full_pages_hide_every_region_but_keep_the_user_choice() {
        let mut model = shell(1440.0);
        model.navigation.open(Page::Tasks);
        assert!(!model.region_visible(Region::Sidebar));
        assert!(model.regions().is_open(Region::Sidebar));
    }

    #[test]
    fn the_sidebar_is_inline_when_wide_and_an_overlay_when_narrow() {
        let mut wide = shell(1440.0);
        assert!(wide.sidebar_inline() && !wide.sidebar_overlay());
        wide.toggle_sidebar();
        assert!(!wide.sidebar_inline());

        let mut narrow = shell(900.0);
        assert!(!narrow.sidebar_inline() && !narrow.sidebar_overlay());
        narrow.toggle_sidebar();
        assert!(narrow.sidebar_overlay() && !narrow.sidebar_inline());
    }

    #[test]
    fn a_restored_mode_opens_its_home() {
        let mut model = shell(1440.0);
        model.restore_mode(Mode::BotTeams);
        assert_eq!(model.canvas(), Canvas::Home(Mode::BotTeams));
    }

    #[test]
    fn bot_teams_keeps_only_the_sidebar_and_shows_no_workspaces_session() {
        let mut model = shell(1440.0);
        model.set_teams(SampleTeamsSource.teams());
        assert!(model.press_mode_switch());
        assert_eq!(model.canvas(), Canvas::Home(Mode::BotTeams));
        assert!(model.region_visible(Region::Sidebar));
        assert!(!model.region_visible(Region::WorkPanel));
        assert!(model.inline_regions().is_empty());
    }

    #[test]
    fn a_team_page_takes_the_canvas_selects_its_team_and_keeps_the_sidebar() {
        let mut model = shell(1440.0);
        model.set_teams(SampleTeamsSource.teams());
        model.press_mode_switch();
        model.open_team_page(TeamPage::Board(TeamId(1)));
        assert_eq!(model.canvas(), Canvas::Team(TeamPage::Board(TeamId(1))));
        assert!(model.sidebar_inline());
        assert_eq!(model.teams().selected(), Some(TeamId(1)));
    }

    #[test]
    fn the_sidebar_lists_the_content_of_the_current_mode() {
        let mut model = shell(1440.0);
        assert!(matches!(model.sidebar(), SidebarContent::Workspaces { .. }));
        assert!(model.press_mode_switch());
        assert!(matches!(model.sidebar(), SidebarContent::BotTeams));
    }

    #[test]
    fn inline_regions_keep_the_glossary_order_when_wide() {
        let mut model = shell(1600.0);
        model.toggle_region(Region::WorkPanel);
        model.toggle_region(Region::SessionSummary);
        assert_eq!(
            model.inline_regions(),
            vec![Region::SessionSummary, Region::WorkPanel]
        );
    }

    #[test]
    fn a_collapsed_region_is_the_overlay_until_it_is_closed() {
        let mut model = shell(900.0);
        assert_eq!(model.overlay(), None);
        model.toggle_region(Region::Sidebar);
        assert_eq!(model.overlay(), Some(Region::Sidebar));
        model.close_overlay();
        assert_eq!(model.overlay(), None);
        assert!(model.regions().is_open(Region::Sidebar));
    }

    #[test]
    fn the_canvas_shows_the_session_then_the_full_page_over_the_home() {
        let mut model = shell(1440.0);
        assert_eq!(
            model.canvas(),
            Canvas::Session("Implementation of master catalogs".into())
        );
        model.navigation.open(Page::Tasks);
        assert_eq!(model.canvas(), Canvas::Page(Page::Tasks));
    }

    #[test]
    fn a_started_session_opens_at_once_when_the_snapshot_lists_it() {
        let mut model = shell(1440.0);
        model.close_session();
        model.open_started_session("s1a".to_owned());
        assert_eq!(model.snapshot().active_session.as_deref(), Some("s1a"));
        assert!(matches!(model.canvas(), Canvas::Session(_)));
        assert!(model.regions().is_open(Region::SessionSummary));
        assert!(model.region_visible(Region::SessionSummary));
        assert!(model.regions().is_open(Region::WorkPanel));
        assert!(model.region_visible(Region::WorkPanel));
        assert_eq!(model.overlay(), None);
    }

    #[test]
    fn starting_a_session_on_a_narrow_window_marks_summary_open_without_overlay() {
        let mut model = shell(1200.0);
        model.close_session();
        assert!(!model.regions().is_open(Region::SessionSummary));

        model.open_started_session("s1a".to_owned());
        assert_eq!(model.snapshot().active_session.as_deref(), Some("s1a"));
        assert!(
            model.regions().is_open(Region::SessionSummary),
            "summary stays marked open for when the window widens"
        );
        assert_eq!(
            model.placement(Region::SessionSummary),
            Placement::Collapsed
        );
        assert_eq!(
            model.overlay(),
            None,
            "narrow window must not force an overlay over the chat"
        );
        assert!(!model.region_visible(Region::SessionSummary));

        model.set_window_width(1440.0);
        assert_eq!(model.placement(Region::SessionSummary), Placement::Inline);
        assert!(model.region_visible(Region::SessionSummary));
    }

    #[test]
    fn starting_a_session_respects_session_summary_offered_setting() {
        let mut model = shell(1440.0);
        model.set_session_summary_offered(false);
        model.close_session();

        model.open_started_session("s1a".to_owned());
        assert!(!model.regions().is_open(Region::SessionSummary));
        assert!(!model.region_visible(Region::SessionSummary));
    }

    #[test]
    fn opening_an_existing_session_does_not_reopen_a_manually_closed_summary() {
        let mut model = shell(1440.0);
        model.close_session();
        model.open_started_session("s1a".to_owned());
        assert!(model.region_visible(Region::SessionSummary));

        // User manually closes Session summary.
        model.toggle_region(Region::SessionSummary);
        assert!(!model.regions().is_open(Region::SessionSummary));
        assert!(!model.region_visible(Region::SessionSummary));

        // Clicking an existing session must keep Session summary closed.
        model.open_session("s1");
        assert_eq!(model.snapshot().active_session.as_deref(), Some("s1"));
        assert!(!model.regions().is_open(Region::SessionSummary));
        assert!(!model.region_visible(Region::SessionSummary));
    }

    #[test]
    fn a_started_session_the_snapshot_does_not_list_yet_stays_pending() {
        let mut model = shell(1440.0);
        model.close_session();
        model.open_started_session("not-listed-yet".to_owned());
        assert_eq!(model.snapshot().active_session, None);
        model.set_snapshot(SampleDataSource.snapshot());
        assert_eq!(model.pending_session.as_deref(), Some("not-listed-yet"));
    }

    #[test]
    fn with_no_open_session_the_canvas_is_the_mode_home() {
        let mut snapshot = SampleDataSource.snapshot();
        snapshot.session_title = None;
        let model = ShellModel::new(snapshot, 1440.0);
        assert_eq!(model.canvas(), Canvas::Home(Mode::Workspaces));
    }

    #[test]
    fn the_f6_cycle_skips_hidden_regions_and_joins_an_open_one() {
        let mut model = shell(1440.0);
        assert_eq!(
            model.focus_zones(),
            vec![
                Zone::TitleBar,
                Zone::Rail,
                Zone::Sidebar,
                Zone::Conversation,
                Zone::StatusBar,
            ]
        );
        model.toggle_region(Region::WorkPanel);
        assert_eq!(
            model.focus_zones()[3..6],
            [Zone::Conversation, Zone::WorkPanel, Zone::StatusBar]
        );
        model.open_page(Page::Tasks);
        assert_eq!(
            model.focus_zones(),
            vec![
                Zone::TitleBar,
                Zone::Rail,
                Zone::Conversation,
                Zone::StatusBar
            ]
        );
    }

    #[test]
    fn a_new_snapshot_keeps_the_open_session_while_it_still_exists() {
        let mut model = shell(1440.0);
        model.open_session("s1a");
        let mut fresh = SampleDataSource.snapshot();
        fresh.session_title = None;
        fresh.active_session = None;
        model.set_snapshot(fresh.clone());
        assert_eq!(model.snapshot().active_session.as_deref(), Some("s1a"));
        fresh.projects.clear();
        model.set_snapshot(fresh);
        assert_eq!(model.snapshot().active_session, None, "the session is gone");
        assert!(model.snapshot().projects.is_empty());
    }

    #[test]
    fn mod_k_toggles_the_palette_over_the_snapshot() {
        let mut model = shell(1440.0);
        model.toggle_palette();
        assert!(model.palette().is_some());
        model.toggle_palette();
        assert!(model.palette().is_none());
    }

    #[test]
    fn a_command_row_runs_and_closes_the_palette() {
        let mut model = shell(1440.0);
        model.toggle_palette();
        model.set_palette_query("work panel");
        let action = model.confirm_palette().expect("the matching command runs");
        assert_eq!(
            action,
            PaletteAction::Command(Command::Toggle(Region::WorkPanel))
        );
        model.run_palette_action(&action);
        assert!(model.palette().is_none());
        assert_eq!(model.inline_regions(), vec![Region::WorkPanel]);
    }

    #[test]
    fn a_session_row_opens_that_session_in_the_title_and_the_sidebar() {
        let mut model = shell(1440.0);
        model.toggle_palette();
        model.set_palette_query("feed endpoints");
        let action = model.confirm_palette().expect("the session row runs");
        model.run_palette_action(&action);
        assert_eq!(
            model.snapshot().session_title.as_deref(),
            Some("Feed endpoints")
        );
        assert_eq!(model.snapshot().active_session.as_deref(), Some("s1a"));
    }

    #[test]
    fn the_marketplace_starts_empty_and_keeps_its_query_and_advanced_flag() {
        use crate::model::marketplace::{MarketplaceSource, SampleMarketplaceSource};
        let mut model = shell(1440.0);
        assert!(model.marketplace().items.is_empty());
        assert_eq!(model.marketplace_query(), "");
        assert!(!model.marketplace_advanced_open());
        model.set_marketplace(SampleMarketplaceSource::default().snapshot());
        assert_eq!(model.marketplace().items.len(), 8);
        model.set_marketplace_query("github");
        model.set_marketplace_advanced_open(true);
        assert_eq!(model.marketplace_query(), "github");
        assert!(model.marketplace_advanced_open());
    }

    #[test]
    fn a_paired_remote_host_is_listed_after_the_projects_with_its_state() {
        use crate::model::hosts::{HostState, HostTone};
        let mut model = shell(1440.0);
        let baseline_len = match model.sidebar() {
            SidebarContent::Workspaces { tree, .. } => tree.len(),
            SidebarContent::BotTeams => panic!("the workspaces sidebar is shown"),
        };
        model.set_remote_hosts(vec![(
            "vps".to_owned(),
            HostState {
                word: "Connected",
                tone: HostTone::Connected,
                detail: Some("vps-server 0.1.0".to_owned()),
                git: None,
            },
        )]);
        let SidebarContent::Workspaces { tree, .. } = model.sidebar() else {
            panic!("the workspaces sidebar is shown");
        };
        assert_eq!(
            tree.len(),
            baseline_len,
            "a paired host with no sessions emits no host header row"
        );
    }
    #[test]
    fn a_remote_host_appends_its_sessions_directly_without_a_host_header_row() {
        use crate::model::hosts::{HostState, HostTone};
        use crate::model::remote_sessions::remote_sessions;
        use crate::service::fixtures::{agent, workspace};
        use crate::service::{HostAgents, HostSessionsRead, StoreState, StoreUpdate};
        let mut store = StoreState::default();
        let mut child = agent("a2", "w1", 2);
        child.parent_id = Some("a1".to_owned());
        store.apply(
            StoreUpdate::HostSessions(HostSessionsRead {
                host: "vps".to_owned(),
                request: 1,
                answer: Some(HostAgents {
                    sessions: vec![agent("a1", "w1", 1), child],
                    workspaces: vec![workspace("w1", "p1", "feat", 1)],
                }),
            }),
            std::time::Instant::now(),
        );
        let mut model = shell(1440.0);
        let baseline_len = match model.sidebar() {
            SidebarContent::Workspaces { tree, .. } => tree.len(),
            SidebarContent::BotTeams => panic!("the workspaces sidebar is shown"),
        };
        model.set_remote_hosts(vec![(
            "vps".to_owned(),
            HostState {
                word: "Connected",
                tone: HostTone::Connected,
                detail: None,
                git: None,
            },
        )]);
        model.set_remote_sessions(remote_sessions(&store));
        let SidebarContent::Workspaces { tree, .. } = model.sidebar() else {
            panic!("the workspaces sidebar is shown");
        };
        assert_eq!(
            tree.len(),
            baseline_len + 2,
            "parent and child remote sessions append directly with no host header"
        );
        assert!(
            matches!(
                &tree[baseline_len],
                TreeRow::Session {
                    id,
                    depth: 0,
                    dimmed: false,
                    local: false,
                    host: Some(host),
                    tooltip,
                    ..
                } if id == "a1" && host == "vps" && tooltip.host.as_deref() == Some("vps")
            ),
            "remote parent carries host metadata and tooltip: {tree:?}"
        );
        assert!(
            matches!(
                &tree[baseline_len + 1],
                TreeRow::Session {
                    id,
                    depth: 1,
                    dimmed: false,
                    local: false,
                    host: Some(host),
                    tooltip,
                    ..
                } if id == "a2" && host == "vps" && tooltip.host.as_deref() == Some("vps")
            ),
            "remote child carries host metadata and tooltip: {tree:?}"
        );
    }

    #[test]
    fn opening_a_session_of_a_paired_host_shows_it_in_the_canvas_with_its_host() {
        use crate::model::canvas::Canvas;
        use crate::model::remote_sessions::remote_sessions;
        use crate::service::fixtures::{agent, workspace};
        use crate::service::{HostAgents, HostSessionsRead, StoreState, StoreUpdate};
        let mut store = StoreState::default();
        store.apply(
            StoreUpdate::HostSessions(HostSessionsRead {
                host: "vps".to_owned(),
                request: 1,
                answer: Some(HostAgents {
                    sessions: vec![agent("a1", "w1", 1)],
                    workspaces: vec![workspace("w1", "p1", "feat", 1)],
                }),
            }),
            std::time::Instant::now(),
        );
        let mut model = shell(1440.0);
        model.set_remote_sessions(remote_sessions(&store));
        assert_eq!(model.open_remote_session(), None);
        model.open_session("a1");
        assert_eq!(model.open_remote_session(), Some(("vps", "a1")));
        assert_eq!(model.snapshot().active_session.as_deref(), Some("a1"));
        assert!(matches!(model.canvas(), Canvas::Session(_)));
    }

    #[test]
    fn a_kind_only_refresh_stays_busy_until_the_service_answers_for_that_kind() {
        let mut model = shell(1440.0);
        let kind = UsageParams {
            kind: Some("codex".into()),
            account: None,
        };
        let account = UsageParams {
            kind: Some("codex".into()),
            account: Some("a-2".into()),
        };
        model.start_usage_refresh(kind.clone());
        assert!(model.usage_refreshing(Some(&kind)));
        assert!(!model.usage_refreshing(Some(&account)));
        assert!(!model.usage_refreshing(None));
        model.finish_usage_refresh(&kind);
        assert!(!model.usage_refreshing(Some(&kind)));
    }

    #[test]
    fn sidebar_width_clamps_to_limits_and_resets_to_default() {
        let mut model = shell(1440.0);
        assert_eq!(model.sidebar_width(), LAYOUT_SIDEBAR_DEFAULT);

        model.set_sidebar_width(320.0);
        assert_eq!(model.sidebar_width(), 320.0);

        model.set_sidebar_width(50.0);
        assert_eq!(model.sidebar_width(), LAYOUT_SIDEBAR_MIN);

        model.set_sidebar_width(900.0);
        assert_eq!(model.sidebar_width(), LAYOUT_SIDEBAR_MAX);

        model.set_sidebar_width(f32::NAN);
        assert_eq!(model.sidebar_width(), LAYOUT_SIDEBAR_MAX);

        model.reset_sidebar_width();
        assert_eq!(model.sidebar_width(), LAYOUT_SIDEBAR_DEFAULT);
    }

    #[test]
    fn work_panel_width_clamps_to_room_and_resets_to_default() {
        let mut model = shell(1440.0);
        assert_eq!(model.work_panel_width(), LAYOUT_WORKPANEL_DEFAULT);
        assert_eq!(model.region_width(Region::Sidebar), LAYOUT_SIDEBAR_DEFAULT);
        assert_eq!(
            model.region_width(Region::WorkPanel),
            LAYOUT_WORKPANEL_DEFAULT
        );

        let ceiling = model.work_panel_limits().ceiling();
        model.set_work_panel_width(560.0);
        assert_eq!(model.work_panel_width(), 560.0);
        assert_eq!(model.region_width(Region::WorkPanel), 560.0);

        model.set_work_panel_width(100.0);
        assert_eq!(model.work_panel_width(), LAYOUT_WORKPANEL_MIN);

        model.set_work_panel_width(2000.0);
        assert_eq!(model.work_panel_width(), ceiling);

        model.set_work_panel_width(f32::NAN);
        assert_eq!(model.work_panel_width(), ceiling);

        model.reset_work_panel_width();
        assert_eq!(model.work_panel_width(), LAYOUT_WORKPANEL_DEFAULT);
    }

    #[test]
    fn session_team_character_distinguishes_workspaces_and_bot_teams_sessions() {
        use crate::model::shell::{Agent, AgentState, HostGroup, HostReach, WorkspaceRow};
        use massorca_protocol::methods::teams::{
            MissionStatus, MissionTask, MissionTaskQueueState, MonitorState, SwarmCharacter,
            SwarmWorker, SwarmWorkerStatus, TeamLaneQueue, TeamMission, TeamSwarmConfig,
            TeamSwarmState, TeamSystemRole,
        };

        let mut teams = SampleTeamsSource.teams();
        let team_id = teams.teams()[0].id;
        let mut team = teams.teams()[0].clone();
        team.swarm = Some(TeamSwarmState {
            team_id: "team-1".into(),
            config: TeamSwarmConfig {
                team_id: "team-1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: vec![
                TeamSystemRole {
                    id: "team-1:coordinator".into(),
                    team_id: "team-1".into(),
                    role: SystemRoleKind::Coordinator,
                    character: SwarmCharacter::Triangle,
                    kind: "claude".into(),
                    model: None,
                    effort: None,
                    enabled: true,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
                TeamSystemRole {
                    id: "team-1:monitor".into(),
                    team_id: "team-1".into(),
                    role: SystemRoleKind::Monitor,
                    character: SwarmCharacter::Diamond,
                    kind: "claude".into(),
                    model: None,
                    effort: None,
                    enabled: true,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
            ],
            monitor_state: MonitorState::Awake,
            missions: vec![TeamMission {
                id: "m1".into(),
                team_id: "team-1".into(),
                room_message_id: None,
                title: "Build".into(),
                goal: "Build it".into(),
                status: MissionStatus::Active,
                coordinator_session_id: Some("s-coord".into()),
                monitor_state: MonitorState::Awake,
                monitor_last_check_at_ms: None,
                tasks: vec![MissionTask {
                    id: "mt1".into(),
                    mission_id: "m1".into(),
                    team_id: "team-1".into(),
                    task_id: None,
                    bot_id: None,
                    bot_name: None,
                    worker_id: Some("w-imp".into()),
                    worker_name: Some("implementer".into()),
                    worker_character: Some(SwarmCharacter::Blob),
                    session_id: Some("s-worker".into()),
                    role: "Implementer".into(),
                    brief: "@project fix bug".into(),
                    read_only: false,
                    queue_state: MissionTaskQueueState::Running,
                    queue_position: 1,
                    workspace_id: None,
                    branch: None,
                    bring_back: None,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                }],
                workers: Vec::new(),
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            active_workers: vec![SwarmWorker {
                id: "w-imp".into(),
                team_id: "team-1".into(),
                mission_id: "m1".into(),
                name: "implementer".into(),
                role: "Implementer".into(),
                brief: "@project fix bug".into(),
                character: SwarmCharacter::Blob,
                kind: "claude".into(),
                model: None,
                effort: None,
                read_only: false,
                status: SwarmWorkerStatus::Running,
                task_id: None,
                session_id: Some("s-worker".into()),
                workspace_id: None,
                branch: None,
                bring_back: None,
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 1,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: Vec::new(),
        });
        teams = TeamsState::connected(teams.hosts().to_vec(), vec![team]);
        teams.select(team_id);

        let make_session = |id: &str, title: &str, ws_id: &str, path: &str| SessionRow {
            id: id.into(),
            title: title.into(),
            agent: Agent::Claude,
            state: AgentState::Running,
            workspace_id: ws_id.into(),
            terminal_id: None,
            branch: None,
            path: Some(path.into()),
            place: None,
            own_worktree: false,
            can_bring_back: false,
            unread: false,
            archived: false,
            last_activity_ms: None,
            agent_name: "Claude".into(),
            model_label: None,
            preview: None,
            children: Vec::new(),
        };

        let mut snapshot = SampleDataSource.snapshot();
        snapshot.projects.push(ProjectGroup {
            id: "pt".into(),
            name: "Bot teams".into(),
            icon: crate::model::project_icon::ProjectGlyph::Folder,
            owner: None,
            plain_folder: true,
            hosts: vec![HostGroup {
                name: "This PC".into(),
                reach: HostReach::Connected,
                workspaces: vec![WorkspaceRow {
                    id: "wt".into(),
                    name: "team-1".into(),
                    branch: None,
                    usage_slot: 1,
                    archived: false,
                    pinned: false,
                }],
                sessions: vec![
                    make_session(
                        "s-coord",
                        "Coordinator classifying Conference room request",
                        "wt",
                        "/ws/bot-teams/team-1",
                    ),
                    make_session(
                        "s-route",
                        "Routing a Conference room request",
                        "wt",
                        "/ws/bot-teams/team-1",
                    ),
                    make_session("s-mon", "Monitor", "wt", "/ws/bot-teams/team-1"),
                    make_session(
                        "s-bot",
                        "Magic link sign-in for oppm",
                        "wt",
                        "/ws/bot-teams/team-1",
                    ),
                    make_session(
                        "s-reply",
                        "Bruno replies in the Conference room",
                        "wt",
                        "/ws/bot-teams/team-1",
                    ),
                    make_session(
                        "s-worker",
                        "[Implementer] @project fix bug",
                        "wt",
                        "/ws/bot-teams/team-1",
                    ),
                ],
                placeholders: Vec::new(),
            }],
        });

        let mut model = ShellModel::new(snapshot, 1440.0);
        model.set_teams(teams);

        assert_eq!(model.session_team_character("s1"), None);
        assert_eq!(
            model.session_team_character("s-coord"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Triangle,
                label: "Coordinator".into(),
            })
        );
        assert_eq!(
            model.session_team_character("s-route"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Triangle,
                label: "Coordinator".into(),
            })
        );
        assert_eq!(
            model.session_team_character("s-mon"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Diamond,
                label: "Monitor".into(),
            })
        );
        assert_eq!(
            model.session_team_character("s-bot"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Square,
                label: "Mara".into(),
            })
        );
        assert_eq!(
            model.session_team_character("s-reply"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Circle,
                label: "Bruno".into(),
            })
        );
        assert_eq!(
            model.session_team_character("s-worker"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Blob,
                label: "implementer".into(),
            })
        );
    }

    #[test]
    fn shared_workspace_and_branch_keep_manual_session_and_child_as_agent_icon() {
        use crate::model::shell::{Agent, AgentState, HostGroup, HostReach, WorkspaceRow};
        use crate::model::teams::{Column, Task, TaskId, TaskSwarmInfo};
        use massorca_protocol::methods::teams::{
            MissionStatus, MissionTask, MissionTaskQueueState, MonitorState, SwarmCharacter,
            TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState,
        };

        let mut teams = SampleTeamsSource.teams();
        let team_id = teams.teams()[0].id;
        let mut team = teams.teams()[0].clone();
        team.tasks.push(Task {
            id: TaskId(99),
            title: "Bot Teams swarm task".into(),
            column: Column::Running,
            bot: None,
            time: None,
            reach: HostReach::Connected,
            note: None,
            session_id: Some("s-bot-task".into()),
            swarm: Some(TaskSwarmInfo {
                mission_task_id: "mt-shared".into(),
                mission_id: "m-shared".into(),
                role: "Backend".into(),
                read_only: false,
                worker_id: Some("w-shared".into()),
                worker_name: Some("Bruno".into()),
                worker_character: Some(TeamCharacter::Circle),
                worker_status: None,
                session_id: Some("s-bot-task".into()),
                queue_state: MissionTaskQueueState::Running,
                queue_position: 1,
                branch: Some("main".into()),
                bring_back: None,
            }),
        });
        team.swarm = Some(TeamSwarmState {
            team_id: "team-1".into(),
            config: TeamSwarmConfig {
                team_id: "team-1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: Vec::new(),
            monitor_state: MonitorState::Awake,
            missions: vec![TeamMission {
                id: "m-shared".into(),
                team_id: "team-1".into(),
                room_message_id: None,
                title: "Shared mission".into(),
                goal: "Work in shared workspace".into(),
                status: MissionStatus::Active,
                coordinator_session_id: None,
                monitor_state: MonitorState::Awake,
                monitor_last_check_at_ms: None,
                tasks: vec![MissionTask {
                    id: "mt-shared".into(),
                    mission_id: "m-shared".into(),
                    team_id: "team-1".into(),
                    task_id: Some("k-shared".into()),
                    bot_id: Some("b2".into()),
                    bot_name: Some("Bruno".into()),
                    worker_id: None,
                    worker_name: None,
                    worker_character: Some(SwarmCharacter::Circle),
                    session_id: Some("s-mission-task".into()),
                    role: "Backend".into(),
                    brief: "Fix API".into(),
                    read_only: false,
                    queue_state: MissionTaskQueueState::Running,
                    queue_position: 1,
                    workspace_id: Some("w-shared".into()),
                    branch: Some("main".into()),
                    bring_back: None,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                }],
                workers: Vec::new(),
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            active_workers: Vec::new(),
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 0,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: Vec::new(),
        });
        teams = TeamsState::connected(teams.hosts().to_vec(), vec![team]);
        teams.select(team_id);

        let make_session = |id: &str, title: &str, children: Vec<SessionRow>| SessionRow {
            id: id.into(),
            title: title.into(),
            agent: Agent::Claude,
            state: AgentState::Running,
            workspace_id: "w-shared".into(),
            terminal_id: None,
            branch: Some("main".into()),
            path: Some("/ws/alpha".into()),
            place: None,
            own_worktree: false,
            can_bring_back: false,
            unread: false,
            archived: false,
            last_activity_ms: None,
            agent_name: "Claude".into(),
            model_label: None,
            preview: None,
            children,
        };

        let mut snapshot = SampleDataSource.snapshot();
        snapshot.projects.push(ProjectGroup {
            id: "p-shared".into(),
            name: "alpha".into(),
            icon: crate::model::project_icon::ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![HostGroup {
                name: "This PC".into(),
                reach: HostReach::Connected,
                workspaces: vec![WorkspaceRow {
                    id: "w-shared".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    usage_slot: 1,
                    archived: false,
                    pinned: false,
                }],
                sessions: vec![
                    make_session("s-bot-task", "Bot Teams task with new title", Vec::new()),
                    make_session("s-mission-task", "Mission task session", Vec::new()),
                    make_session(
                        "s-manual-claude",
                        "explora-el-proyecto...",
                        vec![make_session(
                            "s-manual-child",
                            "Read-only research child",
                            Vec::new(),
                        )],
                    ),
                ],
                placeholders: Vec::new(),
            }],
        });

        let mut model = ShellModel::new(snapshot, 1440.0);
        model.set_teams(teams);

        assert_eq!(
            model.session_team_character("s-bot-task"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Circle,
                label: "Bruno".into(),
            })
        );
        assert_eq!(
            model.session_team_character("s-mission-task"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Circle,
                label: "Backend".into(),
            })
        );
        assert_eq!(model.session_team_character("s-manual-claude"), None);
        assert_eq!(model.session_team_character("s-manual-child"), None);
    }

    #[test]
    fn resizing_from_narrow_to_wide_clears_overlay_across_work_panel_close_and_session_switch() {
        let mut model = shell(1200.0);
        model.show_region(Region::WorkPanel);
        model.show_region(Region::SessionSummary);
        assert_eq!(model.placement(Region::WorkPanel), Placement::Inline);
        assert_eq!(model.overlay(), Some(Region::SessionSummary));
        assert!(model.has_overlay());

        model.set_window_width(1600.0);
        assert_eq!(model.overlay(), None);
        assert!(!model.has_overlay());
        assert_eq!(model.placement(Region::SessionSummary), Placement::Inline);
        assert!(model.region_visible(Region::SessionSummary));

        model.toggle_region(Region::WorkPanel);
        assert!(!model.region_visible(Region::WorkPanel));
        assert_eq!(model.overlay(), None);

        model.open_session("s1a");
        assert_eq!(model.overlay(), None);
        assert!(model.region_visible(Region::SessionSummary));
        assert_eq!(model.inline_regions(), vec![Region::SessionSummary]);
    }

    #[test]
    fn sidebar_overlay_clears_when_widening_past_threshold() {
        let mut model = shell(900.0);
        model.toggle_sidebar();
        assert!(model.sidebar_overlay());
        assert!(!model.sidebar_inline());
        assert!(model.has_overlay());

        model.set_window_width(1200.0);
        assert!(!model.sidebar_overlay());
        assert!(model.sidebar_inline());
        assert_eq!(model.overlay(), None);
        assert!(!model.has_overlay());
    }

    #[test]
    fn hidden_or_disabled_overlays_do_not_report_has_overlay_for_escape() {
        let mut model = shell(1200.0);
        model.show_region(Region::SessionSummary);
        assert!(model.has_overlay());

        // Full pages hide all regions, so Escape must not be swallowed by an invisible overlay.
        model.open_page(Page::Settings);
        assert_eq!(model.overlay(), None);
        assert!(!model.has_overlay());

        model.go_back();
        assert!(model.has_overlay());

        // Bot Teams hides Workspaces-only regions.
        model.press_mode_switch();
        assert_eq!(model.overlay(), None);
        assert!(!model.has_overlay());

        model.press_mode_switch();
        assert!(model.has_overlay());

        // Disabling session summary clears the active SessionSummary overlay.
        model.set_session_summary_offered(false);
        assert_eq!(model.overlay(), None);
        assert!(!model.has_overlay());
        assert_eq!(model.regions().overlay(), None);
    }

    #[test]
    fn session_summary_is_gated_on_session_canvas_and_work_panel_collapses_on_create() {
        let mut snapshot = SampleDataSource.snapshot();
        snapshot.session_title = None;
        snapshot.active_session = None;
        let mut model = ShellModel::new(snapshot, 1600.0);
        assert_eq!(model.canvas(), Canvas::Home(Mode::Workspaces));

        model.restore_open_regions(vec![
            Region::SessionSummary,
            Region::WorkPanel,
            Region::Sidebar,
        ]);
        assert!(
            !model.region_visible(Region::SessionSummary),
            "SessionSummary stays hidden on + Create even when ui-state had it open"
        );
        assert!(
            !model.region_visible(Region::WorkPanel),
            "WorkPanel collapses by default when starting on + Create"
        );
        assert!(model.region_visible(Region::Sidebar));

        // WorkPanel remains openable on demand in + Create.
        model.toggle_region(Region::WorkPanel);
        assert!(model.region_visible(Region::WorkPanel));

        // Workspace start page also gates SessionSummary out.
        model.open_workspace("w1");
        assert!(!model.region_visible(Region::SessionSummary));

        // Opening a session makes restored SessionSummary visible again.
        model.open_session("s1");
        assert!(matches!(model.canvas(), Canvas::Session(_)));
        assert!(model.region_visible(Region::SessionSummary));
    }
}
