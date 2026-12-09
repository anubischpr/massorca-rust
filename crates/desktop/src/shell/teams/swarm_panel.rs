//! Docked right-side Swarm Panel (`Board` | `Overview` | `Members`) and temporary compatibility
//! wrapper for `active_work_groups_panel` until `conference.rs` integration (Fix #6/#9).

use super::super::Shell;
use super::conference::RoomFrame;
use super::{
    bot_character_state, coordinator_character_state, monitor_character_state, swarm_shape,
    swarm_worker_character_state, team_shape,
};
use crate::model::teams::{BotId, Column, RoomLine, Speaker, Team, TeamId};
use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    StatefulInteractiveElement, Styled, WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::teams::{
    BringBackStatus, MissionStatus, MissionTask, MissionTaskQueueState, MonitorState,
    SwarmCharacter, SwarmSenderKind, SwarmWorker, SwarmWorkerStatus, SystemRoleKind, TeamMission,
    TeamSwarmState,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark, TeamShape};
use massorca_ui::tokens::{
    RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{Icon, IconName, IconSize, TextStyled, Theme};
use std::rc::Rc;

#[cfg_attr(
    not(test),
    expect(
        unused_imports,
        reason = "Conference Room right-side Swarm drawer seam wired at integration"
    )
)]
pub(super) use side_panel::{
    SwarmPanelFrame, SwarmPanelTab, filter_swarm_board_lines, is_internal_swarm_traffic,
    swarm_side_panel,
};

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Conference Room right-side Swarm drawer seam wired at integration"
    )
)]
mod side_panel {
    use super::*;

    const PANEL_WIDTH: f32 = 360.0;
    const MEMBER_CHAR_SIZE: f32 = 24.0;

    pub(in super::super) type TabSelectCallback = Rc<dyn Fn(SwarmPanelTab, &mut App)>;
    pub(in super::super) type ViewSessionCallback =
        Rc<dyn Fn(String, String, Option<String>, &mut App)>;

