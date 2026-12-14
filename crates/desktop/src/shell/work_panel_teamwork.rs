//! Teamwork Mode panel rendered inside the Work panel and on `Page::Teamwork`.
//! Provides `Overview | Milestones | Board | Gates | Artifacts` tabs (`SegmentedStyle::Pill`),
//! lifecycle controls (Pause, Resume, Rotate, Cancel), Decision Gate / blocking `ask` approval
//! cards, live Board messaging, and Artifact inspection.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gpui::{
    AnyElement, App, ClickEvent, Context, CursorStyle, DragMoveEvent, EmptyView, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Styled,
    WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::orchestration::{
    ArtifactKind, DispatchStatus, GateResolveParams, GateStatus, GateType, IntegrityMode,
    MessageSendParams, MilestoneStatus, OrchestrationRole, PauseReason, RotateParams, RunArtifact,
    RunDispatch, RunGate, RunMessage, RunMilestone, RunPhase, RunPhaseParams, RunSelector, RunTask,
    RunTaskStatus,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use massorca_ui::components::text_field::TextField;
use massorca_ui::tokens::{
    RADIUS_FULL, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG,
    TYPE_CAPTION, TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

use super::Shell;
use crate::model::regions::Region;
use crate::model::work_panel::{TeamworkTab, workspace_teamwork_tabs};
use crate::service::{StoreState, TeamworkSnapshot};

const OVERVIEW_RECENT_MESSAGES: usize = 5;
const GOAL_BODY_DEFAULT_HEIGHT: f32 = 96.0;
const GOAL_BODY_MIN_HEIGHT: f32 = 56.0;
const GOAL_BODY_MAX_HEIGHT: f32 = 480.0;
const PROGRESS_TRACK_WIDTH: f32 = 56.0;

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

/// Active sub-tab inside a Teamwork Run panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TeamworkPanelTab {
    #[default]
    Overview,
    Milestones,
    Board,
    Gates,
    Artifacts,
}

impl TeamworkPanelTab {
    pub(super) const ALL: [Self; 5] = [
        Self::Overview,
        Self::Milestones,
        Self::Board,
        Self::Gates,
        Self::Artifacts,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Milestones => "Milestones",
            Self::Board => "Board",
            Self::Gates => "Gates",
            Self::Artifacts => "Artifacts",
        }
    }

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Milestones => 1,
            Self::Board => 2,
            Self::Gates => 3,
            Self::Artifacts => 4,
        }
    }

    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Milestones,
            2 => Self::Board,
            3 => Self::Gates,
            4 => Self::Artifacts,
            _ => Self::Overview,
        }
    }
}

/// Shell-owned UI state for Teamwork panels in both the Work panel strip and `Page::Teamwork`.
#[derive(Debug, Default)]
pub(super) struct WorkPanelTeamworkState {
    active_tab: BTreeMap<String, TeamworkPanelTab>,
    dismissed_runs: BTreeSet<String>,
    pub(super) selected_run_on_page: Option<String>,
    selected_artifact: BTreeMap<String, String>,
    gate_note_inputs: BTreeMap<String, gpui::Entity<TextField>>,
    board_inputs: BTreeMap<String, gpui::Entity<TextField>>,
    busy_runs: BTreeSet<String>,
    action_error: Option<String>,
    goal_heights: BTreeMap<String, f32>,
    goal_resize_drag: Option<TeamworkGoalResizeDragState>,
    toggled_sections: BTreeSet<String>,
}

impl WorkPanelTeamworkState {
    pub(super) fn tab_for(&self, run_id: &str) -> TeamworkPanelTab {
        self.active_tab.get(run_id).copied().unwrap_or_default()
    }

    pub(super) fn set_tab(&mut self, run_id: &str, tab: TeamworkPanelTab) {
        self.active_tab.insert(run_id.to_owned(), tab);
    }

    pub(super) fn selected_artifact_for(&self, run_id: &str) -> Option<&str> {
        self.selected_artifact.get(run_id).map(String::as_str)
    }

