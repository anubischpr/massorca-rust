//! Workspace Swarm panel rendered inside the Work panel when `/massorca:swarm` is active.
//! Provides `Overview | Board | Members` tabs (`SegmentedStyle::Pill`, default `Overview`) and
//! an embedded read-only worker transcript drawer without leaving the main session view.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use gpui::{
    AnyElement, App, ClickEvent, Context, CursorStyle, DragMoveEvent, EmptyView, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    Styled, StyledText, WeakEntity, div, prelude::*, px,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use massorca_protocol::methods::workspace_swarm::{
    WorkspaceSwarmMember, WorkspaceSwarmMemberRole, WorkspaceSwarmMemberState,
    WorkspaceSwarmMessage, WorkspaceSwarmMission, WorkspaceSwarmMissionStatus,
    WorkspaceSwarmSnapshot,
};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind as UiAgentKind};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use massorca_ui::components::transcript::TranscriptView;
use massorca_ui::tokens::{
    RADIUS_FULL, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG,
    TYPE_CAPTION, TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

use super::Shell;
use super::rail::agent_kind;
use super::transcript_rows::transcript_rows_for_activity;
use crate::model::agent_sessions::agent_of_kind;
use crate::model::regions::Region;
use crate::model::work_panel::{SwarmTab, workspace_swarm_tabs};
use crate::service::StoreState;

const OVERVIEW_COMPACT_LIMIT: usize = 6;
const PROGRESS_TRACK_WIDTH: f32 = 36.0;
const GOAL_BODY_DEFAULT_HEIGHT: f32 = 120.0;
const GOAL_BODY_MIN_HEIGHT: f32 = 56.0;
const GOAL_BODY_MAX_HEIGHT: f32 = 480.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct GoalResizeDrag {
    start_y: f32,
    start_height: f32,
}

#[derive(Clone, Debug)]
struct SwarmGoalResizeDrag(String);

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

/// Active tab inside the Work panel's Workspace Swarm view (`Overview | Board | Members`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WorkspaceSwarmPanelTab {
    #[default]
    Overview,
    Board,
    Members,
}

impl WorkspaceSwarmPanelTab {
    pub(super) const ALL: [Self; 3] = [Self::Overview, Self::Board, Self::Members];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Board => "Board",
            Self::Members => "Members",
        }
    }

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Board => 1,
            Self::Members => 2,
        }
    }

    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Board,
            2 => Self::Members,
            _ => Self::Overview,
        }
    }
}

/// Shell-owned UI state for Workspace `/massorca:swarm` panels hosted inside the Work panel.
#[derive(Debug, Default)]
pub(super) struct WorkPanelSwarmState {
    active_tab: BTreeMap<String, WorkspaceSwarmPanelTab>,
    summary_collapsed: BTreeSet<String>,
    group_collapsed: BTreeSet<String>,
    show_all_tasks: BTreeSet<String>,
    inspecting_member: BTreeMap<String, String>,
    watching_sessions: BTreeSet<String>,
    dismissed_missions: BTreeSet<String>,
    seen_board_seq: BTreeMap<String, i64>,
    goal_heights: BTreeMap<String, f32>,
    goal_resize_drag: Option<GoalResizeDrag>,
}

impl WorkPanelSwarmState {
    pub(super) fn tab_for(&self, mission_id: &str) -> WorkspaceSwarmPanelTab {
        self.active_tab.get(mission_id).copied().unwrap_or_default()
    }

    pub(super) fn set_tab(&mut self, mission_id: &str, tab: WorkspaceSwarmPanelTab) {
        self.active_tab.insert(mission_id.to_owned(), tab);
    }

    pub(super) fn inspecting_for(&self, mission_id: &str) -> Option<&str> {
        self.inspecting_member.get(mission_id).map(String::as_str)
    }

    pub(super) fn set_inspecting(&mut self, mission_id: &str, member_id: String) {
        self.inspecting_member
            .insert(mission_id.to_owned(), member_id);
        self.active_tab
            .insert(mission_id.to_owned(), WorkspaceSwarmPanelTab::Members);
    }

    pub(super) fn clear_inspecting(&mut self, mission_id: &str) {
        self.inspecting_member.remove(mission_id);
    }

    pub(super) fn goal_body_height(&self, mission_id: &str, goal: &str) -> f32 {
        self.goal_heights
            .get(mission_id)
            .copied()
            .unwrap_or_else(|| default_goal_body_height(goal))
            .clamp(GOAL_BODY_MIN_HEIGHT, GOAL_BODY_MAX_HEIGHT)
    }

    pub(super) fn set_goal_body_height(&mut self, mission_id: &str, height: f32) {
        self.goal_heights.insert(
            mission_id.to_owned(),
            height.clamp(GOAL_BODY_MIN_HEIGHT, GOAL_BODY_MAX_HEIGHT),
        );
    }

    pub(super) fn reset_goal_body_height(&mut self, mission_id: &str) {
        self.goal_heights.remove(mission_id);
    }
}

impl Shell {
    /// Returns the visible [`SwarmTab`] entries for `workspace` from `StoreState.workspace_swarms`.
    pub(super) fn workspace_swarm_tabs(
        &self,
        state: &StoreState,
        workspace: &str,
    ) -> Vec<SwarmTab> {
        let active_session_id = self.model.snapshot().active_session.as_deref();
        workspace_swarm_tabs(
            state,
            workspace,
            active_session_id,
            &self.work_panel_swarm.dismissed_missions,
        )
    }

    /// Selects a Workspace Swarm tab in `workspace`'s Work panel strip.
    pub(super) fn select_workspace_swarm_tab(
        &mut self,
        workspace: &str,
        mission_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_swarm.dismissed_missions.remove(mission_id);
        self.side_questions
            .selection
            .select_swarm(workspace, mission_id);
        self.mark_swarm_board_seen_if_active(mission_id, cx);
        cx.notify();
    }

    /// Returns why `mission_id`'s Swarm tab cannot be closed manually yet, or `None` when it can be closed.
    pub(super) fn swarm_tab_close_reason(&self, mission_id: &str, cx: &App) -> Option<String> {
        let state = self.store.read(cx).state();
        let snapshot = state
            .workspace_swarms
            .values()
            .find(|snap| snap.mission.id == mission_id)?;
        let active_workers = if snapshot.mission.status == WorkspaceSwarmMissionStatus::Active {
            snapshot
                .members
                .iter()
                .filter(|member| {
                    !matches!(
                        member.role,
                        WorkspaceSwarmMemberRole::Monitor | WorkspaceSwarmMemberRole::Coordinator
                    ) && matches!(
                        member.state,
                        WorkspaceSwarmMemberState::Working | WorkspaceSwarmMemberState::Waiting
                    )
                })
                .count()
        } else {
            0
        };
        let seen_seq = self
            .work_panel_swarm
            .seen_board_seq
            .get(mission_id)
            .copied()
            .unwrap_or(0);
        let has_unread_board = snapshot.head_seq > seen_seq;
        match (active_workers, has_unread_board) {
            (0, false) => None,
            (0, true) => Some(
                "Cannot close while unread Swarm Board messages remain — open the Board tab to review."
                    .to_owned(),
            ),
            (1, true) => Some(
                "Cannot close while 1 active worker and unread Swarm Board messages remain."
                    .to_owned(),
            ),
            (n, true) => Some(format!(
                "Cannot close while {n} active workers and unread Swarm Board messages remain."
            )),
            (1, false) => {
                Some("Cannot close while 1 active worker is still running.".to_owned())
            }
            (n, false) => Some(format!(
                "Cannot close while {n} active workers are still running."
            )),
        }
    }

    fn mark_swarm_board_seen_if_active(&mut self, mission_id: &str, cx: &App) {
        if self.work_panel_swarm.tab_for(mission_id) != WorkspaceSwarmPanelTab::Board {
            return;
        }
        let head_seq = self
            .store
            .read(cx)
            .state()
            .workspace_swarms
            .values()
            .find(|snap| snap.mission.id == mission_id)
            .map(|snap| snap.head_seq)
            .unwrap_or(0);
        let entry = self
            .work_panel_swarm
            .seen_board_seq
            .entry(mission_id.to_owned())
            .or_insert(0);
        if head_seq > *entry {
            *entry = head_seq;
        }
    }

    /// Dismisses a Workspace Swarm tab from `workspace`'s Work panel strip without cancelling the mission.
    pub(super) fn close_workspace_swarm_tab(
        &mut self,
        _workspace: &str,
        mission_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.swarm_tab_close_reason(mission_id, cx).is_some() {
            return;
        }
        self.work_panel_swarm
            .dismissed_missions
            .insert(mission_id.to_owned());
        self.side_questions.selection.forget_swarm(mission_id);
        self.stop_swarm_inspect_watches();
        cx.notify();
    }

