//! The Board (D-WS-30, screens 4.3): four columns of cards. Space picks a card up, the arrow keys move
//! it between columns and places, Space drops it and Escape puts it back. The Board changes only on
//! the drop, and a drop asks the service for the call its move makes (`board_move`).

use super::super::Shell;
use super::super::sidebar::row_focus;
use super::access::access_control;
use super::filters::board_filter_button;
use super::{swarm_worker_character_state, team_character_state, team_pill, team_shape};
use crate::model::shell::HostReach;
use crate::model::shell_state::ShellModel;
use crate::model::teams::{
    BoardMove, BoardOwner, CardView, Column, PickStep, ProjectFilter, TaskId, TeamError, TeamId,
    TeamPage, board_move,
};
use crate::service::{Refusal, ServiceHandle};
use gpui::{
    AnyElement, App, Context, FocusHandle, ParentElement, Styled, WeakEntity, Window, div,
    prelude::*, px,
};
use massorca_protocol::methods::tasks::Task;
use massorca_protocol::methods::teams::{BringBackStatus, MissionTaskQueueState, TeamCharacter};
use massorca_ui::components::agent_status::AgentState as GlyphState;
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::board_column::{BoardCard, BoardColumn};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::team_character::CharacterState;
use massorca_ui::tokens::{SPACE_3, SPACE_4, SPACE_5, TYPE_BODY_SM, TYPE_CAPTION, TYPE_TITLE_SM};
use massorca_ui::{ActiveTheme, TextStyled, Theme};
use std::future::Future;

/// The keys a picked card reads: Space, the arrows and Escape.
const PICK_KEYS: [&str; 6] = ["space", "left", "right", "up", "down", "escape"];

/// The height of the Board's header row, the rule under it included (bt-board `.head`, 56 px).
const HEADER_HEIGHT: f32 = 56.0;

/// The Board page of a team: its header, the team pill and the four columns (4.3).
pub(in crate::shell) fn board_page(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    owner: BoardOwner,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let state = model.teams();
    let (team, page) = match owner {
        BoardOwner::Team(team) => (team, TeamPage::Board(team)),
        BoardOwner::Project(team, project) => (team, TeamPage::Project(team, project)),
    };
    let team_data = state.team(team);
    let team_name = team_data.map_or("", |team| team.name.as_str());
    let character = team_data.map_or(TeamCharacter::Unknown, |team| team.character);
    let character_state = team_data.map_or(CharacterState::Idle, team_character_state);
    // One row holds the title, the team pill and the note, with the Filter button at the end and a
    // rule under them (bt-board `.head`).
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_3))
        .h(px(HEADER_HEIGHT))
        .px(px(SPACE_5))
        .border_b_1()
        .border_color(theme.palette.border.subtle)
        .debug_selector(|| "board-header".to_owned())
        .child(
            div()
                .text_style(TYPE_TITLE_SM)
                .text_color(theme.palette.text.primary)
                .child("Board"),
        )
        .child(team_pill(
            page,
            team_name,
            character,
            character_state,
            shell,
            window,
            cx,
        ))
        .children(team_data.map(|team| {
            access_control(
                team,
                state.access_notice(team.id),
                shell,
                state.is_connected(),
                &theme,
            )
        }))
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Tasks come from the Conference room"),
        )
        .children(team_data.and_then(|team| team.swarm.as_ref()).map(|swarm| {
            let label = if swarm.queue.queued_count > 0 {
                format!(
                    "{}/{} lanes · {} queued",
                    swarm.queue.running_count, swarm.queue.capacity, swarm.queue.queued_count
                )
            } else {
                format!(
                    "{}/{} lanes",
                    swarm.queue.running_count, swarm.queue.capacity
                )
            };
            div()
                .debug_selector(|| "board-swarm-lanes".to_owned())
                .child(Badge::tag(label).tone(if swarm.queue.running_count > 0 {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                }))
        }))
        .child(div().flex_1())
        .children(match owner {
            BoardOwner::Team(team) => Some(board_filter_button(
                team,
                state.board_filter(team) != ProjectFilter::All,
                shell,
            )),
            BoardOwner::Project(..) => None,
        });
    // The columns start 16 px under the header and run to the window edge, where they scroll.
    div()
        .flex()
        .flex_col()
        .size_full()
        .child(header)
        .children(state.notice().map(|notice| {
            div()
                .px(px(SPACE_5))
                .pt(px(SPACE_4))
                .child(note(notice.to_owned(), &theme))
        }))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .mt(px(SPACE_4))
                .debug_selector(|| "board-columns".to_owned())
                .child(board_columns(model, shell, owner, SPACE_5, window, cx)),
        )
        .into_any_element()
}

