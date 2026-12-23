//! The Work panel's terminal tabs as plain data (WorkPanelTabs.md, D-SH-17): the tabs a workspace's
//! strip lists, the tab selected in it, what closing a tab asks, and what a pane says about its
//! terminal. Free of GPUI, so the rules test without a window.

use std::collections::{BTreeMap, BTreeSet};

use massorca_protocol::methods::workspace_swarm::WorkspaceSwarmMissionStatus;

pub use super::browser_navigation::{
    BrowserTabModel, is_allowed_webview_navigation, navigation_url, popup_target_url,
    profile_data_store_id, site_security,
};
pub use super::browser_pane::{
    LogicalRect, PhysicalRect, ToastPlacement, WebViewVisibility, WebViewVisibilityInput,
    rects_overlap, resolve_webview_visibility, scale_rect_to_physical, toast_placement,
};
use super::editor_tab::EditorTabModel;
use super::terminals::{
    TerminalStatus, may_run, status_of, tab_title, unverifiable_text,
    workspace_terminals_with_pinned,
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

/// Metadata for an ephemeral side-question tab in a workspace's Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideQuestionTab {
    pub id: String,
    pub workspace_id: String,
    pub parent_session_id: String,
    pub title: String,
    pub loading: bool,
}

/// Metadata for a Workspace `/massorca:swarm` panel tab shown in the Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwarmTab {
    pub mission_id: String,
    pub workspace_id: String,
    pub coordinator_session_id: String,
    pub title: String,
    pub active: bool,
}

/// Metadata for a Teamwork Run (`teamwork/1`) panel tab shown in the Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamworkTab {
    pub run_id: String,
    pub workspace_id: String,
    pub title: String,
    pub phase: String,
    pub pending_gates: usize,
    pub active: bool,
}

/// Identifies a tab in the Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkTabId {
    Terminal(String),
    Browser(String),
}

/// One tab in a workspace's Work panel strip: a terminal, browser, side question, Swarm panel, Teamwork Run, or file editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkStripTab {
    Terminal(TerminalTab),
    Browser(BrowserTabModel),
    SideQuestion(SideQuestionTab),
    Swarm(SwarmTab),
    Teamwork(TeamworkTab),
    File(EditorTabModel),
}

/// Which non-terminal tab overrides the terminal selection in a workspace's Work panel strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkPanelTabOverride {
    Browser(String),
    SideQuestion(String),
    Swarm(String),
    Teamwork(String),
    File(String),
}

/// Per-workspace override selecting an active browser, side-question, or swarm tab over the
/// workspace's terminal tab. When absent for a workspace, [`work_strip_with_all`] defers to the
/// terminal selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkPanelSelection {
    override_by_workspace: BTreeMap<String, WorkPanelTabOverride>,
}

/// Alias for [`WorkPanelSelection`], which tracks active Workspace Swarm and Side Question tab
/// overrides alongside terminal selection.
pub type WorkspaceSwarmSelection = WorkPanelSelection;

impl WorkPanelSelection {
    pub fn select_browser(&mut self, workspace: &str, tab_id: &str) {
        self.override_by_workspace.insert(
            workspace.to_owned(),
            WorkPanelTabOverride::Browser(tab_id.to_owned()),
        );
    }

    pub fn select_side_question(&mut self, workspace: &str, tab_id: &str) {
        self.override_by_workspace.insert(
            workspace.to_owned(),
            WorkPanelTabOverride::SideQuestion(tab_id.to_owned()),
        );
    }

    /// Selects the Workspace Swarm tab (`mission_id`) in `workspace`'s Work panel strip.
    pub fn select_swarm(&mut self, workspace: &str, mission_id: &str) {
        self.override_by_workspace.insert(
            workspace.to_owned(),
            WorkPanelTabOverride::Swarm(mission_id.to_owned()),
        );
    }

    /// Selects the Teamwork Run tab (`run_id`) in `workspace`'s Work panel strip.
    pub fn select_teamwork(&mut self, workspace: &str, run_id: &str) {
        self.override_by_workspace.insert(
            workspace.to_owned(),
            WorkPanelTabOverride::Teamwork(run_id.to_owned()),
        );
    }

    /// Selects an open file editor tab (`tab_id`) in `workspace`'s Work panel strip.
    pub fn select_file(&mut self, workspace: &str, tab_id: &str) {
        self.override_by_workspace.insert(
            workspace.to_owned(),
            WorkPanelTabOverride::File(tab_id.to_owned()),
        );
    }