    /// Active tab inside the right-side Swarm Panel.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(in super::super) enum SwarmPanelTab {
        #[default]
        Board,
        Overview,
        Members,
    }

    impl SwarmPanelTab {
        pub(in super::super) const ALL: [Self; 3] = [Self::Board, Self::Overview, Self::Members];

        pub(in super::super) const fn label(self) -> &'static str {
            match self {
                Self::Board => "Board",
                Self::Overview => "Overview",
                Self::Members => "Members",
            }
        }

        pub(in super::super) const fn index(self) -> usize {
            match self {
                Self::Board => 0,
                Self::Overview => 1,
                Self::Members => 2,
            }
        }

        pub(in super::super) const fn from_index(index: usize) -> Self {
            match index {
                1 => Self::Overview,
                2 => Self::Members,
                _ => Self::Board,
            }
        }
    }

    /// Inputs and callbacks for rendering the right-side [`swarm_side_panel`].
    pub(in super::super) struct SwarmPanelFrame<'a> {
        pub(in super::super) team: &'a Team,
        pub(in super::super) tab: SwarmPanelTab,
        pub(in super::super) board_lines: &'a [&'a RoomLine],
        pub(in super::super) cancelling_mission: Option<&'a str>,
        pub(in super::super) bringing_back: Option<&'a str>,
        pub(in super::super) on_tab: TabSelectCallback,
        pub(in super::super) on_close: Rc<dyn Fn(&mut App)>,
        pub(in super::super) on_view_session: ViewSessionCallback,
        pub(in super::super) shell: WeakEntity<Shell>,
    }

    /// Returns whether a room line represents internal Swarm Board traffic (`@mentions`, handoffs,
    /// `[ready-for-review]`, `[done]`, `[blocked]`, `[stall]`, or internal Monitor/Worker chatter).
    pub(in super::super) fn is_internal_swarm_traffic(line: &RoomLine) -> bool {
        if matches!(line.speaker, Speaker::Person) {
            return false;
        }
        if matches!(
            line.speaker,
            Speaker::Swarm {
                kind: SwarmSenderKind::Monitor | SwarmSenderKind::Worker,
                ..
            }
        ) {
            return true;
        }
        let lower = line.text.to_ascii_lowercase();
        if [
            "[ready-for-review]",
            "[done]",
            "[blocked]",
            "[stall]",
            "handoff",
            "hand-off",
            "handing off",
        ]
        .iter()
        .any(|tag| lower.contains(tag))
        {
            return true;
        }
        contains_mention_token(&line.text)
    }

    fn contains_mention_token(text: &str) -> bool {
        let bytes = text.as_bytes();
        for (idx, byte) in bytes.iter().enumerate() {
            if *byte != b'@' {
                continue;
            }
            let boundary_ok = idx == 0
                || matches!(
                    bytes[idx - 1],
                    b' ' | b'\n' | b'\t' | b'(' | b'[' | b':' | b','
                );
            if boundary_ok
                && bytes
                    .get(idx + 1)
                    .is_some_and(|next| next.is_ascii_alphanumeric())
            {
                return true;
            }
        }
        false
    }

    /// Filters `lines` down to internal Swarm Board traffic.
    pub(in super::super) fn filter_swarm_board_lines(lines: &[RoomLine]) -> Vec<&RoomLine> {
        lines
            .iter()
            .filter(|line| is_internal_swarm_traffic(line))
            .collect()
    }

    /// Renders the docked right-side Swarm Panel with `Board` | `Overview` | `Members` pill tabs.
    pub(in super::super) fn swarm_side_panel(
        frame: SwarmPanelFrame<'_>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let segments: Vec<Segment> = SwarmPanelTab::ALL
            .into_iter()
            .map(|tab| Segment::text(tab.label()))
            .collect();
        let on_tab = frame.on_tab.clone();
        let tabs = SegmentedControl::new("swarm-panel-tabs", "Swarm panel tabs", segments)
            .selected(frame.tab.index())
            .style(SegmentedStyle::Sunken)
            .size(SegmentedSize::Compact)
            .on_change(move |index, _, cx| {
                on_tab(SwarmPanelTab::from_index(index), cx);
            });

        let on_close = frame.on_close.clone();
        let header = div()
            .debug_selector(|| "swarm-panel-header".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .pb(px(SPACE_3))
            .border_b_1()
            .border_color(p.border.subtle)
            .child(div().flex_1().min_w_0().child(tabs))
            .child(
                IconButton::new("swarm-panel-close", IconName::X, "Close Swarm panel")
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| (on_close)(cx)),
            );

        let body = match frame.tab {
            SwarmPanelTab::Board => render_board_tab(&frame, theme),
            SwarmPanelTab::Overview => render_overview_tab(&frame, theme),
            SwarmPanelTab::Members => render_members_tab(&frame, theme),
        };

        div()
            .debug_selector(|| "swarm-side-panel".to_owned())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PANEL_WIDTH))
            .h_full()
            .p(px(SPACE_4))
            .gap(px(SPACE_3))
            .rounded(px(RADIUS_LG))
            .border_1()
            .border_color(p.border.default)
            .bg(p.surface.raised)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                div().flex_1().min_h_0().child(
                    ScrollArea::new("swarm-panel-scroll")
                        .axis(ScrollAxis::Vertical)
                        .child(body),
                ),
            )
            .into_any_element()
    }

    fn render_board_tab(frame: &SwarmPanelFrame<'_>, theme: &Theme) -> AnyElement {
        let p = theme.palette;
        let lines: Vec<&RoomLine> = frame
            .board_lines
            .iter()
            .copied()
            .filter(|line| is_internal_swarm_traffic(line))
            .collect();

        if lines.is_empty() {
            return div()
                .debug_selector(|| "swarm-panel-board-empty".to_owned())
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
                        .child("No internal Swarm messages yet"),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("Bot handoffs, @mentions, and Monitor notices appear here."),
                )
                .into_any_element();
        }

        let mut col = div()
            .debug_selector(|| "swarm-panel-board".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2));

        for line in lines {
            let (speaker_name, shape, state) = board_line_visual(frame.team, &line.speaker);
            let tags = swarm_signal_badges(&line.text);
            let view_session = line.session_id.as_ref().map(|sid| {
                let on_view = frame.on_view_session.clone();
                let sid = sid.clone();
                let speaker = speaker_name.clone();
                let title = line.task.as_ref().map(|t| t.title.clone());
                Button::new(
                    format!("swarm-board-view-session-{}", line.id),
                    "View session",
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    on_view(sid.clone(), speaker.clone(), title.clone(), cx);
                })
            });

            col = col.child(
                div()
                    .debug_selector(|| "swarm-board-line".to_owned())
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
                            .gap(px(SPACE_1))
                            .child(
                                TeamCharacterMark::new(shape, speaker_name.clone())
                                    .id(format!("swarm-board-char-{}", line.id))
                                    .size(16.0)
                                    .state(state),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.primary)
                                    .child(speaker_name),
                            )
                            .children(
                                tags.into_iter()
                                    .map(|(label, tone)| Badge::tag(label).tone(tone)),
                            )
                            .child(div().flex_1())
                            .when(!line.time.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_style(TYPE_CAPTION)
                                        .text_color(p.text.tertiary)
                                        .child(line.time.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(line.text.clone()),
                    )
                    .when_some(view_session, |card, btn| {
                        card.child(div().flex().justify_end().child(btn))
                    }),
            );
        }

        col.into_any_element()
    }

    fn swarm_signal_badges(text: &str) -> Vec<(&'static str, BadgeTone)> {
        let lower = text.to_ascii_lowercase();
        let mut badges = Vec::new();
        if lower.contains("[ready-for-review]") {
            badges.push(("Review", BadgeTone::Info));
        }
        if lower.contains("[done]") {
            badges.push(("Done", BadgeTone::Success));
        }
        if lower.contains("[blocked]") {
            badges.push(("Blocked", BadgeTone::Danger));
        }
        if lower.contains("[stall]") {
            badges.push(("Stall", BadgeTone::Warning));
        }
        badges
    }

    fn board_line_visual(team: &Team, speaker: &Speaker) -> (String, TeamShape, CharacterState) {
        match speaker {
            Speaker::Person => (
                "You".to_owned(),
                team_shape(team.character),
                CharacterState::Idle,
            ),
            Speaker::Bot {
                bot_id,
                name,
                character,
                ..
            } => {
                let state = bot_id.map_or(CharacterState::Idle, |id| bot_character_state(team, id));
                (name.clone(), team_shape(*character), state)
            }
            Speaker::Swarm {
                kind,
                sender_id,
                name,
                character,
            } => {
                let state = match kind {
                    SwarmSenderKind::Coordinator => coordinator_character_state(team),
                    SwarmSenderKind::Monitor => monitor_character_state(team),
                    SwarmSenderKind::Worker => team
                        .swarm
                        .as_ref()
                        .and_then(|swarm| {
                            swarm
                                .active_workers
                                .iter()
                                .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                                .find(|w| {
                                    sender_id.as_deref().is_some_and(|sid| w.id == sid)
                                        || w.name.eq_ignore_ascii_case(name)
                                })
                        })
                        .map_or(CharacterState::Idle, |w| {
                            swarm_worker_character_state(w.status, team.reach)
                        }),
                    SwarmSenderKind::Unknown => CharacterState::Idle,
                };
                (name.clone(), team_shape(*character), state)
            }
            Speaker::Room => (
                "Conference room".to_owned(),
                team_shape(team.character),
                CharacterState::Idle,
            ),
            Speaker::Gone => (
                "Removed bot".to_owned(),
                team_shape(team.character),
                CharacterState::Idle,
            ),
        }
    }

    fn render_overview_tab(frame: &SwarmPanelFrame<'_>, theme: &Theme) -> AnyElement {
        let p = theme.palette;
        let team = frame.team;
        let swarm = team.swarm.as_ref();
        let (running, queued, capacity) = swarm.map_or((0, 0, 5), |s| {
            (
                s.queue.running_count,
                s.queue.queued_count,
                s.queue.capacity,
            )
        });
        let counts_text = if queued > 0 {
            format!("{running}/{capacity} running · {queued} queued")
        } else {
            format!("{running}/{capacity} running")
        };
        let monitor_awake = swarm.is_some_and(|s| s.monitor_state == MonitorState::Awake);
        let monitor_shape = swarm_shape(
            team.system_role(SystemRoleKind::Monitor)
                .map_or(SwarmCharacter::Diamond, |r| r.character),
        );

        let status_strip = div()
            .debug_selector(|| "swarm-overview-status".to_owned())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2))
            .p(px(SPACE_2))
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .child(
                div()
                    .debug_selector(|| "swarm-overview-concurrency".to_owned())
                    .child(Badge::tag(counts_text).tone(if running > 0 {
                        BadgeTone::Accent
                    } else {
                        BadgeTone::Neutral
                    })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .debug_selector(|| "swarm-overview-monitor".to_owned())
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        TeamCharacterMark::new(monitor_shape, "Monitor")
                            .id("swarm-overview-monitor-char")
                            .size(16.0)
                            .state(monitor_character_state(team)),
                    )
                    .child(
                        Badge::text(if monitor_awake {
                            "Monitor: Awake"
                        } else {
                            "Monitor: Sleeping"
                        })
                        .tone(if monitor_awake {
                            BadgeTone::Info
                        } else {
                            BadgeTone::Neutral
                        }),
                    ),
            );

        let mut col = div()
            .debug_selector(|| "swarm-panel-overview".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(status_strip);

        let Some(swarm) = swarm else {
            return col.child(empty_overview_box(theme)).into_any_element();
        };

        let active_missions: Vec<&TeamMission> = swarm
            .missions
            .iter()
            .filter(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
            .collect();
        let past_missions: Vec<&TeamMission> = swarm
            .missions
            .iter()
            .filter(|m| !matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
            .collect();

        if active_missions.is_empty() && past_missions.is_empty() {
            col = col.child(empty_overview_box(theme));
        } else {
            for mission in active_missions.into_iter().chain(past_missions) {
                col = col.child(overview_mission_card(frame, swarm, mission, theme));
            }
        }

        col.into_any_element()
    }

    fn empty_overview_box(theme: &Theme) -> AnyElement {
        let p = theme.palette;
        div()
            .debug_selector(|| "swarm-overview-empty".to_owned())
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
                    .child("No active Swarm missions"),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("Ask Coordinator to coordinate multi-step work to start a work group."),
            )
            .into_any_element()
    }

    fn overview_mission_card(
        frame: &SwarmPanelFrame<'_>,
        swarm: &TeamSwarmState,
        mission: &TeamMission,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let team_id = frame.team.id;
        let (status_label, status_tone) = match mission.status {
            MissionStatus::Planning => ("Planning", BadgeTone::Info),
            MissionStatus::Active => ("Active", BadgeTone::Accent),
            MissionStatus::Completed => ("Completed", BadgeTone::Success),
            MissionStatus::Failed => ("Failed", BadgeTone::Danger),
            MissionStatus::Cancelled => ("Cancelled", BadgeTone::Neutral),
            MissionStatus::Unknown => ("Unknown", BadgeTone::Neutral),
        };
        let done_count = mission
            .tasks
            .iter()
            .filter(|t| t.queue_state == MissionTaskQueueState::Done)
            .count();
        let total_count = mission.tasks.len();
        let can_cancel = matches!(
            mission.status,
            MissionStatus::Planning | MissionStatus::Active
        );
        let cancelling = frame.cancelling_mission == Some(mission.id.as_str());
        let shell_cancel = frame.shell.clone();
        let mission_id = mission.id.clone();

        let mut action_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_1))
            .child(Badge::text(status_label).tone(status_tone))
            .when(total_count > 0, |row| {
                row.child(
                    Badge::tag(format!("{done_count}/{total_count} done")).tone(BadgeTone::Neutral),
                )
            });

        if let Some(coord_sid) = mission.coordinator_session_id.clone() {
            let on_view = frame.on_view_session.clone();
            let title = Some(mission.title.clone());
            action_row = action_row.child(
                Button::new(
                    format!("swarm-overview-coord-session-{}", mission.id),
                    "View session",
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    on_view(
                        coord_sid.clone(),
                        "Coordinator".to_owned(),
                        title.clone(),
                        cx,
                    );
                }),
            );
        }

        if can_cancel {
            action_row = action_row.child(
                Button::new(format!("swarm-overview-cancel-{}", mission.id), "Cancel")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .loading(cancelling)
                    .disabled(cancelling)
                    .on_click(move |_, cx| {
                        let _ = shell_cancel.update(cx, |shell, cx| {
                            shell.cancel_swarm_mission(team_id, mission_id.clone(), cx);
                        });
                    }),
            );
        }

        let mut card = div()
            .debug_selector(|| "swarm-overview-mission".to_owned())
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
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child(mission.title.clone()),
            )
            .when(!mission.goal.trim().is_empty(), |el| {
                el.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(mission.goal.clone()),
                )
            })
            .child(action_row);

        for task in &mission.tasks {
            card = card.child(overview_task_row(frame, swarm, task, theme));
        }

        card.into_any_element()
    }

    fn overview_task_row(
        frame: &SwarmPanelFrame<'_>,
        swarm: &TeamSwarmState,
        task: &MissionTask,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let team = frame.team;
        let (assignee, shape, state) = assignee_visual(team, swarm, task);
        let (lane_label, lane_tone) = match task.queue_state {
            MissionTaskQueueState::Queued => (
                format!("Queued #{}", task.queue_position),
                BadgeTone::Warning,
            ),
            MissionTaskQueueState::Running => ("Running".to_owned(), BadgeTone::Accent),
            MissionTaskQueueState::Done => ("Done".to_owned(), BadgeTone::Success),
            MissionTaskQueueState::Failed => ("Failed".to_owned(), BadgeTone::Danger),
            MissionTaskQueueState::Cancelled => ("Cancelled".to_owned(), BadgeTone::Neutral),
            MissionTaskQueueState::Unknown => ("Pending".to_owned(), BadgeTone::Neutral),
        };
        let retry_bring_back = task.bring_back.as_ref().is_some_and(|report| {
            matches!(
                report.status,
                BringBackStatus::Conflict | BringBackStatus::Failed | BringBackStatus::Pending
            )
        });
        let bring_back_label = if task
            .bring_back
            .as_ref()
            .is_some_and(|report| report.status == BringBackStatus::Pending)
        {
            "Bring back"
        } else {
            "Retry bring back"
        };
        let task_session = task.session_id.clone().or_else(|| {
            task.worker_id.as_deref().and_then(|wid| {
                swarm
                    .active_workers
                    .iter()
                    .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                    .find(|w| w.id == wid)
                    .and_then(|w| w.session_id.clone())
            })
        });

        let bringing_back = frame.bringing_back == Some(task.id.as_str());
        let shell_bb = frame.shell.clone();
        let task_id = task.id.clone();
        let team_id = team.id;

        let has_actions = retry_bring_back || task_session.is_some();
        let mut actions = div().flex().flex_wrap().items_center().gap(px(SPACE_1));
        if retry_bring_back {
            actions = actions.child(
                Button::new(
                    format!("swarm-overview-bring-back-{}", task.id),
                    bring_back_label,
                )
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .loading(bringing_back)
                .disabled(bringing_back)
                .on_click(move |_, cx| {
                    let _ = shell_bb.update(cx, |shell, cx| {
                        shell.bring_back_swarm_task(team_id, task_id.clone(), cx);
                    });
                }),
            );
        }
        if let Some(sid) = task_session {
            let on_view = frame.on_view_session.clone();
            let speaker = assignee.clone();
            let title = Some(format!("{} — {}", task.role, task.brief));
            actions = actions.child(
                Button::new(
                    format!("swarm-overview-view-session-{}", task.id),
                    "View session",
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    on_view(sid.clone(), speaker.clone(), title.clone(), cx);
                }),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .pt(px(SPACE_2))
            .border_t_1()
            .border_color(p.border.subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        TeamCharacterMark::new(shape, assignee.clone())
                            .id(format!("swarm-overview-task-char-{}", task.id))
                            .size(16.0)
                            .state(state),
                    )
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.primary)
                            .child(assignee),
                    )
                    .child(div().flex_1())
                    .child(Badge::text(lane_label).tone(lane_tone)),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(format!("{} — {}", task.role, task.brief)),
            )
            .when(has_actions, |el| el.child(actions))
            .into_any_element()
    }

    fn render_members_tab(frame: &SwarmPanelFrame<'_>, theme: &Theme) -> AnyElement {
        let team = frame.team;
        let swarm = team.swarm.as_ref();
        let mut col = div()
            .debug_selector(|| "swarm-panel-members".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2));

        let coord_role = team.system_role(SystemRoleKind::Coordinator);
        let coord_shape = swarm_shape(coord_role.map_or(SwarmCharacter::Triangle, |r| r.character));
        let coord_state = coordinator_character_state(team);
        let coord_meta = format_agent_meta(
            coord_role.map_or("claude", |r| r.kind.as_str()),
            coord_role.and_then(|r| r.model.as_deref()),
            coord_role.and_then(|r| r.effort.as_deref()),
        );
        let active_mission = swarm.and_then(|s| {
            s.missions
                .iter()
                .find(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
        });
        let coord_assignment = active_mission.map_or_else(
            || "Ready to coordinate".to_owned(),
            |m| format!("Coordinating: {}", m.title),
        );
        let coord_session = active_mission
            .and_then(|m| m.coordinator_session_id.clone())
            .or_else(|| {
                swarm.and_then(|s| {
                    s.missions
                        .iter()
                        .rev()
                        .find_map(|m| m.coordinator_session_id.clone())
                })
            });
        col = col.child(member_row(
            "coordinator",
            "Coordinator",
            coord_shape,
            coord_state,
            ("System", BadgeTone::Neutral),
            coord_meta,
            coord_assignment,
            coord_session,
            None,
            &frame.on_view_session,
            theme,
        ));

        let monitor_role = team.system_role(SystemRoleKind::Monitor);
        let monitor_shape =
            swarm_shape(monitor_role.map_or(SwarmCharacter::Diamond, |r| r.character));
        let monitor_state = monitor_character_state(team);
        let monitor_meta = format_agent_meta(
            monitor_role.map_or("claude", |r| r.kind.as_str()),
            monitor_role.and_then(|r| r.model.as_deref()),
            monitor_role.and_then(|r| r.effort.as_deref()),
        );
        let monitor_awake = swarm.is_some_and(|s| s.monitor_state == MonitorState::Awake);
        let monitor_assignment = if monitor_awake {
            "Watching active work groups".to_owned()
        } else {
            "Sleeping until work starts".to_owned()
        };
        col = col.child(member_row(
            "monitor",
            "Monitor",
            monitor_shape,
            monitor_state,
            (
                if monitor_awake { "Awake" } else { "Sleeping" },
                if monitor_awake {
                    BadgeTone::Info
                } else {
                    BadgeTone::Neutral
                },
            ),
            monitor_meta,
            monitor_assignment,
            None,
            None,
            &frame.on_view_session,
            theme,
        ));

        for bot in &team.bots {
            let state = effective_bot_member_state(team, bot.id, &bot.name);
            let meta = format_agent_meta(&bot.kind, bot.model.as_deref(), bot.effort.as_deref());
            let (assignment, session_id) = bot_assignment_and_session(team, bot.id, &bot.name);
            let badge = if team.lead == Some(bot.id) {
                ("Lead", BadgeTone::Accent)
            } else {
                ("Bot", BadgeTone::Neutral)
            };
            let assignment_text = if assignment.is_empty() {
                bot.role.clone()
            } else {
                assignment
            };
            col = col.child(member_row(
                &format!("bot-{}", bot.id.0),
                &bot.name,
                team_shape(bot.character),
                state,
                badge,
                meta,
                assignment_text,
                session_id.clone(),
                Some(bot.name.clone()),
                &frame.on_view_session,
                theme,
            ));
        }

        if let Some(swarm) = swarm {
            let active_workers: Vec<&SwarmWorker> = swarm
                .active_workers
                .iter()
                .filter(|w| !matches!(w.status, SwarmWorkerStatus::Archived))
                .collect();
            for worker in active_workers {
                let state = swarm_worker_character_state(worker.status, team.reach);
                let meta = format_agent_meta(
                    &worker.kind,
                    worker.model.as_deref(),
                    worker.effort.as_deref(),
                );
                let badge = match worker.status {
                    SwarmWorkerStatus::Running => ("Working", BadgeTone::Accent),
                    SwarmWorkerStatus::Queued => ("Queued", BadgeTone::Warning),
                    SwarmWorkerStatus::Completed => ("Done", BadgeTone::Success),
                    SwarmWorkerStatus::Failed => ("Failed", BadgeTone::Danger),
                    SwarmWorkerStatus::Archived | SwarmWorkerStatus::Unknown => {
                        ("Idle", BadgeTone::Neutral)
                    }
                };
                let assignment = format!("{} — {}", worker.role, worker.brief);
                col = col.child(member_row(
                    &format!("worker-{}", worker.id),
                    &worker.name,
                    swarm_shape(worker.character),
                    state,
                    badge,
                    meta,
                    assignment,
                    worker.session_id.clone(),
                    Some(worker.role.clone()),
                    &frame.on_view_session,
                    theme,
                ));
            }
        }

        col.into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "renders a single member row with identity, character state, runtime metadata, assignment, and View session action"
    )]
    fn member_row(
        key: &str,
        name: &str,
        shape: TeamShape,
        state: CharacterState,
        badge: (&'static str, BadgeTone),
        meta: String,
        assignment: String,
        session_id: Option<String>,
        title: Option<String>,
        on_view_session: &ViewSessionCallback,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let state_word = match state {
            CharacterState::Working => "Working",
            CharacterState::Waiting => "Waiting",
            CharacterState::Done => "Done",
            CharacterState::Stuck => "Stuck",
            CharacterState::Unreachable => "Unreachable",
            CharacterState::Idle => "Idle",
        };
        let key_owned = key.to_owned();
        let name_owned = name.to_owned();
        let view_btn = session_id.map(|sid| {
            let on_view = on_view_session.clone();
            let speaker = name.to_owned();
            let title_arg = title.or_else(|| Some(assignment.clone()));
            Button::new(format!("swarm-member-view-session-{key}"), "View session")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    on_view(sid.clone(), speaker.clone(), title_arg.clone(), cx);
                })
        });

        div()
            .debug_selector(move || format!("swarm-member-{key_owned}"))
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
                    .child(
                        TeamCharacterMark::new(shape, name_owned.clone())
                            .id(format!("swarm-member-char-{key}"))
                            .size(MEMBER_CHAR_SIZE)
                            .state(state),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .text_style(TYPE_BODY_STRONG)
                                            .text_color(p.text.primary)
                                            .child(name_owned),
                                    )
                                    .child(Badge::tag(badge.0).tone(badge.1))
                                    .child(Badge::tag(state_word).tone(match state {
                                        CharacterState::Working => BadgeTone::Accent,
                                        CharacterState::Waiting => BadgeTone::Warning,
                                        CharacterState::Done => BadgeTone::Success,
                                        CharacterState::Stuck => BadgeTone::Danger,
                                        _ => BadgeTone::Neutral,
                                    })),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(meta),
                            ),
                    ),
            )
            .when(!assignment.trim().is_empty(), |el| {
                el.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(assignment),
                )
            })
            .when_some(view_btn, |el, btn| {
                el.child(div().flex().justify_end().child(btn))
            })
            .into_any_element()
    }

    fn format_agent_meta(kind: &str, model: Option<&str>, effort: Option<&str>) -> String {
        let mut parts = Vec::new();
        if !kind.trim().is_empty() {
            parts.push(kind.trim().to_owned());
        }
        if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
            parts.push(model.to_owned());
        }
        if let Some(effort) = effort.map(str::trim).filter(|e| !e.is_empty()) {
            parts.push(effort.to_owned());
        }
        if parts.is_empty() {
            "default".to_owned()
        } else {
            parts.join(" · ")
        }
    }

    fn effective_bot_member_state(team: &Team, bot_id: BotId, bot_name: &str) -> CharacterState {
        let base = bot_character_state(team, bot_id);
        if base != CharacterState::Idle {
            return base;
        }
        if let Some(swarm) = &team.swarm {
            let mut mission_tasks =
                swarm
                    .missions
                    .iter()
                    .flat_map(|m| m.tasks.iter())
                    .filter(|t| {
                        t.bot_name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(bot_name))
                    });
            if mission_tasks
                .clone()
                .any(|t| t.queue_state == MissionTaskQueueState::Running)
            {
                return CharacterState::Working;
            }
            if mission_tasks.any(|t| t.queue_state == MissionTaskQueueState::Queued) {
                return CharacterState::Waiting;
            }
        }
        CharacterState::Idle
    }

    fn bot_assignment_and_session(
        team: &Team,
        bot_id: BotId,
        bot_name: &str,
    ) -> (String, Option<String>) {
        let active_task = team
            .tasks
            .iter()
            .chain(team.projects.iter().flat_map(|p| p.tasks.iter()))
            .filter(|task| task.bot == Some(bot_id))
            .max_by_key(|task| match task.column {
                Column::Running => 3,
                Column::Waiting => 2,
                Column::Open => 1,
                Column::Done => 0,
            });
        if let Some(task) = active_task {
            let session = task
                .session_id
                .clone()
                .or_else(|| task.swarm.as_ref().and_then(|s| s.session_id.clone()));
            if task.column != Column::Done || session.is_some() {
                return (task.title.clone(), session);
            }
        }
        if let Some(swarm) = &team.swarm
            && let Some(mt) = swarm
                .missions
                .iter()
                .flat_map(|m| m.tasks.iter())
                .find(|t| {
                    t.bot_name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(bot_name))
                        && matches!(
                            t.queue_state,
                            MissionTaskQueueState::Running | MissionTaskQueueState::Queued
                        )
                })
        {
            return (format!("{} — {}", mt.role, mt.brief), mt.session_id.clone());
        }
        (String::new(), None)
    }
}

