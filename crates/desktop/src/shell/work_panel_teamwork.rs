//! Teamwork Mode panel rendered inside the Work panel, aligned with `"Teamwork Panel Preview"`:
//! - Single compact header bar (`Overview | Agents | Milestones | Inbox | Artifacts` Pill
//!   `SegmentedControl` + Phase `Badge` + compact icon-only Pause/Resume & Cancel with inline
//!   danger confirmation banner).
//! - Overview: pinned warning-tinted pending Gate cards, single-header scrollable & drag-resizable
//!   Goal card, dedicated Running card, collapsible Tasks done summary card (zero duplication with
//!   Running), and Milestones & Waves cards whose agent pills open the embedded Inspect Drawer.
//! - Agents: Orchestrator chain (with compact Rotate action on active orchestrator) + Subagents
//!   list + embedded read-only Inspect Drawer (`TranscriptView` for chat sessions or terminal info).
//! - Milestones: detailed milestone & wave cards with goals, checkpoints, and `owned_paths`.
//! - Inbox: `@mention`-highlighted message feed + compact bottom recipient-cycle composer.
//! - Artifacts: vertical selector card + viewer with rendered Markdown preview / raw toggle.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use gpui::{
    AnyElement, App, ClickEvent, Context, CursorStyle, DragMoveEvent, EmptyView, FontWeight,
    HighlightStyle, Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Styled, StyledText, WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::orchestration::{
    ArtifactKind, DispatchStatus, GateResolveParams, GateStatus, GateType, IntegrityMode,
    MessageKind, MessageSendParams, MilestoneStatus, OrchestrationRole, PauseReason, RotateParams,
    RunArtifact, RunDispatch, RunGate, RunMessage, RunMilestone, RunPhase, RunPhaseParams,
    RunSelector, RunTask, RunTaskStatus,
};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind as UiAgentKind};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::icon_button::{IconButton, IconButtonVariant};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use massorca_ui::components::text_field::TextField;
use massorca_ui::components::transcript::TranscriptView;
use massorca_ui::tokens::{
    RADIUS_2XL, RADIUS_FULL, RADIUS_MD, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

use super::Shell;
use super::rail::agent_kind;
use super::transcript_rows::transcript_rows_for_activity;
use crate::model::agent_sessions::agent_of_kind;
use crate::model::regions::Region;
use crate::model::work_panel::{TeamworkTab, teamwork_tab_close_reason, workspace_teamwork_tabs};
use crate::service::{StoreState, TeamworkSnapshot};

const GOAL_BODY_DEFAULT_HEIGHT: f32 = 96.0;
const GOAL_BODY_MIN_HEIGHT: f32 = 56.0;
const GOAL_BODY_MAX_HEIGHT: f32 = 480.0;
const PROGRESS_TRACK_WIDTH: f32 = 56.0;
const INBOX_RECIPIENTS: [&str; 4] = ["@role:orchestrator", "@all", "@role:worker", "@idle"];

#[derive(Clone, Copy, Debug, PartialEq)]
struct TeamworkGoalResizeDragState {
    start_y: f32,
    start_height: f32,
}

#[derive(Clone, Debug)]
struct TeamworkGoalResizeDrag(String);

fn default_goal_body_height(goal: &str) -> f32 {
    let wrapped_lines: usize = goal
        .lines()
        .map(|line| {
            let chars = line.chars().count();
            if chars == 0 { 1 } else { chars.div_ceil(44) }
        })
        .sum::<usize>()
        .max(1);
    ((wrapped_lines as f32) * 18.0 + 12.0).clamp(GOAL_BODY_MIN_HEIGHT, GOAL_BODY_DEFAULT_HEIGHT)
}

/// Active sub-tab inside a Teamwork Run panel (`Overview | Agents | Milestones | Inbox | Artifacts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TeamworkPanelTab {
    #[default]
    Overview,
    Agents,
    Milestones,
    Inbox,
    Artifacts,
}

impl TeamworkPanelTab {
    pub(super) const ALL: [Self; 5] = [
        Self::Overview,
        Self::Agents,
        Self::Milestones,
        Self::Inbox,
        Self::Artifacts,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Agents => "Agents",
            Self::Milestones => "Milestones",
            Self::Inbox => "Inbox",
            Self::Artifacts => "Artifacts",
        }
    }

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Agents => 1,
            Self::Milestones => 2,
            Self::Inbox => 3,
            Self::Artifacts => 4,
        }
    }

    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Agents,
            2 => Self::Milestones,
            3 => Self::Inbox,
            4 => Self::Artifacts,
            _ => Self::Overview,
        }
    }
}

/// Shell-owned UI state for Teamwork panels in the Work panel strip.
#[derive(Debug, Default)]
pub(super) struct WorkPanelTeamworkState {
    active_tab: BTreeMap<String, TeamworkPanelTab>,
    dismissed_runs: BTreeSet<String>,
    auto_opened_runs: BTreeSet<String>,
    auto_opened_gates: BTreeSet<String>,
    selected_artifact: BTreeMap<String, String>,
    artifact_raw_mode: BTreeSet<String>,
    inspecting_dispatch: BTreeMap<String, String>,
    watching_sessions: BTreeSet<String>,
    confirm_cancel_runs: BTreeSet<String>,
    inbox_recipient_idx: BTreeMap<String, usize>,
    gate_note_inputs: BTreeMap<String, gpui::Entity<TextField>>,
    board_inputs: BTreeMap<String, gpui::Entity<TextField>>,
    busy_runs: BTreeSet<String>,
    action_error: Option<String>,
    goal_heights: BTreeMap<String, f32>,
    goal_resize_drag: Option<TeamworkGoalResizeDragState>,
    toggled_sections: BTreeSet<String>,
}

impl WorkPanelTeamworkState {
    pub(super) fn is_busy(&self, run_id: &str) -> bool {
        self.busy_runs.contains(run_id)
    }

    pub(super) fn tab_for(&self, run_id: &str) -> TeamworkPanelTab {
        self.active_tab.get(run_id).copied().unwrap_or_default()
    }

    pub(super) fn set_tab(&mut self, run_id: &str, tab: TeamworkPanelTab) {
        self.active_tab.insert(run_id.to_owned(), tab);
    }

    pub(super) fn inspecting_for(&self, run_id: &str) -> Option<&str> {
        self.inspecting_dispatch.get(run_id).map(String::as_str)
    }

    pub(super) fn set_inspecting(&mut self, run_id: &str, dispatch_id: String) {
        self.inspecting_dispatch
            .insert(run_id.to_owned(), dispatch_id);
        self.active_tab
            .insert(run_id.to_owned(), TeamworkPanelTab::Agents);
    }

    pub(super) fn clear_inspecting(&mut self, run_id: &str) {
        self.inspecting_dispatch.remove(run_id);
    }

    pub(super) fn selected_artifact_for(&self, run_id: &str) -> Option<&str> {
        self.selected_artifact.get(run_id).map(String::as_str)
    }

    pub(super) fn set_selected_artifact(&mut self, run_id: &str, artifact_id: String) {
        self.selected_artifact
            .insert(run_id.to_owned(), artifact_id);
    }

    pub(super) fn is_artifact_raw(&self, run_id: &str) -> bool {
        self.artifact_raw_mode.contains(run_id)
    }

    pub(super) fn toggle_artifact_raw(&mut self, run_id: &str) {
        if !self.artifact_raw_mode.remove(run_id) {
            self.artifact_raw_mode.insert(run_id.to_owned());
        }
    }

    pub(super) fn inbox_recipient_for(&self, run_id: &str) -> &'static str {
        let idx = self.inbox_recipient_idx.get(run_id).copied().unwrap_or(0);
        INBOX_RECIPIENTS[idx % INBOX_RECIPIENTS.len()]
    }

    pub(super) fn cycle_inbox_recipient(&mut self, run_id: &str) {
        let next = (self.inbox_recipient_idx.get(run_id).copied().unwrap_or(0) + 1)
            % INBOX_RECIPIENTS.len();
        self.inbox_recipient_idx.insert(run_id.to_owned(), next);
    }

    pub(super) fn goal_body_height(&self, run_id: &str, goal: &str) -> f32 {
        self.goal_heights
            .get(run_id)
            .copied()
            .unwrap_or_else(|| default_goal_body_height(goal))
            .clamp(GOAL_BODY_MIN_HEIGHT, GOAL_BODY_MAX_HEIGHT)
    }

    pub(super) fn set_goal_body_height(&mut self, run_id: &str, height: f32) {
        self.goal_heights.insert(
            run_id.to_owned(),
            height.clamp(GOAL_BODY_MIN_HEIGHT, GOAL_BODY_MAX_HEIGHT),
        );
    }

    pub(super) fn reset_goal_body_height(&mut self, run_id: &str) {
        self.goal_heights.remove(run_id);
    }

    pub(super) fn is_section_collapsed(&self, key: &str, default_collapsed: bool) -> bool {
        default_collapsed ^ self.toggled_sections.contains(key)
    }

    pub(super) fn toggle_section(&mut self, key: String) {
        if !self.toggled_sections.remove(&key) {
            self.toggled_sections.insert(key);
        }
    }
}

fn section_key_goal(run_id: &str) -> String {
    format!("goal-{run_id}")
}

fn section_key_running(run_id: &str) -> String {
    format!("running-{run_id}")
}

fn section_key_overview_unassigned(run_id: &str) -> String {
    format!("overview-unassigned-{run_id}")
}

fn section_key_gate(run_id: &str, gate_id: &str) -> String {
    format!("gate-{run_id}-{gate_id}")
}

fn section_key_milestone_tab(run_id: &str, milestone_id: &str) -> String {
    format!("milestones-ms-{run_id}-{milestone_id}")
}

fn section_key_milestones_unassigned(run_id: &str) -> String {
    format!("milestones-unassigned-{run_id}")
}

fn section_key_agent_origin(run_id: &str) -> String {
    format!("agent-origin-{run_id}")
}

fn section_key_agent_dispatch(run_id: &str, dispatch_id: &str) -> String {
    format!("agent-dispatch-{run_id}-{dispatch_id}")
}

fn section_key_inbox_message(run_id: &str, message_id: &str) -> String {
    format!("inbox-msg-{run_id}-{message_id}")
}

fn section_key_artifacts_list(run_id: &str) -> String {
    format!("artifacts-list-{run_id}")
}

fn section_key_artifact_viewer(run_id: &str, artifact_id: &str) -> String {
    format!("artifact-viewer-{run_id}-{artifact_id}")
}

fn collapse_chevron(collapsed: bool, theme: &Theme) -> AnyElement {
    let icon = if collapsed {
        IconName::ChevronDown
    } else {
        IconName::ChevronUp
    };
    Icon::new(icon)
        .size(IconSize::Small)
        .color(theme.palette.text.tertiary)
        .into_any_element()
}

fn toggle_section_callback(
    shell: &WeakEntity<Shell>,
    key: String,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let shell = shell.clone();
    move |_, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.work_panel_teamwork.toggle_section(key.clone());
            cx.notify();
        });
    }
}

impl Shell {
    /// Returns the Work panel Teamwork tabs for `workspace`.
    pub(super) fn workspace_teamwork_tabs(
        &self,
        state: &StoreState,
        workspace: &str,
    ) -> Vec<TeamworkTab> {
        let active_session_id = self.model.snapshot().active_session.as_deref();
        let selected_run_id = self.side_questions.selection.selected_teamwork(workspace);
        workspace_teamwork_tabs(
            state,
            workspace,
            active_session_id,
            selected_run_id,
            &self.work_panel_teamwork.dismissed_runs,
        )
    }

    /// Returns why `run_id`'s Teamwork tab cannot be closed manually yet, or `None` when it can be closed.
    pub(super) fn teamwork_tab_close_reason(&self, run_id: &str, cx: &App) -> Option<String> {
        let state = self.store.read(cx).state();
        let snapshot = state.teamwork_run(run_id)?;
        teamwork_tab_close_reason(snapshot.is_active(), snapshot.pending_gates_count())
    }

    /// Ensures `TextField` entities exist for all loaded Teamwork Runs and pending Decision Gates.
    pub(super) fn prepare_teamwork_inputs(&mut self, cx: &mut Context<Self>) {
        let (run_ids, pending_gate_ids): (Vec<String>, Vec<String>) = {
            let state = self.store.read(cx).state();
            let runs = state.teamwork_runs.keys().cloned().collect::<Vec<String>>();
            let gates = state
                .teamwork_runs
                .values()
                .flat_map(|snap| snap.gates.iter())
                .filter(|gate| gate.status == GateStatus::Pending)
                .map(|gate| gate.id.clone())
                .collect::<Vec<String>>();
            (runs, gates)
        };
        let run_set: BTreeSet<String> = run_ids.iter().cloned().collect();
        let gate_set: BTreeSet<String> = pending_gate_ids.iter().cloned().collect();
        self.work_panel_teamwork
            .board_inputs
            .retain(|id, _| run_set.contains(id));
        self.work_panel_teamwork
            .gate_note_inputs
            .retain(|id, _| gate_set.contains(id));
        self.work_panel_teamwork
            .dismissed_runs
            .retain(|id| run_set.contains(id));
        self.work_panel_teamwork
            .auto_opened_runs
            .retain(|id| run_set.contains(id));
        self.work_panel_teamwork
            .auto_opened_gates
            .retain(|id| gate_set.contains(id));
        self.work_panel_teamwork
            .goal_heights
            .retain(|id, _| run_set.contains(id));
        self.work_panel_teamwork
            .inspecting_dispatch
            .retain(|id, _| run_set.contains(id));
        self.work_panel_teamwork
            .confirm_cancel_runs
            .retain(|id| run_set.contains(id));

        for run_id in run_ids {
            self.work_panel_teamwork
                .board_inputs
                .entry(run_id)
                .or_insert_with(|| {
                    cx.new(|cx| TextField::new(cx).placeholder("Message orchestrator or @role..."))
                });
        }
        for gate_id in pending_gate_ids {
            self.work_panel_teamwork
                .gate_note_inputs
                .entry(gate_id)
                .or_insert_with(|| cx.new(|cx| TextField::new(cx).placeholder("Optional note...")));
        }
    }

    pub(super) fn select_teamwork_tab(
        &mut self,
        workspace: &str,
        run_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_teamwork.dismissed_runs.remove(run_id);
        self.side_questions
            .selection
            .select_teamwork(workspace, run_id);
        cx.notify();
    }

    pub(super) fn close_teamwork_tab(&mut self, run_id: &str, cx: &mut Context<Self>) {
        if self.teamwork_tab_close_reason(run_id, cx).is_some() {
            return;
        }
        self.work_panel_teamwork
            .dismissed_runs
            .insert(run_id.to_owned());
        self.side_questions.selection.forget_teamwork(run_id);
        self.stop_teamwork_inspect_watches();
        cx.notify();
    }

    /// Synchronizes Teamwork Run state for the active session: prunes stale tracking IDs and
    /// auto-opens `Region::WorkPanel` once per newly active Teamwork Run or newly pending
    /// Decision Gate without fighting a user who later collapses the Work Panel.
    pub(super) fn sync_workspace_teamwork(&mut self, cx: &mut Context<Self>) {
        let active_session_id = self.model.snapshot().active_session.clone();
        let (run_set, gate_set, target) = {
            let state = self.store.read(cx).state();
            let runs: BTreeSet<String> = state.teamwork_runs.keys().cloned().collect();
            let gates: BTreeSet<String> = state
                .teamwork_runs
                .values()
                .flat_map(|snap| snap.gates.iter())
                .filter(|gate| gate.status == GateStatus::Pending)
                .map(|gate| gate.id.clone())
                .collect();
            let target = active_session_id
                .as_deref()
                .and_then(|sid| state.newest_teamwork_for_session(sid))
                .map(|snapshot| {
                    let pending_gate_ids: Vec<String> = snapshot
                        .pending_gates()
                        .into_iter()
                        .map(|gate| gate.id.clone())
                        .collect();
                    (
                        snapshot.run.id.clone(),
                        snapshot.run.base_workspace_id.clone(),
                        snapshot.is_active(),
                        pending_gate_ids,
                    )
                });
            (runs, gates, target)
        };

        self.work_panel_teamwork
            .dismissed_runs
            .retain(|id| run_set.contains(id));
        self.work_panel_teamwork
            .auto_opened_runs
            .retain(|id| run_set.contains(id));
        self.work_panel_teamwork
            .auto_opened_gates
            .retain(|id| gate_set.contains(id));

        let Some((run_id, base_workspace_id, is_active, pending_gate_ids)) = target else {
            return;
        };

        let new_active_run =
            is_active && !self.work_panel_teamwork.auto_opened_runs.contains(&run_id);
        let new_pending_gate = pending_gate_ids
            .iter()
            .any(|gid| !self.work_panel_teamwork.auto_opened_gates.contains(gid));

        if !new_active_run && !new_pending_gate {
            return;
        }

        if is_active {
            self.work_panel_teamwork
                .auto_opened_runs
                .insert(run_id.clone());
        }
        let has_pending_gates = !pending_gate_ids.is_empty();
        for gate_id in pending_gate_ids {
            self.work_panel_teamwork.auto_opened_gates.insert(gate_id);
        }

        self.work_panel_teamwork.dismissed_runs.remove(&run_id);
        if let Some(current) = self.model.current_workspace().map(str::to_owned) {
            self.browser.selected_by_workspace.remove(&current);
            self.side_questions
                .selection
                .select_teamwork(&current, &run_id);
        }
        if let Some(base_ws) = base_workspace_id.as_deref() {
            self.browser.selected_by_workspace.remove(base_ws);
            self.side_questions
                .selection
                .select_teamwork(base_ws, &run_id);
        }
        if has_pending_gates {
            self.work_panel_teamwork
                .set_tab(&run_id, TeamworkPanelTab::Overview);
        }
        self.model.show_region(Region::WorkPanel);
        self.prepare_teamwork_inputs(cx);
        cx.notify();
    }

