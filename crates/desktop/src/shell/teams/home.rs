//! The Bot teams page (screens 4.5): minimalist team cards with Team Coordinator character,
//! edit pencil, user bots row + `+` button, and live status footer, plus "New team".

use super::super::Shell;
use super::super::change;
use super::{bot_character_state, team_character_state, team_shape};
use crate::model::shell::HostReach;
use crate::model::shell_state::ShellModel;
use crate::model::teams::{Column, Team, TeamError, TeamPage, TeamsState, swarm_to_team_character};
use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    StatefulInteractiveElement, Styled, WeakEntity, div, px,
};
use massorca_protocol::methods::teams::SystemRoleKind;
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::team_character::TeamCharacterMark;
use massorca_ui::components::tooltip::{Tooltip, tooltip_view};
use massorca_ui::style::Surface;
use massorca_ui::theme::box_shadows;
use massorca_ui::tokens::{
    RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_6, TYPE_BODY_SM, TYPE_CAPTION,
    TYPE_HEADING, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// A team card is this wide; the cards wrap into as many columns as the width allows.
const CARD_WIDTH: f32 = 280.0;
/// Large Team Coordinator character size on each card (~44-48 px).
const COORDINATOR_CHAR_SIZE: f32 = 46.0;
/// Inline user bot character size on each card.
const BOT_CHAR_SIZE: f32 = 22.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardLiveStatus {
    Idle,
    Running,
    Waiting,
    Unreachable,
}

/// Computes the compact status state and label for a team card footer.
fn team_live_status(team: &Team) -> (CardLiveStatus, String) {
    if matches!(team.reach, HostReach::Unreachable { .. }) {
        return (CardLiveStatus::Unreachable, "Can't confirm now".to_owned());
    }
    let all_tasks = || {
        team.tasks
            .iter()
            .chain(team.projects.iter().flat_map(|p| p.tasks.iter()))
    };
    let running_cards = all_tasks()
        .filter(|task| task.column == Column::Running)
        .count();
    let swarm_running = team.swarm.as_ref().map_or(0, |swarm| {
        usize::try_from(swarm.queue.running_count).unwrap_or(0)
    });
    let running = running_cards.max(swarm_running);
    if running > 0 {
        return (CardLiveStatus::Running, format!("{running} running"));
    }
    let waiting = all_tasks()
        .filter(|task| task.column == Column::Waiting)
        .count();
    if waiting > 0 {
        return (CardLiveStatus::Waiting, "Waiting for you".to_owned());
    }
    (CardLiveStatus::Idle, "Nothing running".to_owned())
}

/// The Bot teams page: the mode's home in Bot Teams (P13). Its cards open each team.
pub(in crate::shell) fn bot_teams_home(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let state = model.teams();
    let connected = state.is_connected();
    let mut page = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_4))
        .p(px(SPACE_6))
        .w_full()
        .child(header(shell, connected, &theme));
    if !connected {
        page = page.child(Banner::new(
            "bot-teams-offline",
            BannerVariant::Warning,
            "Bot Teams is not connected. Nothing can be created until it is back.",
        ));
    }
    if state.teams().is_empty() {
        page = page.child(
            EmptyState::new("bot-teams-empty", "No teams yet")
                .explanation("A team gathers bots around one Conference room and one Board.")
                .action(new_team_button(shell, connected)),
        );
    } else {
        page = page.child(grid(state, shell, &theme));
    }
    page.into_any_element()
}

fn header(shell: &WeakEntity<Shell>, connected: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_style(TYPE_HEADING)
                .text_color(theme.palette.text.primary)
                .child("Bot teams"),
        )
        .child(new_team_button(shell, connected))
}

fn new_team_button(shell: &WeakEntity<Shell>, connected: bool) -> Button {
    let shell = shell.clone();
    Button::new("bot-teams-new-team", "New team")
        .variant(ButtonVariant::Primary)
        .leading_icon(IconName::Plus)
        .disabled(!connected)
        .on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_new_team(window, cx));
        })
}

fn grid(state: &TeamsState, shell: &WeakEntity<Shell>, theme: &Theme) -> impl IntoElement {
    let connected = state.is_connected();
    div()
        .flex()
        .flex_wrap()
        .gap(px(SPACE_4))
        .children(state.teams().iter().map(|team| {
            let removal = state.removal_notice(team.id);
            team_card(team, removal, shell, connected, theme)
        }))
}