/// Temporary compatibility wrapper for `conference.rs` in this isolated share; Coordinator will
/// remove it after integrating `w7-room`.
pub(super) fn active_work_groups_panel(frame: &RoomFrame, theme: &Theme) -> AnyElement {
    let team = &frame.team;
    let p = theme.palette;
    let swarm = team.swarm.as_ref();
    let (running, queued, capacity) = swarm.map_or((0, 0, 5), |s| {
        (
            s.queue.running_count,
            s.queue.queued_count,
            s.queue.capacity,
        )
    });
    let monitor_awake = swarm.is_some_and(|s| s.monitor_state == MonitorState::Awake);
    let monitor_role = team.system_role(SystemRoleKind::Monitor);
    let monitor_shape = swarm_shape(monitor_role.map_or(SwarmCharacter::Diamond, |r| r.character));

    let counts_text = if queued > 0 {
        format!("{running}/{capacity} active · {queued} queued")
    } else {
        format!("{running}/{capacity} active")
    };

    let team_id = team.id;
    let shell = frame.shell.clone();
    let chevron = if frame.work_groups_collapsed {
        IconName::ChevronDown
    } else {
        IconName::ChevronUp
    };

    let toggle = div()
        .id("room-work-groups-toggle")
        .debug_selector(|| "room-work-groups-toggle".to_owned())
        .role(Role::Button)
        .aria_label("Toggle active work groups")
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_5))
        .py(px(SPACE_2))
        .cursor_pointer()
        .hover(move |s| s.bg(p.fill.hover_canvas))
        .on_click(move |_, _, cx| {
            let _ = shell.update(cx, |shell, cx| shell.toggle_work_groups(team_id, cx));
        })
        .child(
            Icon::new(chevron)
                .size(IconSize::XSmall)
                .color(p.text.tertiary),
        )
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child("Active work groups"),
        )
        .child(
            div()
                .debug_selector(|| "room-work-groups-counts".to_owned())
                .child(Badge::tag(counts_text).tone(if running > 0 {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                })),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .debug_selector(|| "room-monitor-state".to_owned())
                .child(
                    TeamCharacterMark::new(monitor_shape, "Monitor")
                        .id("work-groups-monitor-char")
                        .size(16.0)
                        .state(monitor_character_state(team)),
                )
                .child(
                    Badge::text(if monitor_awake {
                        "Monitor: Awake"
                    } else {
                        "Monitor: Sleeping"
                    })
                    .tone(if monitor_awake {
                        BadgeTone::Info
                    } else {
                        BadgeTone::Neutral
                    }),
                ),
        );

    let mut panel = div()
        .flex()
        .flex_none()
        .flex_col()
        .border_b_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .debug_selector(|| "room-work-groups".to_owned())
        .child(toggle);

    if !frame.work_groups_collapsed {
        panel = panel.child(compat_expanded_body(frame, swarm, theme));
    }

    panel.into_any_element()
}