    /// Prunes stale dismissed mission IDs when Workspace Swarm snapshots update, leaving `WorkPanel`
    /// closed until the user clicks the Swarm link in the session view.
    pub(super) fn sync_workspace_swarms(&mut self, cx: &mut Context<Self>) {
        let active_mission_ids: BTreeSet<String> = {
            let state = self.store.read(cx).state();
            state
                .workspace_swarms
                .values()
                .map(|snap| snap.mission.id.clone())
                .collect()
        };
        self.work_panel_swarm
            .dismissed_missions
            .retain(|id| active_mission_ids.contains(id));
        self.work_panel_swarm
            .seen_board_seq
            .retain(|id, _| active_mission_ids.contains(id));
        self.work_panel_swarm
            .goal_heights
            .retain(|id, _| active_mission_ids.contains(id));
        if let Some(workspace) = self.model.current_workspace().map(str::to_owned)
            && let Some(mission_id) = self
                .side_questions
                .selection
                .selected_swarm(&workspace)
                .map(str::to_owned)
        {
            self.mark_swarm_board_seen_if_active(&mission_id, cx);
        }
    }

    /// Opens `Region::WorkPanel` and selects `mission_id`'s `Swarm` tab for `workspace_id`.
    pub(super) fn open_workspace_swarm_panel(
        &mut self,
        workspace_id: &str,
        mission_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_swarm.dismissed_missions.remove(mission_id);
        self.side_questions
            .selection
            .select_swarm(workspace_id, mission_id);
        self.mark_swarm_board_seen_if_active(mission_id, cx);
        self.model.show_region(Region::WorkPanel);
        cx.notify();
    }

    fn inspect_swarm_member(
        &mut self,
        mission_id: &str,
        member_id: String,
        session_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.work_panel_swarm.set_inspecting(mission_id, member_id);
        if let Some(sid) = session_id
            && let Some(service) = &self.service
            && self.work_panel_swarm.watching_sessions.insert(sid.clone())
        {
            service.watch_chat(&sid);
        }
        cx.notify();
    }

    fn close_swarm_inspect(&mut self, mission_id: &str, cx: &mut Context<Self>) {
        self.work_panel_swarm.clear_inspecting(mission_id);
        self.stop_swarm_inspect_watches();
        cx.notify();
    }

    fn stop_swarm_inspect_watches(&mut self) {
        if let Some(service) = &self.service {
            let main_watched = self.chat_watched.as_deref();
            for sid in std::mem::take(&mut self.work_panel_swarm.watching_sessions) {
                if main_watched != Some(sid.as_str()) {
                    service.unwatch_chat(&sid);
                }
            }
        } else {
            self.work_panel_swarm.watching_sessions.clear();
        }
    }

    /// Renders the Workspace Swarm panel (`Overview | Board | Members`) inside the Work panel.
    pub(super) fn render_workspace_swarm_panel(
        &self,
        mission_id: &str,
        coordinator_session_id: &str,
        shell: WeakEntity<Shell>,
        cx: &App,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let snapshot = {
            let state = self.store.read(cx).state();
            state
                .workspace_swarms
                .get(coordinator_session_id)
                .filter(|snap| mission_id.is_empty() || snap.mission.id == mission_id)
                .or_else(|| {
                    state
                        .workspace_swarms
                        .values()
                        .find(|snap| snap.mission.id == mission_id)
                })
                .cloned()
        };

        let Some(snapshot) = snapshot else {
            return div()
                .debug_selector(|| "workspace-swarm-panel-empty".to_owned())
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
                        .child("No active Swarm mission"),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("Run /massorca:swarm in this workspace to coordinate workers."),
                )
                .into_any_element();
        };

        let active_tab = self.work_panel_swarm.tab_for(&snapshot.mission.id);
        let segments: Vec<Segment> = WorkspaceSwarmPanelTab::ALL
            .into_iter()
            .map(|tab| Segment::text(tab.label()))
            .collect();
        let mission_key = snapshot.mission.id.clone();
        let shell_tab = shell.clone();
        let tabs = SegmentedControl::new(
            format!("workspace-swarm-tabs-{}", snapshot.mission.id),
            "Workspace swarm tabs",
            segments,
        )
        .selected(active_tab.index())
        .style(SegmentedStyle::Pill)
        .size(SegmentedSize::Compact)
        .on_change(move |index, _, cx| {
            let next = WorkspaceSwarmPanelTab::from_index(index);
            let _ = shell_tab.update(cx, |shell, cx| {
                shell.work_panel_swarm.set_tab(&mission_key, next);
                shell.mark_swarm_board_seen_if_active(&mission_key, cx);
                cx.notify();
            });
        });