/// Resolves a team's display character from its Coordinator role when present, falling back to `team.character`.
pub(super) fn team_character(team: &Team) -> massorca_protocol::methods::teams::TeamCharacter {
    team.system_role(SystemRoleKind::Coordinator)
        .map(|role| swarm_to_team_character(role.character))
        .filter(|character| *character != massorca_protocol::methods::teams::TeamCharacter::Unknown)
        .unwrap_or(team.character)
}

/// Minimalist team card:
/// - Entire card clickable -> opens Team (Conference Room)
/// - Top row: large Team Coordinator character (reacts to card hover) + Edit team pencil button
/// - Prominent Team name title
/// - Inline user bots row + compact `+` button -> opens Add bot
/// - Compact status dot + live status text footer
fn team_card(
    team: &Team,
    removal: Option<&str>,
    shell: &WeakEntity<Shell>,
    connected: bool,
    theme: &Theme,
) -> impl IntoElement {
    let id = team.id;
    let p = theme.palette;
    let fills = Surface::Raised.fills(theme);
    let card_group = format!("team-card-group-{}", id.0);

    let open_shell = shell.clone();
    let menu_shell = shell.clone();
    let edit_shell = shell.clone();
    let add_bot_shell = shell.clone();

    let edit_button = IconButton::new(format!("team-edit-{}", id.0), IconName::Pencil, "Edit team")
        .size(ButtonSize::Compact)
        .disabled(!connected)
        .disabled_reason(TeamError::Unavailable.message())
        .on_click(move |window, cx| {
            let _ = edit_shell.update(cx, |shell, cx| shell.open_team_edit(id, window, cx));
        });

    let team_character = team_character(team);
    let top_row = div()
        .flex()
        .items_start()
        .justify_between()
        .child(
            div()
                .relative()
                .debug_selector(move || format!("home-team-char-{}", id.0))
                .group_hover(card_group.clone(), |style| style.top(px(-2.0)))
                .child(
                    TeamCharacterMark::new(team_shape(team_character), team.name.clone())
                        .id(format!("home-team-char-{}", id.0))
                        .size(COORDINATOR_CHAR_SIZE)
                        .state(team_character_state(team)),
                ),
        )
        .child(
            div()
                .id(format!("team-edit-wrap-{}", id.0))
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(edit_button),
        );

    let title = div()
        .min_w_0()
        .truncate()
        .text_style(TYPE_TITLE_SM)
        .text_color(p.text.primary)
        .debug_selector(move || format!("team-card-title-{}", id.0))
        .child(team.name.clone());

    let add_bot_btn = IconButton::new(format!("team-add-bot-{}", id.0), IconName::Plus, "Add bot")
        .size(ButtonSize::Compact)
        .disabled(!connected)
        .disabled_reason(TeamError::Unavailable.message())
        .on_click(move |window, cx| {
            let _ = add_bot_shell.update(cx, |shell, cx| shell.open_add_bot(id, window, cx));
        });

    let bots_row = div()
        .id(format!("team-card-bots-{}", id.0))
        .debug_selector(move || format!("team-card-bots-{}", id.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1))
        .on_click(|_, _, cx| cx.stop_propagation())
        .children(team.bots.iter().map(|bot| {
            let bot_id = bot.id;
            let bot_shell = shell.clone();
            let tooltip_text = if bot.role.trim().is_empty() {
                bot.name.clone()
            } else {
                format!("{} — {}", bot.name, bot.role)
            };
            let mut slot = div()
                .id(format!("team-card-bot-{}-{}", id.0, bot_id.0))
                .debug_selector(move || format!("team-card-bot-{}-{}", id.0, bot_id.0))
                .role(Role::Button)
                .aria_label(tooltip_text.clone())
                .flex()
                .items_center()
                .justify_center()
                .p(px(2.0))
                .rounded(px(RADIUS_MD))
                .tooltip(tooltip_view(Tooltip::new(tooltip_text)))
                .child(
                    TeamCharacterMark::new(team_shape(bot.character), bot.name.clone())
                        .id(format!("home-team-bot-char-{}-{}", id.0, bot_id.0))
                        .size(BOT_CHAR_SIZE)
                        .state(bot_character_state(team, bot_id)),
                );
            if connected {
                slot = slot
                    .cursor_pointer()
                    .hover(move |style| style.bg(fills.hover))
                    .on_click(move |_, window, cx| {
                        let _ = bot_shell.update(cx, |shell, cx| {
                            shell.open_edit_bot(id, bot_id, window, cx);
                        });
                        cx.stop_propagation();
                    });
            }
            slot
        }))
        .child(add_bot_btn);

    let (live_state, status_text) = team_live_status(team);
    let dot_color = match live_state {
        CardLiveStatus::Running => p.agent.running,
        CardLiveStatus::Waiting => p.agent.waiting,
        CardLiveStatus::Unreachable => p.agent.unreachable,
        CardLiveStatus::Idle => p.agent.idle,
    };
    let status_footer = div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .debug_selector(move || format!("team-card-status-{}", id.0))
        .child(div().size(px(8.0)).rounded_full().bg(dot_color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.secondary)
                .child(status_text),
        );

    div().w(px(CARD_WIDTH)).child(
        div()
            .id(format!("team-card-{}", id.0))
            .debug_selector(move || format!("team-card-{}", id.0))
            .group(card_group)
            .role(Role::Button)
            .aria_label(team.name.clone())
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .p(px(SPACE_4))
            .rounded(px(RADIUS_LG))
            .border_1()
            .border_color(p.border.default)
            .bg(p.surface.raised)
            .shadow(box_shadows(theme.shadows.e1))
            .cursor_pointer()
            .hover(move |style| style.bg(fills.hover))
            .active(move |style| style.bg(fills.pressed))
            .on_click(move |_, _, cx| {
                change(&open_shell, cx, move |shell| {
                    shell.model.open_team_page(TeamPage::Conference(id));
                });
            })
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                if connected {
                    let _ = menu_shell.update(cx, |shell, cx| shell.open_team_menu(id, window, cx));
                    cx.stop_propagation();
                }
            })
            .child(top_row)
            .child(title)
            .child(bots_row)
            .child(status_footer)
            .children(removal.map(|text| danger_line(text, theme))),
    )
}