fn compat_expanded_body(
    frame: &RoomFrame,
    swarm: Option<&TeamSwarmState>,
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    let team = &frame.team;
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .px(px(SPACE_5))
        .pb(px(SPACE_3))
        .debug_selector(|| "room-work-groups-body".to_owned());

    let Some(swarm) = swarm else {
        return body.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("Coordinator and Monitor are ready."),
        );
    };

    let coord_role = team.system_role(SystemRoleKind::Coordinator);
    let monitor_role = team.system_role(SystemRoleKind::Monitor);
    let system_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_3))
        .debug_selector(|| "room-system-roles".to_owned())
        .child(compat_role_chip(
            "Coordinator",
            swarm_shape(coord_role.map_or(SwarmCharacter::Triangle, |r| r.character)),
            coordinator_character_state(team),
            coord_role.map_or("claude", |r| r.kind.as_str()),
            coord_role.and_then(|r| r.model.as_deref()),
            theme,
        ))
        .child(compat_role_chip(
            "Monitor",
            swarm_shape(monitor_role.map_or(SwarmCharacter::Diamond, |r| r.character)),
            monitor_character_state(team),
            monitor_role.map_or("claude", |r| r.kind.as_str()),
            monitor_role.and_then(|r| r.model.as_deref()),
            theme,
        ));
    body = body.child(system_row);

    let missions: Vec<&TeamMission> = swarm
        .missions
        .iter()
        .filter(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
        .collect();
    if missions.is_empty() {
        body = body.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No active work groups. Ask Coordinator to start one."),
        );
    } else {
        for mission in missions {
            body = body.child(compat_mission_card(frame, swarm, mission, theme));
        }
    }

    let workers: Vec<&SwarmWorker> = swarm
        .active_workers
        .iter()
        .filter(|w| !matches!(w.status, SwarmWorkerStatus::Archived))
        .collect();
    if !workers.is_empty() {
        body = body.child(compat_ephemeral_workers_strip(team, &workers, theme));
    }

    body
}