    /// Opens `Region::WorkPanel` and selects `run_id`'s Teamwork tab for the active session's
    /// workspace and `workspace_id` (un-dismissing the tab if it was previously closed).
    pub(super) fn open_teamwork_work_panel(
        &mut self,
        workspace_id: &str,
        run_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_teamwork.dismissed_runs.remove(run_id);
        let (has_pending_gates, base_workspace_id) = {
            let state = self.store.read(cx).state();
            state
                .teamwork_run(run_id)
                .map(|snap| {
                    (
                        snap.pending_gates_count() > 0,
                        snap.run.base_workspace_id.clone(),
                    )
                })
                .unwrap_or((false, None))
        };
        if has_pending_gates {
            self.work_panel_teamwork
                .set_tab(run_id, TeamworkPanelTab::Overview);
        }
        let current_workspace = self.model.current_workspace().map(str::to_owned);
        if let Some(current) = current_workspace.as_deref() {
            self.browser.selected_by_workspace.remove(current);
            self.side_questions
                .selection
                .select_teamwork(current, run_id);
        }
        if current_workspace.as_deref() != Some(workspace_id) {
            self.browser.selected_by_workspace.remove(workspace_id);
            self.side_questions
                .selection
                .select_teamwork(workspace_id, run_id);
        }
        if let Some(base_ws) = base_workspace_id.as_deref()
            && base_ws != workspace_id
            && current_workspace.as_deref() != Some(base_ws)
        {
            self.browser.selected_by_workspace.remove(base_ws);
            self.side_questions
                .selection
                .select_teamwork(base_ws, run_id);
        }
        self.model.show_region(Region::WorkPanel);
        self.prepare_teamwork_inputs(cx);
        cx.notify();
    }

    fn inspect_teamwork_dispatch(
        &mut self,
        run_id: &str,
        dispatch_id: String,
        session_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_teamwork.set_inspecting(run_id, dispatch_id);
        if let Some(sid) = session_id
            && let Some(service) = &self.service
            && self
                .work_panel_teamwork
                .watching_sessions
                .insert(sid.clone())
        {
            service.watch_chat(&sid);
        }
        cx.notify();
    }

    fn close_teamwork_inspect(&mut self, run_id: &str, cx: &mut Context<Self>) {
        self.work_panel_teamwork.clear_inspecting(run_id);
        self.stop_teamwork_inspect_watches();
        cx.notify();
    }

    fn stop_teamwork_inspect_watches(&mut self) {
        if let Some(service) = &self.service {
            let main_watched = self.chat_watched.as_deref();
            for sid in std::mem::take(&mut self.work_panel_teamwork.watching_sessions) {
                if main_watched != Some(sid.as_str()) {
                    service.unwatch_chat(&sid);
                }
            }
        } else {
            self.work_panel_teamwork.watching_sessions.clear();
        }
    }

    fn teamwork_set_phase(&mut self, run_id: &str, phase: RunPhase, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let run_key = run_id.to_owned();
        self.work_panel_teamwork
            .confirm_cancel_runs
            .remove(&run_key);
        self.work_panel_teamwork.busy_runs.insert(run_key.clone());
        self.work_panel_teamwork.action_error = None;
        cx.notify();
        let pause_reason = (phase == RunPhase::Paused).then_some(PauseReason::User);
        let params = RunPhaseParams {
            selector: RunSelector {
                run: Some(run_key.clone()),
                ..Default::default()
            },
            phase,
            pause_reason,
            request_id: None,
        };
        cx.spawn(async move |this, cx| {
            let outcome = service.teamwork_set_phase(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.work_panel_teamwork.busy_runs.remove(&run_key);
                if let Err(err) = outcome {
                    shell.work_panel_teamwork.action_error = Some(err.sentence());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn teamwork_rotate_run(&mut self, run_id: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let run_key = run_id.to_owned();
        self.work_panel_teamwork.busy_runs.insert(run_key.clone());
        self.work_panel_teamwork.action_error = None;
        cx.notify();
        let params = RotateParams {
            selector: RunSelector {
                run: Some(run_key.clone()),
                ..Default::default()
            },
            summary: Some("Manual Orchestrator rotation from Desktop UI".to_owned()),
            next_steps: Some("Continue active Teamwork milestone execution.".to_owned()),
            ..Default::default()
        };
        cx.spawn(async move |this, cx| {
            let outcome = service.teamwork_rotate(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.work_panel_teamwork.busy_runs.remove(&run_key);
                if let Err(err) = outcome {
                    shell.work_panel_teamwork.action_error = Some(err.sentence());
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn teamwork_resolve_gate(
        &mut self,
        run_id: &str,
        gate_id: &str,
        status: GateStatus,
        explicit_decision: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let note_field = self
            .work_panel_teamwork
            .gate_note_inputs
            .get(gate_id)
            .cloned();
        let typed_note = note_field
            .as_ref()
            .map(|field| field.read(cx).text().trim().to_owned())
            .filter(|text| !text.is_empty());
        if let Some(field) = note_field {
            field.update(cx, |f, cx| f.set_text("", window, cx));
        }
        let decision = combine_gate_decision(explicit_decision, typed_note);
        let run_key = run_id.to_owned();
        self.work_panel_teamwork.busy_runs.insert(run_key.clone());
        self.work_panel_teamwork.action_error = None;
        cx.notify();
        let params = GateResolveParams {
            gate: gate_id.to_owned(),
            status,
            decision,
            resolved_by: Some("desktop-user".to_owned()),
            request_id: None,
        };
        cx.spawn(async move |this, cx| {
            let outcome = service.teamwork_resolve_gate(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.work_panel_teamwork.busy_runs.remove(&run_key);
                if let Err(err) = outcome {
                    shell.work_panel_teamwork.action_error = Some(err.sentence());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn teamwork_send_board_message(
        &mut self,
        run_id: &str,
        recipient: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(field) = self.work_panel_teamwork.board_inputs.get(run_id).cloned() else {
            return;
        };
        let body = field.read(cx).text().trim().to_owned();
        if body.is_empty() {
            return;
        }
        field.update(cx, |f, cx| f.set_text("", window, cx));
        let run_key = run_id.to_owned();
        self.work_panel_teamwork.busy_runs.insert(run_key.clone());
        self.work_panel_teamwork.action_error = None;
        cx.notify();
        let params = MessageSendParams {
            selector: RunSelector {
                run: Some(run_key.clone()),
                ..Default::default()
            },
            recipient: recipient.to_owned(),
            body,
            ..Default::default()
        };
        cx.spawn(async move |this, cx| {
            let outcome = service.teamwork_send_message(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.work_panel_teamwork.busy_runs.remove(&run_key);
                if let Err(err) = outcome {
                    shell.work_panel_teamwork.action_error = Some(err.sentence());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Renders a Teamwork Run tab inside the Work panel.
    pub(super) fn render_work_panel_teamwork(
        &self,
        run_id: &str,
        shell: WeakEntity<Shell>,
        cx: &App,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let snapshot = self.store.read(cx).state().teamwork_run(run_id).cloned();
        let Some(snapshot) = snapshot else {
            return div()
                .debug_selector(|| "work-panel-teamwork-empty".to_owned())
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .p(px(SPACE_4))
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child("Teamwork Run unavailable"),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child(
                            "Start a campaign with /massorca:teamwork or `massorca teamwork start`.",
                        ),
                )
                .into_any_element();
        };
        self.render_teamwork_run_view(&snapshot, shell, cx)
    }

    /// Renders the Teamwork Run panel (matching `"Teamwork Panel Preview"`).
    pub(super) fn render_teamwork_run_view(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: WeakEntity<Shell>,
        cx: &App,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let run_id = snapshot.run.id.clone();
        let active_tab = self.work_panel_teamwork.tab_for(&run_id);
        let busy = self.work_panel_teamwork.busy_runs.contains(&run_id);
        let confirm_cancel = self
            .work_panel_teamwork
            .confirm_cancel_runs
            .contains(&run_id);

        let header = self.render_teamwork_header(snapshot, active_tab, busy, &shell, &theme);

        let inspecting_dispatch = self
            .work_panel_teamwork
            .inspecting_for(&run_id)
            .and_then(|did| snapshot.dispatches.iter().find(|d| d.id == did));

        let body: AnyElement = if active_tab == TeamworkPanelTab::Agents
            && let Some(dispatch) = inspecting_dispatch
        {
            self.render_teamwork_inspect_drawer(snapshot, dispatch, &shell, &theme, cx)
        } else {
            let mut content = div().flex().flex_col().gap(px(SPACE_3));
            if let Some(error) = &self.work_panel_teamwork.action_error {
                content = content.child(
                    div()
                        .p(px(SPACE_2))
                        .rounded(px(RADIUS_2XL))
                        .border_1()
                        .border_color(p.status.danger_border)
                        .bg(p.status.danger_bg)
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.status.danger_fg)
                        .child(error.clone()),
                );
            }
            content = content.child(match active_tab {
                TeamworkPanelTab::Overview => {
                    self.render_teamwork_overview_tab(snapshot, busy, &shell, &theme)
                }
                TeamworkPanelTab::Agents => {
                    self.render_agents_tab(snapshot, busy, &shell, &theme, cx)
                }
                TeamworkPanelTab::Milestones => {
                    self.render_milestones_tab(snapshot, &shell, &theme)
                }
                TeamworkPanelTab::Inbox => self.render_inbox_tab(snapshot, busy, &shell, &theme),
                TeamworkPanelTab::Artifacts => self.render_artifacts_tab(snapshot, &shell, &theme),
            });

            div()
                .flex_1()
                .min_h_0()
                .child(
                    ScrollArea::new(format!("teamwork-scroll-{run_id}"))
                        .axis(ScrollAxis::Vertical)
                        .child(div().p(px(SPACE_3)).child(content)),
                )
                .into_any_element()
        };

        let shell_drag = shell.clone();
        let mut root = div()
            .debug_selector(move || format!("teamwork-run-view-{}", snapshot.run.id))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drag_move::<TeamworkGoalResizeDrag>(
                move |event: &DragMoveEvent<TeamworkGoalResizeDrag>, _, cx| {
                    let run_id = event.drag(cx).0.clone();
                    let y = f32::from(event.event.position.y);
                    let _ = shell_drag.update(cx, |shell, cx| {
                        let Some(drag) = shell.work_panel_teamwork.goal_resize_drag else {
                            return;
                        };
                        let next = drag.start_height + (y - drag.start_y);
                        shell
                            .work_panel_teamwork
                            .set_goal_body_height(&run_id, next);
                        cx.notify();
                    });
                },
            )
            .child(header);

        if confirm_cancel {
            root = root.child(render_cancel_confirm_banner(&run_id, busy, &shell, &theme));
        }

        root.child(body).into_any_element()
    }

    /// Single compact header bar matching `"Teamwork Panel Preview"`:
    /// Left = Pill Compact `SegmentedControl`; Right = Phase `Badge::tag` + icon-only Pause/Resume & Cancel.
    fn render_teamwork_header(
        &self,
        snapshot: &TeamworkSnapshot,
        active_tab: TeamworkPanelTab,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run = &snapshot.run;
        let run_id = run.id.clone();
        let phase = run.phase.unwrap_or_default();
        let (phase_label, phase_tone) = phase_badge(phase, run.pause_reason);

        let segments: Vec<Segment> = TeamworkPanelTab::ALL
            .into_iter()
            .map(|tab| {
                if tab == TeamworkPanelTab::Inbox && snapshot.unread_messages > 0 {
                    Segment::text(format!("{} ({})", tab.label(), snapshot.unread_messages))
                } else {
                    Segment::text(tab.label())
                }
            })
            .collect();
        let tab_run_id = run_id.clone();
        let shell_tabs = shell.clone();
        let tabs = SegmentedControl::new(
            format!("teamwork-tabs-{run_id}"),
            "Teamwork sections",
            segments,
        )
        .selected(active_tab.index())
        .style(SegmentedStyle::Pill)
        .size(SegmentedSize::Compact)
        .on_change(move |index, _, cx| {
            let next = TeamworkPanelTab::from_index(index);
            let _ = shell_tabs.update(cx, |shell, cx| {
                shell.work_panel_teamwork.clear_inspecting(&tab_run_id);
                shell.stop_teamwork_inspect_watches();
                shell.work_panel_teamwork.set_tab(&tab_run_id, next);
                cx.notify();
            });
        });

        let mut controls = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(SPACE_1))
            .child(Badge::tag(phase_label).tone(phase_tone));

        if phase == RunPhase::Running {
            let sh = shell.clone();
            let rid = run.id.clone();
            controls = controls.child(
                IconButton::new(format!("tw-pause-{}", run.id), IconName::Pause, "Pause run")
                    .size(ButtonSize::Compact)
                    .variant(IconButtonVariant::Ghost)
                    .disabled(busy)
                    .on_click(move |_, cx| {
                        let _ =
                            sh.update(cx, |s, cx| s.teamwork_set_phase(&rid, RunPhase::Paused, cx));
                    }),
            );
        } else if phase == RunPhase::Paused {
            let sh = shell.clone();
            let rid = run.id.clone();
            controls = controls.child(
                IconButton::new(
                    format!("tw-resume-{}", run.id),
                    IconName::Play,
                    "Resume run",
                )
                .size(ButtonSize::Compact)
                .variant(IconButtonVariant::Ghost)
                .disabled(busy)
                .on_click(move |_, cx| {
                    let _ = sh.update(cx, |s, cx| {
                        s.teamwork_set_phase(&rid, RunPhase::Running, cx)
                    });
                }),
            );
        }

        if snapshot.is_active() {
            let sh = shell.clone();
            let rid = run.id.clone();
            controls = controls.child(
                div()
                    .id(format!("tw-cancel-{}", run.id))
                    .debug_selector(|| "tw-cancel-btn".to_owned())
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(RADIUS_MD))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!busy, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(p.fill.hover_raised))
                            .on_click(move |_, _, cx| {
                                let _ = sh.update(cx, |s, cx| {
                                    if !s.work_panel_teamwork.confirm_cancel_runs.remove(&rid) {
                                        s.work_panel_teamwork
                                            .confirm_cancel_runs
                                            .insert(rid.clone());
                                    }
                                    cx.notify();
                                });
                            })
                    })
                    .when(busy, |d| d.opacity(0.45))
                    .child(
                        Icon::new(IconName::OctagonAlert)
                            .size(IconSize::Small)
                            .color(p.status.danger_fg),
                    ),
            );
        }

        div()
            .debug_selector(|| "teamwork-panel-header".to_owned())
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_b_1()
            .border_color(p.border.subtle)
            .bg(p.surface.canvas)
            .child(div().min_w_0().child(tabs))
            .child(controls)
            .into_any_element()
    }

    fn render_teamwork_overview_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let mut col = div()
            .debug_selector(|| "teamwork-overview-tab".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_3));

        // 1. Pinned pending gates (Teamwork-native priority above Goal/Running)
        for gate in snapshot.pending_gates() {
            col = col.child(self.render_gate_card(snapshot, gate, busy, shell, theme));
        }

        // 2. Goal card (single title header with Run title + badges + icon-only Open plan.md + drag-resizable body)
        col = col.child(self.render_teamwork_goal_card(snapshot, shell, theme));

        // 3. Dedicated Running card (exclusively active dispatches)
        let running_key = section_key_running(&snapshot.run.id);
        let running_collapsed = self
            .work_panel_teamwork
            .is_section_collapsed(&running_key, false);
        col = col.child(render_teamwork_running_card(
            snapshot,
            running_collapsed,
            toggle_section_callback(shell, running_key),
            shell,
            theme,
        ));

        // 4. Collapsible Tasks done card (zero duplication with Running + state-aware header visual)
        col = col.child(self.render_teamwork_tasks_done_card(snapshot, shell, theme));

        // 5. Milestones & Waves (Swarm Threads pattern adapted inside Teamwork Milestones)
        col = col.child(self.render_teamwork_overview_milestones(snapshot, shell, theme));

        col.into_any_element()
    }

    fn render_teamwork_goal_card(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run = &snapshot.run;
        let goal_key = section_key_goal(&run.id);
        let collapsed = self
            .work_panel_teamwork
            .is_section_collapsed(&goal_key, false);
        let on_toggle = toggle_section_callback(shell, goal_key);
        let integrity = run.integrity_mode.unwrap_or_default();
        let run_title = if run.title.trim().is_empty() {
            "Teamwork Run".to_owned()
        } else {
            run.title.clone()
        };

        let mut header_row = div()
            .id(format!("tw-goal-toggle-{}", run.id))
            .debug_selector(|| "teamwork-goal-header".to_owned())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .when(!collapsed, |d| d.border_b_1().border_color(p.border.subtle))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, window, cx| on_toggle(window, cx))
            .child(
                Icon::new(IconName::CircleDot)
                    .size(IconSize::Small)
                    .color(p.accent.fg),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child(run_title),
            )
            .child(Badge::tag(integrity_label(integrity)).tone(BadgeTone::Neutral));

        if let Some(branch) = &run.integration_branch {
            header_row = header_row.child(
                Badge::tag(branch.clone())
                    .glyph(IconName::GitBranch)
                    .tone(BadgeTone::Neutral),
            );
        }
        if let Some(plan_id) = plan_artifact_id(snapshot) {
            let sh = shell.clone();
            let rid = run.id.clone();
            let aid = plan_id.to_owned();
            header_row = header_row.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        IconButton::new(
                            format!("tw-goal-plan-{}", run.id),
                            IconName::FileText,
                            "Open plan.md",
                        )
                        .size(ButtonSize::Compact)
                        .variant(IconButtonVariant::Ghost)
                        .on_click(move |_, cx| {
                            let _ = sh.update(cx, |s, cx| {
                                s.work_panel_teamwork
                                    .set_selected_artifact(&rid, aid.clone());
                                s.work_panel_teamwork
                                    .set_tab(&rid, TeamworkPanelTab::Artifacts);
                                cx.notify();
                            });
                        }),
                    ),
            );
        }
        header_row = header_row.child(collapse_chevron(collapsed, theme));

        let mut card = div()
            .debug_selector(|| "teamwork-goal-card".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_2XL))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header_row);

        if collapsed {
            return card.into_any_element();
        }

        if let Some(goal_text) = overview_goal_text(snapshot) {
            let body_height = self
                .work_panel_teamwork
                .goal_body_height(&run.id, &goal_text);
            let resizing = self.work_panel_teamwork.goal_resize_drag.is_some();
            let shell_down = shell.clone();
            let shell_up = shell.clone();
            let shell_up_out = shell.clone();
            let shell_dbl = shell.clone();
            let dbl_run = run.id.clone();

            let goal_body = div()
                .debug_selector(|| "teamwork-goal-body".to_owned())
                .h(px(body_height))
                .w_full()
                .min_h_0()
                .child(
                    ScrollArea::new(format!("teamwork-goal-scroll-{}", run.id))
                        .axis(ScrollAxis::Vertical)
                        .child(
                            div()
                                .px(px(SPACE_3))
                                .py(px(SPACE_2))
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .child(goal_text),
                        ),
                );

            let resize_handle = div()
                .id(format!("teamwork-goal-resize-{}", run.id))
                .debug_selector(|| "teamwork-goal-resize-handle".to_owned())
                .h(px(10.0))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor(CursorStyle::ResizeUpDown)
                .border_t_1()
                .border_color(p.border.subtle)
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                    let y = f32::from(event.position.y);
                    let _ = shell_down.update(cx, |shell, cx| {
                        shell.work_panel_teamwork.goal_resize_drag =
                            Some(TeamworkGoalResizeDragState {
                                start_y: y,
                                start_height: body_height,
                            });
                        cx.notify();
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    let _ = shell_up.update(cx, |shell, cx| {
                        shell.work_panel_teamwork.goal_resize_drag = None;
                        cx.notify();
                    });
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    let _ = shell_up_out.update(cx, |shell, cx| {
                        shell.work_panel_teamwork.goal_resize_drag = None;
                        cx.notify();
                    });
                })
                .on_drag(TeamworkGoalResizeDrag(run.id.clone()), |_, _, _, cx| {
                    cx.new(|_| EmptyView)
                })
                .on_click(move |event: &ClickEvent, _, cx| {
                    if event.click_count() == 2 {
                        let _ = shell_dbl.update(cx, |shell, cx| {
                            shell.work_panel_teamwork.reset_goal_body_height(&dbl_run);
                            cx.notify();
                        });
                    }
                })
                .child(
                    div()
                        .w(px(if resizing { 44.0 } else { 32.0 }))
                        .h(px(3.0))
                        .rounded(px(RADIUS_FULL))
                        .bg(if resizing {
                            p.accent.fg
                        } else {
                            p.border.strong
                        }),
                );

            card = card.child(goal_body).child(resize_handle);
        } else {
            card = card.child(
                div()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No plan or milestone goal recorded yet."),
            );
        }

        card.into_any_element()
    }

    fn render_teamwork_tasks_done_card(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run_id = &snapshot.run.id;
        let section_key = format!("tasks-done-{run_id}");
        let collapsed = self
            .work_panel_teamwork
            .is_section_collapsed(&section_key, false);

        let total = snapshot.tasks.len();
        let completed_count = snapshot
            .tasks
            .iter()
            .filter(|t| t.status == RunTaskStatus::Completed)
            .count();
        let running_count = snapshot
            .tasks
            .iter()
            .filter(|t| t.status == RunTaskStatus::Dispatched)
            .count();
        let (queued_tasks, stopped_tasks, completed_tasks) =
            non_running_overview_tasks(&snapshot.tasks);
        let (summary_icon, summary_icon_color, summary_key) =
            overview_summary_visual(snapshot, theme);
        let fill_width = progress_fill_width(completed_count, total);

        let mut parts = Vec::new();
        if snapshot.pending_gates_count() > 0 {
            parts.push("waiting on gate".to_owned());
        } else if matches!(
            snapshot.run.phase.unwrap_or_default(),
            RunPhase::AwaitingPlanApproval | RunPhase::Paused
        ) {
            parts.push("paused".to_owned());
        }
        if running_count > 0 {
            parts.push(format!("{running_count} running"));
        }
        if !queued_tasks.is_empty() {
            parts.push(format!("{} queued", queued_tasks.len()));
        }
        if !stopped_tasks.is_empty() {
            parts.push(format!("{} stopped", stopped_tasks.len()));
        }
        let breakdown = parts.join(" · ");

        let chevron = if collapsed {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let shell_toggle = shell.clone();
        let toggle_key = section_key.clone();

        let header = div()
            .id(format!("tw-summary-toggle-{run_id}"))
            .debug_selector(|| "teamwork-overview-summary".to_owned())
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                let _ = shell_toggle.update(cx, |shell, cx| {
                    shell.work_panel_teamwork.toggle_section(toggle_key.clone());
                    cx.notify();
                });
            })
            .child(
                div()
                    .debug_selector(move || format!("teamwork-summary-icon-{summary_key}"))
                    .flex_none()
                    .child(
                        Icon::new(summary_icon)
                            .size(IconSize::Small)
                            .color(summary_icon_color),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child(format!("{completed_count} of {total}")),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child("tasks done"),
                    ),
            )
            .child(div().flex_1())
            .when(!breakdown.is_empty(), |d| {
                d.child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(breakdown),
                )
            })
            .child(progress_track(fill_width, summary_icon_color, theme))
            .child(
                Icon::new(chevron)
                    .size(IconSize::Small)
                    .color(p.text.tertiary),
            );

        let mut card = div()
            .debug_selector(|| "teamwork-overview-tasks-done".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_2XL))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header);

        if !collapsed {
            if queued_tasks.is_empty() && stopped_tasks.is_empty() && completed_tasks.is_empty() {
                card = card.child(
                    div()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .border_t_1()
                        .border_color(p.border.subtle)
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("No queued or completed tasks yet."),
                );
            } else {
                if !queued_tasks.is_empty() {
                    card = card.child(subgroup_header("Queued", theme));
                    for task in queued_tasks {
                        card = card.child(compact_task_row(
                            "done",
                            &snapshot.run.id,
                            task,
                            &snapshot.dispatches,
                            shell,
                            theme,
                        ));
                    }
                }
                if !stopped_tasks.is_empty() {
                    card = card.child(subgroup_header("Stopped", theme));
                    for task in stopped_tasks {
                        card = card.child(compact_task_row(
                            "done",
                            &snapshot.run.id,
                            task,
                            &snapshot.dispatches,
                            shell,
                            theme,
                        ));
                    }
                }
                if !completed_tasks.is_empty() {
                    card = card.child(subgroup_header("Completed", theme));
                    for task in completed_tasks {
                        card = card.child(compact_task_row(
                            "done",
                            &snapshot.run.id,
                            task,
                            &snapshot.dispatches,
                            shell,
                            theme,
                        ));
                    }
                }
            }
        }

        card.into_any_element()
    }

    fn render_teamwork_overview_milestones(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let mut milestones = snapshot.milestones.clone();
        milestones.sort_by_key(|m| m.seq);

        let mut section = div()
            .debug_selector(|| "teamwork-overview-milestones".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child("Milestones & Waves"),
                    )
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child("DAG checkpoints"),
                    ),
            );

        if milestones.is_empty() && snapshot.tasks.is_empty() {
            return section
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("No milestones or tasks yet."),
                )
                .into_any_element();
        }

