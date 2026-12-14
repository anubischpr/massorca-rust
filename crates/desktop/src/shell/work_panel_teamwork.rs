//! Teamwork Mode panel rendered inside the Work panel and on `Page::Teamwork`.
//! Provides `Overview | Milestones | Board | Gates | Artifacts` tabs (`SegmentedStyle::Pill`),
//! lifecycle controls (Pause, Resume, Rotate, Cancel), Decision Gate / blocking `ask` approval
//! cards, live Board messaging, and Artifact inspection.

use std::collections::{BTreeMap, BTreeSet};

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Styled, WeakEntity, Window, div, prelude::*, px,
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
    RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
    TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

use super::Shell;
use crate::model::regions::Region;
use crate::model::work_panel::{TeamworkTab, workspace_teamwork_tabs};
use crate::service::{StoreState, TeamworkSnapshot};

const OVERVIEW_RECENT_MESSAGES: usize = 5;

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
    gate_note_inputs: BTreeMap<String, Entity<TextField>>,
    board_inputs: BTreeMap<String, Entity<TextField>>,
    busy_runs: BTreeSet<String>,
    action_error: Option<String>,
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

        div()
            .debug_selector(move || format!("teamwork-run-view-{}", snapshot.run.id))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
        let p = theme.palette;
        let completed_milestones = snapshot
            .milestones
            .iter()
            .filter(|m| m.status == MilestoneStatus::Completed)
            .count();
        let completed_tasks = snapshot
            .tasks
            .iter()
            .filter(|t| t.status == RunTaskStatus::Completed)
            .count();
        let active_dispatches = snapshot
            .dispatches
            .iter()
            .filter(|d| matches!(d.status, DispatchStatus::Starting | DispatchStatus::Running))
            .count();

        let stats = div()
            .flex()
            .flex_wrap()
            .gap(px(SPACE_2))
            .child(stat_card(
                "Milestones",
                format!("{completed_milestones}/{}", snapshot.milestones.len()),
                theme,
            ))
            .child(stat_card(
                "Tasks",
                format!("{completed_tasks}/{}", snapshot.tasks.len()),
                theme,
            ))
            .child(stat_card(
                "Active Workers",
                active_dispatches.to_string(),
                theme,
            ))
            .child(stat_card(
                "Pending Gates",
                snapshot.pending_gates_count().to_string(),
                theme,
            ));

        let mut col = div().flex().flex_col().gap(px(SPACE_3)).child(stats);
        let pending = snapshot.pending_gates();
        if !pending.is_empty() {
            col = col.child(section_heading("Action Required", theme));
            for gate in pending {
                col = col.child(self.render_gate_card(&snapshot.run.id, gate, busy, shell, theme));
            }
        }

        col = col.child(section_heading("Recent Board Activity", theme));
        if snapshot.messages.is_empty() {
            col = col.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No Teamwork messages posted yet."),
            );
        } else {
            let start = snapshot
                .messages
                .len()
                .saturating_sub(OVERVIEW_RECENT_MESSAGES);
            for msg in &snapshot.messages[start..] {
                col = col.child(message_row(msg, theme));
            }
        }

        col.into_any_element()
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

fn stat_card(label: &str, value: String, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child(value),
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