    pub(super) fn set_selected_artifact(&mut self, run_id: &str, artifact_id: String) {
        self.selected_artifact
            .insert(run_id.to_owned(), artifact_id);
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

impl Shell {
    /// Returns the Work panel Teamwork tabs for `workspace`.
    pub(super) fn workspace_teamwork_tabs(
        &self,
        state: &StoreState,
        workspace: &str,
    ) -> Vec<TeamworkTab> {
        workspace_teamwork_tabs(state, workspace, &self.work_panel_teamwork.dismissed_runs)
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
            .goal_heights
            .retain(|id, _| run_set.contains(id));

        for run_id in run_ids {
            self.work_panel_teamwork
                .board_inputs
                .entry(run_id)
                .or_insert_with(|| {
                    cx.new(|cx| TextField::new(cx).placeholder("Message Teamwork board..."))
                });
        }
        for gate_id in pending_gate_ids {
            self.work_panel_teamwork
                .gate_note_inputs
                .entry(gate_id)
                .or_insert_with(|| {
                    cx.new(|cx| {
                        TextField::new(cx).placeholder("Optional decision note or answer...")
                    })
                });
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
        self.work_panel_teamwork
            .dismissed_runs
            .insert(run_id.to_owned());
        self.side_questions.selection.forget_teamwork(run_id);
        cx.notify();
    }

    /// Opens `Region::WorkPanel` and selects `run_id`'s Teamwork tab for `workspace_id`.
    #[expect(
        dead_code,
        reason = "ready for session-view Teamwork status chip follow-up"
    )]
    pub(super) fn open_teamwork_work_panel(
        &mut self,
        workspace_id: &str,
        run_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_teamwork.dismissed_runs.remove(run_id);
        self.side_questions
            .selection
            .select_teamwork(workspace_id, run_id);
        if !self.model.region_visible(Region::WorkPanel) {
            self.model.toggle_region(Region::WorkPanel);
        }
        cx.notify();
    }

    fn teamwork_set_phase(&mut self, run_id: &str, phase: RunPhase, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let run_key = run_id.to_owned();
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

    fn teamwork_resolve_gate(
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
        let decision = explicit_decision.or(typed_note);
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
                        .child("Start a campaign with /massorca:teamwork or `massorca teamwork start`."),
                )
                .into_any_element();
        };
        self.render_teamwork_run_view(&snapshot, shell, cx)
    }

    /// Renders the full Teamwork Run inspection, Board, Gates, and Artifacts view.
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

        let segments: Vec<Segment> = TeamworkPanelTab::ALL
            .into_iter()
            .map(|tab| Segment::text(tab.label()))
            .collect();
        let tab_run_id = run_id.clone();
        let shell_tabs = shell.clone();
        let tabs = SegmentedControl::new(
            format!("teamwork-tabs-{run_id}"),
            "Teamwork view tabs",
            segments,
        )
        .selected(active_tab.index())
        .style(SegmentedStyle::Pill)
        .size(SegmentedSize::Compact)
        .on_change(move |index, _, cx| {
            let next = TeamworkPanelTab::from_index(index);
            let _ = shell_tabs.update(cx, |shell, cx| {
                shell.work_panel_teamwork.set_tab(&tab_run_id, next);
                cx.notify();
            });
        });

        let header = self.render_teamwork_header(snapshot, busy, &shell, &theme);

        let subbar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_b_1()
            .border_color(p.border.subtle)
            .child(div().flex_1().min_w_0().child(tabs));

        let mut content = div().flex().flex_col().gap(px(SPACE_3));
        if let Some(error) = &self.work_panel_teamwork.action_error {
            content = content.child(
                div()
                    .p(px(SPACE_2))
                    .rounded(px(RADIUS_MD))
                    .border_1()
                    .border_color(p.status.danger_border)
                    .bg(p.surface.sunken)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(error.clone()),
            );
        }

        content = content.child(match active_tab {
            TeamworkPanelTab::Overview => {
                self.render_teamwork_overview_tab(snapshot, busy, &shell, &theme)
            }
            TeamworkPanelTab::Milestones => render_milestones_tab(snapshot, &theme),
            TeamworkPanelTab::Board => self.render_board_tab(snapshot, busy, &shell, &theme),
            TeamworkPanelTab::Gates => self.render_gates_tab(snapshot, busy, &shell, &theme),
            TeamworkPanelTab::Artifacts => self.render_artifacts_tab(snapshot, &shell, &theme),
        });