        for milestone in &milestones {
            let m_tasks: Vec<&RunTask> = snapshot
                .tasks
                .iter()
                .filter(|t| t.milestone_id.as_deref() == Some(milestone.id.as_str()))
                .collect();
            let key = format!("ms-{}", milestone.id);
            let default_collapsed = milestone.status == MilestoneStatus::Completed;
            let collapsed = self
                .work_panel_teamwork
                .is_section_collapsed(&key, default_collapsed);
            let done_count = m_tasks
                .iter()
                .filter(|t| t.status == RunTaskStatus::Completed)
                .count();
            let total_count = m_tasks.len();
            let (status_label, _) = milestone_status_badge(milestone.status);
            let dot_color: Hsla = match milestone.status {
                MilestoneStatus::Completed => p.status.success_fg.into(),
                MilestoneStatus::Failed => p.status.danger_fg.into(),
                MilestoneStatus::Blocked => p.status.warning_fg.into(),
                MilestoneStatus::Active | MilestoneStatus::Verifying => p.accent.default.into(),
                _ => p.text.tertiary.into(),
            };
            let chevron = if collapsed {
                IconName::ChevronDown
            } else {
                IconName::ChevronUp
            };
            let sh = shell.clone();
            let toggle_key = key.clone();

            let mut header = div()
                .id(format!("tw-ms-toggle-{}", milestone.id))
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(10.0))
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, _, cx| {
                    let _ = sh.update(cx, |shell, cx| {
                        shell.work_panel_teamwork.toggle_section(toggle_key.clone());
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(RADIUS_FULL))
                        .bg(dot_color)
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .truncate()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(p.text.primary)
                                .child(format!("M{} · {}", milestone.seq, milestone.title)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.secondary)
                                .child(status_label),
                        ),
                );
            if let Some(checkpoint) = &milestone.checkpoint_ref {
                header = header
                    .child(Badge::tag(short_checkpoint_ref(checkpoint)).tone(BadgeTone::Neutral));
            }
            header = header
                .child(progress_track(
                    progress_fill_width(done_count, total_count),
                    dot_color,
                    theme,
                ))
                .child(
                    div()
                        .flex_none()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(format!("{done_count}/{total_count}")),
                )
                .child(
                    Icon::new(chevron)
                        .size(IconSize::Small)
                        .color(p.text.tertiary),
                );

            let mut card = div()
                .flex()
                .flex_col()
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .overflow_hidden()
                .child(header);