fn compat_role_chip(
    name: &'static str,
    shape: TeamShape,
    state: CharacterState,
    kind: &str,
    model: Option<&str>,
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    let model_text = model.map_or_else(|| kind.to_owned(), |m| format!("{kind} · {m}"));
    div()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.raised)
        .child(
            TeamCharacterMark::new(shape, name)
                .id(format!("work-group-role-{name}"))
                .size(18.0)
                .state(state),
        )
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.primary)
                .child(name),
        )
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(model_text),
        )
}

fn compat_mission_card(
    frame: &RoomFrame,
    swarm: &TeamSwarmState,
    mission: &TeamMission,
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    let team_id = frame.team.id;
    let (status_label, status_tone) = match mission.status {
        MissionStatus::Planning => ("Planning", BadgeTone::Info),
        MissionStatus::Active => ("Active", BadgeTone::Accent),
        MissionStatus::Completed => ("Completed", BadgeTone::Success),
        MissionStatus::Failed => ("Failed", BadgeTone::Danger),
        MissionStatus::Cancelled => ("Cancelled", BadgeTone::Neutral),
        MissionStatus::Unknown => ("Unknown", BadgeTone::Neutral),
    };
    let can_cancel = matches!(
        mission.status,
        MissionStatus::Planning | MissionStatus::Active
    );
    let cancelling = frame.cancelling_mission.as_deref() == Some(mission.id.as_str());
    let shell_cancel = frame.shell.clone();
    let mission_id = mission.id.clone();

    let header = div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child(mission.title.clone()),
        )
        .child(Badge::text(status_label).tone(status_tone))
        .child(div().flex_1())
        .when(can_cancel, |row| {
            row.child(
                Button::new(format!("room-mission-cancel-{}", mission.id), "Cancel")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .loading(cancelling)
                    .disabled(cancelling)
                    .on_click(move |_, cx| {
                        let _ = shell_cancel.update(cx, |shell, cx| {
                            shell.cancel_swarm_mission(team_id, mission_id.clone(), cx);
                        });
                    }),
            )
        });

    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.raised)
        .debug_selector(|| "room-work-group".to_owned())
        .child(header)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(mission.goal.clone()),
        );

    for task in &mission.tasks {
        card = card.child(compat_mission_task_row(
            &frame.team,
            swarm,
            task,
            frame.bringing_back.as_deref() == Some(task.id.as_str()),
            &frame.shell,
            theme,
        ));
    }

    card
}