        let (status_label, status_tone) = mission_status_badge(snapshot.mission.status);
        let header = div()
            .debug_selector(|| "workspace-swarm-header".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_b_1()
            .border_color(p.border.subtle)
            .child(div().flex_1().min_w_0().child(tabs))
            .child(Badge::tag(status_label).tone(status_tone));

        let inspecting_member = self
            .work_panel_swarm
            .inspecting_for(&snapshot.mission.id)
            .and_then(|member_id| {
                snapshot
                    .members
                    .iter()
                    .find(|member| member.id == member_id)
                    .cloned()
            });

        let body = if active_tab == WorkspaceSwarmPanelTab::Members
            && let Some(member) = inspecting_member
        {
            self.render_member_inspect_drawer(&snapshot.mission.id, &member, &shell, &theme, cx)
        } else {
            let content = match active_tab {
                WorkspaceSwarmPanelTab::Overview => {
                    self.render_overview_tab(&snapshot, &shell, &theme)
                }
                WorkspaceSwarmPanelTab::Board => render_board_tab(&snapshot, &theme),
                WorkspaceSwarmPanelTab::Members => {
                    self.render_members_tab(&snapshot, &shell, &theme)
                }
            };
            div()
                .flex_1()
                .min_h_0()
                .child(
                    ScrollArea::new(format!("workspace-swarm-scroll-{}", snapshot.mission.id))
                        .axis(ScrollAxis::Vertical)
                        .child(div().p(px(SPACE_3)).child(content)),
                )
                .into_any_element()
        };

        let shell_drag = shell.clone();
        div()
            .debug_selector(|| "workspace-swarm-panel".to_owned())
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drag_move::<SwarmGoalResizeDrag>(
                move |event: &DragMoveEvent<SwarmGoalResizeDrag>, _, cx| {
                    let mission_id = event.drag(cx).0.clone();
                    let y = f32::from(event.event.position.y);
                    let _ = shell_drag.update(cx, |shell, cx| {
                        let Some(drag) = shell.work_panel_swarm.goal_resize_drag else {
                            return;
                        };
                        let next = drag.start_height + (y - drag.start_y);
                        shell
                            .work_panel_swarm
                            .set_goal_body_height(&mission_id, next);
                        cx.notify();
                    });
                },
            )
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn render_overview_tab(
        &self,
        snapshot: &WorkspaceSwarmSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let mission = &snapshot.mission;
        let tasks = worker_tasks(&snapshot.members);
        let total = tasks.len();
        let done = tasks
            .iter()
            .filter(|member| member.state == WorkspaceSwarmMemberState::Done)
            .count();

        let mut col = div()
            .debug_selector(|| "workspace-swarm-overview".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_3));

        // Mission goal header
        let title_text = if mission.title.trim().is_empty() {
            "Workspace Swarm".to_owned()
        } else {
            mission.title.clone()
        };
        let has_goal = !mission.goal.trim().is_empty();
        let mut goal_card = div()
            .debug_selector(|| "workspace-swarm-goal-header".to_owned())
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
                    .pt(px(SPACE_3))
                    .pb(px(if has_goal { SPACE_1 } else { SPACE_3 }))
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child(title_text),
            );
        if has_goal {
            let body_height = self
                .work_panel_swarm
                .goal_body_height(&mission.id, &mission.goal);
            let resizing = self.work_panel_swarm.goal_resize_drag.is_some();
            let shell_down = shell.clone();
            let shell_up = shell.clone();
            let shell_up_out = shell.clone();
            let shell_dbl = shell.clone();
            let dbl_mission = mission.id.clone();

            let goal_body = div()
                .debug_selector(|| "workspace-swarm-goal-body".to_owned())
                .h(px(body_height))
                .w_full()
                .min_h_0()
                .child(
                    ScrollArea::new(format!("workspace-swarm-goal-scroll-{}", mission.id))
                        .axis(ScrollAxis::Vertical)
                        .child(
                            div()
                                .px(px(SPACE_3))
                                .pb(px(SPACE_2))
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .child(mission.goal.clone()),
                        ),
                );

            let resize_handle = div()
                .id(format!("workspace-swarm-goal-resize-{}", mission.id))
                .debug_selector(|| "workspace-swarm-goal-resize-handle".to_owned())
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
                        shell.work_panel_swarm.goal_resize_drag = Some(GoalResizeDrag {
                            start_y: y,
                            start_height: body_height,
                        });
                        cx.notify();
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    let _ = shell_up.update(cx, |shell, cx| {
                        shell.work_panel_swarm.goal_resize_drag = None;
                        cx.notify();
                    });
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    let _ = shell_up_out.update(cx, |shell, cx| {
                        shell.work_panel_swarm.goal_resize_drag = None;
                        cx.notify();
                    });
                })
                .on_drag(SwarmGoalResizeDrag(mission.id.clone()), |_, _, _, cx| {
                    cx.new(|_| EmptyView)
                })
                .on_click(move |event: &ClickEvent, _, cx| {
                    if event.click_count() == 2 {
                        let _ = shell_dbl.update(cx, |shell, cx| {
                            shell.work_panel_swarm.reset_goal_body_height(&dbl_mission);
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

            goal_card = goal_card.child(goal_body).child(resize_handle);
        }
        col = col.child(goal_card);

        // Collapsible summary card "{done} of {total} tasks done"
        col = col
            .child(self.render_overview_summary_card(mission, &tasks, done, total, shell, theme));

        // Collapsible work group / thread card with progress bar + "{done}/{total}" + worker pills
        col = col.child(
            div()
                .debug_selector(|| "workspace-swarm-threads-heading".to_owned())
                .pt(px(SPACE_1))
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child("Work groups"),
        );
        col =
            col.child(self.render_overview_group_card(mission, &tasks, done, total, shell, theme));

        col.into_any_element()
    }

    fn render_overview_summary_card(
        &self,
        mission: &WorkspaceSwarmMission,
        tasks: &[&WorkspaceSwarmMember],
        done: usize,
        total: usize,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let collapsed = self
            .work_panel_swarm
            .summary_collapsed
            .contains(&mission.id);
        let show_all = self.work_panel_swarm.show_all_tasks.contains(&mission.id);
        let (summary_icon, summary_icon_color, summary_state_key) =
            summary_header_visual(done, total, tasks, theme);

        let chevron = if collapsed {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let shell_toggle = shell.clone();
        let toggle_mission = mission.id.clone();

        let header = div()
            .id(format!("workspace-swarm-summary-toggle-{}", mission.id))
            .debug_selector(|| "workspace-swarm-summary-toggle".to_owned())
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                let _ = shell_toggle.update(cx, |shell, cx| {
                    if !shell
                        .work_panel_swarm
                        .summary_collapsed
                        .remove(&toggle_mission)
                    {
                        shell
                            .work_panel_swarm
                            .summary_collapsed
                            .insert(toggle_mission.clone());
                    }
                    cx.notify();
                });
            })
            .child(
                div()
                    .debug_selector(move || {
                        format!("workspace-swarm-summary-icon-{summary_state_key}")
                    })
                    .flex_none()
                    .child(
                        Icon::new(summary_icon)
                            .size(IconSize::Small)
                            .color(summary_icon_color),
                    ),
            )
            .child(
                div()
                    .debug_selector(move || {
                        format!("workspace-swarm-summary-count-{done}-of-{total}")
                    })
                    .flex()
                    .items_baseline()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child(format!("{done} of {total}")),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child("tasks done"),
                    ),
            )
            .child(div().flex_1())
            .child(
                Icon::new(chevron)
                    .size(IconSize::Small)
                    .color(p.text.tertiary),
            );

        let mut card = div()
            .debug_selector(|| "workspace-swarm-overview-summary".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header);

        if collapsed {
            return card.into_any_element();
        }

        if tasks.is_empty() {
            card = card.child(
                div()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("Waiting for Coordinator to assign workers."),
            );
            return card.into_any_element();
        }

        let visible_count = if show_all {
            tasks.len()
        } else {
            tasks.len().min(OVERVIEW_COMPACT_LIMIT)
        };
        let shell_inspect = shell.clone();

        for member in &tasks[..visible_count] {
            let task_label = member_task_label(member);
            let meta = format_member_meta(
                Some(member_role_label(member.role)),
                member.kind.as_deref(),
                member.model.as_deref(),
                member.effort.as_deref(),
            );
            let pill = worker_pill(
                format!("workspace-swarm-summary-pill-{}", member.id),
                format!("workspace-swarm-summary-pill-{}", member.id),
                member,
                &mission.id,
                &shell_inspect,
                theme,
            );
            let member_id = member.id.clone();
            let icon_member_id = member.id.clone();
            let state_key = member_state_icon_key(member.state);
            card = card.child(
                div()
                    .debug_selector(move || format!("workspace-swarm-summary-row-{member_id}"))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .px(px(SPACE_3))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .child(
                        div()
                            .debug_selector(move || {
                                format!(
                                    "workspace-swarm-summary-row-icon-{icon_member_id}-{state_key}"
                                )
                            })
                            .flex_none()
                            .child(member_state_icon(member.state, theme)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TYPE_BODY_SM)
                                    .text_color(p.text.primary)
                                    .child(task_label),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(meta),
                            ),
                    )
                    .child(pill),
            );
        }

        if tasks.len() > OVERVIEW_COMPACT_LIMIT {
            let toggle_more = shell.clone();
            let more_mission = mission.id.clone();
            let toggle_label = if show_all {
                "Show less".to_owned()
            } else {
                format!("+{} more", tasks.len() - OVERVIEW_COMPACT_LIMIT)
            };
            card = card.child(
                div()
                    .id(format!("workspace-swarm-show-more-{}", mission.id))
                    .debug_selector(|| "workspace-swarm-show-more".to_owned())
                    .flex()
                    .items_center()
                    .px(px(SPACE_3))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_raised))
                    .on_click(move |_, _, cx| {
                        let _ = toggle_more.update(cx, |shell, cx| {
                            if !shell.work_panel_swarm.show_all_tasks.remove(&more_mission) {
                                shell
                                    .work_panel_swarm
                                    .show_all_tasks
                                    .insert(more_mission.clone());
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(toggle_label),
                    ),
            );
        }

        card.into_any_element()
    }

    fn render_overview_group_card(
        &self,
        mission: &WorkspaceSwarmMission,
        tasks: &[&WorkspaceSwarmMember],
        done: usize,
        total: usize,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let collapsed = self.work_panel_swarm.group_collapsed.contains(&mission.id);
        let (status_word, dot_color) = match mission.status {
            WorkspaceSwarmMissionStatus::Active => ("Active", p.accent.r#default),
            WorkspaceSwarmMissionStatus::Completed => ("Done", p.status.success_fg),
            WorkspaceSwarmMissionStatus::Closed => (
                "Closed",
                if total > 0 && done == total {
                    p.status.success_fg
                } else {
                    p.text.tertiary
                },
            ),
            WorkspaceSwarmMissionStatus::Unknown => ("Pending", p.text.tertiary),
        };
        let ratio = if total == 0 {
            0.0
        } else {
            (done as f32 / total as f32).clamp(0.0, 1.0)
        };
        let bar_color = if mission.status == WorkspaceSwarmMissionStatus::Completed
            || (total > 0 && done == total)
        {
            p.status.success_fg
        } else {
            p.accent.r#default
        };
        let progress_bar = div()
            .debug_selector(|| "workspace-swarm-group-progress".to_owned())
            .w(px(PROGRESS_TRACK_WIDTH))
            .h(px(4.0))
            .rounded(px(RADIUS_FULL))
            .bg(p.border.subtle)
            .overflow_hidden()
            .child(
                div()
                    .h_full()
                    .w(px((PROGRESS_TRACK_WIDTH * ratio).round()))
                    .rounded(px(RADIUS_FULL))
                    .bg(bar_color),
            );

        let chevron = if collapsed {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let shell_toggle = shell.clone();
        let toggle_mission = mission.id.clone();
        let group_title = if mission.title.trim().is_empty() {
            "Swarm group".to_owned()
        } else {
            mission.title.clone()
        };

        let header = div()
            .id(format!("workspace-swarm-group-toggle-{}", mission.id))
            .debug_selector(|| "workspace-swarm-group-toggle".to_owned())
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                let _ = shell_toggle.update(cx, |shell, cx| {
                    if !shell
                        .work_panel_swarm
                        .group_collapsed
                        .remove(&toggle_mission)
                    {
                        shell
                            .work_panel_swarm
                            .group_collapsed
                            .insert(toggle_mission.clone());
                    }
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex_none()
                    .size(px(8.0))
                    .rounded(px(RADIUS_FULL))
                    .bg(dot_color),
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
                            .child(group_title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(status_word),
                    ),
            )
            .child(progress_bar)
            .child(
                div()
                    .flex_none()
                    .tabular_figures()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(format!("{done}/{total}")),
            )
            .child(
                Icon::new(chevron)
                    .size(IconSize::Small)
                    .color(p.text.tertiary),
            );

        let mut card = div()
            .debug_selector(|| "workspace-swarm-group".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header);

        if collapsed {
            return card.into_any_element();
        }

        let shell_inspect = shell.clone();
        for member in tasks {
            let row_label = member_task_label(member);
            let pill = worker_pill(
                format!("workspace-swarm-group-pill-{}", member.id),
                format!("workspace-swarm-group-pill-{}", member.id),
                member,
                &mission.id,
                &shell_inspect,
                theme,
            );
            let row_id = member.id.clone();
            let icon_row_id = member.id.clone();
            let state_key = member_state_icon_key(member.state);
            let mut row = div()
                .id(format!("workspace-swarm-group-task-{}", member.id))
                .debug_selector(move || format!("workspace-swarm-group-task-{row_id}"))
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(7.0))
                .border_t_1()
                .border_color(p.border.subtle)
                .child(
                    div()
                        .debug_selector(move || {
                            format!("workspace-swarm-group-row-icon-{icon_row_id}-{state_key}")
                        })
                        .flex_none()
                        .child(member_state_icon(member.state, theme)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(row_label),
                );
            if let Some(sid) = member.session_id.clone() {
                let shell = shell_inspect.clone();
                let mission_id = mission.id.clone();
                let member_id = member.id.clone();
                row = row
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_raised))
                    .on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.inspect_swarm_member(
                                &mission_id,
                                member_id.clone(),
                                Some(sid.clone()),
                                cx,
                            );
                        });
                    });
            }
            card = card.child(row.child(pill));
        }

        card.into_any_element()
    }

    fn render_members_tab(
        &self,
        snapshot: &WorkspaceSwarmSnapshot,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let mut col = div()
            .debug_selector(|| "workspace-swarm-members".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2));

        let ordered = ordered_members(snapshot);
        let shell_inspect = shell.clone();
        for member in ordered {
            col = col.child(render_member_card(
                &snapshot.mission.id,
                &member,
                &shell_inspect,
                theme,
            ));
        }

        col.into_any_element()
    }

    fn render_member_inspect_drawer(
        &self,
        mission_id: &str,
        member: &WorkspaceSwarmMember,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
        cx: &App,
    ) -> AnyElement {
        let p = theme.palette;
        let shell_back = shell.clone();
        let back_mission = mission_id.to_owned();
        let (state_label, state_tone) = member_state_badge(member.state);
        let (role_label, role_tone) = member_role_badge(member.role);
        let meta = format_member_meta(
            None,
            member.kind.as_deref(),
            member.model.as_deref(),
            member.effort.as_deref(),
        );

        let top_bar = div()
            .debug_selector(|| "workspace-swarm-inspect-header".to_owned())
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
                        Button::new("workspace-swarm-inspect-back", "Back")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Compact)
                            .leading_icon(IconName::ArrowLeft)
                            .on_click(move |_, cx| {
                                let _ = shell_back.update(cx, |shell, cx| {
                                    shell.close_swarm_inspect(&back_mission, cx);
                                });
                            }),
                    )
                    .child(member_avatar(member, AgentIconSize::Small, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child(member.name.clone()),
                    )
                    .child(Badge::tag(role_label).tone(role_tone))
                    .child(Badge::tag(state_label).tone(state_tone)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(meta)
                    .when_some(
                        member
                            .task_title
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        |row, title| row.child(format!("· {title}")),
                    ),
            );

        let transcript_body = match member.session_id.as_deref() {
            None => empty_inspect_body(
                "No session transcript yet",
                "This member does not have an attached agent session.",
                theme,
            ),
            Some(sid) => {
                let state = self.store.read(cx).state();
                let transcript = self
                    .chat_transcripts
                    .get(sid)
                    .or_else(|| state.chat.get(sid));
                let is_working = member.state == WorkspaceSwarmMemberState::Working;
                match transcript {
                    Some(transcript) if !transcript.items().is_empty() => {
                        let rows = transcript_rows_for_activity(transcript, &[], is_working);
                        let assistant_name = member
                            .kind
                            .as_deref()
                            .map(|k| ui_agent_kind(Some(k)).label().to_owned())
                            .unwrap_or_else(|| member.name.clone());
                        let older = shell.clone();
                        let sid_owned = sid.to_owned();
                        let view = TranscriptView::new(
                            format!("workspace-swarm-member-transcript-{sid}"),
                            rows,
                        )
                        .assistant_name(assistant_name)
                        .on_reach_top(move |_, cx| {
                            let _ =
                                older.update(cx, |shell, cx| shell.load_older_chat(&sid_owned, cx));
                        });
                        div().flex_1().min_h_0().child(view).into_any_element()
                    }
                    Some(_) | None => empty_inspect_body(
                        if is_working {
                            "Waiting for transcript items…"
                        } else {
                            "No transcript items recorded"
                        },
                        "Transcript updates stream here live in read-only mode.",
                        theme,
                    ),
                }
            }
        };

        div()
            .debug_selector(|| "workspace-swarm-inspect-drawer".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(transcript_body)
            .into_any_element()
    }
}