/// The four columns of a Board, each with its cards in order (4.3). The row scrolls sideways in a
/// ScrollArea; `inset` keeps the first and last column clear of the edges it scrolls to.
pub(in crate::shell) fn board_columns(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    owner: BoardOwner,
    inset: f32,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let Some(view) = model.teams().board_view(owner) else {
        return note("This Board is gone.", &theme).into_any_element();
    };
    let team = match owner {
        BoardOwner::Team(team) | BoardOwner::Project(team, _) => team,
    };
    let mut columns = div().flex().gap(px(SPACE_3)).h_full().px(px(inset));
    for column in view.columns {
        let mut built = BoardColumn::new(
            format!("board-column-{}", column.column.title()),
            column.column.title(),
        );
        for card in column.cards {
            let focus = row_focus(window, cx, format!("board-card-{}", card.id.0));
            built = built.card(board_card(team, &card, column.column, owner, shell, focus));
        }
        columns = columns.child(built);
    }
    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            ScrollArea::new("board-columns")
                .axis(ScrollAxis::Horizontal)
                .child(columns),
        )
        .into_any_element()
}

/// One card: its status glyph and word, the bot or ephemeral worker (or Unassigned), lane queue & bring-back
/// badges/actions, the time, and its key handler.
fn board_card(
    team: TeamId,
    card: &CardView,
    column: Column,
    owner: BoardOwner,
    shell: &WeakEntity<Shell>,
    focus: FocusHandle,
) -> BoardCard {
    let built = BoardCard::new(format!("task-{}", card.id.0), card.title.clone(), focus)
        .lifted(card.lifted);
    let mut built = match card.bot.as_deref() {
        Some(bot) => {
            let built = built.bot(bot);
            match card.bot_character {
                Some(character) => {
                    built.bot_character(team_shape(character), card_character_state(card, column))
                }
                None => built,
            }
        }
        None => match card.swarm.as_ref().and_then(|s| s.worker_name.as_deref()) {
            Some(worker_name) => {
                let mut built = built
                    .bot(worker_name.to_owned())
                    .badge("Ephemeral", BadgeTone::Info);
                if let Some(character) = card.swarm.as_ref().and_then(|s| s.worker_character) {
                    built = built
                        .bot_character(team_shape(character), card_character_state(card, column));
                }
                built
            }
            None => built.unassigned(),
        },
    };
    if let Some((state, word)) = status_of(column) {
        built = built.status(state, word);
    }
    if let Some(reason) = card.kind_unavailable {
        built = built.unavailable(reason);
    }
    if let Some(time) = &card.time {
        built = built.time(time.clone());
    }
    let mut fallback_note = None;
    if let Some(swarm) = &card.swarm {
        if column == Column::Open && swarm.queue_state == MissionTaskQueueState::Queued {
            let label = if swarm.queue_position > 0 {
                format!("Queued #{}", swarm.queue_position)
            } else {
                "Queued".to_owned()
            };
            built = built.badge(label, BadgeTone::Warning);
        }
        if let Some(bring_back) = &swarm.bring_back {
            match bring_back.status {
                BringBackStatus::Merged => {
                    built = built.badge("Merged", BadgeTone::Success);
                }
                BringBackStatus::Conflict => {
                    built = built.badge("Bring-back conflict", BadgeTone::Danger);
                    if card.note.is_none() && !bring_back.conflicts.is_empty() {
                        fallback_note =
                            Some(format!("Conflicts: {}", bring_back.conflicts.join(", ")));
                    }
                    let (bb_shell, mt_id) = (shell.clone(), swarm.mission_task_id.clone());
                    built = built.action(
                        format!("board-bring-back-{}", card.id.0),
                        "Retry bring back",
                        false,
                        move |_, cx| {
                            let _ = bb_shell.update(cx, |shell, cx| {
                                shell.bring_back_swarm_task(team, mt_id.clone(), cx);
                            });
                        },
                    );
                }
                BringBackStatus::Failed => {
                    built = built.badge("Bring-back deferred", BadgeTone::Warning);
                    let (bb_shell, mt_id) = (shell.clone(), swarm.mission_task_id.clone());
                    built = built.action(
                        format!("board-bring-back-{}", card.id.0),
                        "Retry bring back",
                        false,
                        move |_, cx| {
                            let _ = bb_shell.update(cx, |shell, cx| {
                                shell.bring_back_swarm_task(team, mt_id.clone(), cx);
                            });
                        },
                    );
                }
                BringBackStatus::Pending if column == Column::Done && swarm.branch.is_some() => {
                    built = built.badge("Bring-back pending", BadgeTone::Info);
                    let (bb_shell, mt_id) = (shell.clone(), swarm.mission_task_id.clone());
                    built = built.action(
                        format!("board-bring-back-{}", card.id.0),
                        "Bring back",
                        false,
                        move |_, cx| {
                            let _ = bb_shell.update(cx, |shell, cx| {
                                shell.bring_back_swarm_task(team, mt_id.clone(), cx);
                            });
                        },
                    );
                }
                _ => {}
            }
        }
    }
    if let Some(note) = card.note.as_ref().or(fallback_note.as_ref()) {
        built = built.note(note.clone());
    }
    if let HostReach::Unreachable { minutes } = card.reach {
        built = built.unreachable(format!("Last known state, {minutes} min ago"));
    }
    let (shell, task) = (shell.clone(), card.id);
    built.on_key_down(move |event, window, cx| {
        let key = event.keystroke.key.as_str();
        if !PICK_KEYS.contains(&key) {
            return;
        }
        let handled = shell
            .update(cx, |shell, cx| shell.board_key(owner, task, key, cx))
            .unwrap_or(false);
        if handled {
            window.prevent_default();
        }
    })
}