fn compat_mission_task_row(
    team: &Team,
    swarm: &TeamSwarmState,
    task: &MissionTask,
    bringing_back: bool,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    let (assignee, shape, state) = assignee_visual(team, swarm, task);
    let (lane_label, lane_tone) = match task.queue_state {
        MissionTaskQueueState::Queued => (
            format!("Queued #{}", task.queue_position),
            BadgeTone::Warning,
        ),
        MissionTaskQueueState::Running => ("Running".to_owned(), BadgeTone::Accent),
        MissionTaskQueueState::Done => ("Done".to_owned(), BadgeTone::Success),
        MissionTaskQueueState::Failed => ("Failed".to_owned(), BadgeTone::Danger),
        MissionTaskQueueState::Cancelled => ("Cancelled".to_owned(), BadgeTone::Neutral),
        MissionTaskQueueState::Unknown => ("Pending".to_owned(), BadgeTone::Neutral),
    };
    let retry_bring_back = task.bring_back.as_ref().is_some_and(|report| {
        matches!(
            report.status,
            BringBackStatus::Conflict | BringBackStatus::Failed
        )
    });
    let task_id = task.id.clone();
    let team_id: TeamId = team.id;
    let shell_bb = shell.clone();

    div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .pt(px(SPACE_1))
        .child(
            TeamCharacterMark::new(shape, assignee.clone())
                .id(format!("work-group-task-char-{}", task.id))
                .size(16.0)
                .state(state),
        )
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.primary)
                .child(assignee),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.secondary)
                .child(format!("{} — {}", task.role, task.brief)),
        )
        .child(Badge::text(lane_label).tone(lane_tone))
        .when(retry_bring_back, |row| {
            row.child(
                Button::new(
                    format!("work-group-bring-back-{}", task.id),
                    "Retry bring back",
                )
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .loading(bringing_back)
                .disabled(bringing_back)
                .on_click(move |_, cx| {
                    let _ = shell_bb.update(cx, |shell, cx| {
                        shell.bring_back_swarm_task(team_id, task_id.clone(), cx);
                    });
                }),
            )
        })
}