fn empty_inspect_body(title: &'static str, detail: &'static str, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .debug_selector(|| "workspace-swarm-inspect-empty".to_owned())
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
                .child(title),
        )
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(detail),
        )
        .into_any_element()
}

fn render_board_tab(snapshot: &WorkspaceSwarmSnapshot, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    if snapshot.messages.is_empty() {
        return div()
            .debug_selector(|| "workspace-swarm-board-empty".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .child(
                div()
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child("No Swarm Board messages yet"),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("Coordinator prompts, worker handoffs, @mentions, and Monitor alerts appear here."),
            )
            .into_any_element();
    }

    let mut col = div()
        .debug_selector(|| "workspace-swarm-board".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2));

    for msg in &snapshot.messages {
        col = col.child(render_board_message_card(snapshot, msg, theme));
    }

    col.into_any_element()
}

fn render_board_message_card(
    snapshot: &WorkspaceSwarmSnapshot,
    msg: &WorkspaceSwarmMessage,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let sender_member = snapshot
        .members
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(&msg.sender));
    let sender_tone = sender_badge_tone(&msg.sender, sender_member.map(|m| m.role));
    let badges = board_signal_badges(msg.signal.as_deref(), &msg.text);
    let time_label = format_board_time(msg.created_at_ms);

    let highlight_style = HighlightStyle {
        color: Some(p.accent.fg.into()),
        background_color: Some(p.accent.subtle_raised.into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    let runs: Vec<(Range<usize>, HighlightStyle)> = mention_ranges(&msg.text, &msg.mentions)
        .into_iter()
        .map(|range| (range, highlight_style))
        .collect();

    let seq = msg.seq;
    let mut header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1))
        .child(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.tertiary)
                .child(format!("#{seq}")),
        );

    if let Some(member) = sender_member {
        header = header.child(member_avatar(member, AgentIconSize::XSmall, theme));
    }
    header = header
        .child(Badge::tag(msg.sender.clone()).tone(sender_tone))
        .children(
            badges
                .into_iter()
                .map(|(label, tone)| Badge::tag(label).tone(tone)),
        )
        .child(div().flex_1())
        .when(!time_label.is_empty(), |row| {
            row.child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(time_label),
            )
        });

    div()
        .debug_selector(move || format!("workspace-swarm-board-msg-{seq}"))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .child(header)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(StyledText::new(msg.text.clone()).with_highlights(runs)),
        )
        .into_any_element()
}

fn render_member_card(
    mission_id: &str,
    member: &WorkspaceSwarmMember,
    shell: &gpui::WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let (role_label, role_tone) = member_role_badge(member.role);
    let (state_label, state_tone) = member_state_badge(member.state);
    let meta = format_member_meta(
        None,
        member.kind.as_deref(),
        member.model.as_deref(),
        member.effort.as_deref(),
    );
    let task_title = member
        .task_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let inspect_btn = member.session_id.clone().map(|sid| {
        let shell = shell.clone();
        let mission_id = mission_id.to_owned();
        let member_id = member.id.clone();
        Button::new(format!("workspace-swarm-inspect-{}", member.id), "Inspect")
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Compact)
            .on_click(move |_, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.inspect_swarm_member(
                        &mission_id,
                        member_id.clone(),
                        Some(sid.clone()),
                        cx,
                    );
                });
            })
    });
    let selector_key = member_selector_key(member);

    div()
        .debug_selector(move || format!("workspace-swarm-member-{selector_key}"))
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
                .gap(px(SPACE_2))
                .child(member_avatar(member, AgentIconSize::Medium, theme))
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
                                        .child(member.name.clone()),
                                )
                                .child(Badge::tag(role_label).tone(role_tone))
                                .child(Badge::tag(state_label).tone(state_tone)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(meta),
                        ),
                ),
        )
        .when_some(task_title, |card, title| {
            card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(title),
            )
        })
        .when_some(inspect_btn, |card, btn| {
            card.child(div().flex().justify_end().child(btn))
        })
        .into_any_element()
}

fn worker_pill(
    pill_id: String,
    selector: String,
    member: &WorkspaceSwarmMember,
    mission_id: &str,
    shell: &gpui::WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let mut pill = div()
        .id(pill_id)
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(22.0))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_FULL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.raised)
        .child(member_avatar(member, AgentIconSize::XSmall, theme))
        .child(
            div()
                .max_w(px(92.0))
                .truncate()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.primary)
                .child(member.name.clone()),
        );
    if let Some(sid) = member.session_id.clone() {
        let shell = shell.clone();
        let mission_id = mission_id.to_owned();
        let member_id = member.id.clone();
        pill = pill
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.inspect_swarm_member(
                        &mission_id,
                        member_id.clone(),
                        Some(sid.clone()),
                        cx,
                    );
                });
            });
    }
    pill.into_any_element()
}

fn member_avatar(member: &WorkspaceSwarmMember, size: AgentIconSize, theme: &Theme) -> AnyElement {
    if member.role == WorkspaceSwarmMemberRole::Monitor && member.kind.is_none() {
        let icon_size = match size {
            AgentIconSize::XSmall | AgentIconSize::Name => IconSize::XSmall,
            AgentIconSize::Small | AgentIconSize::Medium => IconSize::Small,
            AgentIconSize::Large => IconSize::Medium,
        };
        let color = if member.state == WorkspaceSwarmMemberState::Awake {
            theme.palette.status.info_fg
        } else {
            theme.palette.text.tertiary
        };
        return Icon::new(IconName::Eye)
            .size(icon_size)
            .color(color)
            .into_any_element();
    }
    AgentIcon::new(ui_agent_kind(member.kind.as_deref()))
        .size(size)
        .into_any_element()
}

