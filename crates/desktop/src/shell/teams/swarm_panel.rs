//! Docked right-side Swarm Panel (`Board` | `Overview` | `Members`) (Fix #6/#9).

use super::super::Shell;
use super::{
    bot_character_state, coordinator_character_state, monitor_character_state, swarm_shape,
    swarm_worker_character_state, team_shape,
};
use crate::model::teams::{BotId, Column, RoomLine, Speaker, Team};
use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Role, SharedString, Styled, WeakEntity, Window, div, prelude::*, px,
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
    RADIUS_FULL, RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{Icon, IconName, IconSize, TextStyled, Theme};
use std::collections::BTreeSet;
use std::rc::Rc;

pub(super) use side_panel::{SwarmPanelFrame, SwarmPanelTab, swarm_side_panel};
#[cfg(test)]
pub(super) use side_panel::{filter_swarm_board_lines, is_internal_swarm_traffic};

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
    #[cfg(test)]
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
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = theme.palette;
        let segments: Vec<Segment> = SwarmPanelTab::ALL
            .into_iter()
            .map(|tab| Segment::text(tab.label()))
            .collect();
        let on_tab = frame.on_tab.clone();
        let tabs = SegmentedControl::new("swarm-panel-tabs", "Swarm panel tabs", segments)
            .selected(frame.tab.index())
            .style(SegmentedStyle::Pill)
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
            SwarmPanelTab::Board => render_board_tab(&frame, theme, window, cx),
            SwarmPanelTab::Overview => render_overview_tab(&frame, theme, window, cx),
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

    #[derive(Default)]
    struct BoardUiState {
        expanded_messages: BTreeSet<String>,
    }

    fn board_message_preview(text: &str) -> String {
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }

    fn render_board_tab(
        frame: &SwarmPanelFrame<'_>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = theme.palette;
        let lines: Vec<&RoomLine> = frame
            .board_lines
            .iter()
            .copied()
            .filter(|line| line.is_swarm_board || is_internal_swarm_traffic(line))
            .collect();

        let ui_state = window.use_keyed_state(
            SharedString::from(format!("swarm-board-ui-{}", frame.team.id.0)),
            cx,
            |_, _| BoardUiState::default(),
        );
        let active_ids: BTreeSet<&str> = lines.iter().map(|line| line.id.as_str()).collect();
        if ui_state
            .read(cx)
            .expanded_messages
            .iter()
            .any(|id| !active_ids.contains(id.as_str()))
        {
            ui_state.update(cx, |state, _| {
                state
                    .expanded_messages
                    .retain(|id| active_ids.contains(id.as_str()));
            });
        }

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

        let expanded_messages = ui_state.read(cx).expanded_messages.clone();
        let mut col = div()
            .debug_selector(|| "swarm-panel-board".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2));

        for line in lines {
            let (speaker_name, shape, state) = board_line_visual(frame.team, &line.speaker);
            let tags = swarm_signal_badges(&line.text);
            let expanded = expanded_messages.contains(&line.id);
            let chevron = if expanded {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            };
            let focus = window
                .use_keyed_state(
                    SharedString::from(format!(
                        "swarm-board-focus-{}-{}",
                        frame.team.id.0, line.id
                    )),
                    cx,
                    |_, cx| cx.focus_handle(),
                )
                .read(cx)
                .clone()
                .tab_stop(true);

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

            let line_id = line.id.clone();
            let toggle_selector = format!("swarm-board-toggle-{line_id}");
            let chevron_selector = if expanded {
                format!("swarm-board-chevron-up-{line_id}")
            } else {
                format!("swarm-board-chevron-down-{line_id}")
            };
            let preview_selector = format!("swarm-board-preview-{line_id}");
            let body_selector = format!("swarm-board-body-{line_id}");
            let toggle_state = ui_state.clone();
            let toggle_key_state = ui_state.clone();
            let toggle_id_click = line_id.clone();
            let toggle_id_key = line_id.clone();
            let preview = (!expanded)
                .then(|| board_message_preview(&line.text))
                .filter(|text| !text.is_empty());

            let header = div()
                .flex()
                .flex_wrap()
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
                        .child(speaker_name.clone()),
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
                })
                .child(
                    div()
                        .debug_selector(move || chevron_selector.clone())
                        .flex_none()
                        .child(
                            Icon::new(chevron)
                                .size(IconSize::Small)
                                .color(p.text.tertiary),
                        ),
                );

            let toggle = div()
                .id(format!(
                    "swarm-board-toggle-{}-{}",
                    frame.team.id.0, line.id
                ))
                .debug_selector(move || toggle_selector.clone())
                .role(Role::Button)
                .aria_label(format!("Swarm board message from {speaker_name}"))
                .aria_expanded(expanded)
                .track_focus(&focus)
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .p(px(SPACE_2))
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, _, cx| {
                    toggle_state.update(cx, |state, cx| {
                        if !state.expanded_messages.remove(&toggle_id_click) {
                            state.expanded_messages.insert(toggle_id_click.clone());
                        }
                        cx.notify();
                    });
                })
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        toggle_key_state.update(cx, |state, cx| {
                            if !state.expanded_messages.remove(&toggle_id_key) {
                                state.expanded_messages.insert(toggle_id_key.clone());
                            }
                            cx.notify();
                        });
                    }
                })
                .child(header)
                .when_some(preview, |el, text| {
                    el.child(
                        div()
                            .debug_selector(move || preview_selector.clone())
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(text),
                    )
                });

            col = col.child(
                div()
                    .debug_selector(|| "swarm-board-line".to_owned())
                    .flex()
                    .flex_col()
                    .rounded(px(RADIUS_MD))
                    .border_1()
                    .border_color(p.border.subtle)
                    .bg(p.surface.sunken)
                    .overflow_hidden()
                    .child(toggle)
                    .when(expanded, |card| {
                        card.child(
                            div()
                                .debug_selector(move || body_selector.clone())
                                .px(px(SPACE_2))
                                .py(px(SPACE_2))
                                .border_t_1()
                                .border_color(p.border.subtle)
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .child(line.text.clone()),
                        )
                    })
                    .when_some(view_session, |card, btn| {
                        card.child(
                            div()
                                .px(px(SPACE_2))
                                .pb(px(SPACE_2))
                                .flex()
                                .justify_end()
                                .child(btn),
                        )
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

    const OVERVIEW_COMPACT_LIMIT: usize = 6;

    #[derive(Default)]
    struct OverviewUiState {
        summary_collapsed: bool,
        show_all_tasks: bool,
        collapsed_missions: BTreeSet<String>,
    }

    fn render_overview_tab(
        frame: &SwarmPanelFrame<'_>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let team = frame.team;
        let mut col = div()
            .debug_selector(|| "swarm-panel-overview".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_3));

        let Some(swarm) = team.swarm.as_ref() else {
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
        let ordered_missions: Vec<&TeamMission> =
            active_missions.into_iter().chain(past_missions).collect();

        if ordered_missions.is_empty() {
            return col.child(empty_overview_box(theme)).into_any_element();
        }

        let ui_state = window.use_keyed_state(
            SharedString::from(format!("swarm-overview-ui-{}", team.id.0)),
            cx,
            |_, _| OverviewUiState::default(),
        );
        let (summary_collapsed, show_all_tasks, collapsed_missions) = {
            let state = ui_state.read(cx);
            (
                state.summary_collapsed,
                state.show_all_tasks,
                state.collapsed_missions.clone(),
            )
        };

        let all_tasks: Vec<(&TeamMission, &MissionTask)> = ordered_missions
            .iter()
            .flat_map(|mission| mission.tasks.iter().map(move |task| (*mission, task)))
            .collect();

        col = col.child(overview_summary_card(
            frame,
            swarm,
            &all_tasks,
            summary_collapsed,
            show_all_tasks,
            &ui_state,
            theme,
        ));

        let p = theme.palette;
        col = col.child(
            div()
                .debug_selector(|| "swarm-overview-threads-heading".to_owned())
                .pt(px(SPACE_1))
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child("Threads"),
        );

        for mission in ordered_missions {
            let collapsed = collapsed_missions.contains(&mission.id);
            col = col.child(overview_thread_card(
                frame, swarm, mission, collapsed, &ui_state, theme,
            ));
        }

        col.into_any_element()
    }

    fn task_status_icon(state: MissionTaskQueueState, theme: &Theme) -> AnyElement {
        let p = theme.palette;
        let (icon, color) = match state {
            MissionTaskQueueState::Done => (IconName::CircleCheck, p.status.success_fg),
            MissionTaskQueueState::Running => (IconName::CircleDot, p.accent.fg),
            MissionTaskQueueState::Queued => (IconName::Clock, p.status.warning_fg),
            MissionTaskQueueState::Failed => (IconName::CircleAlert, p.status.danger_fg),
            MissionTaskQueueState::Cancelled | MissionTaskQueueState::Unknown => {
                (IconName::Circle, p.text.tertiary)
            }
        };
        Icon::new(icon)
            .size(IconSize::Small)
            .color(color)
            .into_any_element()
    }

    fn resolve_task_session(swarm: &TeamSwarmState, task: &MissionTask) -> Option<String> {
        task.session_id.clone().or_else(|| {
            task.worker_id.as_deref().and_then(|wid| {
                swarm
                    .active_workers
                    .iter()
                    .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                    .find(|w| w.id == wid)
                    .and_then(|w| w.session_id.clone())
            })
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "renders compact clickable character pill for an overview task row"
    )]
    fn overview_worker_pill(
        pill_id: String,
        selector: String,
        assignee: String,
        shape: TeamShape,
        state: CharacterState,
        session_id: Option<String>,
        title: Option<String>,
        on_view_session: &ViewSessionCallback,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let mut pill = div()
            .id(pill_id.clone())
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
            .child(
                TeamCharacterMark::new(shape, assignee.clone())
                    .id(format!("{pill_id}-char"))
                    .size(14.0)
                    .state(state),
            )
            .child(
                div()
                    .max_w(px(92.0))
                    .truncate()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.primary)
                    .child(assignee.clone()),
            );
        if let Some(sid) = session_id {
            let on_view = on_view_session.clone();
            pill = pill
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    on_view(sid.clone(), assignee.clone(), title.clone(), cx);
                });
        }
        pill.into_any_element()
    }

    fn overview_summary_card(
        frame: &SwarmPanelFrame<'_>,
        swarm: &TeamSwarmState,
        all_tasks: &[(&TeamMission, &MissionTask)],
        summary_collapsed: bool,
        show_all_tasks: bool,
        ui_state: &gpui::Entity<OverviewUiState>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let total_count = all_tasks.len();
        let done_count = all_tasks
            .iter()
            .filter(|(_, t)| t.queue_state == MissionTaskQueueState::Done)
            .count();
        let has_failed = all_tasks
            .iter()
            .any(|(_, t)| t.queue_state == MissionTaskQueueState::Failed);
        let has_running = all_tasks
            .iter()
            .any(|(_, t)| t.queue_state == MissionTaskQueueState::Running);

        let (summary_icon, summary_icon_color) = if total_count > 0 && done_count == total_count {
            (IconName::CircleCheck, p.status.success_fg)
        } else if has_failed {
            (IconName::CircleAlert, p.status.danger_fg)
        } else if has_running {
            (IconName::LoaderCircle, p.accent.fg)
        } else {
            (IconName::CircleDashed, p.text.tertiary)
        };

        let toggle_state = ui_state.clone();
        let chevron = if summary_collapsed {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let header = div()
            .id("swarm-overview-summary-toggle")
            .debug_selector(|| "swarm-overview-summary-toggle".to_owned())
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                toggle_state.update(cx, |state, cx| {
                    state.summary_collapsed = !state.summary_collapsed;
                    cx.notify();
                });
            })
            .child(
                Icon::new(summary_icon)
                    .size(IconSize::Small)
                    .color(summary_icon_color),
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
                            .child(format!("{done_count} of {total_count}")),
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
            .debug_selector(|| "swarm-overview-summary".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header);

        if summary_collapsed || all_tasks.is_empty() {
            return card.into_any_element();
        }

        let visible_count = if show_all_tasks {
            all_tasks.len()
        } else {
            all_tasks.len().min(OVERVIEW_COMPACT_LIMIT)
        };

        for (mission, task) in &all_tasks[..visible_count] {
            let (assignee, shape, state) = assignee_visual(frame.team, swarm, task);
            let session_id = resolve_task_session(swarm, task);
            let row_title = if task.role.trim().is_empty() {
                task.brief.clone()
            } else {
                format!("{} — {}", task.role, task.brief)
            };
            let subtitle = if mission.goal.trim().is_empty() {
                mission.title.clone()
            } else {
                mission.goal.clone()
            };
            let pill = overview_worker_pill(
                format!("swarm-overview-summary-pill-{}", task.id),
                format!("swarm-overview-summary-pill-{}", task.id),
                assignee,
                shape,
                state,
                session_id,
                Some(row_title.clone()),
                &frame.on_view_session,
                theme,
            );

            card = card.child(
                div()
                    .debug_selector({
                        let id = task.id.clone();
                        move || format!("swarm-overview-summary-row-{id}")
                    })
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .px(px(SPACE_3))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .child(task_status_icon(task.queue_state, theme))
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
                                    .child(row_title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(subtitle),
                            ),
                    )
                    .child(pill),
            );
        }

        if all_tasks.len() > OVERVIEW_COMPACT_LIMIT {
            let more_state = ui_state.clone();
            let toggle_label = if show_all_tasks {
                "Show less".to_owned()
            } else {
                format!("+{} more", all_tasks.len() - OVERVIEW_COMPACT_LIMIT)
            };
            card = card.child(
                div()
                    .id("swarm-overview-show-more")
                    .debug_selector(|| "swarm-overview-show-more".to_owned())
                    .flex()
                    .items_center()
                    .px(px(SPACE_3))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(p.border.subtle)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_raised))
                    .on_click(move |_, _, cx| {
                        more_state.update(cx, |state, cx| {
                            state.show_all_tasks = !state.show_all_tasks;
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

    fn overview_thread_card(
        frame: &SwarmPanelFrame<'_>,
        swarm: &TeamSwarmState,
        mission: &TeamMission,
        collapsed: bool,
        ui_state: &gpui::Entity<OverviewUiState>,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let team_id = frame.team.id;
        let (status_word, dot_color) = match mission.status {
            MissionStatus::Planning => ("Planning", p.status.info_fg),
            MissionStatus::Active => ("Active", p.accent.r#default),
            MissionStatus::Completed => ("Done", p.status.success_fg),
            MissionStatus::Failed => ("Failed", p.status.danger_fg),
            MissionStatus::Cancelled => ("Cancelled", p.text.tertiary),
            MissionStatus::Unknown => ("Pending", p.text.tertiary),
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

        let track_width = 36.0_f32;
        let ratio = if total_count == 0 {
            0.0
        } else {
            (done_count as f32 / total_count as f32).clamp(0.0, 1.0)
        };
        let bar_color = match mission.status {
            MissionStatus::Completed => p.status.success_fg,
            MissionStatus::Failed => p.status.danger_fg,
            _ if total_count > 0 && done_count == total_count => p.status.success_fg,
            _ => p.accent.r#default,
        };
        let progress_bar = div()
            .w(px(track_width))
            .h(px(4.0))
            .rounded(px(RADIUS_FULL))
            .bg(p.border.subtle)
            .overflow_hidden()
            .child(
                div()
                    .h_full()
                    .w(px((track_width * ratio).round()))
                    .rounded(px(RADIUS_FULL))
                    .bg(bar_color),
            );

        let toggle_state = ui_state.clone();
        let toggle_mission_id = mission.id.clone();
        let chevron = if collapsed {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let mut header = div()
            .id(format!("swarm-overview-thread-toggle-{}", mission.id))
            .debug_selector({
                let id = mission.id.clone();
                move || format!("swarm-overview-thread-toggle-{id}")
            })
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .on_click(move |_, _, cx| {
                toggle_state.update(cx, |state, cx| {
                    if !state.collapsed_missions.remove(&toggle_mission_id) {
                        state.collapsed_missions.insert(toggle_mission_id.clone());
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
                            .child(mission.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(status_word),
                    ),
            );

        if can_cancel {
            header = header.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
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
                    ),
            );
        }

        header = header
            .when(total_count > 0, |row| {
                row.child(progress_bar).child(
                    div()
                        .flex_none()
                        .tabular_figures()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(format!("{done_count}/{total_count}")),
                )
            })
            .child(
                Icon::new(chevron)
                    .size(IconSize::Small)
                    .color(p.text.tertiary),
            );

        let mut card = div()
            .debug_selector(|| "swarm-overview-mission".to_owned())
            .flex()
            .flex_col()
            .rounded(px(RADIUS_MD))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .overflow_hidden()
            .child(header);

        if !collapsed {
            for task in &mission.tasks {
                card = card.child(overview_thread_task_row(frame, swarm, task, theme));
            }
        }

        card.into_any_element()
    }

    fn overview_thread_task_row(
        frame: &SwarmPanelFrame<'_>,
        swarm: &TeamSwarmState,
        task: &MissionTask,
        theme: &Theme,
    ) -> AnyElement {
        let p = theme.palette;
        let team = frame.team;
        let (assignee, shape, state) = assignee_visual(team, swarm, task);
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
            "Retry"
        };
        let task_session = resolve_task_session(swarm, task);
        let bringing_back = frame.bringing_back == Some(task.id.as_str());
        let shell_bb = frame.shell.clone();
        let task_id = task.id.clone();
        let team_id = team.id;
        let row_label = if task.role.trim().is_empty() {
            task.brief.clone()
        } else {
            format!("{} — {}", task.role, task.brief)
        };

        let pill = overview_worker_pill(
            format!("swarm-overview-thread-pill-{}", task.id),
            format!("swarm-overview-thread-pill-{}", task.id),
            assignee.clone(),
            shape,
            state,
            task_session.clone(),
            Some(row_label.clone()),
            &frame.on_view_session,
            theme,
        );

        let mut row = div()
            .id(format!("swarm-overview-thread-task-{}", task.id))
            .debug_selector({
                let id = task.id.clone();
                move || format!("swarm-overview-thread-task-{id}")
            })
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_3))
            .py(px(7.0))
            .border_t_1()
            .border_color(p.border.subtle)
            .child(task_status_icon(task.queue_state, theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(row_label.clone()),
            );

        if let Some(sid) = task_session {
            let on_view = frame.on_view_session.clone();
            row = row
                .cursor_pointer()
                .hover(move |s| s.bg(p.fill.hover_raised))
                .on_click(move |_, _, cx| {
                    on_view(sid.clone(), assignee.clone(), Some(row_label.clone()), cx);
                });
        }

        if retry_bring_back {
            row = row.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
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
                    ),
            );
        }

        row.child(pill).into_any_element()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::{SampleTeamsSource, TeamId, TeamsSource};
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
            truncated: false,
            is_swarm_board: false,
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
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                div()
                    .size_full()
                    .child(swarm_side_panel(frame, &theme, window, cx))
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

        // Switch to Overview tab -> verify summary card, Threads section, pill view session, and quick actions.
        probe.update(probe_cx, |state, cx| {
            state.tab = SwarmPanelTab::Overview;
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-panel-overview").is_some());
        assert!(probe_cx.debug_bounds("swarm-overview-summary").is_some());
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt1")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-threads-heading")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("swarm-overview-mission").is_some());
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-thread-task-mt1")
                .is_some()
        );

        // Clicking the compact worker pill opens View session.
        click(probe_cx, "swarm-overview-summary-pill-mt1");
        probe.read_with(probe_cx, |state, _| {
            assert_eq!(
                state.viewed,
                Some(("s-w1".to_owned(), "parser-worker".to_owned()))
            );
        });

        // Collapse and re-expand the top summary card.
        click(probe_cx, "swarm-overview-summary-toggle");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt1")
                .is_none()
        );
        click(probe_cx, "swarm-overview-summary-toggle");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt1")
                .is_some()
        );

        // Collapse and re-expand the thread group (click title region clear of Cancel button).
        let thread_toggle_bounds = probe_cx
            .debug_bounds("swarm-overview-thread-toggle-m1")
            .expect("thread toggle bounds");
        let thread_toggle_pt = gpui::point(
            thread_toggle_bounds.left() + px(24.0),
            thread_toggle_bounds.center().y,
        );
        probe_cx.simulate_mouse_down(thread_toggle_pt, MouseButton::Left, gpui::Modifiers::none());
        probe_cx.simulate_mouse_up(thread_toggle_pt, MouseButton::Left, gpui::Modifiers::none());
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-thread-task-mt1")
                .is_none()
        );
        probe_cx.simulate_mouse_down(thread_toggle_pt, MouseButton::Left, gpui::Modifiers::none());
        probe_cx.simulate_mouse_up(thread_toggle_pt, MouseButton::Left, gpui::Modifiers::none());
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-thread-task-mt1")
                .is_some()
        );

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

    #[gpui::test]
    fn overview_summary_paginates_more_than_six_tasks_with_show_more_toggle(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[]);
        let record = wire_team("t1", "Platform");
        let tasks: Vec<MissionTask> = (1..=8)
            .map(|idx| MissionTask {
                id: format!("mt-{idx}"),
                mission_id: "m1".into(),
                team_id: "t1".into(),
                task_id: None,
                bot_id: None,
                bot_name: Some("Mara".into()),
                worker_id: None,
                worker_name: Some(format!("worker-{idx}")),
                worker_character: Some(SwarmCharacter::Circle),
                session_id: Some(format!("s-{idx}")),
                role: format!("Role {idx}"),
                brief: format!("Task {idx}"),
                read_only: false,
                queue_state: if idx <= 6 {
                    MissionTaskQueueState::Done
                } else {
                    MissionTaskQueueState::Running
                },
                queue_position: idx,
                workspace_id: None,
                branch: None,
                bring_back: None,
                created_at_ms: idx,
                updated_at_ms: idx,
            })
            .collect();
        let swarm_state = TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: Vec::new(),
            monitor_state: MonitorState::Awake,
            missions: vec![TeamMission {
                id: "m1".into(),
                team_id: "t1".into(),
                room_message_id: None,
                title: "Tasks".into(),
                goal: "Complete wave".into(),
                status: MissionStatus::Active,
                coordinator_session_id: None,
                monitor_state: MonitorState::Awake,
                monitor_last_check_at_ms: None,
                tasks,
                workers: Vec::new(),
                created_at_ms: 1,
                updated_at_ms: 2,
                closed_at_ms: None,
            }],
            active_workers: Vec::new(),
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 2,
                queued_count: 0,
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

        struct OverviewProbe {
            shell: WeakEntity<Shell>,
        }
        impl gpui::Render for OverviewProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = *cx.theme();
                let team = self
                    .shell
                    .read_with(cx, |shell, _| {
                        shell.model().teams().team(TeamId(1)).cloned()
                    })
                    .ok()
                    .flatten()
                    .unwrap();
                let frame = SwarmPanelFrame {
                    team: &team,
                    tab: SwarmPanelTab::Overview,
                    board_lines: &[],
                    cancelling_mission: None,
                    bringing_back: None,
                    on_tab: Rc::new(|_, _| {}),
                    on_close: Rc::new(|_| {}),
                    on_view_session: Rc::new(|_, _, _, _| {}),
                    shell: self.shell.clone(),
                };
                div()
                    .size_full()
                    .child(swarm_side_panel(frame, &theme, window, cx))
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (_probe, probe_cx) = cx.add_window_view(|_, _| OverviewProbe { shell: shell_weak });
        draw(probe_cx);

        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt-6")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt-7")
                .is_none()
        );
        assert!(probe_cx.debug_bounds("swarm-overview-show-more").is_some());

        click(probe_cx, "swarm-overview-show-more");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt-7")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt-8")
                .is_some()
        );

        click(probe_cx, "swarm-overview-show-more");
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("swarm-overview-summary-row-mt-7")
                .is_none()
        );
    }

    #[gpui::test]
    fn board_message_cards_collapse_by_default_toggle_and_prune_stale_state(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[]);
        let record = wire_team("t1", "Platform");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        cx.run_until_parked();

        struct BoardProbe {
            shell: WeakEntity<Shell>,
            board_lines: Vec<RoomLine>,
            viewed: Option<(String, String)>,
        }
        impl gpui::Render for BoardProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = *cx.theme();
                let team = self
                    .shell
                    .read_with(cx, |shell, _| {
                        shell.model().teams().team(TeamId(1)).cloned()
                    })
                    .ok()
                    .flatten()
                    .unwrap();
                let lines: Vec<&RoomLine> = self.board_lines.iter().collect();
                let entity = cx.entity().downgrade();
                let frame = SwarmPanelFrame {
                    team: &team,
                    tab: SwarmPanelTab::Board,
                    board_lines: &lines,
                    cancelling_mission: None,
                    bringing_back: None,
                    on_tab: Rc::new(|_, _| {}),
                    on_close: Rc::new(|_| {}),
                    on_view_session: Rc::new(move |sid, speaker, _, cx| {
                        let _ = entity.update(cx, |state, _| {
                            state.viewed = Some((sid, speaker));
                        });
                    }),
                    shell: self.shell.clone(),
                };
                div()
                    .size_full()
                    .child(swarm_side_panel(frame, &theme, window, cx))
            }
        }

        let initial_line = sample_line(
            "msg-1",
            Speaker::Swarm {
                kind: SwarmSenderKind::Worker,
                sender_id: Some("w1".into()),
                name: "parser-worker".into(),
                character: TeamCharacter::Circle,
            },
            "First preview line [done]\nFull details line only shown when expanded.",
            Some("s-w1"),
        );

        let shell_weak = rig.shell.downgrade();
        let (probe, probe_cx) = cx.add_window_view(|_, _| BoardProbe {
            shell: shell_weak,
            board_lines: vec![initial_line.clone()],
            viewed: None,
        });
        draw(probe_cx);

        // Collapsed by default: preview and ChevronDown render, body is hidden, View session works.
        assert!(probe_cx.debug_bounds("swarm-board-preview-msg-1").is_some());
        assert!(
            probe_cx
                .debug_bounds("swarm-board-chevron-down-msg-1")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("swarm-board-body-msg-1").is_none());
        click(probe_cx, "button:swarm-board-view-session-msg-1");
        probe.read_with(probe_cx, |state, _| {
            assert_eq!(
                state.viewed,
                Some(("s-w1".to_owned(), "parser-worker".to_owned()))
            );
        });
        // Clicking View session did not expand the card.
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-board-body-msg-1").is_none());

        // Click to expand: full body and ChevronUp render, preview hides.
        click(probe_cx, "swarm-board-toggle-msg-1");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-board-body-msg-1").is_some());
        assert!(
            probe_cx
                .debug_bounds("swarm-board-chevron-up-msg-1")
                .is_some()
        );
        assert!(probe_cx.debug_bounds("swarm-board-preview-msg-1").is_none());

        // Click again to collapse.
        click(probe_cx, "swarm-board-toggle-msg-1");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-board-body-msg-1").is_none());
        assert!(probe_cx.debug_bounds("swarm-board-preview-msg-1").is_some());

        // Re-expand, remove msg-1 to prune stale state, then re-add msg-1 -> starts collapsed again.
        click(probe_cx, "swarm-board-toggle-msg-1");
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-board-body-msg-1").is_some());

        probe.update(probe_cx, |state, cx| {
            state.board_lines.clear();
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-panel-board-empty").is_some());

        probe.update(probe_cx, |state, cx| {
            state.board_lines.push(initial_line);
            cx.notify();
        });
        draw(probe_cx);
        assert!(probe_cx.debug_bounds("swarm-board-body-msg-1").is_none());
        assert!(probe_cx.debug_bounds("swarm-board-preview-msg-1").is_some());
    }
}