    /// Clears any non-terminal tab override for `workspace`, returning selection to terminals.
    pub fn clear_workspace(&mut self, workspace: &str) {
        self.override_by_workspace.remove(workspace);
    }

    /// Drops any workspace override referencing a closed browser tab.
    pub fn forget_browser(&mut self, tab_id: &str) {
        self.override_by_workspace.retain(
            |_, selected| !matches!(selected, WorkPanelTabOverride::Browser(id) if id == tab_id),
        );
    }

    /// Drops any workspace override referencing a closed side-question tab.
    pub fn forget_side_question(&mut self, tab_id: &str) {
        self.override_by_workspace.retain(
            |_, selected| !matches!(selected, WorkPanelTabOverride::SideQuestion(id) if id == tab_id),
        );
    }

    /// Drops any workspace override referencing a closed or dismissed Swarm mission tab.
    pub fn forget_swarm(&mut self, mission_id: &str) {
        self.override_by_workspace.retain(
            |_, selected| !matches!(selected, WorkPanelTabOverride::Swarm(id) if id == mission_id),
        );
    }

    /// Drops any workspace override referencing a closed or dismissed Teamwork Run tab.
    pub fn forget_teamwork(&mut self, run_id: &str) {
        self.override_by_workspace.retain(
            |_, selected| !matches!(selected, WorkPanelTabOverride::Teamwork(id) if id == run_id),
        );
    }

    /// Drops any workspace override referencing a closed file editor tab.
    pub fn forget_file(&mut self, tab_id: &str) {
        self.override_by_workspace.retain(
            |_, selected| !matches!(selected, WorkPanelTabOverride::File(id) if id == tab_id),
        );
    }