pub(super) fn ui_agent_kind(kind: Option<&str>) -> UiAgentKind {
    let normalized = kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    match normalized.as_deref() {
        Some(k) => agent_kind(agent_of_kind(k)),
        None => UiAgentKind::Unknown,
    }
}

fn ordered_members(snapshot: &WorkspaceSwarmSnapshot) -> Vec<WorkspaceSwarmMember> {
    let mut result = Vec::new();
    let has_coordinator = snapshot
        .members
        .iter()
        .any(|m| m.role == WorkspaceSwarmMemberRole::Coordinator);
    let has_monitor = snapshot
        .members
        .iter()
        .any(|m| m.role == WorkspaceSwarmMemberRole::Monitor);

    if let Some(coord) = snapshot
        .members
        .iter()
        .find(|m| m.role == WorkspaceSwarmMemberRole::Coordinator)
    {
        result.push(coord.clone());
    } else if !has_coordinator {
        result.push(WorkspaceSwarmMember {
            id: format!("{}:coordinator", snapshot.mission.id),
            mission_id: snapshot.mission.id.clone(),
            name: "Coordinator".to_owned(),
            role: WorkspaceSwarmMemberRole::Coordinator,
            session_id: Some(snapshot.mission.coordinator_session_id.clone()),
            kind: None,
            model: None,
            effort: None,
            task_title: (!snapshot.mission.title.trim().is_empty())
                .then(|| snapshot.mission.title.clone()),
            state: if snapshot.mission.status == WorkspaceSwarmMissionStatus::Active {
                WorkspaceSwarmMemberState::Working
            } else {
                WorkspaceSwarmMemberState::Done
            },
            created_at_ms: snapshot.mission.created_at_ms,
            updated_at_ms: snapshot.mission.updated_at_ms,
        });
    }

    if let Some(monitor) = snapshot
        .members
        .iter()
        .find(|m| m.role == WorkspaceSwarmMemberRole::Monitor)
    {
        result.push(monitor.clone());
    } else if !has_monitor {
        let active = snapshot.mission.status == WorkspaceSwarmMissionStatus::Active;
        result.push(WorkspaceSwarmMember {
            id: format!("{}:monitor", snapshot.mission.id),
            mission_id: snapshot.mission.id.clone(),
            name: "Monitor".to_owned(),
            role: WorkspaceSwarmMemberRole::Monitor,
            session_id: None,
            kind: None,
            model: None,
            effort: None,
            task_title: Some(if active {
                "Watching active swarm workers".to_owned()
            } else {
                "Sleeping until swarm resumes".to_owned()
            }),
            state: if active {
                WorkspaceSwarmMemberState::Awake
            } else {
                WorkspaceSwarmMemberState::Sleeping
            },
            created_at_ms: snapshot.mission.created_at_ms,
            updated_at_ms: snapshot.mission.updated_at_ms,
        });
    }

    let mut workers: Vec<WorkspaceSwarmMember> = snapshot
        .members
        .iter()
        .filter(|m| {
            !matches!(
                m.role,
                WorkspaceSwarmMemberRole::Coordinator | WorkspaceSwarmMemberRole::Monitor
            )
        })
        .cloned()
        .collect();
    workers.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then_with(|| a.name.cmp(&b.name))
    });
    result.extend(workers);
    result
}

fn worker_tasks(members: &[WorkspaceSwarmMember]) -> Vec<&WorkspaceSwarmMember> {
    let mut tasks: Vec<&WorkspaceSwarmMember> = members
        .iter()
        .filter(|m| {
            !matches!(
                m.role,
                WorkspaceSwarmMemberRole::Coordinator | WorkspaceSwarmMemberRole::Monitor
            )
        })
        .collect();
    tasks.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then_with(|| a.name.cmp(&b.name))
    });
    tasks
}

fn member_selector_key(member: &WorkspaceSwarmMember) -> String {
    match member.role {
        WorkspaceSwarmMemberRole::Coordinator => "coordinator".to_owned(),
        WorkspaceSwarmMemberRole::Monitor => "monitor".to_owned(),
        _ => member.id.clone(),
    }
}

fn member_task_label(member: &WorkspaceSwarmMember) -> String {
    member
        .task_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| member.name.clone())
}

fn summary_header_visual(
    done: usize,
    total: usize,
    tasks: &[&WorkspaceSwarmMember],
    theme: &Theme,
) -> (IconName, massorca_ui::tokens::Color, &'static str) {
    let p = theme.palette;
    let has_failed = tasks
        .iter()
        .any(|m| m.state == WorkspaceSwarmMemberState::Killed);
    let has_working = tasks
        .iter()
        .any(|m| m.state == WorkspaceSwarmMemberState::Working);

    if total > 0 && done == total {
        (IconName::CircleCheck, p.status.success_fg, "done")
    } else if has_failed {
        (IconName::CircleAlert, p.status.danger_fg, "error")
    } else if has_working {
        (IconName::LoaderCircle, p.accent.fg, "working")
    } else {
        (IconName::CircleDashed, p.text.tertiary, "idle")
    }
}

fn member_state_icon_key(state: WorkspaceSwarmMemberState) -> &'static str {
    match state {
        WorkspaceSwarmMemberState::Done => "done",
        WorkspaceSwarmMemberState::Working | WorkspaceSwarmMemberState::Awake => "working",
        WorkspaceSwarmMemberState::Waiting => "waiting",
        WorkspaceSwarmMemberState::Killed => "error",
        WorkspaceSwarmMemberState::Stopped
        | WorkspaceSwarmMemberState::Sleeping
        | WorkspaceSwarmMemberState::Unknown => "stopped",
    }
}

fn member_state_icon(state: WorkspaceSwarmMemberState, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let (icon, color) = match state {
        WorkspaceSwarmMemberState::Done => (IconName::CircleCheck, p.status.success_fg),
        WorkspaceSwarmMemberState::Working | WorkspaceSwarmMemberState::Awake => {
            (IconName::CircleDot, p.accent.fg)
        }
        WorkspaceSwarmMemberState::Waiting => (IconName::Clock, p.status.warning_fg),
        WorkspaceSwarmMemberState::Killed => (IconName::CircleAlert, p.status.danger_fg),
        WorkspaceSwarmMemberState::Stopped
        | WorkspaceSwarmMemberState::Sleeping
        | WorkspaceSwarmMemberState::Unknown => (IconName::Circle, p.text.tertiary),
    };
    Icon::new(icon)
        .size(IconSize::Small)
        .color(color)
        .into_any_element()
}

fn mission_status_badge(status: WorkspaceSwarmMissionStatus) -> (&'static str, BadgeTone) {
    match status {
        WorkspaceSwarmMissionStatus::Active => ("Active", BadgeTone::Accent),
        WorkspaceSwarmMissionStatus::Completed => ("Done", BadgeTone::Success),
        WorkspaceSwarmMissionStatus::Closed => ("Closed", BadgeTone::Neutral),
        WorkspaceSwarmMissionStatus::Unknown => ("Pending", BadgeTone::Neutral),
    }
}

fn member_role_label(role: WorkspaceSwarmMemberRole) -> &'static str {
    match role {
        WorkspaceSwarmMemberRole::Coordinator => "Coordinator",
        WorkspaceSwarmMemberRole::Monitor => "Monitor",
        WorkspaceSwarmMemberRole::Worker => "Worker",
        WorkspaceSwarmMemberRole::Verifier => "Verifier",
        WorkspaceSwarmMemberRole::Unknown => "Member",
    }
}

fn member_role_badge(role: WorkspaceSwarmMemberRole) -> (&'static str, BadgeTone) {
    match role {
        WorkspaceSwarmMemberRole::Coordinator => ("Coordinator", BadgeTone::Accent),
        WorkspaceSwarmMemberRole::Monitor => ("System", BadgeTone::Neutral),
        WorkspaceSwarmMemberRole::Worker => ("Worker", BadgeTone::Neutral),
        WorkspaceSwarmMemberRole::Verifier => ("Verifier", BadgeTone::Info),
        WorkspaceSwarmMemberRole::Unknown => ("Member", BadgeTone::Neutral),
    }
}

pub(super) fn member_state_badge(state: WorkspaceSwarmMemberState) -> (&'static str, BadgeTone) {
    match state {
        WorkspaceSwarmMemberState::Working => ("Working", BadgeTone::Accent),
        WorkspaceSwarmMemberState::Waiting => ("Waiting", BadgeTone::Warning),
        WorkspaceSwarmMemberState::Done => ("Done", BadgeTone::Success),
        WorkspaceSwarmMemberState::Stopped => ("Stopped", BadgeTone::Neutral),
        WorkspaceSwarmMemberState::Killed => ("Killed", BadgeTone::Danger),
        WorkspaceSwarmMemberState::Awake => ("Awake", BadgeTone::Info),
        WorkspaceSwarmMemberState::Sleeping => ("Sleeping", BadgeTone::Neutral),
        WorkspaceSwarmMemberState::Unknown => ("Unknown", BadgeTone::Neutral),
    }
}