            if !collapsed {
                if m_tasks.is_empty() {
                    card = card.child(
                        div()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .border_t_1()
                            .border_color(p.border.subtle)
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.tertiary)
                            .child("No tasks assigned to this milestone yet."),
                    );
                } else {
                    for (wave_label, wave_tasks) in group_tasks_into_waves(&m_tasks) {
                        card = card.child(subgroup_header(&wave_label, theme));
                        for task in wave_tasks {
                            card = card.child(compact_task_row(
                                "ms",
                                &snapshot.run.id,
                                task,
                                &snapshot.dispatches,
                                shell,
                                theme,
                            ));
                        }
                    }
                }
            }

            section = section.child(card);
        }

        let unassigned: Vec<&RunTask> = snapshot
            .tasks
            .iter()
            .filter(|t| {
                t.milestone_id
                    .as_deref()
                    .is_none_or(|mid| !milestones.iter().any(|m| m.id == mid))
            })
            .collect();
        if !unassigned.is_empty() {
            let unassigned_key = section_key_overview_unassigned(&snapshot.run.id);
            let unassigned_collapsed = self
                .work_panel_teamwork
                .is_section_collapsed(&unassigned_key, false);
            let on_toggle = toggle_section_callback(shell, unassigned_key);
            let mut card = div()
                .debug_selector(|| "teamwork-overview-unassigned".to_owned())
                .flex()
                .flex_col()
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .overflow_hidden()
                .child(
                    div()
                        .id(format!("tw-overview-unassigned-toggle-{}", snapshot.run.id))
                        .debug_selector(|| "teamwork-overview-unassigned-header".to_owned())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_3))
                        .py(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.fill.hover_raised))
                        .on_click(move |_, window, cx| on_toggle(window, cx))
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(p.text.primary)
                                .child("Unassigned Tasks"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .text_style(TYPE_CAPTION)
                                        .text_color(p.text.secondary)
                                        .child(format!("{}", unassigned.len())),
                                )
                                .child(collapse_chevron(unassigned_collapsed, theme)),
                        ),
                );
            if !unassigned_collapsed {
                let mut body = div()
                    .debug_selector(|| "teamwork-overview-unassigned-body".to_owned())
                    .flex()
                    .flex_col();
                for (wave_label, wave_tasks) in group_tasks_into_waves(&unassigned) {
                    body = body.child(subgroup_header(&wave_label, theme));
                    for task in wave_tasks {
                        body = body.child(compact_task_row(
                            "unassigned",
                            &snapshot.run.id,
                            task,
                            &snapshot.dispatches,
                            shell,
                            theme,
                        ));
                    }
                }
                card = card.child(body);
            }
            section = section.child(card);
        }

        section.into_any_element()
    }

    /// Agents tab matching `"Teamwork Panel Preview"`: Orchestrator chain + Subagents cards.
    fn render_agents_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
        _cx: &App,
    ) -> AnyElement {
        let p = theme.palette;
        let phase = snapshot.run.phase.unwrap_or_default();
        let can_rotate_phase = matches!(phase, RunPhase::Running | RunPhase::AwaitingPlanApproval);

        let mut orchestrators: Vec<(usize, &RunDispatch)> = snapshot
            .dispatches
            .iter()
            .filter(|d| d.role == OrchestrationRole::Orchestrator)
            .enumerate()
            .map(|(i, d)| (i + 1, d))
            .collect();
        orchestrators.reverse();

        let mut subagents: Vec<&RunDispatch> = snapshot
            .dispatches
            .iter()
            .filter(|d| d.role != OrchestrationRole::Orchestrator)
            .collect();
        subagents.sort_by_key(|d| {
            let live_rank = match d.status {
                DispatchStatus::Running | DispatchStatus::Starting => 0,
                DispatchStatus::Failed | DispatchStatus::Lost => 1,
                DispatchStatus::Completed => 2,
                DispatchStatus::Cancelled | DispatchStatus::Unknown => 3,
            };
            (live_rank, std::cmp::Reverse(d.started_at_ms))
        });

        let mut orch_section = div()
            .debug_selector(|| "teamwork-agents-orchestrators".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child("Orchestrator chain"),
            );

        if orchestrators.is_empty() {
            let origin_key = section_key_agent_origin(&snapshot.run.id);
            let origin_collapsed = self
                .work_panel_teamwork
                .is_section_collapsed(&origin_key, false);
            let on_toggle = toggle_section_callback(shell, origin_key);
            let mut sentinel_card = div()
                .debug_selector(|| "teamwork-agent-origin-card".to_owned())
                .flex()
                .flex_col()
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .overflow_hidden()
                .child(
                    div()
                        .id(format!("tw-agent-origin-toggle-{}", snapshot.run.id))
                        .debug_selector(|| "teamwork-agent-origin-header".to_owned())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.fill.hover_raised))
                        .on_click(move |_, window, cx| on_toggle(window, cx))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .text_style(TYPE_BODY_STRONG)
                                        .text_color(p.text.primary)
                                        .child("Origin Orchestrator"),
                                )
                                .child(Badge::tag("orchestrator").tone(BadgeTone::Neutral))
                                .child(Badge::tag("Bound").tone(BadgeTone::Accent)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .when(can_rotate_phase, |row| {
                                    let sh = shell.clone();
                                    let rid = snapshot.run.id.clone();
                                    row.child(
                                        div()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .child(
                                                IconButton::new(
                                                    format!("tw-rotate-origin-{}", snapshot.run.id),
                                                    IconName::RotateCw,
                                                    "Rotate orchestrator",
                                                )
                                                .size(ButtonSize::Compact)
                                                .variant(IconButtonVariant::Ghost)
                                                .disabled(busy)
                                                .on_click(move |_, cx| {
                                                    let _ = sh.update(cx, |s, cx| {
                                                        s.teamwork_rotate_run(&rid, cx)
                                                    });
                                                }),
                                            ),
                                    )
                                })
                                .child(collapse_chevron(origin_collapsed, theme)),
                        ),
                );
            if !origin_collapsed {
                let mut body = div()
                    .debug_selector(|| "teamwork-agent-origin-body".to_owned())
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .px(px(SPACE_2))
                    .pb(px(SPACE_2))
                    .pt(px(SPACE_1))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child("Main workspace chat session driving this Teamwork Run."),
                    );
                if let Some(branch) = &snapshot.run.integration_branch {
                    body = body.child(
                        div()
                            .text_style(TYPE_MONO_SM)
                            .text_color(p.text.tertiary)
                            .child(branch.clone()),
                    );
                }
                sentinel_card = sentinel_card.child(body);
            }
            orch_section = orch_section.child(sentinel_card);
        } else {
            for (generation, dispatch) in orchestrators {
                let is_active = matches!(
                    dispatch.status,
                    DispatchStatus::Running | DispatchStatus::Starting
                );
                let key = section_key_agent_dispatch(&snapshot.run.id, &dispatch.id);
                let collapsed = self.work_panel_teamwork.is_section_collapsed(&key, false);
                orch_section = orch_section.child(render_agent_dispatch_card(
                    snapshot,
                    dispatch,
                    format!("Orchestrator #{generation}"),
                    is_active && can_rotate_phase,
                    busy,
                    collapsed,
                    toggle_section_callback(shell, key),
                    shell,
                    theme,
                ));
            }
        }

        let mut sub_section = div()
            .debug_selector(|| "teamwork-agents-subagents".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child("Subagents"),
            );

        if subagents.is_empty() {
            sub_section = sub_section.child(
                div()
                    .p(px(SPACE_3))
                    .rounded(px(RADIUS_2XL))
                    .border_1()
                    .border_color(p.border.subtle)
                    .bg(p.surface.sunken)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No subagent dispatches yet."),
            );
        } else {
            for dispatch in subagents {
                let name = dispatch_display_name(snapshot, dispatch);
                let key = section_key_agent_dispatch(&snapshot.run.id, &dispatch.id);
                let collapsed = self.work_panel_teamwork.is_section_collapsed(&key, false);
                sub_section = sub_section.child(render_agent_dispatch_card(
                    snapshot,
                    dispatch,
                    name,
                    false,
                    busy,
                    collapsed,
                    toggle_section_callback(shell, key),
                    shell,
                    theme,
                ));
            }
        }

        div()
            .debug_selector(|| "teamwork-agents-tab".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(orch_section)
            .child(sub_section)
            .into_any_element()
    }

    /// Embedded Inspect Drawer inside the Teamwork panel (matches Swarm & `"Teamwork Panel Preview"`).
    fn render_teamwork_inspect_drawer(
        &self,
        snapshot: &TeamworkSnapshot,
        dispatch: &RunDispatch,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
        cx: &App,
    ) -> AnyElement {
        let p = theme.palette;
        let run_id = snapshot.run.id.clone();
        let name = dispatch_display_name(snapshot, dispatch);
        let (status_label, status_tone) = dispatch_status_badge(dispatch.status);
        let meta = format_dispatch_meta(dispatch);

        let shell_back = shell.clone();
        let back_run = run_id.clone();

        let listed_session_id = dispatch.session_id.as_ref().and_then(|sid| {
            self.store
                .read(cx)
                .state()
                .agents
                .iter()
                .any(|session| session.id == *sid && !session.unlisted)
                .then(|| sid.clone())
        });
        let has_listed_session = listed_session_id.is_some();
        let top_bar = div()
            .debug_selector(|| "teamwork-inspect-header".to_owned())
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(SPACE_1))
            .p(px(SPACE_3))
            .border_b_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        Button::new("teamwork-inspect-back", "Back")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Compact)
                            .leading_icon(IconName::ArrowLeft)
                            .on_click(move |_, cx| {
                                let _ = shell_back.update(cx, |shell, cx| {
                                    shell.close_teamwork_inspect(&back_run, cx);
                                });
                            }),
                    )
                    .child(dispatch_avatar(&dispatch.kind, AgentIconSize::Small))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child(name.clone()),
                    )
                    .child(Badge::tag(dispatch.role.as_str()).tone(BadgeTone::Neutral))
                    .child(Badge::tag(status_label).tone(status_tone)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(meta),
                    )
                    .when_some(listed_session_id, |row, sid| {
                        let sh = shell.clone();
                        row.child(
                            Button::new(format!("tw-inspect-open-{}", dispatch.id), "Open session")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Compact)
                                .on_click(move |_, cx| {
                                    let _ = sh.update(cx, |shell, cx| {
                                        shell.open_session(&sid, cx);
                                        cx.notify();
                                    });
                                }),
                        )
                    }),
            );

        let is_working = matches!(
            dispatch.status,
            DispatchStatus::Running | DispatchStatus::Starting
        );
        let body: AnyElement = match dispatch.session_id.as_deref() {
            None => empty_inspect_body(
                "No session attached yet",
                "This dispatch has not bound an agent session yet.",
                dispatch,
                theme,
            ),
            Some(sid) => {
                let state = self.store.read(cx).state();
                let transcript = self
                    .chat_transcripts
                    .get(sid)
                    .or_else(|| state.chat.get(sid));
                match transcript {
                    Some(transcript) if !transcript.items().is_empty() => {
                        let rows = transcript_rows_for_activity(transcript, &[], is_working);
                        let assistant_name = ui_agent_kind(&dispatch.kind).label().to_owned();
                        let older = shell.clone();
                        let sid_owned = sid.to_owned();
                        let view = TranscriptView::new(
                            format!("teamwork-dispatch-transcript-{sid}"),
                            rows,
                        )
                        .assistant_name(assistant_name)
                        .on_reach_top(move |_, cx| {
                            let _ =
                                older.update(cx, |shell, cx| shell.load_older_chat(&sid_owned, cx));
                        });
                        div()
                            .debug_selector(|| "teamwork-inspect-transcript".to_owned())
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(view)
                            .into_any_element()
                    }
                    Some(_) | None => empty_inspect_body(
                        if is_working {
                            "Waiting for live output…"
                        } else {
                            "Dispatch transcript summary"
                        },
                        if has_listed_session {
                            "Chat transcripts stream live here in read-only mode; this session can also be opened via Open session."
                        } else {
                            "Chat transcripts stream live here in read-only mode once the agent emits output."
                        },
                        dispatch,
                        theme,
                    ),
                }
            }
        };

        div()
            .debug_selector(|| "teamwork-inspect-drawer".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(body)
            .into_any_element()
    }

    /// Inbox tab matching `"Teamwork Panel Preview"`: `@mention`-highlighted cards + compact bottom composer.
    fn render_inbox_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run_id = &snapshot.run.id;
        let mut col = div()
            .debug_selector(|| "teamwork-inbox-tab".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2));

        if snapshot.messages.is_empty() {
            col = col.child(
                div()
                    .p(px(SPACE_3))
                    .rounded(px(RADIUS_2XL))
                    .border_1()
                    .border_color(p.border.subtle)
                    .bg(p.surface.sunken)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No inbox messages yet."),
            );
        } else {
            for msg in snapshot.messages.iter().rev() {
                let key = section_key_inbox_message(run_id, &msg.id);
                let collapsed = self.work_panel_teamwork.is_section_collapsed(&key, false);
                col = col.child(message_row(
                    run_id,
                    msg,
                    collapsed,
                    toggle_section_callback(shell, key),
                    theme,
                ));
            }
        }

        if let Some(input) = self.work_panel_teamwork.board_inputs.get(run_id).cloned() {
            let target = self.work_panel_teamwork.inbox_recipient_for(run_id);
            let target_label = match target {
                "@role:orchestrator" => "@orchestrator",
                other => other,
            };
            let sh_cycle = shell.clone();
            let rid_cycle = run_id.clone();
            let sh_send = shell.clone();
            let rid_send = run_id.clone();
            let target_owned = target.to_owned();

            col = col.child(
                div()
                    .p(px(SPACE_2))
                    .rounded(px(RADIUS_2XL))
                    .border_1()
                    .border_color(p.border.default)
                    .bg(p.surface.sunken)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id(format!("tw-inbox-target-{run_id}"))
                            .px(px(SPACE_2))
                            .py(px(2.0))
                            .rounded(px(RADIUS_SM))
                            .border_1()
                            .border_color(p.border.subtle)
                            .bg(p.surface.raised)
                            .text_style(TYPE_MONO_SM)
                            .text_color(p.text.primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.fill.hover_raised))
                            .on_click(move |_, _, cx| {
                                let _ = sh_cycle.update(cx, |s, cx| {
                                    s.work_panel_teamwork.cycle_inbox_recipient(&rid_cycle);
                                    cx.notify();
                                });
                            })
                            .child(target_label),
                    )
                    .child(div().flex_1().min_w_0().child(input))
                    .child(
                        Button::new(format!("tw-send-inbox-{run_id}"), "Send")
                            .size(ButtonSize::Compact)
                            .variant(ButtonVariant::Primary)
                            .disabled(busy)
                            .on_click(move |window, cx| {
                                let _ = sh_send.update(cx, |s, cx| {
                                    s.teamwork_send_board_message(
                                        &rid_send,
                                        &target_owned,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    ),
            );
        }

        col.into_any_element()
    }

    fn render_gate_card(
        &self,
        snapshot: &TeamworkSnapshot,
        gate: &RunGate,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run_id = &snapshot.run.id;
        let is_pending = gate.status == GateStatus::Pending;
        let gate_key = section_key_gate(run_id, &gate.id);
        let collapsed = self
            .work_panel_teamwork
            .is_section_collapsed(&gate_key, !is_pending);
        let on_toggle = toggle_section_callback(shell, gate_key);

        let card = div()
            .debug_selector({
                let gid = gate.id.clone();
                move || format!("teamwork-gate-card-{gid}")
            })
            .flex()
            .flex_col()
            .rounded(px(RADIUS_2XL))
            .border_1()
            .border_color(if is_pending {
                p.status.warning_border
            } else {
                p.border.subtle
            })
            .bg(if is_pending {
                p.status.warning_bg
            } else {
                p.surface.sunken
            })
            .overflow_hidden()
            .child(
                div()
                    .id(format!("tw-gate-toggle-{run_id}-{}", gate.id))
                    .debug_selector({
                        let gid = gate.id.clone();
                        move || format!("teamwork-gate-header-{gid}")
                    })
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_raised))
                    .on_click(move |_, window, cx| on_toggle(window, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .child(
                                Badge::tag(if is_pending {
                                    "Pending gate"
                                } else {
                                    gate_type_label(gate.gate_type)
                                })
                                .glyph(IconName::TriangleAlert)
                                .tone(if is_pending {
                                    BadgeTone::Warning
                                } else {
                                    BadgeTone::Info
                                }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TYPE_BODY_STRONG)
                                    .text_color(p.text.primary)
                                    .child(gate.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .text_style(TYPE_MONO_SM)
                                    .text_color(p.text.tertiary)
                                    .child(short_gate_id(&gate.id)),
                            )
                            .child(collapse_chevron(collapsed, theme)),
                    ),
            );

        if collapsed {
            return card.into_any_element();
        }

        let mut body = div()
            .debug_selector({
                let gid = gate.id.clone();
                move || format!("teamwork-gate-body-{gid}")
            })
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .pb(px(SPACE_3))
            .pt(px(SPACE_2))
            .border_t_1()
            .border_color(if is_pending {
                p.status.warning_border
            } else {
                p.border.subtle
            });

        if !gate.body.trim().is_empty() {
            body = body.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(gate.body.clone()),
            );
        }

        if is_pending {
            let mut action_row = div().flex().flex_wrap().items_center().gap(px(SPACE_2));

            if let Some(input) = self.work_panel_teamwork.gate_note_inputs.get(&gate.id) {
                action_row = action_row.child(div().flex_1().min_w(px(140.0)).child(input.clone()));
            }
            if let Some(plan_id) = plan_artifact_id(snapshot) {
                let sh = shell.clone();
                let rid = run_id.clone();
                let aid = plan_id.to_owned();
                action_row = action_row.child(
                    Button::new(format!("tw-gate-{}-plan", gate.id), "View plan.md")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, cx| {
                            let _ = sh.update(cx, |s, cx| {
                                s.work_panel_teamwork
                                    .set_selected_artifact(&rid, aid.clone());
                                s.work_panel_teamwork
                                    .set_tab(&rid, TeamworkPanelTab::Artifacts);
                                cx.notify();
                            });
                        }),
                );
            }

            if !gate.options.is_empty() {
                for (idx, option) in gate.options.iter().enumerate() {
                    let sh = shell.clone();
                    let rid = run_id.to_owned();
                    let gid = gate.id.clone();
                    let opt = option.clone();
                    let is_reject =
                        opt.eq_ignore_ascii_case("reject") || opt.eq_ignore_ascii_case("abort");
                    let status = if gate.gate_type == GateType::Ask {
                        GateStatus::Resolved
                    } else if is_reject {
                        GateStatus::Rejected
                    } else {
                        GateStatus::Approved
                    };
                    action_row = action_row.child(
                        Button::new(format!("tw-gate-{}-opt-{idx}", gate.id), option.clone())
                            .size(ButtonSize::Compact)
                            .variant(if is_reject {
                                ButtonVariant::DangerGhost
                            } else if idx == 0 {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            })
                            .disabled(busy)
                            .on_click(move |window, cx| {
                                let _ = sh.update(cx, |s, cx| {
                                    s.teamwork_resolve_gate(
                                        &rid,
                                        &gid,
                                        status,
                                        Some(opt.clone()),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    );
                }
            } else if gate.gate_type == GateType::Ask {
                let sh = shell.clone();
                let rid = run_id.to_owned();
                let gid = gate.id.clone();
                action_row = action_row.child(
                    Button::new(format!("tw-gate-{}-answer", gate.id), "Submit Answer")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::Primary)
                        .disabled(busy)
                        .on_click(move |window, cx| {
                            let _ = sh.update(cx, |s, cx| {
                                s.teamwork_resolve_gate(
                                    &rid,
                                    &gid,
                                    GateStatus::Resolved,
                                    None,
                                    window,
                                    cx,
                                );
                            });
                        }),
                );
            } else {
                let sh_rej = shell.clone();
                let rid_rej = run_id.to_owned();
                let gid_rej = gate.id.clone();
                action_row = action_row.child(
                    Button::new(format!("tw-gate-{}-reject", gate.id), "Reject")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::DangerGhost)
                        .disabled(busy)
                        .on_click(move |window, cx| {
                            let _ = sh_rej.update(cx, |s, cx| {
                                s.teamwork_resolve_gate(
                                    &rid_rej,
                                    &gid_rej,
                                    GateStatus::Rejected,
                                    Some("rejected".to_owned()),
                                    window,
                                    cx,
                                );
                            });
                        }),
                );
                let sh_app = shell.clone();
                let rid_app = run_id.to_owned();
                let gid_app = gate.id.clone();
                action_row = action_row.child(
                    Button::new(format!("tw-gate-{}-approve", gate.id), "Approve")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::Primary)
                        .disabled(busy)
                        .on_click(move |window, cx| {
                            let _ = sh_app.update(cx, |s, cx| {
                                s.teamwork_resolve_gate(
                                    &rid_app,
                                    &gid_app,
                                    GateStatus::Approved,
                                    Some("approved".to_owned()),
                                    window,
                                    cx,
                                );
                            });
                        }),
                );
            }
            body = body.child(action_row);
        } else if let Some(decision) = &gate.decision {
            body = body.child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(format!("Decision: {decision}")),
            );
        }

        card.child(body).into_any_element()
    }

    /// Artifacts tab matching `"Teamwork Panel Preview"`: vertical list card + Markdown preview / raw toggle viewer.
    fn render_artifacts_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run_id = &snapshot.run.id;
        if snapshot.artifacts.is_empty() {
            return div()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No artifacts recorded yet.")
                .into_any_element();
        }
        let selected_id = self
            .work_panel_teamwork
            .selected_artifact_for(run_id)
            .and_then(|id| {
                snapshot
                    .artifacts
                    .iter()
                    .find(|artifact| artifact.id == id)
                    .map(|artifact| artifact.id.as_str())
            })
            .unwrap_or_else(|| snapshot.artifacts[0].id.as_str());

        let list_key = section_key_artifacts_list(run_id);
        let list_collapsed = self
            .work_panel_teamwork
            .is_section_collapsed(&list_key, false);
        let on_list_toggle = toggle_section_callback(shell, list_key);

        let mut list_card = div()
            .debug_selector(|| "teamwork-artifacts-list".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_2XL))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(
                div()
                    .id(format!("tw-artifacts-list-toggle-{run_id}"))
                    .debug_selector(|| "teamwork-artifacts-list-header".to_owned())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_raised))
                    .on_click(move |_, window, cx| on_list_toggle(window, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .text_style(TYPE_BODY_STRONG)
                                    .text_color(p.text.primary)
                                    .child("Artifacts"),
                            )
                            .child(
                                Badge::tag(format!("{}", snapshot.artifacts.len()))
                                    .tone(BadgeTone::Neutral),
                            ),
                    )
                    .child(collapse_chevron(list_collapsed, theme)),
            );

        if !list_collapsed {
            let mut list_body = div()
                .debug_selector(|| "teamwork-artifacts-list-body".to_owned())
                .flex()
                .flex_col();
            for artifact in &snapshot.artifacts {
                let is_selected = artifact.id == selected_id;
                let sh = shell.clone();
                let rid = run_id.clone();
                let aid = artifact.id.clone();
                let mut item = div()
                    .id(format!("tw-art-{}", artifact.id))
                    .w_full()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_raised))
                    .on_click(move |_, _, cx| {
                        let _ = sh.update(cx, |s, cx| {
                            s.work_panel_teamwork
                                .set_selected_artifact(&rid, aid.clone());
                            cx.notify();
                        });
                    });
                if is_selected {
                    item = item.bg(p.fill.selected_raised);
                }
                item = item
                    .child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(RADIUS_FULL))
                            .flex_none()
                            .when(is_selected, |dot| dot.bg(p.accent.fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_MONO_SM)
                            .text_color(if is_selected {
                                p.text.primary
                            } else {
                                p.text.secondary
                            })
                            .child(artifact.name.clone()),
                    )
                    .child(Badge::tag(artifact_kind_label(artifact.kind)).tone(BadgeTone::Neutral));
                list_body = list_body.child(item);
            }
            list_card = list_card.child(list_body);
        }

        let selected: Option<&RunArtifact> = snapshot
            .artifacts
            .iter()
            .find(|artifact| artifact.id == selected_id);
        let raw_mode = self.work_panel_teamwork.is_artifact_raw(run_id);

        let viewer = selected.map_or_else(
            || div().into_any_element(),
            |artifact| {
                let viewer_key = section_key_artifact_viewer(run_id, &artifact.id);
                let viewer_collapsed = self
                    .work_panel_teamwork
                    .is_section_collapsed(&viewer_key, false);
                let on_viewer_toggle = toggle_section_callback(shell, viewer_key);
                let sh = shell.clone();
                let rid = run_id.clone();
                let toggle_icon = if raw_mode {
                    IconName::Eye
                } else {
                    IconName::Code
                };
                let toggle_label = if raw_mode {
                    "Preview Markdown"
                } else {
                    "View raw Markdown"
                };

                let mut viewer_card = div()
                    .debug_selector(|| "teamwork-artifact-viewer".to_owned())
                    .flex()
                    .flex_col()
                    .rounded(px(RADIUS_2XL))
                    .border_1()
                    .border_color(p.border.subtle)
                    .bg(p.surface.sunken)
                    .overflow_hidden()
                    .child(
                        div()
                            .id(format!(
                                "tw-artifact-viewer-toggle-{run_id}-{}",
                                artifact.id
                            ))
                            .debug_selector(|| "teamwork-artifact-viewer-header".to_owned())
                            .px(px(SPACE_3))
                            .py(px(6.0))
                            .when(!viewer_collapsed, |d| {
                                d.border_b_1().border_color(p.border.subtle)
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.fill.hover_raised))
                            .on_click(move |_, window, cx| on_viewer_toggle(window, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_style(TYPE_MONO_SM)
                                    .text_color(p.text.primary)
                                    .child(artifact.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .child(
                                                IconButton::new(
                                                    format!("tw-art-mode-{run_id}"),
                                                    toggle_icon,
                                                    toggle_label,
                                                )
                                                .size(ButtonSize::Compact)
                                                .variant(IconButtonVariant::Ghost)
                                                .toggle(raw_mode)
                                                .on_click(move |_, cx| {
                                                    let _ = sh.update(cx, |s, cx| {
                                                        s.work_panel_teamwork
                                                            .toggle_artifact_raw(&rid);
                                                        cx.notify();
                                                    });
                                                }),
                                            ),
                                    )
                                    .child(collapse_chevron(viewer_collapsed, theme)),
                            ),
                    );

                if !viewer_collapsed {
                    let body: AnyElement = if raw_mode {
                        div()
                            .p(px(SPACE_3))
                            .text_style(TYPE_MONO_SM)
                            .text_color(p.text.secondary)
                            .child(artifact.content.clone())
                            .into_any_element()
                    } else {
                        render_artifact_markdown(&artifact.content, theme)
                    };
                    viewer_card = viewer_card.child(
                        div()
                            .debug_selector(|| "teamwork-artifact-viewer-body".to_owned())
                            .child(body),
                    );
                }

                viewer_card.into_any_element()
            },
        );

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(list_card)
            .child(viewer)
            .into_any_element()
    }

    fn render_milestones_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let mut milestones = snapshot.milestones.clone();
        milestones.sort_by_key(|m| m.seq);
        let mut col = div()
            .debug_selector(|| "teamwork-milestones-tab".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_3));

        if milestones.is_empty() && snapshot.tasks.is_empty() {
            return div()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No milestones or tasks yet.")
                .into_any_element();
        }

        for milestone in &milestones {
            let tasks: Vec<&RunTask> = snapshot
                .tasks
                .iter()
                .filter(|task| task.milestone_id.as_deref() == Some(milestone.id.as_str()))
                .collect();
            let key = section_key_milestone_tab(&snapshot.run.id, &milestone.id);
            let default_collapsed = milestone.status == MilestoneStatus::Completed;
            let collapsed = self
                .work_panel_teamwork
                .is_section_collapsed(&key, default_collapsed);
            col = col.child(milestone_card(
                &snapshot.run.id,
                milestone,
                &tasks,
                &snapshot.dispatches,
                collapsed,
                toggle_section_callback(shell, key),
                shell,
                theme,
            ));
        }

        let unassigned: Vec<&RunTask> = snapshot
            .tasks
            .iter()
            .filter(|task| {
                task.milestone_id
                    .as_deref()
                    .is_none_or(|mid| !milestones.iter().any(|m| m.id == mid))
            })
            .collect();
        if !unassigned.is_empty() {
            let unassigned_key = section_key_milestones_unassigned(&snapshot.run.id);
            let unassigned_collapsed = self
                .work_panel_teamwork
                .is_section_collapsed(&unassigned_key, false);
            let on_toggle = toggle_section_callback(shell, unassigned_key);
            let mut box_div = div()
                .debug_selector(|| "teamwork-milestones-unassigned".to_owned())
                .flex()
                .flex_col()
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .overflow_hidden()
                .child(
                    div()
                        .id(format!(
                            "tw-milestones-unassigned-toggle-{}",
                            snapshot.run.id
                        ))
                        .debug_selector(|| "teamwork-milestones-unassigned-header".to_owned())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_3))
                        .py(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.fill.hover_raised))
                        .on_click(move |_, window, cx| on_toggle(window, cx))
                        .child(section_heading("Unassigned Tasks", theme))
                        .child(collapse_chevron(unassigned_collapsed, theme)),
                );
            if !unassigned_collapsed {
                let mut body = div()
                    .debug_selector(|| "teamwork-milestones-unassigned-body".to_owned())
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .px(px(SPACE_3))
                    .pb(px(SPACE_3))
                    .pt(px(SPACE_2))
                    .border_t_1()
                    .border_color(p.border.subtle);
                for task in unassigned {
                    body = body.child(task_row(
                        &snapshot.run.id,
                        task,
                        &snapshot.dispatches,
                        shell,
                        theme,
                    ));
                }
                box_div = box_div.child(body);
            }
            col = col.child(box_div);
        }

        col.into_any_element()
    }
}

