//! Collapsible Active Work Groups header/panel for the Conference Room Swarm Board.

use super::conference::RoomFrame;
use super::{
    bot_character_state, coordinator_character_state, monitor_character_state, swarm_shape,
    swarm_worker_character_state, team_shape,
};
use crate::model::teams::{BotId, Team, TeamId};
use gpui::{
    AnyElement, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement,
    Styled, WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::teams::{
    BringBackStatus, MissionStatus, MissionTask, MissionTaskQueueState, MonitorState, SwarmWorker,
    SwarmWorkerStatus, SystemRoleKind, TeamMission, TeamSwarmState,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark};
use massorca_ui::tokens::{
    RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_5, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{Icon, IconName, IconSize, TextStyled, Theme};

/// Renders the collapsible Active Work Groups header and expanded details when Swarm Mode is available.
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
    let monitor_shape = swarm_shape(monitor_role.map_or(
        massorca_protocol::methods::teams::SwarmCharacter::Diamond,
        |r| r.character,
    ));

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
        panel = panel.child(expanded_body(frame, swarm, theme));
    }

    panel.into_any_element()
}

fn expanded_body(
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

    // System roles strip (kept separate from permanent user bots).
    let coord_role = team.system_role(SystemRoleKind::Coordinator);
    let monitor_role = team.system_role(SystemRoleKind::Monitor);
    let system_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_3))
        .debug_selector(|| "room-system-roles".to_owned())
        .child(role_chip(
            "Coordinator",
            swarm_shape(coord_role.map_or(
                massorca_protocol::methods::teams::SwarmCharacter::Triangle,
                |r| r.character,
            )),
            coordinator_character_state(team),
            coord_role.map_or("claude", |r| r.kind.as_str()),
            coord_role.and_then(|r| r.model.as_deref()),
            theme,
        ))
        .child(role_chip(
            "Monitor",
            swarm_shape(monitor_role.map_or(
                massorca_protocol::methods::teams::SwarmCharacter::Diamond,
                |r| r.character,
            )),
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
            body = body.child(mission_card(frame, swarm, mission, theme));
        }
    }

    let workers: Vec<&SwarmWorker> = swarm
        .active_workers
        .iter()
        .filter(|w| !matches!(w.status, SwarmWorkerStatus::Archived))
        .collect();
    if !workers.is_empty() {
        body = body.child(ephemeral_workers_strip(team, &workers, theme));
    }

    body
}

fn role_chip(
    name: &'static str,
    shape: massorca_ui::components::team_character::TeamShape,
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

fn mission_card(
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
        card = card.child(mission_task_row(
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

fn mission_task_row(
    team: &Team,
    swarm: &TeamSwarmState,
    task: &MissionTask,
    bringing_back: bool,
    shell: &WeakEntity<super::super::Shell>,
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
) -> (
    String,
    massorca_ui::components::team_character::TeamShape,
    CharacterState,
) {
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
    let fallback_bot: Option<BotId> = None;
    let _ = fallback_bot;
    (
        "Queued".to_owned(),
        team_shape(team.character),
        CharacterState::Waiting,
    )
}

fn ephemeral_workers_strip(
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