pub(super) fn format_member_meta(
    prefix: Option<&str>,
    kind: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(prefix) = prefix.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(prefix.to_owned());
    }
    if let Some(kind) = kind.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(kind.to_owned());
    }
    if let Some(model) = model.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(model.to_owned());
    }
    if let Some(effort) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(effort.to_owned());
    }
    if parts.is_empty() {
        "default".to_owned()
    } else {
        parts.join(" · ")
    }
}

fn sender_badge_tone(sender: &str, role: Option<WorkspaceSwarmMemberRole>) -> BadgeTone {
    match role {
        Some(WorkspaceSwarmMemberRole::Coordinator) => BadgeTone::Accent,
        Some(WorkspaceSwarmMemberRole::Monitor) => BadgeTone::Info,
        Some(WorkspaceSwarmMemberRole::Verifier) => BadgeTone::Warning,
        Some(WorkspaceSwarmMemberRole::Worker | WorkspaceSwarmMemberRole::Unknown) => {
            BadgeTone::Neutral
        }
        None => {
            let lower = sender.trim().to_ascii_lowercase();
            if lower == "coordinator" {
                BadgeTone::Accent
            } else if lower == "monitor" {
                BadgeTone::Info
            } else if lower.contains("verifier") {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            }
        }
    }
}

/// Extracts deduplicated signal badges (`[ready-for-review]`, `[done]`, `[blocked]`, `[stall]`)
/// from the structured `signal` field and message `text`.
pub(super) fn board_signal_badges(
    signal: Option<&str>,
    text: &str,
) -> Vec<(&'static str, BadgeTone)> {
    let signal_lower = signal.map(str::to_ascii_lowercase).unwrap_or_default();
    let text_lower = text.to_ascii_lowercase();
    let matches = |needle: &str, bracketed: &str| {
        signal_lower.contains(needle) || text_lower.contains(bracketed)
    };

    let mut badges = Vec::new();
    if matches("ready-for-review", "[ready-for-review]") {
        badges.push(("Review", BadgeTone::Info));
    }
    if matches("done", "[done]") {
        badges.push(("Done", BadgeTone::Success));
    }
    if matches("blocked", "[blocked]") {
        badges.push(("Blocked", BadgeTone::Danger));
    }
    if matches("stall", "[stall]") {
        badges.push(("Stall", BadgeTone::Warning));
    }
    badges
}

/// Finds byte ranges of `@mention` tokens in `text` for highlight rendering.
pub(super) fn mention_ranges(text: &str, _known_mentions: &[String]) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let boundary_ok = i == 0
                || matches!(
                    bytes[i - 1],
                    b' ' | b'\n' | b'\r' | b'\t' | b'(' | b'[' | b':' | b','
                );
            let mut end = i + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            if boundary_ok && end > i + 1 {
                ranges.push(i..end);
                i = end;
                continue;
            }
        }
        i += 1;
    }
    ranges
}