fn render_cancel_confirm_banner(
    run_id: &str,
    busy: bool,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let sh_keep = shell.clone();
    let rid_keep = run_id.to_owned();
    let sh_yes = shell.clone();
    let rid_yes = run_id.to_owned();

    div()
        .debug_selector(|| "teamwork-cancel-banner".to_owned())
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .border_b_1()
        .border_color(p.status.danger_border)
        .bg(p.status.danger_bg)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TYPE_CAPTION)
                .text_color(p.status.danger_fg)
                .child("Cancel run? Stops active worker dispatches and halts further scheduling."),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(SPACE_1))
                .child(
                    Button::new(format!("tw-cancel-keep-{run_id}"), "Keep")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, cx| {
                            let _ = sh_keep.update(cx, |s, cx| {
                                s.work_panel_teamwork.confirm_cancel_runs.remove(&rid_keep);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new(format!("tw-cancel-confirm-{run_id}"), "Confirm cancel")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::Danger)
                        .disabled(busy)
                        .on_click(move |_, cx| {
                            let _ = sh_yes.update(cx, |s, cx| {
                                s.teamwork_set_phase(&rid_yes, RunPhase::Cancelled, cx);
                            });
                        }),
                ),
        )
        .into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "dispatch card needs explicit collapsed flag and toggle callback without shell state"
)]
fn render_agent_dispatch_card(
    snapshot: &TeamworkSnapshot,
    dispatch: &RunDispatch,
    display_name: String,
    show_rotate: bool,
    busy: bool,
    collapsed: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let (status_label, status_tone) = dispatch_status_badge(dispatch.status);
    let meta = format_dispatch_meta(dispatch);
    let task_desc = dispatch
        .task_id
        .as_deref()
        .and_then(|tid| snapshot.tasks.iter().find(|t| t.id == tid))
        .map(|t| t.title.clone())
        .or_else(|| {
            dispatch
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            dispatch
                .error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });

    let card = div()
        .debug_selector({
            let did = dispatch.id.clone();
            move || format!("teamwork-agent-card-{did}")
        })
        .flex()
        .flex_col()
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .overflow_hidden()
        .child(
            div()
                .id(format!(
                    "tw-agent-dispatch-toggle-{}-{}",
                    snapshot.run.id, dispatch.id
                ))
                .debug_selector({
                    let did = dispatch.id.clone();
                    move || format!("teamwork-agent-card-header-{did}")
                })
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_2))
                .py(px(SPACE_2))
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, window, cx| on_toggle(window, cx))
                .child(dispatch_avatar(&dispatch.kind, AgentIconSize::Medium))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .text_style(TYPE_BODY_STRONG)
                                        .text_color(p.text.primary)
                                        .child(display_name),
                                )
                                .child(Badge::tag(dispatch.role.as_str()).tone(BadgeTone::Neutral))
                                .child(Badge::tag(status_label).tone(status_tone)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(meta),
                        ),
                )
                .child(collapse_chevron(collapsed, theme)),
        );

    if collapsed {
        return card.into_any_element();
    }

    let sh_inspect = shell.clone();
    let rid_inspect = snapshot.run.id.clone();
    let did_inspect = dispatch.id.clone();
    let sid_inspect = dispatch.session_id.clone();

    let mut action_row = div().flex().items_center().justify_end().gap(px(SPACE_1));
    if show_rotate {
        let sh_rot = shell.clone();
        let rid_rot = snapshot.run.id.clone();
        action_row = action_row.child(
            IconButton::new(
                format!("tw-rotate-{}", dispatch.id),
                IconName::RotateCw,
                "Rotate orchestrator",
            )
            .size(ButtonSize::Compact)
            .variant(IconButtonVariant::Ghost)
            .disabled(busy)
            .on_click(move |_, cx| {
                let _ = sh_rot.update(cx, |s, cx| s.teamwork_rotate_run(&rid_rot, cx));
            }),
        );
    }
    action_row = action_row.child(
        Button::new(format!("tw-inspect-{}", dispatch.id), "Inspect")
            .size(ButtonSize::Compact)
            .variant(ButtonVariant::Ghost)
            .on_click(move |_, cx| {
                let _ = sh_inspect.update(cx, |s, cx| {
                    s.inspect_teamwork_dispatch(
                        &rid_inspect,
                        did_inspect.clone(),
                        sid_inspect.clone(),
                        cx,
                    );
                });
            }),
    );

    card.child(
        div()
            .debug_selector({
                let did = dispatch.id.clone();
                move || format!("teamwork-agent-card-body-{did}")
            })
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .px(px(SPACE_2))
            .pb(px(SPACE_2))
            .pt(px(SPACE_1))
            .border_t_1()
            .border_color(p.border.subtle)
            .when_some(task_desc, |body, desc| {
                body.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(desc),
                )
            })
            .child(action_row),
    )
    .into_any_element()
}

fn empty_inspect_body(
    title: &'static str,
    detail: &'static str,
    dispatch: &RunDispatch,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let mut col = div()
        .debug_selector(|| "teamwork-inspect-empty".to_owned())
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p(px(SPACE_4))
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child(title),
        )
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(detail),
        );

    if let Some(summary) = dispatch
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        col = col.child(
            div()
                .w_full()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(summary.to_owned()),
        );
    }
    if let Some(err) = dispatch
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        col = col.child(
            div()
                .w_full()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_2XL))
                .border_1()
                .border_color(p.status.danger_border)
                .bg(p.status.danger_bg)
                .text_style(TYPE_BODY_SM)
                .text_color(p.status.danger_fg)
                .child(err.to_owned()),
        );
    }
    col.into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "milestone card needs explicit collapsed flag and toggle callback without shell state"
)]
fn milestone_card(
    run_id: &str,
    milestone: &RunMilestone,
    tasks: &[&RunTask],
    dispatches: &[RunDispatch],
    collapsed: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let (status_label, status_tone) = milestone_status_badge(milestone.status);
    let card = div()
        .debug_selector({
            let mid = milestone.id.clone();
            move || format!("teamwork-milestone-card-{mid}")
        })
        .flex()
        .flex_col()
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .overflow_hidden()
        .child(
            div()
                .id(format!("tw-milestones-ms-toggle-{run_id}-{}", milestone.id))
                .debug_selector({
                    let mid = milestone.id.clone();
                    move || format!("teamwork-milestone-card-header-{mid}")
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(10.0))
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, window, cx| on_toggle(window, cx))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(format!("M{} · {}", milestone.seq, milestone.title)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(Badge::tag(status_label).tone(status_tone))
                        .child(collapse_chevron(collapsed, theme)),
                ),
        );

    if collapsed {
        return card.into_any_element();
    }

    let mut body = div()
        .debug_selector({
            let mid = milestone.id.clone();
            move || format!("teamwork-milestone-card-body-{mid}")
        })
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .pb(px(SPACE_3))
        .pt(px(SPACE_2))
        .border_t_1()
        .border_color(p.border.subtle);

    if !milestone.goal.trim().is_empty() {
        body = body.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(milestone.goal.clone()),
        );
    }
    if let Some(checkpoint) = &milestone.checkpoint_ref {
        body = body.child(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.tertiary)
                .child(format!("Checkpoint: {checkpoint}")),
        );
    }
    for task in tasks {
        body = body.child(task_row(run_id, task, dispatches, shell, theme));
    }
    card.child(body).into_any_element()
}

fn task_row(
    run_id: &str,
    task: &RunTask,
    dispatches: &[RunDispatch],
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let (status_label, status_tone) = task_status_badge(task.status);
    let role = task.role.unwrap_or(OrchestrationRole::Worker);
    let latest_dispatch = dispatches
        .iter()
        .rev()
        .find(|d| d.task_id.as_deref() == Some(task.id.as_str()));

    let mut meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1))
        .child(Badge::tag(role.as_str()).tone(BadgeTone::Neutral))
        .child(Badge::tag(status_label).tone(status_tone));
    if task.circuit_broken {
        meta = meta.child(Badge::tag("Circuit broken").tone(BadgeTone::Danger));
    }
    if task.max_attempts > 0 {
        meta = meta.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(format!("{}/{}", task.attempt_count, task.max_attempts)),
        );
    }
    if let Some(dispatch) = latest_dispatch {
        let label = format!("{} · {}", dispatch.kind, dispatch.role.as_str());
        meta = meta.child(inspect_pill(
            format!("tw-ms-task-pill-{}", task.id),
            label,
            None,
            run_id,
            Some(dispatch),
            shell,
            theme,
        ));
    }

    let mut row = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.canvas)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(task.title.clone()),
                )
                .child(meta),
        );

    if !task.owned_paths.is_empty() {
        row = row.child(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.tertiary)
                .child(format!("Paths: {}", task.owned_paths.join(", "))),
        );
    }
    row.into_any_element()
}

fn message_row(
    run_id: &str,
    msg: &RunMessage,
    collapsed: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let sender_tone = if msg.sender_role == "orchestrator" {
        BadgeTone::Accent
    } else {
        BadgeTone::Neutral
    };
    let kind_tone = match msg.kind {
        MessageKind::WorkerDone => BadgeTone::Success,
        MessageKind::Alert => BadgeTone::Warning,
        _ => BadgeTone::Info,
    };

    let card = div()
        .debug_selector({
            let mid = msg.id.clone();
            move || format!("teamwork-inbox-msg-card-{mid}")
        })
        .flex()
        .flex_col()
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .overflow_hidden()
        .child(
            div()
                .id(format!("tw-inbox-msg-toggle-{run_id}-{}", msg.id))
                .debug_selector({
                    let mid = msg.id.clone();
                    move || format!("teamwork-inbox-msg-header-{mid}")
                })
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_1))
                .px(px(SPACE_2))
                .py(px(SPACE_2))
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, window, cx| on_toggle(window, cx))
                .child(
                    div()
                        .text_style(TYPE_MONO_SM)
                        .text_color(p.text.tertiary)
                        .child(format!("#{}", msg.seq)),
                )
                .child(Badge::tag(msg.sender_role.clone()).tone(sender_tone))
                .child(Badge::tag(msg.kind.as_str()).tone(kind_tone))
                .child(div().flex_1())
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(format!("-> {}", msg.recipient)),
                )
                .child(collapse_chevron(collapsed, theme)),
        );

    if collapsed {
        return card.into_any_element();
    }

    let highlight_style = HighlightStyle {
        color: Some(p.accent.fg.into()),
        background_color: Some(p.accent.subtle_raised.into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    let runs: Vec<(Range<usize>, HighlightStyle)> = mention_ranges(&msg.body)
        .into_iter()
        .map(|range| (range, highlight_style))
        .collect();

    card.child(
        div()
            .debug_selector({
                let mid = msg.id.clone();
                move || format!("teamwork-inbox-msg-body-{mid}")
            })
            .px(px(SPACE_2))
            .pb(px(SPACE_2))
            .pt(px(SPACE_1))
            .border_t_1()
            .border_color(p.border.subtle)
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.secondary)
            .child(StyledText::new(msg.body.clone()).with_highlights(runs)),
    )
    .into_any_element()
}

fn mention_ranges(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && i + 1 < bytes.len()
        {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b':' | b'_' | b'-'))
            {
                i += 1;
            }
            if i > start + 1 {
                ranges.push(start..i);
            }
        } else {
            i += 1;
        }
    }
    ranges
}

fn render_artifact_markdown(content: &str, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let mut out = div().p(px(SPACE_3)).flex().flex_col().gap(px(SPACE_2));

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(h1) = line.strip_prefix("# ") {
            out = out.child(
                div()
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child(strip_inline_md(h1)),
            );
        } else if let Some(h2) = line.strip_prefix("## ") {
            out = out.child(
                div()
                    .pt(px(SPACE_1))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child(strip_inline_md(h2)),
            );
        } else if let Some(checked) = line
            .strip_prefix("- [x] ")
            .or_else(|| line.strip_prefix("- [X] "))
        {
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        Icon::new(IconName::Check)
                            .size(IconSize::XSmall)
                            .color(p.status.success_fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(strip_inline_md(checked)),
                    ),
            );
        } else if let Some(unchecked) = line.strip_prefix("- [ ] ") {
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        Icon::new(IconName::Circle)
                            .size(IconSize::XSmall)
                            .color(p.text.tertiary),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(strip_inline_md(unchecked)),
                    ),
            );
        } else if let Some(bullet) = line.strip_prefix("- ") {
            out = out.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(SPACE_1))
                    .pl(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.tertiary)
                            .child("•"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(strip_inline_md(bullet)),
                    ),
            );
        } else {
            out = out.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(strip_inline_md(line)),
            );
        }
    }
    out.into_any_element()
}

fn strip_inline_md(text: &str) -> String {
    text.replace("**", "").replace('`', "")
}

fn section_heading(title: &str, theme: &Theme) -> AnyElement {
    div()
        .text_style(TYPE_BODY_STRONG)
        .text_color(theme.palette.text.primary)
        .child(title.to_owned())
        .into_any_element()
}

fn ui_agent_kind(kind: &str) -> UiAgentKind {
    agent_kind(agent_of_kind(kind))
}

fn dispatch_avatar(kind: &str, size: AgentIconSize) -> AnyElement {
    AgentIcon::new(ui_agent_kind(kind))
        .size(size)
        .into_any_element()
}

fn dispatch_display_name(snapshot: &TeamworkSnapshot, dispatch: &RunDispatch) -> String {
    if let Some(tid) = dispatch.task_id.as_deref()
        && let Some(task) = snapshot.tasks.iter().find(|t| t.id == tid)
    {
        let short = task.title.split('·').next().unwrap_or(&task.title).trim();
        if !short.is_empty() && short.chars().count() <= 28 {
            return format!("{} · {}", dispatch.role.as_str(), short);
        }
    }
    let tail = dispatch
        .id
        .chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!("{}-{tail}", dispatch.role.as_str())
}

fn format_dispatch_meta(dispatch: &RunDispatch) -> String {
    let mut parts = vec![dispatch.kind.clone()];
    if let Some(model) = dispatch
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(model.to_owned());
    }
    if let Some(effort) = dispatch
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(effort.to_owned());
    }
    if let Some(branch) = dispatch
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(branch.to_owned());
    } else if dispatch.role.is_read_only() {
        parts.push("read_only".to_owned());
    }
    parts.join(" · ")
}

fn dispatch_status_badge(status: DispatchStatus) -> (&'static str, BadgeTone) {
    match status {
        DispatchStatus::Running | DispatchStatus::Starting => ("Working", BadgeTone::Accent),
        DispatchStatus::Completed => ("Done", BadgeTone::Success),
        DispatchStatus::Failed | DispatchStatus::Lost => ("Failed", BadgeTone::Danger),
        DispatchStatus::Cancelled => ("Stopped", BadgeTone::Danger),
        DispatchStatus::Unknown => ("Unknown", BadgeTone::Neutral),
    }
}