/// Character state for a Board card's assigned permanent bot or ephemeral worker.
fn card_character_state(card: &CardView, column: Column) -> CharacterState {
    if matches!(card.reach, HostReach::Unreachable { .. }) {
        return CharacterState::Unreachable;
    }
    if let Some(status) = card.swarm.as_ref().and_then(|s| s.worker_status) {
        return swarm_worker_character_state(status, card.reach);
    }
    if card
        .swarm
        .as_ref()
        .is_some_and(|s| s.queue_state == MissionTaskQueueState::Queued)
        && column == Column::Open
    {
        return CharacterState::Waiting;
    }
    match column {
        Column::Open => CharacterState::Idle,
        Column::Running => CharacterState::Working,
        Column::Waiting => CharacterState::Waiting,
        Column::Done => CharacterState::Done,
    }
}

/// The status a card shows in each column. Open cards are unassigned and show none.
fn status_of(column: Column) -> Option<(GlyphState, &'static str)> {
    match column {
        Column::Open => None,
        Column::Running => Some((GlyphState::Running, "Running")),
        Column::Waiting => Some((GlyphState::Waiting, "Waiting for you")),
        Column::Done => Some((GlyphState::Done, "Done")),
    }
}

fn note(text: impl Into<String>, theme: &Theme) -> impl IntoElement {
    let text: String = text.into();
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.tertiary)
        .child(text)
}

impl Shell {
    /// Sends the call a drop asks for: start, stop, finish or reopen. The card moves when the read that follows the
    /// service's answer lands; a refusal shows on the Board until the next pick.
    fn drop_live_pick(&mut self, service: ServiceHandle, cx: &mut Context<Self>) {
        let Some(pick) = self.model.teams_mut().take_pick() else {
            return;
        };
        let from = self
            .model
            .teams()
            .tasks(pick.board)
            .and_then(|tasks| tasks.iter().find(|task| task.id == pick.task))
            .map(|task| task.column);
        let key = self
            .store
            .read(cx)
            .state()
            .team_ids
            .key(pick.task.0)
            .map(str::to_owned);
        let call = from.map_or(BoardMove::Stay, |from| board_move(from, pick.column));
        match (call, key) {
            (BoardMove::Stay, _) => {}
            (BoardMove::Refused(reason), _) => {
                self.model.teams_mut().set_notice(Some(reason.to_owned()))
            }
            (_, None) => self
                .model
                .teams_mut()
                .set_notice(Some(TeamError::Missing.message().to_owned())),
            (BoardMove::Start, Some(task)) => {
                self.answer_drop(cx, async move { service.start_task(task).await });
            }
            (BoardMove::Stop, Some(task)) => {
                self.answer_drop(cx, async move { service.stop_task(task).await });
            }
            (BoardMove::Finish, Some(task)) => {
                self.answer_drop(cx, async move { service.finish_task(task).await });
            }
            (BoardMove::Reopen, Some(task)) => {
                self.answer_drop(cx, async move { service.reopen_task(task).await });
            }
        }
        cx.notify();
    }