        let shell_drag = shell.clone();
        div()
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
            .child(header)
            .child(subbar)
            .child(
                div().flex_1().min_h_0().child(
                    ScrollArea::new(format!("teamwork-scroll-{run_id}"))
                        .axis(ScrollAxis::Vertical)
                        .child(div().p(px(SPACE_3)).child(content)),
                ),
            )
            .into_any_element()
    }

    fn render_teamwork_header(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let run = &snapshot.run;
        let phase = run.phase.unwrap_or_default();
        let (phase_label, phase_tone) = phase_badge(phase, run.pause_reason);
        let integrity = run.integrity_mode.unwrap_or_default();

        let mut badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2))
            .child(Badge::tag(phase_label).tone(phase_tone))
            .child(Badge::tag(integrity_label(integrity)).tone(BadgeTone::Neutral));
        if let Some(branch) = &run.integration_branch {
            badges = badges.child(
                Badge::tag(branch.clone())
                    .glyph(IconName::GitBranch)
                    .tone(BadgeTone::Info),
            );
        }
        let pending_count = snapshot.pending_gates_count();
        if pending_count > 0 {
            badges = badges.child(
                Badge::tag(format!("{pending_count} pending gate(s)")).tone(BadgeTone::Warning),
            );
        }

        let mut actions = div().flex().flex_wrap().items_center().gap(px(SPACE_1));
        if phase == RunPhase::Running {
            let sh = shell.clone();
            let rid = run.id.clone();
            actions = actions.child(
                Button::new(format!("tw-pause-{}", run.id), "Pause")
                    .size(ButtonSize::Compact)
                    .variant(ButtonVariant::Secondary)
                    .leading_icon(IconName::Pause)
                    .disabled(busy)
                    .on_click(move |_, cx| {
                        let _ =
                            sh.update(cx, |s, cx| s.teamwork_set_phase(&rid, RunPhase::Paused, cx));
                    }),
            );
        }
        if phase == RunPhase::Paused {
            let sh = shell.clone();
            let rid = run.id.clone();
            actions = actions.child(
                Button::new(format!("tw-resume-{}", run.id), "Resume")
                    .size(ButtonSize::Compact)
                    .variant(ButtonVariant::Primary)
                    .leading_icon(IconName::Play)
                    .disabled(busy)
                    .on_click(move |_, cx| {
                        let _ = sh.update(cx, |s, cx| {
                            s.teamwork_set_phase(&rid, RunPhase::Running, cx)
                        });
                    }),
            );
        }
        if matches!(phase, RunPhase::Running | RunPhase::AwaitingPlanApproval) {
            let sh = shell.clone();
            let rid = run.id.clone();
            actions = actions.child(
                Button::new(format!("tw-rotate-{}", run.id), "Rotate")
                    .size(ButtonSize::Compact)
                    .variant(ButtonVariant::Ghost)
                    .leading_icon(IconName::RotateCw)
                    .disabled(busy)
                    .on_click(move |_, cx| {
                        let _ = sh.update(cx, |s, cx| s.teamwork_rotate_run(&rid, cx));
                    }),
            );
        }
        if snapshot.is_active() {
            let sh = shell.clone();
            let rid = run.id.clone();
            actions = actions.child(
                Button::new(format!("tw-cancel-{}", run.id), "Cancel")
                    .size(ButtonSize::Compact)
                    .variant(ButtonVariant::DangerGhost)
                    .disabled(busy)
                    .on_click(move |_, cx| {
                        let _ = sh.update(cx, |s, cx| {
                            s.teamwork_set_phase(&rid, RunPhase::Cancelled, cx)
                        });
                    }),
            );
        }

        let title = if run.title.trim().is_empty() {
            "Teamwork Run".to_owned()
        } else {
            run.title.clone()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(SPACE_3))
            .border_b_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child(title),
                    )
                    .child(actions),
            )
            .child(badges)
            .into_any_element()
    }

    fn render_teamwork_overview_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let mut col = div().flex().flex_col().gap(px(SPACE_3));

        // 1. Pinned pending gates (Teamwork-native priority above Goal/Running)
        let pending = snapshot.pending_gates();
        if !pending.is_empty() {
            let mut gates_section = div()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(section_heading("Action Required", theme));
            for gate in pending {
                gates_section = gates_section.child(self.render_gate_card(
                    &snapshot.run.id,
                    gate,
                    busy,
                    shell,
                    theme,
                ));
            }
            col = col.child(gates_section);
        }

        // 2. Scrollable + drag-resizable Goal card
        col = col.child(self.render_teamwork_goal_card(snapshot, shell, theme));

        // 3. Dedicated Running card (active dispatches only)
        col = col.child(render_teamwork_running_card(snapshot, shell, theme));

        // 4. Collapsible Tasks done card (Waiting/Running visual, excludes Running items)
        col = col.child(self.render_teamwork_tasks_done_card(snapshot, shell, theme));

        // 5. Milestones & Waves (Swarm Threads pattern adapted inside Teamwork Milestones)
        col = col.child(self.render_teamwork_overview_milestones(snapshot, shell, theme));

        // 6. Recent Board Activity (shown when board has traffic)
        if !snapshot.messages.is_empty() {
            let start = snapshot
                .messages
                .len()
                .saturating_sub(OVERVIEW_RECENT_MESSAGES);
            let mut activity = div()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(section_heading("Recent Board Activity", theme));
            for msg in &snapshot.messages[start..] {
                activity = activity.child(message_row(msg, theme));
            }
            col = col.child(activity);
        }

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
        let integrity = run.integrity_mode.unwrap_or_default();

        let mut header_meta = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_1))
            .child(Badge::tag(integrity_label(integrity)).tone(BadgeTone::Neutral));
        if let Some(branch) = &run.integration_branch {
            header_meta = header_meta.child(
                Badge::tag(branch.clone())
                    .glyph(IconName::GitBranch)
                    .tone(BadgeTone::Info),
            );
        }
        if let Some(plan_id) = plan_artifact_id(snapshot) {
            let sh = shell.clone();
            let rid = run.id.clone();
            let aid = plan_id.to_owned();
            header_meta = header_meta.child(
                Button::new(format!("tw-goal-plan-{}", run.id), "View plan")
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

        let mut card = div()
            .debug_selector(|| "teamwork-goal-card".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .border_b_1()
                    .border_color(p.border.subtle)
                    .child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child("Goal"),
                    )
                    .child(header_meta),
            );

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
                .h(px(12.0))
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
                        .w(px(28.0))
                        .h(px(3.0))
                        .rounded(px(RADIUS_FULL))
                        .bg(if resizing {
                            p.accent.default
                        } else {
                            p.border.default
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
        let (queued_tasks, completed_tasks) = non_running_overview_tasks(&snapshot.tasks);
        let (summary_icon, summary_icon_color, summary_key) =
            overview_summary_visual(snapshot, theme);
        let fill_width = progress_fill_width(completed_count, total);

        let mut parts = Vec::new();
        if snapshot.pending_gates_count() > 0
            || matches!(
                snapshot.run.phase.unwrap_or_default(),
                RunPhase::AwaitingPlanApproval | RunPhase::Paused
            )
        {
            parts.push("waiting".to_owned());
        }
        if running_count > 0 {
            parts.push(format!("{running_count} running"));
        }
        if !queued_tasks.is_empty() {
            parts.push(format!("{} queued", queued_tasks.len()));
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
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header);

        if !collapsed {
            if queued_tasks.is_empty() && completed_tasks.is_empty() {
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
                    card = card.child(subgroup_header("Queued & Blocked", theme));
                    for task in queued_tasks {
                        card =
                            card.child(compact_task_row(task, &snapshot.dispatches, shell, theme));
                    }
                }
                if !completed_tasks.is_empty() {
                    card = card.child(subgroup_header("Completed", theme));
                    for task in completed_tasks {
                        card =
                            card.child(compact_task_row(task, &snapshot.dispatches, shell, theme));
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
            .child(section_heading("Milestones & Waves", theme));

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
            let (status_label, status_tone) = milestone_status_badge(milestone.status);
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

            let mut header_left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_2))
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
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(format!("M{} · {}", milestone.seq, milestone.title)),
                )
                .child(Badge::tag(status_label).tone(status_tone));
            if let Some(checkpoint) = &milestone.checkpoint_ref {
                header_left = header_left.child(
                    Badge::tag(checkpoint.clone())
                        .glyph(IconName::GitBranch)
                        .tone(BadgeTone::Neutral),
                );
            }

            let header = div()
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
                .child(header_left)
                .child(progress_track(
                    progress_fill_width(done_count, total_count),
                    dot_color,
                    theme,
                ))
                .child(
                    div()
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
                .rounded(px(RADIUS_MD))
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
            let mut card = div()
                .flex()
                .flex_col()
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .overflow_hidden()
                .child(
                    div()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child("Unassigned Tasks"),
                );
            for (wave_label, wave_tasks) in group_tasks_into_waves(&unassigned) {
                card = card.child(subgroup_header(&wave_label, theme));
                for task in wave_tasks {
                    card = card.child(compact_task_row(task, &snapshot.dispatches, shell, theme));
                }
            }
            section = section.child(card);
        }

        section.into_any_element()
    }

    fn render_board_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let mut col = div().flex().flex_col().gap(px(SPACE_2));

        if let Some(input) = self
            .work_panel_teamwork
            .board_inputs
            .get(&snapshot.run.id)
            .cloned()
        {
            let sh_all = shell.clone();
            let rid_all = snapshot.run.id.clone();
            let sh_orch = shell.clone();
            let rid_orch = snapshot.run.id.clone();
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .p(px(SPACE_2))
                    .rounded(px(RADIUS_MD))
                    .border_1()
                    .border_color(p.border.subtle)
                    .bg(p.surface.sunken)
                    .child(input)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                Button::new(
                                    format!("tw-send-orch-{}", snapshot.run.id),
                                    "Send to Orchestrator",
                                )
                                .size(ButtonSize::Compact)
                                .variant(ButtonVariant::Primary)
                                .disabled(busy)
                                .on_click(move |window, cx| {
                                    let _ = sh_orch.update(cx, |s, cx| {
                                        s.teamwork_send_board_message(
                                            &rid_orch,
                                            "@role:orchestrator",
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                            )
                            .child(
                                Button::new(
                                    format!("tw-send-all-{}", snapshot.run.id),
                                    "Broadcast @all",
                                )
                                .size(ButtonSize::Compact)
                                .variant(ButtonVariant::Secondary)
                                .disabled(busy)
                                .on_click(move |window, cx| {
                                    let _ = sh_all.update(cx, |s, cx| {
                                        s.teamwork_send_board_message(&rid_all, "@all", window, cx);
                                    });
                                }),
                            ),
                    ),
            );
        }

        if snapshot.messages.is_empty() {
            col = col.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No messages yet."),
            );
        } else {
            for msg in &snapshot.messages {
                col = col.child(message_row(msg, theme));
            }
        }
        col.into_any_element()
    }

    fn render_gates_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        if snapshot.gates.is_empty() {
            return div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No Decision Gates recorded for this Run.")
                .into_any_element();
        }
        let mut col = div().flex().flex_col().gap(px(SPACE_2));
        for gate in snapshot
            .gates
            .iter()
            .filter(|g| g.status == GateStatus::Pending)
            .chain(
                snapshot
                    .gates
                    .iter()
                    .filter(|g| g.status != GateStatus::Pending),
            )
        {
            col = col.child(self.render_gate_card(&snapshot.run.id, gate, busy, shell, theme));
        }
        col.into_any_element()
    }

    fn render_gate_card(
        &self,
        run_id: &str,
        gate: &RunGate,
        busy: bool,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let (status_label, status_tone) = gate_status_badge(gate.status);
        let mut card = div()
            .debug_selector({
                let gid = gate.id.clone();
                move || format!("teamwork-gate-card-{gid}")
            })
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(if gate.status == GateStatus::Pending {
                p.status.warning_border
            } else {
                p.border.subtle
            })
            .bg(p.surface.sunken)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                Badge::tag(gate_type_label(gate.gate_type)).tone(BadgeTone::Info),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_BODY_STRONG)
                                    .text_color(p.text.primary)
                                    .child(gate.title.clone()),
                            ),
                    )
                    .child(Badge::tag(status_label).tone(status_tone)),
            );

        if !gate.body.trim().is_empty() {
            card = card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(gate.body.clone()),
            );
        }

        if gate.status == GateStatus::Pending {
            if let Some(input) = self.work_panel_teamwork.gate_note_inputs.get(&gate.id) {
                card = card.child(input.clone());
            }
            let mut buttons = div().flex().flex_wrap().items_center().gap(px(SPACE_2));
            if !gate.options.is_empty() {
                for (idx, option) in gate.options.iter().enumerate() {
                    let sh = shell.clone();
                    let rid = run_id.to_owned();
                    let gid = gate.id.clone();
                    let opt = option.clone();
                    let status = if gate.gate_type == GateType::Ask {
                        GateStatus::Resolved
                    } else {
                        GateStatus::Approved
                    };
                    buttons = buttons.child(
                        Button::new(format!("tw-gate-{}-opt-{idx}", gate.id), option.clone())
                            .size(ButtonSize::Compact)
                            .variant(if idx == 0 {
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
                buttons = buttons.child(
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
                if matches!(
                    gate.gate_type,
                    GateType::Escalation | GateType::MergeConflict
                ) {
                    let sh = shell.clone();
                    let rid = run_id.to_owned();
                    let gid = gate.id.clone();
                    buttons = buttons.child(
                        Button::new(format!("tw-gate-{}-retry", gate.id), "Retry")
                            .size(ButtonSize::Compact)
                            .variant(ButtonVariant::Primary)
                            .disabled(busy)
                            .on_click(move |window, cx| {
                                let _ = sh.update(cx, |s, cx| {
                                    s.teamwork_resolve_gate(
                                        &rid,
                                        &gid,
                                        GateStatus::Resolved,
                                        Some("retry".to_owned()),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                let sh_app = shell.clone();
                let rid_app = run_id.to_owned();
                let gid_app = gate.id.clone();
                buttons = buttons.child(
                    Button::new(format!("tw-gate-{}-approve", gate.id), "Approve")
                        .size(ButtonSize::Compact)
                        .variant(ButtonVariant::Primary)
                        .leading_icon(IconName::Check)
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
                let sh_rej = shell.clone();
                let rid_rej = run_id.to_owned();
                let gid_rej = gate.id.clone();
                buttons = buttons.child(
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
            }
            card = card.child(buttons);
        } else if let Some(decision) = &gate.decision {
            card = card.child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(format!("Decision: {decision}")),
            );
        }

        card.into_any_element()
    }

    fn render_artifacts_tab(
        &self,
        snapshot: &TeamworkSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        if snapshot.artifacts.is_empty() {
            return div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No artifacts recorded yet.")
                .into_any_element();
        }
        let selected_id = self
            .work_panel_teamwork
            .selected_artifact_for(&snapshot.run.id)
            .and_then(|id| {
                snapshot
                    .artifacts
                    .iter()
                    .find(|artifact| artifact.id == id)
                    .map(|artifact| artifact.id.as_str())
            })
            .unwrap_or_else(|| snapshot.artifacts[0].id.as_str());

        let mut list = div().flex().flex_wrap().gap(px(SPACE_1));
        for artifact in &snapshot.artifacts {
            let is_selected = artifact.id == selected_id;
            let sh = shell.clone();
            let rid = snapshot.run.id.clone();
            let aid = artifact.id.clone();
            list = list.child(
                Button::new(
                    format!("tw-art-{}", artifact.id),
                    format!("{} · {}", artifact_kind_label(artifact.kind), artifact.name),
                )
                .size(ButtonSize::Compact)
                .variant(if is_selected {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .on_click(move |_, cx| {
                    let _ = sh.update(cx, |s, cx| {
                        s.work_panel_teamwork
                            .set_selected_artifact(&rid, aid.clone());
                        cx.notify();
                    });
                }),
            );
        }

        let selected: Option<&RunArtifact> = snapshot
            .artifacts
            .iter()
            .find(|artifact| artifact.id == selected_id);
        let preview = selected.map_or_else(
            || div().into_any_element(),
            |artifact| {
                div()
                    .p(px(SPACE_3))
                    .rounded(px(RADIUS_MD))
                    .border_1()
                    .border_color(p.border.subtle)
                    .bg(p.surface.sunken)
                    .text_style(TYPE_MONO_SM)
                    .text_color(p.text.secondary)
                    .child(artifact.content.clone())
                    .into_any_element()
            },
        );

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(list)
            .child(preview)
            .into_any_element()
    }
}

fn render_milestones_tab(snapshot: &TeamworkSnapshot, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let mut milestones = snapshot.milestones.clone();
    milestones.sort_by_key(|m| m.seq);
    let mut col = div().flex().flex_col().gap(px(SPACE_2));

    if milestones.is_empty() && snapshot.tasks.is_empty() {
        return div()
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
        col = col.child(milestone_card(
            milestone,
            &tasks,
            &snapshot.dispatches,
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
        let mut box_div = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .child(section_heading("Unassigned Tasks", theme));
        for task in unassigned {
            box_div = box_div.child(task_row(task, &snapshot.dispatches, theme));
        }
        col = col.child(box_div);
    }

    col.into_any_element()
}

fn milestone_card(
    milestone: &RunMilestone,
    tasks: &[&RunTask],
    dispatches: &[RunDispatch],
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let (status_label, status_tone) = milestone_status_badge(milestone.status);
    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(format!("M{}: {}", milestone.seq, milestone.title)),
                )
                .child(Badge::tag(status_label).tone(status_tone)),
        );
    if !milestone.goal.trim().is_empty() {
        card = card.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(milestone.goal.clone()),
        );
    }
    if let Some(checkpoint) = &milestone.checkpoint_ref {
        card = card.child(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.tertiary)
                .child(format!("Checkpoint: {checkpoint}")),
        );
    }
    for task in tasks {
        card = card.child(task_row(task, dispatches, theme));
    }
    card.into_any_element()
}

fn task_row(task: &RunTask, dispatches: &[RunDispatch], theme: &Theme) -> AnyElement {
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

    let mut row = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .flex()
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
    if let Some(dispatch) = latest_dispatch {
        row = row.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(format!(
                    "Dispatch {} ({}) · {}",
                    dispatch.id,
                    dispatch.status.as_str(),
                    dispatch.kind
                )),
        );
    }
    row.into_any_element()
}

fn message_row(msg: &RunMessage, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(format!(
                            "#{} {} -> {}",
                            msg.seq, msg.sender_role, msg.recipient
                        )),
                )
                .child(Badge::tag(msg.kind.as_str()).tone(BadgeTone::Neutral)),
        )
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.primary)
                .child(msg.body.clone()),
        )
        .into_any_element()
}

fn section_heading(title: &str, theme: &Theme) -> AnyElement {
    div()
        .text_style(TYPE_BODY_STRONG)
        .text_color(theme.palette.text.primary)
        .child(title.to_owned())
        .into_any_element()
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
        MilestoneStatus::Completed => ("Completed", BadgeTone::Success),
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
        RunTaskStatus::Completed => ("Completed", BadgeTone::Success),
        RunTaskStatus::Failed => ("Failed", BadgeTone::Danger),
        RunTaskStatus::Blocked => ("Blocked", BadgeTone::Warning),
        RunTaskStatus::Unknown => ("Unknown", BadgeTone::Neutral),
    }
}

fn gate_type_label(kind: GateType) -> &'static str {
    match kind {
        GateType::PlanApproval => "Plan Approval",
        GateType::Escalation => "Escalation",
        GateType::MergeConflict => "Merge Conflict",
        GateType::Ask => "Question",
        GateType::SuccessAudit => "Success Audit",
        GateType::Unknown => "Gate",
    }
}

fn gate_status_badge(status: GateStatus) -> (&'static str, BadgeTone) {
    match status {
        GateStatus::Pending => ("Pending", BadgeTone::Warning),
        GateStatus::Approved => ("Approved", BadgeTone::Success),
        GateStatus::Rejected => ("Rejected", BadgeTone::Danger),
        GateStatus::Resolved => ("Resolved", BadgeTone::Success),
        GateStatus::Cancelled => ("Cancelled", BadgeTone::Neutral),
        GateStatus::Unknown => ("Unknown", BadgeTone::Neutral),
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

fn non_running_overview_tasks(tasks: &[RunTask]) -> (Vec<&RunTask>, Vec<&RunTask>) {
    let mut queued_or_blocked = Vec::new();
    let mut completed = Vec::new();
    for task in tasks {
        match task.status {
            RunTaskStatus::Dispatched => {}
            RunTaskStatus::Completed => completed.push(task),
            RunTaskStatus::Pending
            | RunTaskStatus::Ready
            | RunTaskStatus::Blocked
            | RunTaskStatus::Failed
            | RunTaskStatus::Unknown => queued_or_blocked.push(task),
        }
    }
    (queued_or_blocked, completed)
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

fn session_pill(
    id: String,
    label: String,
    dot_color: Option<Hsla>,
    session_id: Option<String>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .px(px(SPACE_2))
        .py(px(2.0))
        .rounded(px(RADIUS_FULL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.raised)
        .text_style(TYPE_CAPTION)
        .text_color(if session_id.is_some() {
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

    if let Some(sid) = session_id {
        let sh = shell.clone();
        base.id(id)
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                let _ = sh.update(cx, |shell, cx| {
                    shell.open_session(&sid, cx);
                    cx.notify();
                });
            })
            .into_any_element()
    } else {
        base.into_any_element()
    }
}

fn render_teamwork_running_card(
    snapshot: &TeamworkSnapshot,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let paused = snapshot.run.phase == Some(RunPhase::Paused);
    let mut rows: Vec<(String, String, Option<String>, String)> = Vec::new();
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
        rows.push((
            format!("tw-run-disp-{}", dispatch.id),
            title,
            dispatch.session_id.clone(),
            detail_parts.join(" · "),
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
        rows.push((
            format!("tw-run-task-{}", task.id),
            task.title.clone(),
            latest.and_then(|d| d.session_id.clone()),
            detail_parts.join(" · "),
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
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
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
                .child(Badge::tag(badge_label).tone(badge_tone)),
        );

    if rows.is_empty() {
        return card
            .child(
                div()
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
    for (pill_id, title, session_id, detail) in rows {
        let pill_label = if session_id.is_some() {
            "Open session".to_owned()
        } else {
            "active".to_owned()
        };
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .border_t_1()
                .border_color(p.border.subtle)
                .child(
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
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(detail),
                        ),
                )
                .child(session_pill(
                    pill_id,
                    pill_label,
                    Some(row_icon_color),
                    session_id,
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

fn compact_task_row(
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
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .border_t_1()
        .border_color(p.border.subtle)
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
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(task.title.clone()),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(meta_parts.join(" · ")),
                ),
        );

    if task.circuit_broken {
        row = row.child(Badge::tag("Circuit broken").tone(BadgeTone::Danger));
    }

    let session_id = latest_dispatch.and_then(|d| d.session_id.clone());
    let pill_label = latest_dispatch
        .map(|d| d.kind.clone())
        .unwrap_or_else(|| role.as_str().to_owned());
    row = row.child(session_pill(
        format!("tw-task-pill-{}", task.id),
        pill_label,
        session_id.as_ref().map(|_| icon_color),
        session_id,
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
    fn panel_tabs_roundtrip_indices() {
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
                "t-done",
                OrchestrationRole::Explorer,
                RunTaskStatus::Completed,
                vec![],
            ),
        ];
        let (queued, completed) = non_running_overview_tasks(&tasks);
        assert_eq!(
            queued.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t-q"]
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

        // Cycle safety check: never recurses infinitely if malformed depends_on contains a cycle.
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
}