pub(super) fn phase_badge(
    phase: RunPhase,
    pause_reason: Option<PauseReason>,
) -> (String, BadgeTone) {
    match phase {
        RunPhase::Planning => ("Planning".to_owned(), BadgeTone::Info),
        RunPhase::AwaitingPlanApproval => ("Awaiting Approval".to_owned(), BadgeTone::Warning),
        RunPhase::Running => ("Running".to_owned(), BadgeTone::Accent),
        RunPhase::Paused => {
            let label = match pause_reason {
                Some(reason) => format!("Paused ({})", reason.as_str()),
                None => "Paused".to_owned(),
            };
            (label, BadgeTone::Warning)
        }
        RunPhase::Completed => ("Completed".to_owned(), BadgeTone::Success),
        RunPhase::Failed => ("Failed".to_owned(), BadgeTone::Danger),
        RunPhase::Cancelled => ("Cancelled".to_owned(), BadgeTone::Neutral),
        RunPhase::Unknown => ("Unknown".to_owned(), BadgeTone::Neutral),
    }
}

fn integrity_label(mode: IntegrityMode) -> &'static str {
    match mode {
        IntegrityMode::Fast => "Fast",
        IntegrityMode::Balanced => "Balanced",
        IntegrityMode::Strict => "Strict",
        IntegrityMode::Unknown => "Unknown",
    }
}

fn milestone_status_badge(status: MilestoneStatus) -> (&'static str, BadgeTone) {
    match status {
        MilestoneStatus::Pending => ("Pending", BadgeTone::Neutral),
        MilestoneStatus::Active => ("Active", BadgeTone::Accent),
        MilestoneStatus::Verifying => ("Verifying", BadgeTone::Info),
        MilestoneStatus::Completed => ("Done", BadgeTone::Success),
        MilestoneStatus::Failed => ("Failed", BadgeTone::Danger),
        MilestoneStatus::Blocked => ("Blocked", BadgeTone::Warning),
        MilestoneStatus::Unknown => ("Unknown", BadgeTone::Neutral),
    }
}

fn task_status_badge(status: RunTaskStatus) -> (&'static str, BadgeTone) {
    match status {
        RunTaskStatus::Pending => ("Pending", BadgeTone::Neutral),
        RunTaskStatus::Ready => ("Ready", BadgeTone::Info),
        RunTaskStatus::Dispatched => ("Running", BadgeTone::Accent),
        RunTaskStatus::Completed => ("Done", BadgeTone::Success),
        RunTaskStatus::Failed => ("Failed", BadgeTone::Danger),
        RunTaskStatus::Blocked => ("Blocked", BadgeTone::Warning),
        RunTaskStatus::Unknown => ("Unknown", BadgeTone::Neutral),
    }
}

pub(super) fn gate_type_label(kind: GateType) -> &'static str {
    match kind {
        GateType::PlanApproval => "Plan Approval",
        GateType::Escalation => "Escalation",
        GateType::MergeConflict => "Merge Conflict",
        GateType::Ask => "Question",
        GateType::SuccessAudit => "Success Audit",
        GateType::Unknown => "Gate",
    }
}

fn artifact_kind_label(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Plan => "Plan",
        ArtifactKind::Spec => "Spec",
        ArtifactKind::Handoff => "Handoff",
        ArtifactKind::AuditReport => "Audit",
        ArtifactKind::SuccessAudit => "Success Audit",
        ArtifactKind::DiffSummary => "Diff",
        ArtifactKind::Note => "Note",
        ArtifactKind::Unknown => "Artifact",
    }
}

fn short_gate_id(id: &str) -> String {
    if id.len() <= 16 {
        id.to_owned()
    } else {
        format!("…{}", &id[id.len() - 10..])
    }
}

fn short_checkpoint_ref(checkpoint: &str) -> String {
    if let Some(last) = checkpoint.rsplit('/').next()
        && checkpoint.len() > 18
    {
        format!("refs/.../{last}")
    } else {
        checkpoint.to_owned()
    }
}

fn overview_goal_text(snapshot: &TeamworkSnapshot) -> Option<String> {
    if let Some(artifact) = snapshot
        .artifacts
        .iter()
        .rev()
        .find(|a| a.kind == ArtifactKind::Plan && !a.content.trim().is_empty())
        .or_else(|| {
            snapshot
                .artifacts
                .iter()
                .rev()
                .find(|a| a.kind == ArtifactKind::Spec && !a.content.trim().is_empty())
        })
    {
        return Some(artifact.content.clone());
    }

    let active_goals: Vec<String> = snapshot
        .milestones
        .iter()
        .filter(|m| {
            matches!(
                m.status,
                MilestoneStatus::Active | MilestoneStatus::Verifying
            )
        })
        .filter(|m| !m.goal.trim().is_empty())
        .map(|m| format!("M{}: {}", m.seq, m.goal.trim()))
        .collect();
    if !active_goals.is_empty() {
        return Some(active_goals.join("\n\n"));
    }

    let mut milestones = snapshot.milestones.clone();
    milestones.sort_by_key(|m| m.seq);
    let all_goals: Vec<String> = milestones
        .into_iter()
        .filter(|m| !m.goal.trim().is_empty())
        .map(|m| format!("M{}: {}", m.seq, m.goal.trim()))
        .collect();
    if all_goals.is_empty() {
        None
    } else {
        Some(all_goals.join("\n\n"))
    }
}

fn plan_artifact_id(snapshot: &TeamworkSnapshot) -> Option<&str> {
    snapshot
        .artifacts
        .iter()
        .rev()
        .find(|a| a.kind == ArtifactKind::Plan)
        .or_else(|| {
            snapshot
                .artifacts
                .iter()
                .rev()
                .find(|a| a.kind == ArtifactKind::Spec)
        })
        .map(|a| a.id.as_str())
}

fn overview_summary_visual(
    snapshot: &TeamworkSnapshot,
    theme: &Theme,
) -> (IconName, Hsla, &'static str) {
    let p = theme.palette;
    let phase = snapshot.run.phase.unwrap_or_default();
    if matches!(phase, RunPhase::Cancelled | RunPhase::Failed) {
        return (IconName::CircleAlert, p.status.danger_fg.into(), "stopped");
    }
    if snapshot.pending_gates_count() > 0
        || matches!(phase, RunPhase::AwaitingPlanApproval | RunPhase::Paused)
    {
        return (IconName::Clock, p.status.warning_fg.into(), "waiting");
    }
    let total = snapshot.tasks.len();
    let completed = snapshot
        .tasks
        .iter()
        .filter(|t| t.status == RunTaskStatus::Completed)
        .count();
    if total > 0 && completed == total {
        return (IconName::CircleCheck, p.status.success_fg.into(), "done");
    }
    (IconName::LoaderCircle, p.accent.fg.into(), "running")
}

fn non_running_overview_tasks(tasks: &[RunTask]) -> (Vec<&RunTask>, Vec<&RunTask>, Vec<&RunTask>) {
    let mut queued = Vec::new();
    let mut stopped = Vec::new();
    let mut completed = Vec::new();
    for task in tasks {
        match task.status {
            RunTaskStatus::Dispatched => {}
            RunTaskStatus::Completed => completed.push(task),
            RunTaskStatus::Failed => stopped.push(task),
            RunTaskStatus::Pending
            | RunTaskStatus::Ready
            | RunTaskStatus::Blocked
            | RunTaskStatus::Unknown => queued.push(task),
        }
    }
    (queued, stopped, completed)
}

fn group_tasks_into_waves<'a>(tasks: &[&'a RunTask]) -> Vec<(String, Vec<&'a RunTask>)> {
    if tasks.is_empty() {
        return Vec::new();
    }
    let by_id: HashMap<&str, &RunTask> = tasks.iter().map(|t| (t.id.as_str(), *t)).collect();
    let mut depths: HashMap<&str, usize> = HashMap::new();

    fn compute_depth<'a>(
        id: &'a str,
        by_id: &HashMap<&'a str, &'a RunTask>,
        depths: &mut HashMap<&'a str, usize>,
        visiting: &mut BTreeSet<&'a str>,
    ) -> usize {
        if let Some(&cached) = depths.get(id) {
            return cached;
        }
        if !visiting.insert(id) {
            return 0;
        }
        let depth = by_id
            .get(id)
            .map(|task| {
                task.depends_on
                    .iter()
                    .filter_map(|dep| {
                        let dep_id = dep.as_str();
                        by_id
                            .contains_key(dep_id)
                            .then(|| compute_depth(dep_id, by_id, depths, visiting) + 1)
                    })
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        visiting.remove(id);
        depths.insert(id, depth);
        depth
    }

    for task in tasks {
        let mut visiting = BTreeSet::new();
        compute_depth(task.id.as_str(), &by_id, &mut depths, &mut visiting);
    }

    let mut grouped: BTreeMap<usize, Vec<&'a RunTask>> = BTreeMap::new();
    for task in tasks {
        let depth = depths.get(task.id.as_str()).copied().unwrap_or(0);
        grouped.entry(depth).or_default().push(*task);
    }

    grouped
        .into_iter()
        .enumerate()
        .map(|(idx, (_, wave_tasks))| {
            let wave_num = idx + 1;
            let all_explorer = wave_tasks
                .iter()
                .all(|t| t.role == Some(OrchestrationRole::Explorer));
            let all_verifier = wave_tasks.iter().all(|t| {
                matches!(
                    t.role,
                    Some(
                        OrchestrationRole::Critic
                            | OrchestrationRole::Challenger
                            | OrchestrationRole::Auditor
                            | OrchestrationRole::SuccessAuditor
                    )
                )
            });
            let all_writer = wave_tasks.iter().all(|t| {
                matches!(
                    t.role.unwrap_or(OrchestrationRole::Worker),
                    OrchestrationRole::Worker
                )
            });

            let label = if all_explorer {
                format!("Wave {wave_num} · Scoping (read_only)")
            } else if all_verifier {
                format!("Wave {wave_num} · Verification (read_only)")
            } else if all_writer && wave_tasks.len() > 1 {
                format!("Wave {wave_num} · Parallel writers")
            } else if all_writer {
                format!("Wave {wave_num} · Implementation")
            } else {
                format!("Wave {wave_num}")
            };
            (label, wave_tasks)
        })
        .collect()
}

fn progress_fill_width(done: usize, total: usize) -> f32 {
    if total == 0 {
        return 0.0;
    }
    ((done as f32 / total as f32).clamp(0.0, 1.0)) * PROGRESS_TRACK_WIDTH
}

fn progress_track(fill_width: f32, fill_color: Hsla, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .w(px(PROGRESS_TRACK_WIDTH))
        .h(px(4.0))
        .rounded(px(RADIUS_FULL))
        .bg(p.border.subtle)
        .overflow_hidden()
        .flex_none()
        .child(
            div()
                .h_full()
                .w(px(fill_width))
                .rounded(px(RADIUS_FULL))
                .bg(fill_color),
        )
        .into_any_element()
}

fn subgroup_header(title: &str, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .px(px(SPACE_3))
        .py(px(SPACE_1))
        .border_t_1()
        .border_color(p.border.subtle)
        .bg(p.surface.canvas)
        .text_style(TYPE_CAPTION)
        .text_color(p.text.tertiary)
        .child(title.to_owned())
        .into_any_element()
}

fn inspect_pill(
    id: String,
    label: String,
    dot_color: Option<Hsla>,
    run_id: &str,
    dispatch: Option<&RunDispatch>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .h(px(22.0))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_FULL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.raised)
        .text_style(TYPE_CAPTION)
        .text_color(if dispatch.is_some() {
            p.text.primary
        } else {
            p.text.tertiary
        })
        .when_some(dot_color, |d, color| {
            d.child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(RADIUS_FULL))
                    .bg(color),
            )
        })
        .child(label);

    if let Some(d) = dispatch {
        let sh = shell.clone();
        let rid = run_id.to_owned();
        let did = d.id.clone();
        let sid = d.session_id.clone();
        base.id(id)
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                let _ = sh.update(cx, |shell, cx| {
                    shell.inspect_teamwork_dispatch(&rid, did.clone(), sid.clone(), cx);
                });
            })
            .into_any_element()
    } else {
        base.into_any_element()
    }
}

fn render_teamwork_running_card(
    snapshot: &TeamworkSnapshot,
    collapsed: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let paused = snapshot.run.phase == Some(RunPhase::Paused);
    let mut rows: Vec<(String, String, Option<&RunDispatch>, String, String)> = Vec::new();
    let mut covered_task_ids: BTreeSet<&str> = BTreeSet::new();

    for dispatch in snapshot
        .dispatches
        .iter()
        .filter(|d| matches!(d.status, DispatchStatus::Starting | DispatchStatus::Running))
    {
        let task = dispatch
            .task_id
            .as_deref()
            .and_then(|tid| snapshot.tasks.iter().find(|t| t.id == tid));
        if let Some(t) = task {
            covered_task_ids.insert(t.id.as_str());
        }
        let title = task
            .map(|t| t.title.clone())
            .or_else(|| dispatch.summary.clone())
            .unwrap_or_else(|| format!("Dispatch {}", dispatch.id));
        let mut detail_parts = vec![dispatch.role.as_str().to_owned(), dispatch.kind.clone()];
        if let Some(model) = dispatch.model.as_deref().filter(|m| !m.is_empty()) {
            detail_parts.push(model.to_owned());
        }
        if let Some(t) = task
            && !t.owned_paths.is_empty()
        {
            detail_parts.push(t.owned_paths.join(", "));
        } else if let Some(branch) = &dispatch.branch {
            detail_parts.push(branch.clone());
        }
        if let Some(t) = task
            && t.max_attempts > 0
        {
            detail_parts.push(format!("attempt {}/{}", t.attempt_count, t.max_attempts));
        }
        let pill_label = format!("{} · {}", dispatch.kind, dispatch.role.as_str());
        rows.push((
            format!("tw-run-disp-{}", dispatch.id),
            title,
            Some(dispatch),
            detail_parts.join(" · "),
            pill_label,
        ));
    }

    for task in snapshot.tasks.iter().filter(|t| {
        t.status == RunTaskStatus::Dispatched && !covered_task_ids.contains(t.id.as_str())
    }) {
        let role = task.role.unwrap_or(OrchestrationRole::Worker);
        let mut detail_parts = vec![role.as_str().to_owned()];
        if !task.owned_paths.is_empty() {
            detail_parts.push(task.owned_paths.join(", "));
        }
        if task.max_attempts > 0 {
            detail_parts.push(format!(
                "attempt {}/{}",
                task.attempt_count, task.max_attempts
            ));
        }
        let latest = snapshot
            .dispatches
            .iter()
            .rev()
            .find(|d| d.task_id.as_deref() == Some(task.id.as_str()));
        let pill_label = latest
            .map(|d| format!("{} · {}", d.kind, d.role.as_str()))
            .unwrap_or_else(|| role.as_str().to_owned());
        rows.push((
            format!("tw-run-task-{}", task.id),
            task.title.clone(),
            latest,
            detail_parts.join(" · "),
            pill_label,
        ));
    }

    let active_count = rows.len();
    let (dot_color, badge_label, badge_tone): (Hsla, String, BadgeTone) = if paused {
        (
            p.status.warning_fg.into(),
            format!("{active_count} paused"),
            BadgeTone::Warning,
        )
    } else if active_count > 0 {
        (
            p.accent.default.into(),
            format!("{active_count} active"),
            BadgeTone::Accent,
        )
    } else {
        (
            p.text.tertiary.into(),
            "0 active".to_owned(),
            BadgeTone::Neutral,
        )
    };

    let mut card = div()
        .debug_selector(|| "teamwork-overview-running".to_owned())
        .flex()
        .flex_col()
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .overflow_hidden()
        .child(
            div()
                .id(format!("tw-running-toggle-{}", snapshot.run.id))
                .debug_selector(|| "teamwork-overview-running-header".to_owned())
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, window, cx| on_toggle(window, cx))
                .child(
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(RADIUS_FULL))
                        .bg(dot_color)
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child("Running"),
                )
                .child(Badge::tag(badge_label).tone(badge_tone))
                .child(collapse_chevron(collapsed, theme)),
        );

    if collapsed {
        return card.into_any_element();
    }

    if rows.is_empty() {
        return card
            .child(
                div()
                    .debug_selector(|| "teamwork-overview-running-empty".to_owned())
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No active dispatches"),
            )
            .into_any_element();
    }

    let (row_icon, row_icon_color): (IconName, Hsla) = if paused {
        (IconName::Clock, p.status.warning_fg.into())
    } else {
        (IconName::LoaderCircle, p.accent.fg.into())
    };
    for (pill_id, title, dispatch, detail, pill_label) in rows {
        let mut row = div()
            .id(format!("{pill_id}-row"))
            .debug_selector({
                let pid = pill_id.clone();
                move || format!("teamwork-overview-running-row-{pid}")
            })
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(p.border.subtle);
        if let Some(d) = dispatch {
            let sh = shell.clone();
            let rid = snapshot.run.id.clone();
            let did = d.id.clone();
            let sid = d.session_id.clone();
            row = row
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, _, cx| {
                    let _ = sh.update(cx, |shell, cx| {
                        shell.inspect_teamwork_dispatch(&rid, did.clone(), sid.clone(), cx);
                    });
                });
        }
        card = card.child(
            row.child(
                Icon::new(row_icon)
                    .size(IconSize::Small)
                    .color(row_icon_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .truncate()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(detail),
                    ),
            )
            .child(inspect_pill(
                pill_id,
                pill_label,
                Some(row_icon_color),
                &snapshot.run.id,
                dispatch,
                shell,
                theme,
            )),
        );
    }

    card.into_any_element()
}

fn task_status_icon(status: RunTaskStatus, theme: &Theme) -> (IconName, Hsla) {
    let p = theme.palette;
    match status {
        RunTaskStatus::Completed => (IconName::CircleCheck, p.status.success_fg.into()),
        RunTaskStatus::Dispatched => (IconName::LoaderCircle, p.accent.fg.into()),
        RunTaskStatus::Blocked => (IconName::Clock, p.status.warning_fg.into()),
        RunTaskStatus::Failed => (IconName::CircleAlert, p.status.danger_fg.into()),
        RunTaskStatus::Ready => (IconName::CircleDot, p.status.info_fg.into()),
        RunTaskStatus::Pending | RunTaskStatus::Unknown => {
            (IconName::Circle, p.text.tertiary.into())
        }
    }
}