fn format_board_time(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let Ok(ts) = Timestamp::from_millisecond(ms) else {
        return String::new();
    };
    let zone = TimeZone::try_system().unwrap_or(TimeZone::UTC);
    let dt = zone.to_datetime(ts);
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::StoreUpdate;
    use crate::service::fixtures::agent;
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::TestAppContext;
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState, RunType,
    };
    use massorca_protocol::methods::workspace_swarm::{
        WorkspaceSwarmMember, WorkspaceSwarmMemberRole, WorkspaceSwarmMemberState,
        WorkspaceSwarmMessage, WorkspaceSwarmMission, WorkspaceSwarmMissionStatus,
        WorkspaceSwarmSnapshot,
    };

    fn sample_snapshot(member_count: usize) -> WorkspaceSwarmSnapshot {
        let mut members = vec![
            WorkspaceSwarmMember {
                id: "mem-coord".to_owned(),
                mission_id: "m1".to_owned(),
                name: "Coordinator".to_owned(),
                role: WorkspaceSwarmMemberRole::Coordinator,
                session_id: Some("s-coord".to_owned()),
                kind: Some("claude".to_owned()),
                model: Some("claude-opus-4-6".to_owned()),
                effort: Some("high".to_owned()),
                task_title: Some("Coordinate auth refactor".to_owned()),
                state: WorkspaceSwarmMemberState::Working,
                created_at_ms: 1,
                updated_at_ms: 2,
            },
            WorkspaceSwarmMember {
                id: "mem-mon".to_owned(),
                mission_id: "m1".to_owned(),
                name: "Monitor".to_owned(),
                role: WorkspaceSwarmMemberRole::Monitor,
                session_id: None,
                kind: None,
                model: None,
                effort: None,
                task_title: Some("Watching active workers".to_owned()),
                state: WorkspaceSwarmMemberState::Awake,
                created_at_ms: 2,
                updated_at_ms: 2,
            },
        ];
        for idx in 1..=member_count {
            let (kind, role, state) = match idx % 3 {
                1 => (
                    "claude",
                    WorkspaceSwarmMemberRole::Worker,
                    WorkspaceSwarmMemberState::Done,
                ),
                2 => (
                    "codex",
                    WorkspaceSwarmMemberRole::Worker,
                    WorkspaceSwarmMemberState::Working,
                ),
                _ => (
                    "antigravity",
                    WorkspaceSwarmMemberRole::Verifier,
                    WorkspaceSwarmMemberState::Waiting,
                ),
            };
            members.push(WorkspaceSwarmMember {
                id: format!("mem-w{idx}"),
                mission_id: "m1".to_owned(),
                name: format!("worker-{idx}"),
                role,
                session_id: Some(format!("s-w{idx}")),
                kind: Some(kind.to_owned()),
                model: Some(format!("model-{idx}")),
                effort: Some("high".to_owned()),
                task_title: Some(format!("Implement slice {idx}")),
                state,
                created_at_ms: 10 + idx as i64,
                updated_at_ms: 20 + idx as i64,
            });
        }
        WorkspaceSwarmSnapshot {
            mission: WorkspaceSwarmMission {
                id: "m1".to_owned(),
                workspace_id: "w1".to_owned(),
                coordinator_session_id: "s-coord".to_owned(),
                title: "Auth refactor".to_owned(),
                goal: "Split token verification and add tests".to_owned(),
                status: WorkspaceSwarmMissionStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 30,
                closed_at_ms: None,
            },
            members,
            messages: vec![
                WorkspaceSwarmMessage {
                    seq: 1,
                    mission_id: "m1".to_owned(),
                    sender: "Coordinator".to_owned(),
                    text: "@worker-1 own token parser".to_owned(),
                    signal: None,
                    mentions: vec!["worker-1".to_owned()],
                    created_at_ms: 1_700_000_000_000,
                },
                WorkspaceSwarmMessage {
                    seq: 2,
                    mission_id: "m1".to_owned(),
                    sender: "worker-1".to_owned(),
                    text: "@Coordinator [ready-for-review] parser done".to_owned(),
                    signal: Some("ready-for-review".to_owned()),
                    mentions: vec!["Coordinator".to_owned()],
                    created_at_ms: 1_700_000_060_000,
                },
                WorkspaceSwarmMessage {
                    seq: 3,
                    mission_id: "m1".to_owned(),
                    sender: "Monitor".to_owned(),
                    text: "@worker-2 [stall] waiting for output".to_owned(),
                    signal: Some("stall".to_owned()),
                    mentions: vec!["worker-2".to_owned()],
                    created_at_ms: 1_700_000_120_000,
                },
            ],
            head_seq: 3,
            threads: Vec::new(),
            tasks: Vec::new(),
        }
    }

    #[test]
    fn board_signal_badges_and_mention_ranges_extract_expected_tokens() {
        let badges = board_signal_badges(
            Some("ready-for-review"),
            "@Coordinator [ready-for-review] [done] handoff",
        );
        assert_eq!(
            badges,
            vec![("Review", BadgeTone::Info), ("Done", BadgeTone::Success)]
        );

        let text = "Hello @worker-1, please check (@verifier_2) and email@example.com";
        let ranges = mention_ranges(text, &[]);
        let tokens: Vec<&str> = ranges.into_iter().map(|r| &text[r]).collect();
        assert_eq!(tokens, vec!["@worker-1", "@verifier_2"]);
    }

    #[test]
    fn member_state_badge_maps_all_protocol_states_and_labs() {
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Working),
            ("Working", BadgeTone::Accent)
        );
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Waiting),
            ("Waiting", BadgeTone::Warning)
        );
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Done),
            ("Done", BadgeTone::Success)
        );
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Stopped),
            ("Stopped", BadgeTone::Neutral)
        );
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Killed),
            ("Killed", BadgeTone::Danger)
        );
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Awake),
            ("Awake", BadgeTone::Info)
        );
        assert_eq!(
            member_state_badge(WorkspaceSwarmMemberState::Sleeping),
            ("Sleeping", BadgeTone::Neutral)
        );

        assert_eq!(ui_agent_kind(Some("claude")), UiAgentKind::Claude);
        assert_eq!(ui_agent_kind(Some("codex")), UiAgentKind::Codex);
        assert_eq!(ui_agent_kind(Some("antigravity")), UiAgentKind::Antigravity);
        assert_eq!(ui_agent_kind(None), UiAgentKind::Unknown);
    }

    #[gpui::test]
    fn workspace_swarm_panel_renders_overview_board_members_and_inspect_drawer(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut coord = agent("s-coord", "w1", 1);
        coord.run = RunType::Chat;
        let mut worker = agent("s-w1", "w1", 2);
        worker.run = RunType::Chat;
        worker.unlisted = true;

        rig.updates
            .send(StoreUpdate::AgentsResync(vec![coord, worker]))
            .expect("agents");
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmOffered(true))
            .expect("offered");
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s-coord".to_owned(),
                swarm: Some(sample_snapshot(3)),
            })
            .expect("swarm");
        rig.updates
            .send(StoreUpdate::Chat {
                session: "s-w1".to_owned(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    items: vec![ChatItem {
                        id: "item-1".to_owned(),
                        position: 1,
                        seq: 1,
                        turn: None,
                        parent: None,
                        at_ms: 100,
                        body: ChatItemBody::AssistantMessage {
                            text: "Token parser implemented.".to_owned(),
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

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s-coord", cx);
        });
        cx.run_until_parked();

        // WorkPanel stays closed until the user clicks the chat's Swarm link / opens it explicitly.
        rig.shell.read_with(cx, |shell, _| {
            assert!(!shell.model().region_visible(Region::WorkPanel));
        });
        rig.shell.update(cx, |shell, cx| {
            shell.open_workspace_swarm_panel("w1", "m1", cx);
        });
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.model().region_visible(Region::WorkPanel));
            assert_eq!(
                shell.side_questions.selection.selected_swarm("w1"),
                Some("m1")
            );
        });

        struct SwarmPanelProbe {
            shell: gpui::WeakEntity<Shell>,
        }
        impl gpui::Render for SwarmPanelProbe {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell_weak = self.shell.clone();
                let panel = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        shell.render_workspace_swarm_panel("m1", "s-coord", shell_weak, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element());
                div().size_full().child(panel)
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| SwarmPanelProbe { shell: shell_weak });
        draw(probe_cx);

        // Default tab is Overview: goal header, summary card, work group, and task rows render.
        assert!(probe_cx.debug_bounds("workspace-swarm-panel").is_some());
        assert!(probe_cx.debug_bounds("workspace-swarm-overview").is_some());
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-goal-header")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-overview-summary")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("workspace-swarm-group").is_some());
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w1")
                .is_some()
        );

        // Collapse and re-expand the summary card.
        click(probe_cx, "workspace-swarm-summary-toggle");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w1")
                .is_none()
        );
        click(probe_cx, "workspace-swarm-summary-toggle");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w1")
                .is_some()
        );

        // Switch to Board tab -> verify messages #1, #2, #3.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_swarm
                .set_tab("m1", WorkspaceSwarmPanelTab::Board);
            cx.notify();
        });
        probe_cx.run_until_parked();
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("workspace-swarm-board").is_some());
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-board-msg-1")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-board-msg-2")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-board-msg-3")
                .is_some()
        );

        // Switch to Members tab -> verify Coordinator, Monitor, and workers, then inspect worker-1.
        rig.shell.update(probe_cx, |shell, cx| {
            shell
                .work_panel_swarm
                .set_tab("m1", WorkspaceSwarmPanelTab::Members);
            cx.notify();
        });
        probe_cx.run_until_parked();
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("workspace-swarm-members").is_some());
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-member-coordinator")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-member-monitor")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-member-mem-w1")
                .is_some()
        );

        click(probe_cx, "button:workspace-swarm-inspect-mem-w1");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-inspect-drawer")
                .is_some()
        );
        // Main session stays on s-coord without leaving the main session view.
        rig.shell.read_with(probe_cx, |shell, _| {
            assert_eq!(
                shell.model().snapshot().active_session.as_deref(),
                Some("s-coord")
            );
        });

        // Back button returns to Members list.
        click(probe_cx, "button:workspace-swarm-inspect-back");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-inspect-drawer")
                .is_none()
        );
        assert!(probe_cx.debug_bounds("workspace-swarm-members").is_some());
    }

    #[gpui::test]
    fn workspace_swarm_panel_switches_pill_tabs_paginates_and_handles_strip_close_reselect(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut coord = agent("s-coord", "w1", 1);
        coord.run = RunType::Chat;
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![coord]))
            .expect("agents");
        let mut snap = sample_snapshot(8);
        snap.messages.clear();
        snap.head_seq = 0;
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s-coord".to_owned(),
                swarm: Some(snap),
            })
            .expect("swarm");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s-coord", cx);
        });
        cx.run_until_parked();

        struct Probe {
            shell: gpui::WeakEntity<Shell>,
        }
        impl gpui::Render for Probe {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell_weak = self.shell.clone();
                let panel = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        shell.render_workspace_swarm_panel("m1", "s-coord", shell_weak, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element());
                div().size_full().child(panel)
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| Probe { shell: shell_weak });
        draw(probe_cx);

        // Overview pagination shows 6 summary rows and "+2 more" toggle.
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w6")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w7")
                .is_none()
        );
        click(probe_cx, "workspace-swarm-show-more");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w8")
                .is_some()
        );
        click(probe_cx, "workspace-swarm-show-more");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-mem-w7")
                .is_none()
        );

        // Collapse and re-expand work group card.
        click(probe_cx, "workspace-swarm-group-toggle");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-group-task-mem-w1")
                .is_none()
        );
        click(probe_cx, "workspace-swarm-group-toggle");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-group-task-mem-w1")
                .is_some()
        );

        // Click SegmentedControl segments in order: Board (index 1) -> empty board, Members (index 2) -> members, Overview (index 0).
        click(probe_cx, "segment-label-1");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-board-empty")
                .is_some()
        );

        click(probe_cx, "segment-label-2");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("workspace-swarm-members").is_some());

        click(probe_cx, "segment-label-0");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("workspace-swarm-overview").is_some());

        // Active non-monitor workers prevent closing the Swarm tab with a clear tooltip reason.
        rig.shell.update(probe_cx, |shell, cx| {
            assert!(shell.swarm_tab_close_reason("m1", cx).is_some());
            shell.close_workspace_swarm_tab("w1", "m1", cx);
            let state = shell.store.read(cx).state();
            assert_eq!(shell.workspace_swarm_tabs(state, "w1").len(), 1);
        });

        // Once workers finish and unread board messages are present, closing stays blocked until Board is viewed.
        let mut finished_with_unread = sample_snapshot(8);
        for member in &mut finished_with_unread.members {
            if !matches!(
                member.role,
                WorkspaceSwarmMemberRole::Monitor | WorkspaceSwarmMemberRole::Coordinator
            ) {
                member.state = WorkspaceSwarmMemberState::Done;
            }
        }
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s-coord".to_owned(),
                swarm: Some(finished_with_unread),
            })
            .expect("swarm");
        probe_cx.run_until_parked();

        rig.shell.read_with(probe_cx, |shell, cx| {
            let reason = shell
                .swarm_tab_close_reason("m1", cx)
                .expect("unread board blocks close");
            assert!(reason.contains("unread Swarm Board"), "{reason}");
        });

        // Viewing the Board tab marks messages as seen; closing then dismisses the tab cleanly.
        click(probe_cx, "segment-label-1");
        draw(probe_cx);

        // Closing the Swarm tab in the strip hides it without removing store snapshot; re-selecting restores it.
        rig.shell.update(probe_cx, |shell, cx| {
            assert_eq!(shell.swarm_tab_close_reason("m1", cx), None);
            let state = shell.store.read(cx).state();
            assert_eq!(shell.workspace_swarm_tabs(state, "w1").len(), 1);
            shell.close_workspace_swarm_tab("w1", "m1", cx);
        });
        probe_cx.run_until_parked();
        rig.shell.read_with(probe_cx, |shell, cx| {
            let state = shell.store.read(cx).state();
            assert!(shell.workspace_swarm_tabs(state, "w1").is_empty());
            assert_eq!(shell.side_questions.selection.selected_swarm("w1"), None);
        });

        rig.shell.update(probe_cx, |shell, cx| {
            shell.select_workspace_swarm_tab("w1", "m1", cx);
        });
        probe_cx.run_until_parked();
        rig.shell.read_with(probe_cx, |shell, cx| {
            let state = shell.store.read(cx).state();
            assert_eq!(shell.workspace_swarm_tabs(state, "w1").len(), 1);
            assert_eq!(
                shell.side_questions.selection.selected_swarm("w1"),
                Some("m1")
            );
        });
    }

    #[gpui::test]
    fn closed_swarm_overview_shows_completed_counts_and_error_only_for_failed_workers(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut coord = agent("s-coord", "w1", 1);
        coord.run = RunType::Chat;
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![coord]))
            .expect("agents");

        let make_closed_snapshot = |states: [WorkspaceSwarmMemberState; 4]| {
            let names = ["pdf-reader", "html-reader", "config-reader", "verifier"];
            let mut members = vec![
                WorkspaceSwarmMember {
                    id: "mem-coord".to_owned(),
                    mission_id: "m-closed".to_owned(),
                    name: "coordinator".to_owned(),
                    role: WorkspaceSwarmMemberRole::Coordinator,
                    session_id: Some("s-coord".to_owned()),
                    kind: Some("claude".to_owned()),
                    model: None,
                    effort: None,
                    task_title: None,
                    state: WorkspaceSwarmMemberState::Done,
                    created_at_ms: 1,
                    updated_at_ms: 10,
                },
                WorkspaceSwarmMember {
                    id: "mem-mon".to_owned(),
                    mission_id: "m-closed".to_owned(),
                    name: "monitor".to_owned(),
                    role: WorkspaceSwarmMemberRole::Monitor,
                    session_id: None,
                    kind: None,
                    model: None,
                    effort: None,
                    task_title: None,
                    state: WorkspaceSwarmMemberState::Sleeping,
                    created_at_ms: 2,
                    updated_at_ms: 10,
                },
            ];
            for (idx, (name, state)) in names.into_iter().zip(states).enumerate() {
                let role = if name == "verifier" {
                    WorkspaceSwarmMemberRole::Verifier
                } else {
                    WorkspaceSwarmMemberRole::Worker
                };
                members.push(WorkspaceSwarmMember {
                    id: format!("mem-{}", idx + 1),
                    mission_id: "m-closed".to_owned(),
                    name: name.to_owned(),
                    role,
                    session_id: Some(format!("s-w{}", idx + 1)),
                    kind: Some("codex".to_owned()),
                    model: Some("gpt-5".to_owned()),
                    effort: Some("medium".to_owned()),
                    task_title: Some(format!("Read {name}")),
                    state,
                    created_at_ms: 10 + idx as i64,
                    updated_at_ms: 20,
                });
            }
            WorkspaceSwarmSnapshot {
                mission: WorkspaceSwarmMission {
                    id: "m-closed".to_owned(),
                    workspace_id: "w1".to_owned(),
                    coordinator_session_id: "s-coord".to_owned(),
                    title: "Inspect folder".to_owned(),
                    goal: "Summarize PDFs, HTML, and config files".to_owned(),
                    status: WorkspaceSwarmMissionStatus::Closed,
                    created_at_ms: 1,
                    updated_at_ms: 30,
                    closed_at_ms: Some(30),
                },
                members,
                messages: Vec::new(),
                head_seq: 0,
                threads: Vec::new(),
                tasks: Vec::new(),
            }
        };

        // Case 1: All 4 workers finished -> "4 of 4 tasks done" with green check icons everywhere.
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s-coord".to_owned(),
                swarm: Some(make_closed_snapshot([
                    WorkspaceSwarmMemberState::Done,
                    WorkspaceSwarmMemberState::Done,
                    WorkspaceSwarmMemberState::Done,
                    WorkspaceSwarmMemberState::Done,
                ])),
            })
            .expect("closed all done");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s-coord", cx);
        });
        cx.run_until_parked();

        struct ClosedProbe {
            shell: gpui::WeakEntity<Shell>,
        }
        impl gpui::Render for ClosedProbe {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell_weak = self.shell.clone();
                let panel = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        shell.render_workspace_swarm_panel("m-closed", "s-coord", shell_weak, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element());
                div().size_full().child(panel)
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| ClosedProbe { shell: shell_weak });
        draw(probe_cx);

        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-count-4-of-4")
                .is_some(),
            "closed swarm with 4 done workers must show 4 of 4"
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-icon-done")
                .is_some(),
            "all-done summary must show green check icon"
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-icon-error")
                .is_none()
        );
        for selector in [
            "workspace-swarm-summary-row-icon-mem-1-done",
            "workspace-swarm-summary-row-icon-mem-2-done",
            "workspace-swarm-summary-row-icon-mem-3-done",
            "workspace-swarm-summary-row-icon-mem-4-done",
            "workspace-swarm-group-row-icon-mem-1-done",
            "workspace-swarm-group-row-icon-mem-2-done",
            "workspace-swarm-group-row-icon-mem-3-done",
            "workspace-swarm-group-row-icon-mem-4-done",
        ] {
            assert!(
                probe_cx.debug_bounds(selector).is_some(),
                "missing {selector}"
            );
        }

        // Case 2: 3 workers done + 1 genuinely failed -> "3 of 4 tasks done", green checks on 3, error only on failed.
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s-coord".to_owned(),
                swarm: Some(make_closed_snapshot([
                    WorkspaceSwarmMemberState::Done,
                    WorkspaceSwarmMemberState::Done,
                    WorkspaceSwarmMemberState::Killed,
                    WorkspaceSwarmMemberState::Done,
                ])),
            })
            .expect("closed with 1 failure");
        probe_cx.run_until_parked();
        draw(probe_cx);

        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-count-3-of-4")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-icon-error")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-icon-mem-1-done")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-icon-mem-2-done")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-icon-mem-3-error")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-summary-row-icon-mem-4-done")
                .is_some()
        );
    }

    #[gpui::test]
    fn overview_goal_card_caps_long_instructions_and_resizes_via_drag_and_double_click(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut coord = agent("s-coord", "w1", 1);
        coord.run = RunType::Chat;
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![coord]))
            .expect("agents");

        let long_goal = (1..=30)
            .map(|idx| format!("Line {idx}: Coordinate independent workers and run tests cleanly."))
            .collect::<Vec<_>>()
            .join("\n");

        let snap = WorkspaceSwarmSnapshot {
            mission: WorkspaceSwarmMission {
                id: "m-goal".to_owned(),
                workspace_id: "w1".to_owned(),
                coordinator_session_id: "s-coord".to_owned(),
                title: "Long instructions mission".to_owned(),
                goal: long_goal,
                status: WorkspaceSwarmMissionStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 2,
                closed_at_ms: None,
            },
            members: vec![WorkspaceSwarmMember {
                id: "mem-coord".to_owned(),
                mission_id: "m-goal".to_owned(),
                name: "coordinator".to_owned(),
                role: WorkspaceSwarmMemberRole::Coordinator,
                session_id: Some("s-coord".to_owned()),
                kind: Some("claude".to_owned()),
                model: None,
                effort: None,
                task_title: None,
                state: WorkspaceSwarmMemberState::Working,
                created_at_ms: 1,
                updated_at_ms: 2,
            }],
            messages: Vec::new(),
            head_seq: 0,
            threads: Vec::new(),
            tasks: Vec::new(),
        };
        rig.updates
            .send(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s-coord".to_owned(),
                swarm: Some(snap),
            })
            .expect("swarm");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s-coord", cx);
        });
        cx.run_until_parked();

        struct GoalProbe {
            shell: gpui::WeakEntity<Shell>,
        }
        impl gpui::Render for GoalProbe {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell_weak = self.shell.clone();
                let panel = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        shell.render_workspace_swarm_panel("m-goal", "s-coord", shell_weak, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element());
                div().size_full().child(panel)
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| GoalProbe { shell: shell_weak });
        draw(probe_cx);

        let initial_bounds = probe_cx
            .debug_bounds("workspace-swarm-goal-body")
            .expect("goal body bounds");
        assert_eq!(
            f32::from(initial_bounds.size.height),
            GOAL_BODY_DEFAULT_HEIGHT
        );
        assert!(
            probe_cx
                .debug_bounds("workspace-swarm-overview-summary")
                .is_some(),
            "tasks summary card must remain immediately visible below compact goal box"
        );

        let handle = probe_cx
            .debug_bounds("workspace-swarm-goal-resize-handle")
            .expect("resize handle")
            .center();
        let target = gpui::point(handle.x, handle.y + px(80.0));
        probe_cx.simulate_mouse_down(handle, MouseButton::Left, gpui::Modifiers::none());
        probe_cx.simulate_mouse_move(
            gpui::point(handle.x, handle.y + px(12.0)),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        probe_cx.simulate_mouse_move(target, MouseButton::Left, gpui::Modifiers::none());
        probe_cx.simulate_mouse_up(target, MouseButton::Left, gpui::Modifiers::none());
        draw(probe_cx);

        let grown_bounds = probe_cx
            .debug_bounds("workspace-swarm-goal-body")
            .expect("grown goal body");
        assert_eq!(
            f32::from(grown_bounds.size.height),
            GOAL_BODY_DEFAULT_HEIGHT + 80.0
        );

        // Dragging past max and min bounds clamps properly.
        rig.shell.update(probe_cx, |shell, cx| {
            shell.work_panel_swarm.set_goal_body_height("m-goal", 900.0);
            assert_eq!(
                shell.work_panel_swarm.goal_body_height("m-goal", "x"),
                GOAL_BODY_MAX_HEIGHT
            );
            shell.work_panel_swarm.set_goal_body_height("m-goal", 10.0);
            assert_eq!(
                shell.work_panel_swarm.goal_body_height("m-goal", "x"),
                GOAL_BODY_MIN_HEIGHT
            );
            shell.work_panel_swarm.reset_goal_body_height("m-goal");
            cx.notify();
        });
        draw(probe_cx);

        let reset_bounds = probe_cx
            .debug_bounds("workspace-swarm-goal-body")
            .expect("reset goal body");
        assert_eq!(
            f32::from(reset_bounds.size.height),
            GOAL_BODY_DEFAULT_HEIGHT
        );
    }
}