    /// Waits for the service's answer to a drop; a refusal shows on the Board until the next pick.
    fn answer_drop(
        &mut self,
        cx: &mut Context<Self>,
        call: impl Future<Output = Result<Task, Refusal>> + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(refusal) = call.await {
                this.update(cx, |shell, cx| {
                    shell.model.teams_mut().set_notice(Some(refusal.message()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Handles one key for the Board: it starts, moves, drops or cancels a pick. Returns whether the
    /// key was used, so the others (Escape closing an overlay) keep working when no card is picked.
    pub(super) fn board_key(
        &mut self,
        owner: BoardOwner,
        task: TaskId,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == "space"
            && let Some(service) = self.service.clone()
            && self.model.teams().pick().is_some()
        {
            self.drop_live_pick(service, cx);
            return true;
        }
        let teams = self.model.teams_mut();
        let picked = teams.pick().is_some();
        let handled = match key {
            "space" if picked => teams.drop_pick().is_ok(),
            "space" => teams.pick_task(owner, task).is_ok(),
            "left" if picked => teams.step_pick(PickStep::Left),
            "right" if picked => teams.step_pick(PickStep::Right),
            "up" if picked => teams.step_pick(PickStep::Up),
            "down" if picked => teams.step_pick(PickStep::Down),
            "escape" if picked => {
                teams.cancel_pick();
                true
            }
            _ => false,
        };
        cx.notify();
        handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::SampleDataSource;
    use crate::model::teams::{SampleTeamsSource, TeamId, TeamPage};
    use gpui::{Entity, TestAppContext, VisualTestContext, size};
    use massorca_ui::{Appearance, Theme as UiTheme};

    fn shell(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(|cx| {
            UiTheme::set(Appearance::Dark, cx);
            crate::shell::bind_keys(cx);
        });
        cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        })
    }

    fn key(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &'static str) -> bool {
        shell.update(cx, |shell, cx| {
            shell.board_key(BoardOwner::Team(TeamId(1)), TaskId(1), name, cx)
        })
    }

    #[gpui::test]
    fn the_board_header_is_one_row_and_the_columns_start_where_bt_board_puts_them(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = shell(cx);
        cx.simulate_resize(size(px(1440.), px(900.)));
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let canvas = cx.debug_bounds("canvas").expect("the canvas is drawn");
        let header = cx
            .debug_bounds("board-header")
            .expect("the header is drawn");
        let columns = cx
            .debug_bounds("board-columns")
            .expect("the columns are drawn");
        // bt-board: the canvas starts under the 36 px title bar, the header is 56 px and the
        // columns start 16 px below it, so the first column sits at y 108 at 1440 by 900.
        assert_eq!(header.origin.y, canvas.origin.y);
        assert_eq!(header.size.height, px(56.));
        assert_eq!(columns.origin.y, px(108.));
    }

    #[gpui::test]
    fn the_team_pill_draws_the_team_character(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("team-character").is_some(),
            "the team pill draws the team's character, not the users icon"
        );
    }

    #[gpui::test]
    fn the_team_board_moves_a_card_with_the_keys_and_drops_it(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(!key(&shell, cx, "right"), "no card is picked up yet");
        assert!(key(&shell, cx, "space"), "Space picks the first card up");
        assert!(key(&shell, cx, "right"));
        assert!(key(&shell, cx, "space"), "Space drops it in Running");
        shell.read_with(cx, |shell, _| {
            let task = shell.model().teams().team(TeamId(1)).unwrap().tasks[0].clone();
            assert_eq!(task.column, Column::Running);
            assert!(shell.model().teams().pick().is_none());
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn escape_puts_a_picked_card_back_and_leaves_the_board_as_it_was(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        assert!(key(&shell, cx, "space"));
        assert!(key(&shell, cx, "right"));
        assert!(key(&shell, cx, "escape"));
        shell.read_with(cx, |shell, _| {
            let task = shell.model().teams().team(TeamId(1)).unwrap().tasks[0].clone();
            assert_eq!(task.column, Column::Open);
        });
    }

    #[gpui::test]
    fn an_open_task_with_no_bot_shows_the_unassigned_chip(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("board-card-unassigned").is_some(),
            "the open task has no bot, so its card shows the Unassigned chip"
        );
        assert!(
            cx.debug_bounds("board-card-bot").is_some(),
            "a card with a bot still names it"
        );
    }

    #[gpui::test]
    fn board_syncs_swarm_queued_and_conflict_bring_back_cards(cx: &mut TestAppContext) {
        use crate::service::fixtures::team;
        use crate::service::{Command, StoreUpdate, SwarmCommand, TeamSwarmRead, TeamsRead};
        use crate::shell::service_tests::{click, draw, rig};
        use massorca_protocol::methods::tasks::{CardState, Column as WireColumn, TaskOrigin};
        use massorca_protocol::methods::teams::{
            Board, BoardCard as WireBoardCard, BoardColumn as WireBoardColumn, BringBackReport,
            BringBackStatus, MissionStatus, MissionTask, MissionTaskQueueState, MonitorState,
            SwarmCharacter, SwarmWorker, SwarmWorkerStatus, TeamLaneQueue, TeamMission,
            TeamSwarmConfig, TeamSwarmState,
        };

        let (mut rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        record.board = Board {
            team_id: "t1".into(),
            project_id: None,
            columns: vec![
                WireBoardColumn {
                    column: WireColumn::Open,
                    cards: vec![WireBoardCard {
                        id: "k1".into(),
                        title: "Queued subtask".into(),
                        bot: None,
                        bot_id: None,
                        state: CardState::NotStarted,
                        last_known: false,
                        error: None,
                        error_code: None,
                        workspace_id: None,
                        branch: Some("swarm/parser".into()),
                        at_ms: 1,
                    }],
                },
                WireBoardColumn {
                    column: WireColumn::Done,
                    cards: vec![WireBoardCard {
                        id: "k2".into(),
                        title: "Conflicted subtask".into(),
                        bot: None,
                        bot_id: None,
                        state: CardState::Done,
                        last_known: false,
                        error: None,
                        error_code: None,
                        workspace_id: None,
                        branch: Some("swarm/writer".into()),
                        at_ms: 2,
                    }],
                },
            ],
        };
        let _ = (TaskOrigin::Room,);
        let worker_q = SwarmWorker {
            id: "w1".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "parser-worker".into(),
            role: "Parser".into(),
            brief: "Parse".into(),
            character: SwarmCharacter::Circle,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: SwarmWorkerStatus::Queued,
            task_id: Some("k1".into()),
            session_id: None,
            workspace_id: None,
            branch: Some("swarm/parser".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
        };
        let mt_q = MissionTask {
            id: "mt1".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k1".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w1".into()),
            worker_name: Some("parser-worker".into()),
            worker_character: Some(SwarmCharacter::Circle),
            role: "Parser".into(),
            brief: "Parse".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Queued,
            queue_position: 1,
            workspace_id: None,
            branch: Some("swarm/parser".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        let mt_c = MissionTask {
            id: "mt2".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k2".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w2".into()),
            worker_name: Some("writer-worker".into()),
            worker_character: Some(SwarmCharacter::Diamond),
            role: "Writer".into(),
            brief: "Write".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 2,
            workspace_id: None,
            branch: Some("swarm/writer".into()),
            bring_back: Some(BringBackReport {
                status: BringBackStatus::Conflict,
                commit: None,
                conflicts: vec!["src/lib.rs".into()],
            }),
            created_at_ms: 2,
            updated_at_ms: 2,
        };
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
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
                    system_roles: Vec::new(),
                    monitor_state: MonitorState::Awake,
                    missions: vec![TeamMission {
                        id: "m1".into(),
                        team_id: "t1".into(),
                        room_message_id: None,
                        title: "Ship".into(),
                        goal: "Ship".into(),
                        status: MissionStatus::Active,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Awake,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt_q.clone(), mt_c],
                        workers: vec![worker_q.clone()],
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        closed_at_ms: None,
                    }],
                    active_workers: vec![worker_q],
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 1,
                        running: Vec::new(),
                        queued: vec![mt_q],
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        assert!(cx.debug_bounds("board-swarm-lanes").is_some());
        assert!(
            cx.debug_bounds("board-card-unassigned").is_none(),
            "ephemeral worker replaces Unassigned chip"
        );
        assert!(cx.debug_bounds("board-card-bot").is_some());
        assert!(cx.debug_bounds("board-card-badge").is_some());
        assert!(cx.debug_bounds("board-card-action").is_some());

        // Task k2 gets numeric id 2 in TeamIds after k1 (task 1 -> t1, k1 -> 2, k2 -> 3);
        // find its button id dynamically from the rendered view's action.
        let task_k2_id = rig.shell.read_with(cx, |shell, _| {
            shell
                .model()
                .teams()
                .team(TeamId(1))
                .expect("team")
                .tasks
                .iter()
                .find(|t| t.title == "Conflicted subtask")
                .expect("conflicted task")
                .id
                .0
        });
        let button_selector: &'static str =
            Box::leak(format!("button:board-bring-back-{task_k2_id}").into_boxed_str());
        click(cx, button_selector);
        let bring_back = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Swarm(SwarmCommand::BringBack { team, params, .. }) => {
                Some((team, params.mission_task))
            }
            _ => None,
        });
        assert_eq!(bring_back, Some(("t1".into(), "mt2".into())));
    }
}