fn combine_gate_decision(
    explicit_decision: Option<String>,
    typed_note: Option<String>,
) -> Option<String> {
    match (explicit_decision, typed_note) {
        (Some(explicit), Some(note)) => Some(format!("{explicit}: {note}")),
        (Some(explicit), None) => Some(explicit),
        (None, Some(note)) => Some(note),
        (None, None) => None,
    }
}

fn compact_task_row(
    scope: &str,
    run_id: &str,
    task: &RunTask,
    dispatches: &[RunDispatch],
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let (icon, icon_color) = task_status_icon(task.status, theme);
    let role = task.role.unwrap_or(OrchestrationRole::Worker);
    let latest_dispatch = dispatches
        .iter()
        .rev()
        .find(|d| d.task_id.as_deref() == Some(task.id.as_str()));

    let mut meta_parts = vec![role.as_str().to_owned()];
    if !task.owned_paths.is_empty() {
        meta_parts.push(task.owned_paths.join(", "));
    }
    if task.max_attempts > 0 {
        meta_parts.push(format!("{}/{}", task.attempt_count, task.max_attempts));
    }

    let mut row = div()
        .id(format!("tw-task-row-{scope}-{}", task.id))
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .border_t_1()
        .border_color(p.border.subtle);
    if let Some(d) = latest_dispatch {
        let sh = shell.clone();
        let rid = run_id.to_owned();
        let did = d.id.clone();
        let sid = d.session_id.clone();
        row = row
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                let _ = sh.update(cx, |shell, cx| {
                    shell.inspect_teamwork_dispatch(&rid, did.clone(), sid.clone(), cx);
                });
            });
    }
    row = row
        .child(Icon::new(icon).size(IconSize::Small).color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .truncate()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(task.title.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(meta_parts.join(" · ")),
                ),
        );

    if task.circuit_broken {
        row = row.child(Badge::tag("Circuit broken").tone(BadgeTone::Danger));
    }

    let pill_label = latest_dispatch
        .map(|d| d.kind.clone())
        .unwrap_or_else(|| role.as_str().to_owned());
    row = row.child(inspect_pill(
        format!("tw-task-pill-{scope}-{}", task.id),
        pill_label,
        latest_dispatch.map(|_| icon_color),
        run_id,
        latest_dispatch,
        shell,
        theme,
    ));

    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::orchestration::{OrchestrationMode, OrchestrationRun};

    fn sample_snapshot() -> TeamworkSnapshot {
        TeamworkSnapshot {
            run: OrchestrationRun {
                id: "run-1".to_owned(),
                origin_session_id: None,
                title: "Teamwork Run".to_owned(),
                project_id: None,
                base_workspace_id: None,
                mode: Some(OrchestrationMode::Teamwork),
                phase: Some(RunPhase::Running),
                pause_reason: None,
                integrity_mode: Some(IntegrityMode::Balanced),
                integration_branch: Some("teamwork/run-1".to_owned()),
                integration_workspace_id: None,
                config: None,
                created_at_ms: 1,
            },
            milestones: Vec::new(),
            tasks: Vec::new(),
            dispatches: Vec::new(),
            messages: Vec::new(),
            gates: Vec::new(),
            artifacts: Vec::new(),
            unread_messages: 0,
        }
    }

    fn sample_task(
        id: &str,
        role: OrchestrationRole,
        status: RunTaskStatus,
        depends_on: Vec<&str>,
    ) -> RunTask {
        RunTask {
            id: id.to_owned(),
            run_id: "run-1".to_owned(),
            title: id.to_owned(),
            body: String::new(),
            status,
            milestone_id: Some("m1".to_owned()),
            role: Some(role),
            depends_on: depends_on.into_iter().map(str::to_owned).collect(),
            owned_paths: Vec::new(),
            attempt_count: 0,
            max_attempts: 3,
            circuit_broken: false,
            priority: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    #[test]
    fn panel_tabs_roundtrip_indices_and_include_agents_and_inbox() {
        assert_eq!(
            TeamworkPanelTab::ALL.map(TeamworkPanelTab::label),
            ["Overview", "Agents", "Milestones", "Inbox", "Artifacts"]
        );
        for tab in TeamworkPanelTab::ALL {
            assert_eq!(TeamworkPanelTab::from_index(tab.index()), tab);
        }
    }

    #[test]
    fn phase_badge_includes_pause_reason() {
        let (label, tone) = phase_badge(RunPhase::Paused, Some(PauseReason::Quota));
        assert_eq!(label, "Paused (quota)");
        assert_eq!(tone, BadgeTone::Warning);
    }

    #[test]
    fn overview_goal_height_clamps_and_resets() {
        let mut ui = WorkPanelTeamworkState::default();
        assert_eq!(
            ui.goal_body_height("run-1", "Short goal"),
            GOAL_BODY_MIN_HEIGHT
        );
        ui.set_goal_body_height("run-1", 900.0);
        assert_eq!(ui.goal_body_height("run-1", "x"), GOAL_BODY_MAX_HEIGHT);
        ui.set_goal_body_height("run-1", 12.0);
        assert_eq!(ui.goal_body_height("run-1", "x"), GOAL_BODY_MIN_HEIGHT);
        ui.reset_goal_body_height("run-1");
        let multiline = (0..10).map(|_| "line").collect::<Vec<_>>().join("\n");
        assert_eq!(
            ui.goal_body_height("run-1", &multiline),
            GOAL_BODY_DEFAULT_HEIGHT
        );
    }

    #[test]
    fn overview_summary_visual_marks_waiting_on_pending_gate_or_pause() {
        let theme = Theme::new(massorca_ui::tokens::Appearance::Dark);
        let mut snap = sample_snapshot();
        snap.tasks.push(sample_task(
            "t1",
            OrchestrationRole::Worker,
            RunTaskStatus::Dispatched,
            vec![],
        ));
        assert_eq!(overview_summary_visual(&snap, &theme).2, "running");

        snap.run.phase = Some(RunPhase::Paused);
        assert_eq!(overview_summary_visual(&snap, &theme).2, "waiting");

        snap.run.phase = Some(RunPhase::Running);
        snap.gates.push(RunGate {
            id: "g1".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Plan".to_owned(),
            body: "Approve?".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        });
        assert_eq!(overview_summary_visual(&snap, &theme).2, "waiting");

        snap.gates.clear();
        snap.tasks[0].status = RunTaskStatus::Completed;
        assert_eq!(overview_summary_visual(&snap, &theme).2, "done");
    }

    #[test]
    fn non_running_overview_tasks_excludes_dispatched_items() {
        let tasks = vec![
            sample_task(
                "t-run",
                OrchestrationRole::Worker,
                RunTaskStatus::Dispatched,
                vec![],
            ),
            sample_task(
                "t-q",
                OrchestrationRole::Auditor,
                RunTaskStatus::Blocked,
                vec![],
            ),
            sample_task(
                "t-fail",
                OrchestrationRole::Worker,
                RunTaskStatus::Failed,
                vec![],
            ),
            sample_task(
                "t-done",
                OrchestrationRole::Explorer,
                RunTaskStatus::Completed,
                vec![],
            ),
        ];
        let (queued, stopped, completed) = non_running_overview_tasks(&tasks);
        assert_eq!(
            queued.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t-q"]
        );
        assert_eq!(
            stopped.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t-fail"]
        );
        assert_eq!(
            completed.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t-done"]
        );
    }

    #[test]
    fn group_tasks_into_waves_orders_dag_dependencies_and_labels_roles() {
        let t_explore = sample_task(
            "t0",
            OrchestrationRole::Explorer,
            RunTaskStatus::Completed,
            vec![],
        );
        let t_w1 = sample_task(
            "t1",
            OrchestrationRole::Worker,
            RunTaskStatus::Dispatched,
            vec!["t0"],
        );
        let t_w2 = sample_task(
            "t2",
            OrchestrationRole::Worker,
            RunTaskStatus::Dispatched,
            vec!["t0"],
        );
        let t_audit = sample_task(
            "t3",
            OrchestrationRole::Auditor,
            RunTaskStatus::Pending,
            vec!["t1", "t2"],
        );

        let waves = group_tasks_into_waves(&[&t_explore, &t_w1, &t_w2, &t_audit]);
        assert_eq!(waves.len(), 3);
        assert!(waves[0].0.contains("Scoping"));
        assert!(waves[1].0.contains("Parallel writers"));
        assert_eq!(waves[1].1.len(), 2);
        assert!(waves[2].0.contains("Verification"));

        let c1 = sample_task(
            "c1",
            OrchestrationRole::Worker,
            RunTaskStatus::Pending,
            vec!["c2"],
        );
        let c2 = sample_task(
            "c2",
            OrchestrationRole::Worker,
            RunTaskStatus::Pending,
            vec!["c1"],
        );
        let cyc = group_tasks_into_waves(&[&c1, &c2]);
        assert_eq!(cyc.iter().map(|(_, list)| list.len()).sum::<usize>(), 2);
    }

    #[test]
    fn inspect_and_inbox_and_artifact_state_helpers_work() {
        let mut ui = WorkPanelTeamworkState::default();
        ui.set_inspecting("run-1", "disp-1".to_owned());
        assert_eq!(ui.tab_for("run-1"), TeamworkPanelTab::Agents);
        assert_eq!(ui.inspecting_for("run-1"), Some("disp-1"));
        ui.clear_inspecting("run-1");
        assert_eq!(ui.inspecting_for("run-1"), None);

        assert_eq!(ui.inbox_recipient_for("run-1"), "@role:orchestrator");
        ui.cycle_inbox_recipient("run-1");
        assert_eq!(ui.inbox_recipient_for("run-1"), "@all");
        ui.cycle_inbox_recipient("run-1");
        assert_eq!(ui.inbox_recipient_for("run-1"), "@role:worker");

        assert!(!ui.is_artifact_raw("run-1"));
        ui.toggle_artifact_raw("run-1");
        assert!(ui.is_artifact_raw("run-1"));

        let ranges = mention_ranges("@orchestrator please notify @role:worker and email a@b.com");
        let extracted: Vec<&str> = ranges
            .into_iter()
            .map(|r| &"@orchestrator please notify @role:worker and email a@b.com"[r])
            .collect();
        assert_eq!(extracted, vec!["@orchestrator", "@role:worker"]);
    }

    #[gpui::test]
    fn teamwork_panel_renders_five_tabs_agents_inspect_drawer_cancel_confirm_inbox_and_artifacts(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::service::StoreUpdate;
        use crate::service::fixtures::agent;
        use crate::shell::service_tests::{draw, rig};
        use massorca_protocol::methods::chat::{
            ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState, RunType,
        };
        use massorca_protocol::methods::orchestration::{
            ArtifactKind, MessageKind, MilestoneStatus, RunArtifact, RunDispatch, RunMessage,
            RunMilestone,
        };

        let (rig, cx) = rig(cx, &[("p1", "Identia")]);
        let mut orch = agent("s-orch", "w1", 1);
        orch.run = RunType::Chat;
        let mut worker = agent("s-w1", "w1", 2);
        worker.run = RunType::Chat;
        worker.unlisted = true;

        let mut snap = sample_snapshot();
        snap.run.base_workspace_id = Some("w1".to_owned());
        snap.milestones.push(RunMilestone {
            id: "ms-1".to_owned(),
            run_id: "run-1".to_owned(),
            seq: 1,
            title: "M1 Core".to_owned(),
            goal: "Ship core fixes".to_owned(),
            status: MilestoneStatus::Active,
            checkpoint_ref: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        });
        snap.tasks.push(RunTask {
            id: "t-run".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: Some("ms-1".to_owned()),
            role: Some(OrchestrationRole::Worker),
            title: "FIX-04a: Fix contract lint".to_owned(),
            body: "Fix module contract lint".to_owned(),
            status: RunTaskStatus::Dispatched,
            depends_on: Vec::new(),
            owned_paths: vec!["modules/core/**".to_owned()],
            attempt_count: 1,
            max_attempts: 3,
            circuit_broken: false,
            priority: 0,
            created_at_ms: 1,
            updated_at_ms: 2,
        });
        snap.dispatches.push(RunDispatch {
            id: "disp-w1".to_owned(),
            run_id: "run-1".to_owned(),
            task_id: Some("t-run".to_owned()),
            role: OrchestrationRole::Worker,
            session_id: Some("s-w1".to_owned()),
            workspace_id: Some("w-disp-1".to_owned()),
            kind: "antigravity".to_owned(),
            model: Some("gemini-4-neon".to_owned()),
            effort: Some("medium".to_owned()),
            branch: Some("teamwork/run-1-fix04a".to_owned()),
            status: DispatchStatus::Running,
            attempt: 1,
            prompt_path: "PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at_ms: Some(10),
            started_at_ms: 10,
            finished_at_ms: None,
        });
        snap.gates.push(RunGate {
            id: "gate-1".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: Some("ms-1".to_owned()),
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve execution plan".to_owned(),
            body: "Review M1 plan before writing.".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        });
        snap.artifacts.push(RunArtifact {
            id: "art-plan".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: None,
            task_id: None,
            dispatch_id: None,
            kind: ArtifactKind::Plan,
            name: "plan.md".to_owned(),
            content: "# Execution Plan\n- Ship M1 cleanly".to_owned(),
            created_at_ms: 1,
            updated_at_ms: 1,
        });
        snap.messages.push(RunMessage {
            id: "msg-1".to_owned(),
            run_id: "run-1".to_owned(),
            seq: 1,
            sender_dispatch_id: None,
            sender_role: "orchestrator".to_owned(),
            recipient: "@role:worker".to_owned(),
            kind: MessageKind::Chat,
            task_id: None,
            dispatch_id: None,
            reply_to_id: None,
            body: "@role:worker please verify lint before done".to_owned(),
            delivered_at_ms: None,
            read_at_ms: None,
            created_at_ms: 1_700_000_000_000,
        });
        snap.unread_messages = 1;

        rig.updates
            .send(StoreUpdate::AgentsResync(vec![orch, worker]))
            .expect("agents");
        rig.updates
            .send(StoreUpdate::TeamworkRunsResync(vec![snap.clone()]))
            .expect("teamwork run");
        rig.updates
            .send(StoreUpdate::Chat {
                session: "s-w1".to_owned(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    items: vec![ChatItem {
                        id: "tw-chat-item-1".to_owned(),
                        position: 1,
                        seq: 1,
                        turn: None,
                        parent: None,
                        at_ms: 100,
                        body: ChatItemBody::AssistantMessage {
                            text: "Contract lint fixed and verified.".to_owned(),
                            state: MessageState::Completed,
                        },
                    }],
                    has_older: false,
                    cursor: ChatCursor {
                        epoch: "e1".to_owned(),
                        seq: 1,
                    },
                    latest_turn: None,
                    activity: None,
                })),
            })
            .expect("worker chat");
        cx.run_until_parked();

        struct TeamworkPanelProbe {
            shell: gpui::WeakEntity<Shell>,
            snapshot: TeamworkSnapshot,
        }
        impl gpui::Render for TeamworkPanelProbe {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell_weak = self.shell.clone();
                let panel = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        shell.render_teamwork_run_view(&self.snapshot, shell_weak, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element());
                div().size_full().flex().flex_col().child(panel)
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| TeamworkPanelProbe {
            shell: shell_weak,
            snapshot: snap,
        });
        draw(probe_cx);

        // 1. Default tab is Overview with pending gate card, Goal, Running, and Milestones & Waves.
        assert!(probe_cx.debug_bounds("teamwork-run-view-run-1").is_some());
        assert!(probe_cx.debug_bounds("teamwork-panel-header").is_some());
        assert!(probe_cx.debug_bounds("teamwork-goal-card").is_some());
        assert!(probe_cx.debug_bounds("teamwork-overview-running").is_some());
        assert!(
            probe_cx
                .debug_bounds("teamwork-overview-milestones")
                .is_some()
        );

        // 2. Cancel confirmation banner renders when requested and dismisses cleanly.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .confirm_cancel_runs
                .insert("run-1".to_owned());
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-cancel-banner").is_some());
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .confirm_cancel_runs
                .remove("run-1");
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-cancel-banner").is_none());

        // 3. Agents tab shows Orchestrator chain + Subagents, and Inspect Drawer streams the unlisted worker transcript.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Agents);
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-agents-tab").is_some());
        assert!(
            probe_cx
                .debug_bounds("teamwork-agents-orchestrators")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("teamwork-agents-subagents").is_some());
        assert!(
            probe_cx
                .debug_bounds("teamwork-agent-card-disp-w1")
                .is_some()
        );

        rig.shell.update(probe_cx, |shell, cx| {
            shell.inspect_teamwork_dispatch(
                "run-1",
                "disp-w1".to_owned(),
                Some("s-w1".to_owned()),
                cx,
            );
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-inspect-drawer").is_some());
        assert!(probe_cx.debug_bounds("teamwork-inspect-header").is_some());
        assert!(
            probe_cx
                .debug_bounds("teamwork-inspect-transcript")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("teamwork-inspect-empty").is_none());
        assert!(
            probe_cx
                .debug_bounds("transcript-row-tw-chat-item-1")
                .is_some()
        );

        rig.shell.update(probe_cx, |shell, cx| {
            shell.close_teamwork_inspect("run-1", cx);
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-inspect-drawer").is_none());
        assert!(probe_cx.debug_bounds("teamwork-agents-tab").is_some());

        // 4. Milestones, Inbox, and Artifacts tabs all render cleanly.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Milestones);
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-milestones-tab").is_some());

        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Inbox);
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-inbox-tab").is_some());

        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Artifacts);
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-artifacts-list").is_some());
        assert!(probe_cx.debug_bounds("teamwork-artifact-viewer").is_some());
    }

    #[test]
    fn combine_gate_decision_preserves_typed_note_with_explicit_action() {
        assert_eq!(
            combine_gate_decision(
                Some("approved".to_owned()),
                Some("Focus on PKCE tests first".to_owned())
            ),
            Some("approved: Focus on PKCE tests first".to_owned())
        );
        assert_eq!(
            combine_gate_decision(Some("approved".to_owned()), None),
            Some("approved".to_owned())
        );
        assert_eq!(
            combine_gate_decision(None, Some("Use SQLite".to_owned())),
            Some("Use SQLite".to_owned())
        );
        assert_eq!(combine_gate_decision(None, None), None);
    }

    #[test]
    fn section_collapse_defaults_and_toggling_are_scoped_per_run_and_item() {
        let mut ui = WorkPanelTeamworkState::default();

        // Single-per-run keys (default open: false).
        let run_scoped_keys = [
            (section_key_goal("run-1"), section_key_goal("run-2")),
            (section_key_running("run-1"), section_key_running("run-2")),
            (
                section_key_overview_unassigned("run-1"),
                section_key_overview_unassigned("run-2"),
            ),
            (
                section_key_milestones_unassigned("run-1"),
                section_key_milestones_unassigned("run-2"),
            ),
            (
                section_key_agent_origin("run-1"),
                section_key_agent_origin("run-2"),
            ),
            (
                section_key_artifacts_list("run-1"),
                section_key_artifacts_list("run-2"),
            ),
        ];
        for (k1, k2) in run_scoped_keys {
            assert!(!ui.is_section_collapsed(&k1, false), "{k1} default open");
            assert!(!ui.is_section_collapsed(&k2, false), "{k2} default open");
            ui.toggle_section(k1.clone());
            assert!(ui.is_section_collapsed(&k1, false), "{k1} collapsed");
            assert!(!ui.is_section_collapsed(&k2, false), "{k2} unaffected");
            ui.toggle_section(k1.clone());
            assert!(!ui.is_section_collapsed(&k1, false), "{k1} reopened");
        }

        // Per-run + per-item keys (default open: false).
        let item_scoped_keys = [
            (
                section_key_agent_dispatch("run-1", "disp-1"),
                section_key_agent_dispatch("run-1", "disp-2"),
                section_key_agent_dispatch("run-2", "disp-1"),
            ),
            (
                section_key_inbox_message("run-1", "msg-1"),
                section_key_inbox_message("run-1", "msg-2"),
                section_key_inbox_message("run-2", "msg-1"),
            ),
            (
                section_key_artifact_viewer("run-1", "art-1"),
                section_key_artifact_viewer("run-1", "art-2"),
                section_key_artifact_viewer("run-2", "art-1"),
            ),
        ];
        for (k1, k_other_item, k_other_run) in item_scoped_keys {
            assert!(!ui.is_section_collapsed(&k1, false));
            ui.toggle_section(k1.clone());
            assert!(ui.is_section_collapsed(&k1, false));
            assert!(!ui.is_section_collapsed(&k_other_item, false));
            assert!(!ui.is_section_collapsed(&k_other_run, false));
            ui.toggle_section(k1.clone());
            assert!(!ui.is_section_collapsed(&k1, false));
        }

        // Gates: default open while pending (!is_pending == false), default collapsed once resolved.
        let gate_key = section_key_gate("run-1", "gate-1");
        let other_gate = section_key_gate("run-1", "gate-2");
        let other_run_gate = section_key_gate("run-2", "gate-1");
        assert!(!ui.is_section_collapsed(&gate_key, false));
        assert!(ui.is_section_collapsed(&gate_key, true));
        ui.toggle_section(gate_key.clone());
        assert!(ui.is_section_collapsed(&gate_key, false));
        assert!(!ui.is_section_collapsed(&gate_key, true));
        assert!(!ui.is_section_collapsed(&other_gate, false));
        assert!(!ui.is_section_collapsed(&other_run_gate, false));
        ui.toggle_section(gate_key.clone());
        assert!(!ui.is_section_collapsed(&gate_key, false));

        // Milestones tab: default open when active, default collapsed when completed.
        let ms_key = section_key_milestone_tab("run-1", "ms-1");
        let other_ms = section_key_milestone_tab("run-1", "ms-2");
        let other_run_ms = section_key_milestone_tab("run-2", "ms-1");
        assert!(!ui.is_section_collapsed(&ms_key, false));
        assert!(ui.is_section_collapsed(&ms_key, true));
        ui.toggle_section(ms_key.clone());
        assert!(ui.is_section_collapsed(&ms_key, false));
        assert!(!ui.is_section_collapsed(&ms_key, true));
        assert!(!ui.is_section_collapsed(&other_ms, false));
        assert!(!ui.is_section_collapsed(&other_run_ms, false));
        ui.toggle_section(ms_key);
    }

    #[gpui::test]
    fn teamwork_panel_cards_collapse_and_reopen_on_header_click(cx: &mut gpui::TestAppContext) {
        use crate::shell::service_tests::{click, draw, rig};
        use massorca_protocol::methods::orchestration::{
            ArtifactKind, MessageKind, MilestoneStatus, RunArtifact, RunDispatch, RunMessage,
            RunMilestone,
        };

        let (rig, cx) = rig(cx, &[("p1", "Identia")]);
        let mut snap = sample_snapshot();
        snap.run.base_workspace_id = Some("w1".to_owned());
        snap.milestones.push(RunMilestone {
            id: "ms-1".to_owned(),
            run_id: "run-1".to_owned(),
            seq: 1,
            title: "M1 Core".to_owned(),
            goal: "Ship core fixes".to_owned(),
            status: MilestoneStatus::Active,
            checkpoint_ref: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        });
        snap.tasks.push(RunTask {
            id: "t-run".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: Some("ms-1".to_owned()),
            role: Some(OrchestrationRole::Worker),
            title: "Active task".to_owned(),
            body: String::new(),
            status: RunTaskStatus::Dispatched,
            depends_on: Vec::new(),
            owned_paths: Vec::new(),
            attempt_count: 1,
            max_attempts: 3,
            circuit_broken: false,
            priority: 0,
            created_at_ms: 1,
            updated_at_ms: 2,
        });
        snap.tasks.push(RunTask {
            id: "t-unassigned".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: None,
            role: Some(OrchestrationRole::Worker),
            title: "Unassigned task".to_owned(),
            body: String::new(),
            status: RunTaskStatus::Pending,
            depends_on: Vec::new(),
            owned_paths: Vec::new(),
            attempt_count: 0,
            max_attempts: 3,
            circuit_broken: false,
            priority: 0,
            created_at_ms: 1,
            updated_at_ms: 2,
        });
        snap.dispatches.push(RunDispatch {
            id: "disp-w1".to_owned(),
            run_id: "run-1".to_owned(),
            task_id: Some("t-run".to_owned()),
            role: OrchestrationRole::Worker,
            session_id: None,
            workspace_id: None,
            kind: "antigravity".to_owned(),
            model: Some("gemini-4-neon".to_owned()),
            effort: None,
            branch: None,
            status: DispatchStatus::Running,
            attempt: 1,
            prompt_path: "PROMPT.md".to_owned(),
            summary: Some("Working on active task".to_owned()),
            error: None,
            last_activity_at_ms: Some(10),
            started_at_ms: 10,
            finished_at_ms: None,
        });
        snap.gates.push(RunGate {
            id: "gate-1".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: Some("ms-1".to_owned()),
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve plan".to_owned(),
            body: "Review plan before execution.".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        });
        snap.artifacts.push(RunArtifact {
            id: "art-plan".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: None,
            task_id: None,
            dispatch_id: None,
            kind: ArtifactKind::Plan,
            name: "plan.md".to_owned(),
            content: "# Plan\n- Ship M1".to_owned(),
            created_at_ms: 1,
            updated_at_ms: 1,
        });
        snap.messages.push(RunMessage {
            id: "msg-1".to_owned(),
            run_id: "run-1".to_owned(),
            seq: 1,
            sender_dispatch_id: None,
            sender_role: "orchestrator".to_owned(),
            recipient: "@role:worker".to_owned(),
            kind: MessageKind::Chat,
            task_id: None,
            dispatch_id: None,
            reply_to_id: None,
            body: "@role:worker start M1".to_owned(),
            delivered_at_ms: None,
            read_at_ms: None,
            created_at_ms: 1_700_000_000_000,
        });

        struct CollapseProbe {
            shell: gpui::WeakEntity<Shell>,
            snapshot: TeamworkSnapshot,
        }
        impl gpui::Render for CollapseProbe {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell_weak = self.shell.clone();
                let panel = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        shell.render_teamwork_run_view(&self.snapshot, shell_weak, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element());
                div().size_full().flex().flex_col().child(panel)
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| CollapseProbe {
            shell: shell_weak,
            snapshot: snap,
        });
        draw(probe_cx);

        // Overview: pending gate defaults open, collapses & reopens on header click.
        assert!(probe_cx.debug_bounds("teamwork-gate-body-gate-1").is_some());
        click(probe_cx, "teamwork-gate-header-gate-1");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-gate-body-gate-1").is_none());

        // Overview: Goal card collapses body + resize handle and restores both on reopen.
        assert!(probe_cx.debug_bounds("teamwork-goal-body").is_some());
        assert!(
            probe_cx
                .debug_bounds("teamwork-goal-resize-handle")
                .is_some()
        );
        click(probe_cx, "teamwork-goal-header");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-goal-body").is_none());
        assert!(
            probe_cx
                .debug_bounds("teamwork-goal-resize-handle")
                .is_none()
        );
        click(probe_cx, "teamwork-goal-header");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("teamwork-goal-body").is_some());
        assert!(
            probe_cx
                .debug_bounds("teamwork-goal-resize-handle")
                .is_some()
        );
        click(probe_cx, "teamwork-goal-header");
        draw(probe_cx);

        // Overview: Running card collapses rows and reopens.
        assert!(
            probe_cx
                .debug_bounds("teamwork-overview-running-row-tw-run-disp-disp-w1")
                .is_some()
        );
        click(probe_cx, "teamwork-overview-running-header");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-overview-running-row-tw-run-disp-disp-w1")
                .is_none()
        );

        // Overview: collapse Tasks done + M1 so Unassigned card is comfortably in viewport, then toggle it.
        click(probe_cx, "teamwork-overview-summary");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-overview-unassigned-body")
                .is_some()
        );
        click(probe_cx, "teamwork-overview-unassigned-header");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-overview-unassigned-body")
                .is_none()
        );

        // Agents tab: sentinel Origin Orchestrator card and dispatch card.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Agents);
            cx.notify();
        });
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-agent-origin-body")
                .is_some()
        );
        click(probe_cx, "teamwork-agent-origin-header");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-agent-origin-body")
                .is_none()
        );

        assert!(
            probe_cx
                .debug_bounds("teamwork-agent-card-body-disp-w1")
                .is_some()
        );
        click(probe_cx, "teamwork-agent-card-header-disp-w1");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-agent-card-body-disp-w1")
                .is_none()
        );

        // Milestones tab: milestone card and unassigned box.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Milestones);
            cx.notify();
        });
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-milestone-card-body-ms-1")
                .is_some()
        );
        click(probe_cx, "teamwork-milestone-card-header-ms-1");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-milestone-card-body-ms-1")
                .is_none()
        );

        assert!(
            probe_cx
                .debug_bounds("teamwork-milestones-unassigned-body")
                .is_some()
        );
        click(probe_cx, "teamwork-milestones-unassigned-header");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-milestones-unassigned-body")
                .is_none()
        );

        // Inbox tab: message card.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Inbox);
            cx.notify();
        });
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-inbox-msg-body-msg-1")
                .is_some()
        );
        click(probe_cx, "teamwork-inbox-msg-header-msg-1");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-inbox-msg-body-msg-1")
                .is_none()
        );

        // Artifacts tab: list card and viewer card.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Artifacts);
            cx.notify();
        });
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-artifacts-list-body")
                .is_some()
        );
        click(probe_cx, "teamwork-artifacts-list-header");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-artifacts-list-body")
                .is_none()
        );

        assert!(
            probe_cx
                .debug_bounds("teamwork-artifact-viewer-body")
                .is_some()
        );
        click(probe_cx, "teamwork-artifact-viewer-header");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("teamwork-artifact-viewer-body")
                .is_none()
        );
    }

    #[gpui::test]
    fn open_teamwork_work_panel_shows_region_and_close_guard_blocks_active_or_gated_runs(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::shell::service_tests::rig;
        use massorca_protocol::methods::orchestration::{GateStatus, GateType, RunGate};

        let (rig, cx) = rig(cx, &[("p1", "Identia")]);
        let mut active_run = sample_snapshot();
        active_run.run.id = "run-active".to_owned();
        active_run.run.base_workspace_id = Some("w-other".to_owned());
        active_run.run.origin_session_id = Some("s1".to_owned());
        active_run.run.phase = Some(RunPhase::Running);

        let mut gated_done_run = sample_snapshot();
        gated_done_run.run.id = "run-gated".to_owned();
        gated_done_run.run.base_workspace_id = Some("w1".to_owned());
        gated_done_run.run.phase = Some(RunPhase::Completed);
        gated_done_run.gates.push(RunGate {
            id: "g1".to_owned(),
            run_id: "run-gated".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve".to_owned(),
            body: "Review".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        });

        let mut closable_run = sample_snapshot();
        closable_run.run.id = "run-done".to_owned();
        closable_run.run.base_workspace_id = Some("w1".to_owned());
        closable_run.run.phase = Some(RunPhase::Completed);

        rig.updates
            .send(crate::service::StoreUpdate::TeamworkRunsResync(vec![
                active_run,
                gated_done_run,
                closable_run,
            ]))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.open_workspace("w1");
            // Calling open_teamwork_work_panel twice must keep WorkPanel visible (show_region, not toggle).
            shell.open_teamwork_work_panel("w-other", "run-active", cx);
            assert!(shell.model.region_visible(Region::WorkPanel));
            assert_eq!(
                shell.side_questions.selection.selected_teamwork("w1"),
                Some("run-active"),
                "selects the tab on the active session's current workspace when workspace_id differs"
            );
            shell.open_teamwork_work_panel("w-other", "run-active", cx);
            assert!(
                shell.model.region_visible(Region::WorkPanel),
                "second open_teamwork_work_panel must not toggle WorkPanel closed"
            );

            // Active run and completed run with pending gates cannot be closed.
            assert!(shell.teamwork_tab_close_reason("run-active", cx).is_some());
            shell.close_teamwork_tab("run-active", cx);
            assert!(
                !shell
                    .work_panel_teamwork
                    .dismissed_runs
                    .contains("run-active")
            );

            assert!(shell.teamwork_tab_close_reason("run-gated", cx).is_some());
            shell.close_teamwork_tab("run-gated", cx);
            assert!(
                !shell
                    .work_panel_teamwork
                    .dismissed_runs
                    .contains("run-gated")
            );

            // Completed run with no pending gates can be closed.
            assert_eq!(shell.teamwork_tab_close_reason("run-done", cx), None);
            shell.close_teamwork_tab("run-done", cx);
            assert!(
                shell
                    .work_panel_teamwork
                    .dismissed_runs
                    .contains("run-done")
            );
        });
    }

    #[gpui::test]
    fn sync_workspace_teamwork_auto_opens_new_gated_run_over_stale_selection_once(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::shell::service_tests::rig;
        use massorca_protocol::methods::orchestration::{GateStatus, GateType, RunGate};

        let (rig, cx) = rig(cx, &[("p1", "Identia")]);
        let session = crate::service::fixtures::agent("s1", "w1", 10);
        rig.updates
            .send(crate::service::StoreUpdate::AgentsResync(vec![session]))
            .expect("store listens");
        cx.run_until_parked();

        let mut run1 = sample_snapshot();
        run1.run.id = "run-1".to_owned();
        run1.run.base_workspace_id = Some("w1".to_owned());
        run1.run.origin_session_id = Some("s1".to_owned());
        run1.run.phase = Some(RunPhase::Completed);
        run1.run.created_at_ms = 100;
        run1.gates.clear();

        rig.updates
            .send(crate::service::StoreUpdate::TeamworkRunsResync(vec![
                run1.clone(),
            ]))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s1", cx);
            shell.select_teamwork_tab("w1", "run-1", cx);
            shell
                .work_panel_teamwork
                .set_tab("run-1", TeamworkPanelTab::Inbox);
            shell.model.close_region(Region::WorkPanel);
            assert_eq!(
                shell.side_questions.selection.selected_teamwork("w1"),
                Some("run-1")
            );
            assert!(!shell.model.region_visible(Region::WorkPanel));
        });

        let mut run2 = sample_snapshot();
        run2.run.id = "run-2".to_owned();
        run2.run.base_workspace_id = Some("w2".to_owned());
        run2.run.origin_session_id = Some("s1".to_owned());
        run2.run.phase = Some(RunPhase::AwaitingPlanApproval);
        run2.run.created_at_ms = 200;
        run2.gates = vec![RunGate {
            id: "g-plan-2".to_owned(),
            run_id: "run-2".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve Run #2 plan".to_owned(),
            body: "Review milestones".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 201,
            resolved_at_ms: None,
        }];

        rig.updates
            .send(crate::service::StoreUpdate::TeamworkRunsResync(vec![
                run1.clone(),
                run2.clone(),
            ]))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            assert!(
                shell.model.region_visible(Region::WorkPanel),
                "new active/gated Run #2 auto-opens WorkPanel"
            );
            assert_eq!(
                shell.side_questions.selection.selected_teamwork("w1"),
                Some("run-2"),
                "overrides stale Run #1 selection on session workspace"
            );
            assert_eq!(
                shell.side_questions.selection.selected_teamwork("w2"),
                Some("run-2"),
                "selects Run #2 on its base workspace as well"
            );
            assert_eq!(
                shell.work_panel_teamwork.tab_for("run-2"),
                TeamworkPanelTab::Overview
            );

            // User collapses WorkPanel; subsequent sync with same run/gate must not re-open it.
            shell.model.close_region(Region::WorkPanel);
            shell.sync_workspace_teamwork(cx);
            assert!(
                !shell.model.region_visible(Region::WorkPanel),
                "auto-open must not fight a user who collapsed WorkPanel"
            );
        });
    }
}