fn assignee_visual(
    team: &Team,
    swarm: &TeamSwarmState,
    task: &MissionTask,
) -> (String, TeamShape, CharacterState) {
    if let Some(worker_name) = &task.worker_name {
        let shape = task
            .worker_character
            .map(swarm_shape)
            .unwrap_or(team_shape(team.character));
        let worker_status = task
            .worker_id
            .as_deref()
            .and_then(|wid| {
                swarm
                    .active_workers
                    .iter()
                    .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                    .find(|w| w.id == wid)
            })
            .map(|w| w.status);
        let state = worker_status.map_or_else(
            || match task.queue_state {
                MissionTaskQueueState::Running => CharacterState::Working,
                MissionTaskQueueState::Queued => CharacterState::Waiting,
                MissionTaskQueueState::Done => CharacterState::Done,
                MissionTaskQueueState::Failed => CharacterState::Stuck,
                MissionTaskQueueState::Cancelled | MissionTaskQueueState::Unknown => {
                    CharacterState::Idle
                }
            },
            |status| swarm_worker_character_state(status, team.reach),
        );
        return (worker_name.clone(), shape, state);
    }
    if let Some(bot_name) = &task.bot_name {
        let matched = team
            .bots
            .iter()
            .find(|b| b.name.eq_ignore_ascii_case(bot_name));
        let shape = matched.map_or(team_shape(team.character), |b| team_shape(b.character));
        let state = matched.map_or(CharacterState::Idle, |b| bot_character_state(team, b.id));
        return (bot_name.clone(), shape, state);
    }
    (
        "Queued".to_owned(),
        team_shape(team.character),
        CharacterState::Waiting,
    )
}