    pub fn selected_browser(&self, workspace: &str) -> Option<&str> {
        match self.override_by_workspace.get(workspace) {
            Some(WorkPanelTabOverride::Browser(id)) => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn selected_side_question(&self, workspace: &str) -> Option<&str> {
        match self.override_by_workspace.get(workspace) {
            Some(WorkPanelTabOverride::SideQuestion(id)) => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn selected_swarm(&self, workspace: &str) -> Option<&str> {
        match self.override_by_workspace.get(workspace) {
            Some(WorkPanelTabOverride::Swarm(id)) => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn selected_teamwork(&self, workspace: &str) -> Option<&str> {
        match self.override_by_workspace.get(workspace) {
            Some(WorkPanelTabOverride::Teamwork(id)) => Some(id.as_str()),
            _ => None,
        }
    }
}

/// A workspace's combined Work panel strip: terminals, then browsers, then side-question tabs, then Swarm tabs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkStrip {
    pub tabs: Vec<WorkStripTab>,
    pub selected: Option<usize>,
}

/// Builds the [`SwarmTab`] entries visible in `workspace`'s Work panel strip from `state.workspace_swarms`.
/// Lists missions for `active_session_id` plus any active missions in `workspace`, keeping `Closed`
/// missions visible until locally dismissed via `dismissed_missions`, and sorting active missions first.
pub fn workspace_swarm_tabs(
    state: &StoreState,
    workspace: &str,
    active_session_id: Option<&str>,
    dismissed_missions: &BTreeSet<String>,
) -> Vec<SwarmTab> {
    let mut tabs: Vec<(bool, i64, SwarmTab)> = state
        .workspace_swarms
        .values()
        .filter(|snapshot| {
            snapshot.mission.workspace_id == workspace
                && !dismissed_missions.contains(&snapshot.mission.id)
                && (snapshot.mission.status == WorkspaceSwarmMissionStatus::Active
                    || active_session_id
                        .is_some_and(|sid| sid == snapshot.mission.coordinator_session_id))
        })
        .map(|snapshot| {
            let active = snapshot.mission.status == WorkspaceSwarmMissionStatus::Active;
            let title = if snapshot.mission.title.trim().is_empty() {
                "Swarm".to_owned()
            } else {
                snapshot.mission.title.clone()
            };
            (
                active,
                snapshot.mission.created_at_ms,
                SwarmTab {
                    mission_id: snapshot.mission.id.clone(),
                    workspace_id: snapshot.mission.workspace_id.clone(),
                    coordinator_session_id: snapshot.mission.coordinator_session_id.clone(),
                    title,
                    active,
                },
            )
        })
        .collect();
    tabs.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.mission_id.cmp(&b.2.mission_id))
    });
    tabs.into_iter().map(|(_, _, tab)| tab).collect()
}

/// Builds the [`TeamworkTab`] entries visible in `workspace`'s Work panel strip from
/// `state.teamwork_runs`, matching any of:
/// - `base_workspace_id == Some(workspace)`,
/// - `active_session_id` matching `origin_session_id` or an orchestrator dispatch of the run, or
/// - `selected_run_id` matching the run's ID (explicitly selected tab override for `workspace`),
///
/// excluding locally dismissed runs, and sorting runs with pending gates first, then active runs,
/// then newest `created_at_ms` first.
pub fn workspace_teamwork_tabs(
    state: &StoreState,
    workspace: &str,
    active_session_id: Option<&str>,
    selected_run_id: Option<&str>,
    dismissed_runs: &BTreeSet<String>,
) -> Vec<TeamworkTab> {
    let mut runs: Vec<&crate::service::TeamworkSnapshot> = state
        .teamwork_runs
        .values()
        .filter(|snapshot| {
            !dismissed_runs.contains(&snapshot.run.id)
                && (snapshot.run.base_workspace_id.as_deref() == Some(workspace)
                    || active_session_id.is_some_and(|sid| snapshot.belongs_to_session(sid))
                    || selected_run_id == Some(snapshot.run.id.as_str()))
        })
        .collect();
    runs.sort_by(|a, b| {
        (b.pending_gates_count() > 0)
            .cmp(&(a.pending_gates_count() > 0))
            .then_with(|| b.is_active().cmp(&a.is_active()))
            .then_with(|| b.run.created_at_ms.cmp(&a.run.created_at_ms))
            .then_with(|| a.run.id.cmp(&b.run.id))
    });
    runs.into_iter()
        .map(|snapshot| {
            let title = if snapshot.run.title.trim().is_empty() {
                "Teamwork".to_owned()
            } else {
                snapshot.run.title.clone()
            };
            TeamworkTab {
                run_id: snapshot.run.id.clone(),
                workspace_id: workspace.to_owned(),
                title,
                phase: snapshot.run.phase.unwrap_or_default().as_str().to_owned(),
                pending_gates: snapshot.pending_gates_count(),
                active: snapshot.is_active(),
            }
        })
        .collect()
}

/// Returns why a Teamwork Work panel tab cannot be closed manually yet, or `None` when it can be closed.
pub fn teamwork_tab_close_reason(active: bool, pending_gates: usize) -> Option<String> {
    match (active, pending_gates) {
        (false, 0) => None,
        (true, 0) => Some("Cannot close while this Teamwork run is still active.".to_owned()),
        (false, 1) => {
            Some("Cannot close while 1 pending Decision Gate requires review.".to_owned())
        }
        (false, n) => Some(format!(
            "Cannot close while {n} pending Decision Gates require review."
        )),
        (true, 1) => Some(
            "Cannot close while this Teamwork run is active and 1 pending Decision Gate requires review."
                .to_owned(),
        ),
        (true, n) => Some(format!(
            "Cannot close while this Teamwork run is active and {n} pending Decision Gates require review."
        )),
    }
}

/// Combines a workspace's terminal tabs and ephemeral side-question tabs into one ordered strip.
pub fn work_strip(
    terminals: &TerminalStrip,
    side_questions: &[SideQuestionTab],
    workspace: &str,
    selection: &WorkPanelSelection,
) -> WorkStrip {
    work_strip_with_all(terminals, &[], side_questions, &[], workspace, selection)
}

/// Combines a workspace's terminal tabs, ephemeral side-question tabs, and Workspace Swarm tabs
/// into one ordered strip.
pub fn work_strip_with_swarm(
    terminals: &TerminalStrip,
    side_questions: &[SideQuestionTab],
    swarms: &[SwarmTab],
    workspace: &str,
    selection: &WorkPanelSelection,
) -> WorkStrip {
    work_strip_with_all(terminals, &[], side_questions, swarms, workspace, selection)
}

/// Combines a workspace's terminal, browser, ephemeral side-question, and Workspace Swarm tabs
/// into one ordered strip.
pub fn work_strip_with_all(
    terminals: &TerminalStrip,
    browsers: &[BrowserTabModel],
    side_questions: &[SideQuestionTab],
    swarms: &[SwarmTab],
    workspace: &str,
    selection: &WorkPanelSelection,
) -> WorkStrip {
    work_strip_with_files(
        terminals,
        browsers,
        side_questions,
        swarms,
        &[],
        workspace,
        selection,
    )
}

/// Combines a workspace's terminal, browser, ephemeral side-question, Workspace Swarm, and file
/// editor tabs into one ordered strip.
pub fn work_strip_with_files(
    terminals: &TerminalStrip,
    browsers: &[BrowserTabModel],
    side_questions: &[SideQuestionTab],
    swarms: &[SwarmTab],
    files: &[EditorTabModel],
    workspace: &str,
    selection: &WorkPanelSelection,
) -> WorkStrip {
    work_strip_with_teamwork(
        terminals,
        browsers,
        side_questions,
        swarms,
        &[],
        files,
        workspace,
        selection,
    )
}

/// Combines a workspace's terminal, browser, ephemeral side-question, Workspace Swarm, Teamwork Run,
/// and file editor tabs into one ordered strip.
#[expect(
    clippy::too_many_arguments,
    reason = "strip composition takes each Work panel tab family slice explicitly"
)]
pub fn work_strip_with_teamwork(
    terminals: &TerminalStrip,
    browsers: &[BrowserTabModel],
    side_questions: &[SideQuestionTab],
    swarms: &[SwarmTab],
    teamwork: &[TeamworkTab],
    files: &[EditorTabModel],
    workspace: &str,
    selection: &WorkPanelSelection,
) -> WorkStrip {
    let mut tabs: Vec<WorkStripTab> = terminals
        .tabs
        .iter()
        .cloned()
        .map(WorkStripTab::Terminal)
        .collect();
    tabs.extend(browsers.iter().cloned().map(WorkStripTab::Browser));
    tabs.extend(
        side_questions
            .iter()
            .filter(|tab| tab.workspace_id == workspace)
            .cloned()
            .map(WorkStripTab::SideQuestion),
    );
    tabs.extend(
        swarms
            .iter()
            .filter(|tab| tab.workspace_id == workspace)
            .cloned()
            .map(WorkStripTab::Swarm),
    );
    tabs.extend(
        teamwork
            .iter()
            .filter(|tab| tab.workspace_id == workspace)
            .cloned()
            .map(WorkStripTab::Teamwork),
    );
    tabs.extend(
        files
            .iter()
            .filter(|tab| tab.workspace_id == workspace)
            .cloned()
            .map(WorkStripTab::File),
    );
    let chosen_override = match selection.override_by_workspace.get(workspace) {
        Some(WorkPanelTabOverride::Browser(id)) => tabs.iter().position(|tab| match tab {
            WorkStripTab::Browser(browser) => browser.id == *id,
            _ => false,
        }),
        Some(WorkPanelTabOverride::SideQuestion(id)) => tabs.iter().position(|tab| match tab {
            WorkStripTab::SideQuestion(sq) => sq.id == *id,
            _ => false,
        }),
        Some(WorkPanelTabOverride::Swarm(mission_id)) => tabs.iter().position(|tab| match tab {
            WorkStripTab::Swarm(sw) => sw.mission_id == *mission_id,
            _ => false,
        }),
        Some(WorkPanelTabOverride::Teamwork(run_id)) => tabs.iter().position(|tab| match tab {
            WorkStripTab::Teamwork(tw) => tw.run_id == *run_id,
            _ => false,
        }),
        Some(WorkPanelTabOverride::File(tab_id)) => tabs.iter().position(|tab| match tab {
            WorkStripTab::File(file) => file.tab_id == *tab_id,
            _ => false,
        }),
        None => None,
    };
    let selected = chosen_override
        .or_else(|| terminals.selected.filter(|&index| index < tabs.len()))
        .or((!tabs.is_empty()).then_some(0));
    WorkStrip { tabs, selected }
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

/// The strip of `workspace`, from the terminals the store holds.
pub fn terminal_strip(
    state: &StoreState,
    workspace: &str,
    selection: &TerminalSelection,
) -> TerminalStrip {
    let empty = BTreeSet::new();
    terminal_strip_with_pinned(state, workspace, selection, &empty)
}

/// The strip of `workspace`, including any agent-run terminals explicitly pinned by the user.
pub fn terminal_strip_with_pinned(
    state: &StoreState,
    workspace: &str,
    selection: &TerminalSelection,
    pinned: &BTreeSet<String>,
) -> TerminalStrip {
    let tabs: Vec<TerminalTab> = workspace_terminals_with_pinned(state, workspace, pinned)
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
    fn a_strip_hides_agent_run_terminals_unless_explicitly_pinned() {
        let mut session = crate::service::fixtures::agent("s1", "w1", 10);
        session.terminal_id = Some("t-agent".to_owned());
        let state = StoreState {
            agents: vec![session],
            terminals: vec![
                terminal("t-plain", "w1", TerminalState::Live),
                terminal("t-agent", "w1", TerminalState::Live),
            ],
            ..StoreState::default()
        };

        let unpinned = terminal_strip(&state, "w1", &TerminalSelection::default());
        let unpinned_ids: Vec<&str> = unpinned.tabs.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(unpinned_ids, vec!["t-plain"]);

        let pinned = BTreeSet::from(["t-agent".to_owned()]);
        let with_pinned =
            terminal_strip_with_pinned(&state, "w1", &TerminalSelection::default(), &pinned);
        let pinned_ids: Vec<&str> = with_pinned.tabs.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(pinned_ids, vec!["t-plain", "t-agent"]);
    }

    fn side_q(id: &str, workspace: &str) -> SideQuestionTab {
        SideQuestionTab {
            id: id.to_owned(),
            workspace_id: workspace.to_owned(),
            parent_session_id: "s1".to_owned(),
            title: "Side question".to_owned(),
            loading: false,
        }
    }

    #[test]
    fn work_strip_coexists_terminals_and_side_questions_per_workspace() {
        let terminals = terminal_strip(&two_in_w1(), "w1", &TerminalSelection::default());
        let side_questions = vec![side_q("sq-1", "w1"), side_q("sq-2", "w2")];
        let mut selection = WorkPanelSelection::default();

        // Without side-question override, terminal selection remains active.
        let initial = work_strip(&terminals, &side_questions, "w1", &selection);
        assert_eq!(initial.tabs.len(), 3);
        assert_eq!(initial.selected, Some(0));
        assert!(matches!(initial.tabs[2], WorkStripTab::SideQuestion(ref sq) if sq.id == "sq-1"));

        // Selecting the side question activates it without losing terminal tabs.
        selection.select_side_question("w1", "sq-1");
        let on_sq = work_strip(&terminals, &side_questions, "w1", &selection);
        assert_eq!(on_sq.selected, Some(2));

        // Switching back to a terminal clears the override cleanly.
        selection.clear_workspace("w1");
        let back_to_term = work_strip(&terminals, &side_questions, "w1", &selection);
        assert_eq!(back_to_term.selected, Some(0));

        // Closing the active side question falls back to the selected terminal tab.
        selection.select_side_question("w1", "sq-1");
        selection.forget_side_question("sq-1");
        let after_close = work_strip(&terminals, &[], "w1", &selection);
        assert_eq!(after_close.tabs.len(), 2);
        assert_eq!(after_close.selected, Some(0));

        // Workspace without terminals still selects its side question tab.
        let only_sq = work_strip(
            &TerminalStrip::default(),
            &side_questions,
            "w2",
            &WorkPanelSelection::default(),
        );
        assert_eq!(only_sq.tabs.len(), 1);
        assert_eq!(only_sq.selected, Some(0));
        assert!(matches!(only_sq.tabs[0], WorkStripTab::SideQuestion(ref sq) if sq.id == "sq-2"));
    }

    fn swarm_snapshot(
        mission_id: &str,
        workspace_id: &str,
        coordinator_session_id: &str,
        title: &str,
        status: WorkspaceSwarmMissionStatus,
        created_at_ms: i64,
    ) -> massorca_protocol::methods::workspace_swarm::WorkspaceSwarmSnapshot {
        use massorca_protocol::methods::workspace_swarm::{
            WorkspaceSwarmMission, WorkspaceSwarmSnapshot,
        };
        WorkspaceSwarmSnapshot {
            mission: WorkspaceSwarmMission {
                id: mission_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                coordinator_session_id: coordinator_session_id.to_owned(),
                title: title.to_owned(),
                goal: "Coordinate work".to_owned(),
                status,
                created_at_ms,
                updated_at_ms: created_at_ms,
                closed_at_ms: None,
            },
            members: Vec::new(),
            messages: Vec::new(),
            head_seq: 0,
            threads: Vec::new(),
            tasks: Vec::new(),
        }
    }

    #[test]
    fn work_strip_with_swarm_orders_and_switches_between_terminal_side_question_and_swarm() {
        let terminals = terminal_strip(&two_in_w1(), "w1", &TerminalSelection::default());
        let side_questions = vec![side_q("sq-1", "w1")];
        let swarms = vec![SwarmTab {
            mission_id: "m1".to_owned(),
            workspace_id: "w1".to_owned(),
            coordinator_session_id: "s1".to_owned(),
            title: "Auth Swarm".to_owned(),
            active: true,
        }];
        let mut selection = WorkspaceSwarmSelection::default();

        // Ordering: Terminal(t1, t3), SideQuestion(sq-1), Swarm(m1).
        let initial = work_strip_with_swarm(&terminals, &side_questions, &swarms, "w1", &selection);
        assert_eq!(initial.tabs.len(), 4);
        assert_eq!(initial.selected, Some(0));
        assert!(matches!(initial.tabs[2], WorkStripTab::SideQuestion(_)));
        assert!(
            matches!(initial.tabs[3], WorkStripTab::Swarm(ref sw) if sw.mission_id == "m1" && sw.active)
        );

        // Selecting Swarm switches to index 3.
        selection.select_swarm("w1", "m1");
        assert_eq!(selection.selected_swarm("w1"), Some("m1"));
        assert_eq!(selection.selected_side_question("w1"), None);
        let on_swarm =
            work_strip_with_swarm(&terminals, &side_questions, &swarms, "w1", &selection);
        assert_eq!(on_swarm.selected, Some(3));

        // Switching to SideQuestion replaces Swarm override cleanly.
        selection.select_side_question("w1", "sq-1");
        assert_eq!(selection.selected_swarm("w1"), None);
        let on_sq = work_strip_with_swarm(&terminals, &side_questions, &swarms, "w1", &selection);
        assert_eq!(on_sq.selected, Some(2));

        // Switching back to Terminal clears the override.
        selection.clear_workspace("w1");
        let on_term = work_strip_with_swarm(&terminals, &side_questions, &swarms, "w1", &selection);
        assert_eq!(on_term.selected, Some(0));

        // Forgetting Swarm falls back to terminal selection.
        selection.select_swarm("w1", "m1");
        selection.forget_swarm("m1");
        let after_forget =
            work_strip_with_swarm(&terminals, &side_questions, &[], "w1", &selection);
        assert_eq!(after_forget.tabs.len(), 3);
        assert_eq!(after_forget.selected, Some(0));

        // Workspace without terminals or side questions selects Swarm tab automatically.
        let swarm_only = work_strip_with_swarm(
            &TerminalStrip::default(),
            &[],
            &swarms,
            "w1",
            &WorkspaceSwarmSelection::default(),
        );
        assert_eq!(swarm_only.tabs.len(), 1);
        assert_eq!(swarm_only.selected, Some(0));
    }

    #[test]
    fn workspace_swarm_tabs_filters_by_workspace_status_session_and_dismissed() {
        let mut state = StoreState::default();
        state.workspace_swarms.insert(
            "s-active".to_owned(),
            swarm_snapshot(
                "m-active",
                "w1",
                "s-active",
                "Active mission",
                WorkspaceSwarmMissionStatus::Active,
                20,
            ),
        );
        state.workspace_swarms.insert(
            "s-done".to_owned(),
            swarm_snapshot(
                "m-done",
                "w1",
                "s-done",
                "",
                WorkspaceSwarmMissionStatus::Completed,
                10,
            ),
        );
        state.workspace_swarms.insert(
            "s-closed".to_owned(),
            swarm_snapshot(
                "m-closed",
                "w1",
                "s-closed",
                "Closed mission",
                WorkspaceSwarmMissionStatus::Closed,
                30,
            ),
        );
        state.workspace_swarms.insert(
            "s-other-ws".to_owned(),
            swarm_snapshot(
                "m-other",
                "w2",
                "s-other-ws",
                "Other workspace",
                WorkspaceSwarmMissionStatus::Active,
                40,
            ),
        );

        let empty_dismissed = BTreeSet::new();
        // Viewing s-done shows both the active mission in w1 and s-done's completed mission (default title "Swarm").
        let for_done = workspace_swarm_tabs(&state, "w1", Some("s-done"), &empty_dismissed);
        assert_eq!(for_done.len(), 2);
        assert_eq!(for_done[0].mission_id, "m-active");
        assert!(for_done[0].active);
        assert_eq!(for_done[1].mission_id, "m-done");
        assert_eq!(for_done[1].title, "Swarm");
        assert!(!for_done[1].active);

        // Viewing s-closed keeps both the active mission and the closed mission (active sorted first)
        // until the user explicitly dismisses the closed mission.
        let for_closed = workspace_swarm_tabs(&state, "w1", Some("s-closed"), &empty_dismissed);
        assert_eq!(for_closed.len(), 2);
        assert_eq!(for_closed[0].mission_id, "m-active");
        assert!(for_closed[0].active);
        assert_eq!(for_closed[1].mission_id, "m-closed");
        assert!(!for_closed[1].active);

        let after_closed_dismiss = workspace_swarm_tabs(
            &state,
            "w1",
            Some("s-closed"),
            &BTreeSet::from(["m-closed".to_owned()]),
        );
        assert_eq!(after_closed_dismiss.len(), 1);
        assert_eq!(after_closed_dismiss[0].mission_id, "m-active");

        // Viewing an unrelated session in w1 hides completed m-done and closed m-closed, keeping active m-active.
        let for_other = workspace_swarm_tabs(&state, "w1", Some("s-other"), &empty_dismissed);
        assert_eq!(for_other.len(), 1);
        assert_eq!(for_other[0].mission_id, "m-active");

        // Dismissed missions are excluded.
        let dismissed = BTreeSet::from(["m-active".to_owned()]);
        let after_dismiss = workspace_swarm_tabs(&state, "w1", Some("s-other"), &dismissed);
        assert!(after_dismiss.is_empty());
    }

    #[test]
    fn browser_tabs_join_the_strip_after_terminals_and_keep_selection() {
        let strip = terminal_strip(&two_in_w1(), "w1", &TerminalSelection::default());
        let browsers = vec![BrowserTabModel::new("b1")];
        let mut selection = WorkPanelSelection::default();
        selection.select_browser("w1", "b1");
        let combined = work_strip_with_all(&strip, &browsers, &[], &[], "w1", &selection);
        assert_eq!(combined.tabs.len(), 3);
        assert_eq!(combined.selected, Some(2));

        let mut missing = WorkPanelSelection::default();
        missing.select_browser("w1", "gone");
        let fallback = work_strip_with_all(&strip, &browsers, &[], &[], "w1", &missing);
        assert_eq!(fallback.selected, Some(0));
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
    fn work_strip_with_teamwork_filters_by_workspace_and_tracks_selection() {
        let terminals = terminal_strip(&two_in_w1(), "w1", &TerminalSelection::default());
        let teamwork = vec![
            TeamworkTab {
                run_id: "run-1".to_owned(),
                workspace_id: "w1".to_owned(),
                title: "Auth Rewrite".to_owned(),
                phase: "awaiting_plan_approval".to_owned(),
                pending_gates: 1,
                active: true,
            },
            TeamworkTab {
                run_id: "run-2".to_owned(),
                workspace_id: "w2".to_owned(),
                title: "Other Workspace".to_owned(),
                phase: "running".to_owned(),
                pending_gates: 0,
                active: true,
            },
        ];
        let mut selection = WorkPanelSelection::default();
        let initial =
            work_strip_with_teamwork(&terminals, &[], &[], &[], &teamwork, &[], "w1", &selection);
        assert_eq!(initial.tabs.len(), 3);
        assert!(matches!(
            initial.tabs[2],
            WorkStripTab::Teamwork(ref tw) if tw.run_id == "run-1" && tw.pending_gates == 1
        ));

        selection.select_teamwork("w1", "run-1");
        assert_eq!(selection.selected_teamwork("w1"), Some("run-1"));
        let selected =
            work_strip_with_teamwork(&terminals, &[], &[], &[], &teamwork, &[], "w1", &selection);
        assert_eq!(selected.selected, Some(2));

        selection.forget_teamwork("run-1");
        assert_eq!(selection.selected_teamwork("w1"), None);
    }

    #[test]
    fn workspace_teamwork_tabs_filters_by_workspace_and_dismissed_and_counts_pending_gates() {
        use massorca_protocol::methods::orchestration::{
            GateStatus, GateType, IntegrityMode, OrchestrationMode, OrchestrationRun, RunGate,
            RunPhase,
        };

        let mut state = StoreState::default();
        let make_snap = |id: &str, ws: &str, phase: RunPhase, pending_gate: bool| {
            crate::service::TeamworkSnapshot {
                run: OrchestrationRun {
                    id: id.to_owned(),
                    origin_session_id: None,
                    title: if id == "r-empty" {
                        String::new()
                    } else {
                        format!("Title {id}")
                    },
                    project_id: Some("p1".to_owned()),
                    base_workspace_id: Some(ws.to_owned()),
                    mode: Some(OrchestrationMode::Teamwork),
                    phase: Some(phase),
                    pause_reason: None,
                    integrity_mode: Some(IntegrityMode::Balanced),
                    integration_branch: None,
                    integration_workspace_id: None,
                    config: None,
                    created_at_ms: 100,
                },
                milestones: Vec::new(),
                tasks: Vec::new(),
                dispatches: Vec::new(),
                messages: Vec::new(),
                gates: if pending_gate {
                    vec![RunGate {
                        id: format!("gate-{id}"),
                        run_id: id.to_owned(),
                        milestone_id: None,
                        task_id: None,
                        gate_type: GateType::PlanApproval,
                        title: "Plan".to_owned(),
                        body: "Approve?".to_owned(),
                        options: Vec::new(),
                        status: GateStatus::Pending,
                        decision: None,
                        resolved_by: None,
                        created_at_ms: 101,
                        resolved_at_ms: None,
                    }]
                } else {
                    Vec::new()
                },
                artifacts: Vec::new(),
                unread_messages: 0,
            }
        };
        state.teamwork_runs.insert(
            "r-active".to_owned(),
            make_snap("r-active", "w1", RunPhase::Running, true),
        );
        state.teamwork_runs.insert(
            "r-empty".to_owned(),
            make_snap("r-empty", "w1", RunPhase::Completed, false),
        );
        let mut origin_snap = make_snap("r-other", "w2", RunPhase::Running, true);
        origin_snap.run.origin_session_id = Some("s-origin".to_owned());
        state
            .teamwork_runs
            .insert("r-other".to_owned(), origin_snap);

        assert_eq!(state.pending_teamwork_gates_count(), 2);

        let tabs = workspace_teamwork_tabs(&state, "w1", None, None, &BTreeSet::new());
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].run_id, "r-active");
        assert!(tabs[0].active);
        assert_eq!(tabs[0].pending_gates, 1);
        assert_eq!(tabs[1].run_id, "r-empty");
        assert_eq!(tabs[1].title, "Teamwork");
        assert!(!tabs[1].active);

        // When active_session_id matches origin_session_id, the run appears even if base_workspace_id differs.
        let with_origin =
            workspace_teamwork_tabs(&state, "w1", Some("s-origin"), None, &BTreeSet::new());
        assert_eq!(with_origin.len(), 3);
        assert!(with_origin.iter().any(|tab| tab.run_id == "r-other"));

        // When selected_run_id names a run from another workspace, it still appears in w1's strip
        // (unless dismissed) so reopening a closed cross-workspace tab from the composer pill works.
        let with_selected =
            workspace_teamwork_tabs(&state, "w1", None, Some("r-other"), &BTreeSet::new());
        assert_eq!(with_selected.len(), 3);
        assert!(with_selected.iter().any(|tab| tab.run_id == "r-other"));

        // Pending gates & active runs sort ahead of completed runs, and newer created_at_ms ranks first.
        let mut newer_run = make_snap("r-run2", "w2", RunPhase::AwaitingPlanApproval, true);
        newer_run.run.origin_session_id = Some("s-origin".to_owned());
        newer_run.run.created_at_ms = 500;
        state.teamwork_runs.insert("r-run2".to_owned(), newer_run);
        let sorted =
            workspace_teamwork_tabs(&state, "w1", Some("s-origin"), None, &BTreeSet::new());
        assert_eq!(sorted[0].run_id, "r-run2");

        let dismissed = BTreeSet::from(["r-active".to_owned()]);
        let after = workspace_teamwork_tabs(&state, "w1", None, None, &dismissed);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].run_id, "r-empty");
    }

    #[test]
    fn teamwork_tab_close_reason_blocks_active_runs_and_pending_gates() {
        assert_eq!(teamwork_tab_close_reason(false, 0), None);
        assert!(
            teamwork_tab_close_reason(true, 0)
                .as_deref()
                .is_some_and(|reason| reason.contains("active"))
        );
        assert!(
            teamwork_tab_close_reason(false, 1)
                .as_deref()
                .is_some_and(|reason| reason.contains("1 pending Decision Gate"))
        );
        assert!(
            teamwork_tab_close_reason(false, 2)
                .as_deref()
                .is_some_and(|reason| reason.contains("2 pending Decision Gates"))
        );
        assert!(
            teamwork_tab_close_reason(true, 1)
                .as_deref()
                .is_some_and(|reason| reason.contains("active") && reason.contains("1 pending"))
        );
    }
}