/// A notice in the danger colour, under the card's details.
fn danger_line(text: &str, theme: &Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.status.danger_fg)
        .child(text.to_owned())
}

pub(super) fn line(text: String, theme: &Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::navigation::Page;
    use crate::model::teams::{TeamId, TeamsSource};
    use crate::service::fixtures::{base_board_card, team as wire_team};
    use crate::service::{StoreUpdate, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use crate::shell::teams::dialogs::TeamDialog;
    use gpui::TestAppContext;
    use massorca_protocol::methods::tasks::Column as WireColumn;
    use massorca_protocol::methods::teams::{
        Board, BoardCard, BoardColumn, Bot as WireBot, TeamCharacter,
    };

    fn rich_team_record() -> crate::service::TeamRecord {
        let mut record = wire_team("t1", "Platform");
        record.team.character = TeamCharacter::Square;
        record.bots.push(WireBot {
            id: "b1".into(),
            team_id: "t1".into(),
            name: "Nora".into(),
            job: "Reviewer".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead: true,
            created_at_ms: 1,
            skills: Vec::new(),
            character: TeamCharacter::Hexagon,
        });
        record.bots.push(WireBot {
            id: "b2".into(),
            team_id: "t1".into(),
            name: "Gil".into(),
            job: "Builder".into(),
            kind: "codex".into(),
            model: None,
            effort: None,
            lead: false,
            created_at_ms: 2,
            skills: Vec::new(),
            character: TeamCharacter::Diamond,
        });
        record
    }

    fn running_card(id: &str) -> BoardCard {
        BoardCard {
            id: id.into(),
            title: format!("Task {id}"),
            bot_id: Some("b1".into()),
            ..base_board_card()
        }
    }

    #[gpui::test]
    fn minimalist_card_opens_team_edits_team_shows_user_bots_and_opens_add_bot(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![rich_team_record()]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            cx.notify();
        });
        draw(cx);

        // Card renders Coordinator char, title, user bot chars, + button, edit pencil, and live status.
        assert!(cx.debug_bounds("team-card-1").is_some());
        assert!(cx.debug_bounds("team-card-title-1").is_some());
        assert!(cx.debug_bounds("team-card-bots-1").is_some());
        assert!(cx.debug_bounds("team-card-bot-1-2").is_some());
        assert!(cx.debug_bounds("team-card-bot-1-3").is_some());
        assert!(cx.debug_bounds("icon-button:team-add-bot-1").is_some());
        assert!(cx.debug_bounds("icon-button:team-edit-1").is_some());
        assert!(cx.debug_bounds("team-card-status-1").is_some());
        assert!(
            cx.debug_bounds("button:team-open-1").is_none(),
            "redundant Open button must be removed"
        );

        // Clicking pencil opens Edit team without navigating away from Home.
        click(cx, "icon-button:team-edit-1");
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(shell.model().navigation().page, Page::Home);
            assert!(matches!(
                shell.team_dialog,
                Some(TeamDialog::Team(ref form)) if form.is_edit()
            ));
        });
        rig.shell
            .update(cx, |shell, cx| shell.close_team_dialog(cx));
        draw(cx);

        // Clicking compact `+` button opens Add bot directly without opening the team.
        click(cx, "icon-button:team-add-bot-1");
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(shell.model().navigation().page, Page::Home);
            assert!(matches!(
                shell.team_dialog,
                Some(TeamDialog::AddBot(ref form)) if !form.is_edit()
            ));
        });
        rig.shell
            .update(cx, |shell, cx| shell.close_team_dialog(cx));
        draw(cx);

        // Clicking a user bot character icon opens Edit bot directly.
        click(cx, "team-card-bot-1-2");
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(shell.model().navigation().page, Page::Home);
            assert!(matches!(
                shell.team_dialog,
                Some(TeamDialog::AddBot(ref form)) if form.is_edit()
            ));
        });
        rig.shell
            .update(cx, |shell, cx| shell.close_team_dialog(cx));
        draw(cx);

        // Clicking the card opens the Team (Conference Room).
        click(cx, "team-card-1");
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().navigation().page,
                Page::Team(TeamPage::Conference(TeamId(1)))
            );
        });
    }

    #[test]
    fn team_live_status_reports_idle_running_waiting_and_unreachable() {
        let mut team = crate::model::teams::SampleTeamsSource
            .teams()
            .team(TeamId(1))
            .unwrap()
            .clone();
        team.tasks.clear();
        team.projects.clear();
        team.swarm = None;
        team.reach = HostReach::Connected;
        assert_eq!(
            team_live_status(&team),
            (CardLiveStatus::Idle, "Nothing running".to_owned())
        );

        let mut waiting_task = crate::model::teams::Task {
            id: crate::model::teams::TaskId(1),
            title: "Wait".into(),
            column: Column::Waiting,
            bot: None,
            time: None,
            reach: HostReach::Connected,
            note: None,
            session_id: None,
            swarm: None,
        };
        team.tasks.push(waiting_task.clone());
        assert_eq!(
            team_live_status(&team),
            (CardLiveStatus::Waiting, "Waiting for you".to_owned())
        );

        waiting_task.column = Column::Running;
        team.tasks.push(waiting_task.clone());
        team.tasks.push(waiting_task);
        assert_eq!(
            team_live_status(&team),
            (CardLiveStatus::Running, "2 running".to_owned())
        );

        team.reach = HostReach::Unreachable { minutes: 3 };
        assert_eq!(
            team_live_status(&team),
            (CardLiveStatus::Unreachable, "Can't confirm now".to_owned())
        );

        // Board record helper smoke check for BoardCard columns.
        let mut record = rich_team_record();
        record.board = Board {
            columns: vec![BoardColumn {
                column: WireColumn::Running,
                cards: vec![running_card("c1"), running_card("c2")],
            }],
            ..crate::service::fixtures::base_board()
        };
        assert_eq!(record.board.columns[0].cards.len(), 2);
    }

    #[gpui::test]
    fn team_card_uses_coordinator_character_when_swarm_role_is_present(cx: &mut TestAppContext) {
        use crate::service::TeamSwarmRead;
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, TeamLaneQueue, TeamSwarmConfig, TeamSwarmState,
            TeamSystemRole,
        };

        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = rich_team_record();
        record.team.character = TeamCharacter::Square;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: vec![TeamSystemRole {
                        id: "t1:coordinator".into(),
                        team_id: "t1".into(),
                        role: SystemRoleKind::Coordinator,
                        character: SwarmCharacter::Blob,
                        kind: "claude".into(),
                        model: None,
                        effort: None,
                        enabled: true,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                    }],
                    monitor_state: MonitorState::Sleeping,
                    missions: Vec::new(),
                    active_workers: Vec::new(),
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            cx.notify();
        });
        rig.shell.read_with(cx, |shell, _| {
            let team = shell.model.teams().team(TeamId(1)).unwrap();
            assert_eq!(team.character, TeamCharacter::Square);
            assert_eq!(team_character(team), TeamCharacter::Blob);
        });
        draw(cx);
        assert!(cx.debug_bounds("home-team-char-1").is_some());
    }
}