fn compat_ephemeral_workers_strip(
    team: &Team,
    workers: &[&SwarmWorker],
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .debug_selector(|| "room-ephemeral-workers".to_owned())
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(format!("Ephemeral workers ({})", workers.len())),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(SPACE_2))
                .children(workers.iter().map(|worker| {
                    let (label, tone) = match worker.status {
                        SwarmWorkerStatus::Queued => ("Queued", BadgeTone::Warning),
                        SwarmWorkerStatus::Running => ("Running", BadgeTone::Accent),
                        SwarmWorkerStatus::Completed => ("Done", BadgeTone::Success),
                        SwarmWorkerStatus::Failed => ("Failed", BadgeTone::Danger),
                        SwarmWorkerStatus::Archived | SwarmWorkerStatus::Unknown => {
                            ("Idle", BadgeTone::Neutral)
                        }
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(RADIUS_MD))
                        .border_1()
                        .border_color(p.border.subtle)
                        .bg(p.surface.raised)
                        .child(
                            TeamCharacterMark::new(
                                swarm_shape(worker.character),
                                worker.name.clone(),
                            )
                            .id(format!("ephemeral-worker-char-{}", worker.id))
                            .size(16.0)
                            .state(swarm_worker_character_state(worker.status, team.reach)),
                        )
                        .child(
                            div()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.primary)
                                .child(worker.name.clone()),
                        )
                        .child(
                            div()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(worker.role.clone()),
                        )
                        .child(Badge::text(label).tone(tone))
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::{SampleTeamsSource, TeamsSource};
    use crate::service::fixtures::team as wire_team;
    use crate::service::{Command, StoreUpdate, SwarmCommand, TeamSwarmRead, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::{Context, TestAppContext, Window};
    use massorca_protocol::methods::teams::{
        BringBackReport, TeamCharacter, TeamLaneQueue, TeamSwarmConfig, TeamSystemRole,
    };
    use massorca_ui::ActiveTheme;

    fn sample_line(id: &str, speaker: Speaker, text: &str, session_id: Option<&str>) -> RoomLine {
        RoomLine {
            id: id.into(),
            speaker,
            text: text.into(),
            time: "10:15".into(),
            task: None,
            routine: None,
            card: None,
            reply_to: None,
            quote_author: None,
            quote_text: None,
            quote: None,
            session_id: session_id.map(str::to_owned),
            source_team_name: None,
        }
    }

    #[test]
    fn internal_swarm_traffic_filter_keeps_mentions_handoffs_and_status_tags_only() {
        let user_line = sample_line("u1", Speaker::Person, "@Coordinator please help", None);
        let plain_coord = sample_line(
            "c1",
            Speaker::Swarm {
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t1:coordinator".into()),
                name: "Coordinator".into(),
                character: TeamCharacter::Triangle,
            },
            "Here is the concise summary for you.",
            None,
        );
        let mention_coord = sample_line(
            "c2",
            Speaker::Swarm {
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t1:coordinator".into()),
                name: "Coordinator".into(),
                character: TeamCharacter::Triangle,
            },
            "@worker-1 please audit crates/ui",
            None,
        );
        let review_worker = sample_line(
            "w1",
            Speaker::Swarm {
                kind: SwarmSenderKind::Worker,
                sender_id: Some("w1".into()),
                name: "worker-1".into(),
                character: TeamCharacter::Diamond,
            },
            "@Coordinator [ready-for-review] finished audit",
            Some("s-w1"),
        );
        let stall_monitor = sample_line(
            "m1",
            Speaker::Swarm {
                kind: SwarmSenderKind::Monitor,
                sender_id: Some("t1:monitor".into()),
                name: "Monitor".into(),
                character: TeamCharacter::Diamond,
            },
            "@Coordinator [stall] worker-1 idle",
            None,
        );
        let bot_done = sample_line(
            "b1",
            Speaker::Bot {
                bot_id: Some(BotId(1)),
                name: "Mara".into(),
                lead: true,
                character: TeamCharacter::Square,
            },
            "[done] handoff complete",
            None,
        );

        let lines = vec![
            user_line,
            plain_coord,
            mention_coord,
            review_worker,
            stall_monitor,
            bot_done,
        ];
        let filtered = filter_swarm_board_lines(&lines);
        let ids: Vec<&str> = filtered.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, vec!["c2", "w1", "m1", "b1"]);
        assert!(!is_internal_swarm_traffic(&lines[0]));
        assert!(is_internal_swarm_traffic(&lines[2]));
    }

    #[gpui::test]
    fn swarm_side_panel_switches_tabs_renders_all_views_and_dispatches_actions(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let record = wire_team("t1", "Platform");
        let worker = SwarmWorker {
            id: "w1".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "parser-worker".into(),
            role: "Parser".into(),
            brief: "Parse payload".into(),
            character: SwarmCharacter::Diamond,
            kind: "codex".into(),
            model: Some("gpt-5.3-codex".into()),
            effort: Some("high".into()),
            read_only: false,
            status: SwarmWorkerStatus::Running,
            task_id: Some("k1".into()),
            session_id: Some("s-w1".into()),
            workspace_id: Some("ws-1".into()),
            branch: Some("swarm/parser".into()),
            bring_back: Some(BringBackReport {
                status: BringBackStatus::Conflict,
                commit: None,
                conflicts: vec!["src/lib.rs".into()],
            }),
            created_at_ms: 1,
            updated_at_ms: 2,
            closed_at_ms: None,
        };
        let mt = MissionTask {
            id: "mt1".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k1".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w1".into()),
            worker_name: Some("parser-worker".into()),
            worker_character: Some(SwarmCharacter::Diamond),
            session_id: Some("s-w1".into()),
            role: "Parser".into(),
            brief: "Parse payload".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Running,
            queue_position: 1,
            workspace_id: Some("ws-1".into()),
            branch: Some("swarm/parser".into()),
            bring_back: Some(BringBackReport {
                status: BringBackStatus::Conflict,
                commit: None,
                conflicts: vec!["src/lib.rs".into()],
            }),
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        let swarm_state = TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 4,
                updated_at_ms: 1,
            },
            system_roles: vec![
                TeamSystemRole {
                    id: "t1:coordinator".into(),
                    team_id: "t1".into(),
                    role: SystemRoleKind::Coordinator,
                    character: SwarmCharacter::Triangle,
                    kind: "claude".into(),
                    model: Some("opus".into()),
                    effort: Some("high".into()),
                    enabled: true,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
                TeamSystemRole {
                    id: "t1:monitor".into(),
                    team_id: "t1".into(),
                    role: SystemRoleKind::Monitor,
                    character: SwarmCharacter::Diamond,
                    kind: "claude".into(),
                    model: Some("haiku".into()),
                    effort: None,
                    enabled: true,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
            ],
            monitor_state: MonitorState::Awake,
            missions: vec![TeamMission {
                id: "m1".into(),
                team_id: "t1".into(),
                room_message_id: None,
                title: "Refactor parser".into(),
                goal: "Split parser into modules".into(),
                status: MissionStatus::Active,
                coordinator_session_id: Some("s-coord".into()),
                monitor_state: MonitorState::Awake,
                monitor_last_check_at_ms: None,
                tasks: vec![mt],
                workers: vec![worker.clone()],
                created_at_ms: 1,
                updated_at_ms: 2,
                closed_at_ms: None,
            }],
            active_workers: vec![worker],
            queue: TeamLaneQueue {
                capacity: 4,
                running_count: 1,
                queued_count: 2,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: Vec::new(),
        };

        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(swarm_state),
            }))
            .expect("swarm");
        cx.run_until_parked();

        struct PanelProbe {
            shell: WeakEntity<Shell>,
            tab: SwarmPanelTab,
            lines: Vec<RoomLine>,
            viewed: Option<(String, String)>,
            closed: bool,
        }
        impl gpui::Render for PanelProbe {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = *cx.theme();
                let team = self
                    .shell
                    .read_with(cx, |shell, _| {
                        shell.model().teams().team(TeamId(1)).cloned()
                    })
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| SampleTeamsSource.teams().teams()[0].clone());
                let line_refs: Vec<&RoomLine> = self.lines.iter().collect();
                let probe_tab = cx.entity().downgrade();
                let probe_close = cx.entity().downgrade();
                let probe_view = cx.entity().downgrade();
                let frame = SwarmPanelFrame {
                    team: &team,
                    tab: self.tab,
                    board_lines: &line_refs,
                    cancelling_mission: None,
                    bringing_back: None,
                    on_tab: Rc::new(move |tab, cx| {
                        let _ = probe_tab.update(cx, |state, cx| {
                            state.tab = tab;
                            cx.notify();
                        });
                    }),
                    on_close: Rc::new(move |cx| {
                        let _ = probe_close.update(cx, |state, cx| {
                            state.closed = true;
                            cx.notify();
                        });
                    }),
                    on_view_session: Rc::new(move |sid, speaker, _title, cx| {
                        let _ = probe_view.update(cx, |state, cx| {
                            state.viewed = Some((sid, speaker));
                            cx.notify();
                        });
                    }),
                    shell: self.shell.clone(),
                };
                div().size_full().child(swarm_side_panel(frame, &theme))
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (probe, probe_cx) = cx.add_window_view(|_, _| PanelProbe {
            shell: shell_weak,
            tab: SwarmPanelTab::Board,
            lines: Vec::new(),
            viewed: None,
            closed: false,
        });
        draw(probe_cx);

        // Empty Board tab renders clean empty state.
        assert!(probe_cx.debug_bounds("swarm-side-panel").is_some());
        assert!(probe_cx.debug_bounds("swarm-panel-board-empty").is_some());

        // Internal traffic populates Board tab and allows View session.
        probe.update(probe_cx, |state, cx| {
            state.lines.push(sample_line(
                "msg-1",
                Speaker::Swarm {
                    kind: SwarmSenderKind::Worker,
                    sender_id: Some("w1".into()),
                    name: "parser-worker".into(),
                    character: TeamCharacter::Diamond,
                },
                "@Coordinator [ready-for-review] parsed",
                Some("s-w1"),
            ));
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-panel-board").is_some());
        assert!(probe_cx.debug_bounds("swarm-board-line").is_some());
        click(probe_cx, "button:swarm-board-view-session-msg-1");
        probe.read_with(probe_cx, |state, _| {
            assert_eq!(
                state.viewed,
                Some(("s-w1".to_owned(), "parser-worker".to_owned()))
            );
        });

        // Switch to Overview tab -> verify mission, concurrency, monitor, and quick actions.
        probe.update(probe_cx, |state, cx| {
            state.tab = SwarmPanelTab::Overview;
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-panel-overview").is_some());
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-concurrency")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("swarm-overview-monitor").is_some());
        assert!(probe_cx.debug_bounds("swarm-overview-mission").is_some());

        click(probe_cx, "button:swarm-overview-bring-back-mt1");
        let bb = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Swarm(SwarmCommand::BringBack { params, .. }) => Some(params.mission_task),
            _ => None,
        });
        assert_eq!(bb.as_deref(), Some("mt1"));

        click(probe_cx, "button:swarm-overview-cancel-m1");
        let cancelled = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Swarm(SwarmCommand::CancelMission { team, params, .. }) => {
                Some((team, params.mission))
            }
            _ => None,
        });
        assert_eq!(cancelled, Some(("t1".into(), "m1".into())));

        // Switch to Members tab -> verify Coordinator, Monitor, and ephemeral worker + View session.
        probe.update(probe_cx, |state, cx| {
            state.tab = SwarmPanelTab::Members;
            state.viewed = None;
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-panel-members").is_some());
        assert!(probe_cx.debug_bounds("swarm-member-coordinator").is_some());
        assert!(probe_cx.debug_bounds("swarm-member-monitor").is_some());
        assert!(probe_cx.debug_bounds("swarm-member-worker-w1").is_some());
        click(probe_cx, "button:swarm-member-view-session-worker-w1");
        probe.read_with(probe_cx, |state, _| {
            assert_eq!(
                state.viewed,
                Some(("s-w1".to_owned(), "parser-worker".to_owned()))
            );
        });

        // Close button triggers on_close.
        click(probe_cx, "icon-button:swarm-panel-close");
        probe.read_with(probe_cx, |state, _| assert!(state.closed));
    }
}
