//! The Board (D-WS-30, screens 4.3): four columns of cards. Space picks a card up, the arrow keys move
//! it between columns and places, Space drops it and Escape puts it back. The Board changes only on
//! the drop, and a drop asks the service for the call its move makes (`board_move`).

use super::super::Shell;
use super::super::sidebar::row_focus;
use super::access::access_control;
use super::filters::board_filter_button;
use super::home::team_character;
use super::{swarm_worker_character_state, team_character_state, team_pill, team_shape};
use crate::model::shell::HostReach;
use crate::model::shell_state::ShellModel;
use crate::model::teams::{
    BoardMove, BoardOwner, CardView, Column, PickStep, ProjectFilter, TaskId, TeamError, TeamId,
    TeamPage, TeamsState, board_move,
};
use crate::service::{Refusal, ServiceHandle, StoreState};
use crate::store::ServiceStore;
use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, App, BoxShadow, Context, FocusHandle, Global, Hsla,
    MouseButton, ParentElement, Role, ScrollHandle, SharedString, Styled, Subscription, WeakEntity,
    Window, div, point, prelude::*, px,
};
use massorca_protocol::methods::agents::{ActivityState, AgentPromptParams, AgentSession, Outcome};
use massorca_protocol::methods::chat::{
    ApprovalDecision, ApprovalScope, ApprovalState, ChatApprovalAnswerParams, ChatItemBody,
    DiffStatus, MessageState, NoticeLevel, PlanStatus, RunType, SubagentStatus, ToolStatus,
};
use massorca_protocol::methods::tasks::{CardState, Task};
use massorca_protocol::methods::team_room::{RoomAuthor, TeamRoomPostParams};
use massorca_protocol::methods::teams::{BringBackStatus, MissionTaskQueueState, TeamCharacter};
use massorca_protocol::methods::terminals::{ExitReason, TerminalState};
use massorca_ui::components::agent_status::AgentState as GlyphState;
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::board_column::{BoardCard, BoardColumn, EMPTY_COLUMN_TEXT};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::team_character::CharacterState;
use massorca_ui::components::text_field::TextField;
use massorca_ui::icon::IconName;
use massorca_ui::tokens::{
    LAYOUT_BOARD_COLUMN_WIDTH, RADIUS_LG, RADIUS_MD, SIZE_CONTROL_COMFORTABLE, SPACE_1, SPACE_2,
    SPACE_3, SPACE_4, SPACE_5, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO,
    TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, TextStyled, Theme};
use std::future::Future;
use std::time::Duration;

/// The keys a picked card reads: Space, the arrows and Escape.
const PICK_KEYS: [&str; 6] = ["space", "left", "right", "up", "down", "escape"];

/// The height of the Board's header row, the rule under it included (bt-board `.head`, 56 px).
const HEADER_HEIGHT: f32 = 56.0;

struct BoardStoreHandle(WeakEntity<ServiceStore>);
impl Global for BoardStoreHandle {}

struct BoardHighlightGuard {
    _sub: Option<Subscription>,
}

struct BoardHighlightNav {
    last_target: Option<String>,
    horiz_scroll: ScrollHandle,
    col_scrolls: [ScrollHandle; 4],
}

fn matches_highlighted_task(
    highlighted: Option<&str>,
    card_id: TaskId,
    team_ids: Option<&crate::service::TeamIds>,
) -> bool {
    let Some(target) = highlighted else {
        return false;
    };
    if let Some(ids) = team_ids {
        if let Some(mapped) = ids.get(target) {
            return mapped == card_id.0;
        }
        if ids.key(card_id.0).is_some() {
            return false;
        }
    }
    card_id.0.to_string() == target
}

fn scroll_column_into_view(horiz_scroll: &ScrollHandle, inset: f32, col_idx: usize) {
    let viewport_w = f32::from(horiz_scroll.bounds().size.width);
    let max_x = f32::from(horiz_scroll.max_offset().x);
    if viewport_w <= 0.0 || max_x <= 0.0 {
        return;
    }
    let col_left = inset + (col_idx as f32) * (LAYOUT_BOARD_COLUMN_WIDTH + SPACE_3);
    let col_right = col_left + LAYOUT_BOARD_COLUMN_WIDTH;
    let current_x = -f32::from(horiz_scroll.offset().x);
    if col_left < current_x + inset {
        let target_x = (col_left - inset).clamp(0.0, max_x);
        horiz_scroll.set_offset(point(px(-target_x), horiz_scroll.offset().y));
    } else if col_right > current_x + viewport_w - inset {
        let target_x = (col_right + inset - viewport_w).clamp(0.0, max_x);
        horiz_scroll.set_offset(point(px(-target_x), horiz_scroll.offset().y));
    }
}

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
    let character = team_data.map_or(TeamCharacter::Unknown, team_character);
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
    let p = &theme.palette;
    let teams_state = model.teams();
    let Some(view) = teams_state.board_view(owner) else {
        return note("This Board is gone.", &theme).into_any_element();
    };
    let team = match owner {
        BoardOwner::Team(team) | BoardOwner::Project(team, _) => team,
    };
    let selected_task = teams_state.selected_board_task(owner);
    let highlighted_task = teams_state.highlighted_task().map(str::to_owned);
    let reduce_motion = cx.reduce_motion();

    let observer_shell = shell.clone();
    let _guard =
        window.use_keyed_state(SharedString::from("board-highlight-guard"), cx, |_, cx| {
            let sub = observer_shell.upgrade().map(|entity| {
                cx.observe(&entity, |_, shell, cx| {
                    shell.update(cx, |shell, _| {
                        let on_board = matches!(
                            shell.model.canvas(),
                            crate::model::canvas::Canvas::Team(page) if page.is_board()
                        );
                        if !on_board && shell.model.teams().highlighted_task().is_some() {
                            shell.model.teams_mut().clear_highlighted_task();
                        }
                    });
                })
            });
            BoardHighlightGuard { _sub: sub }
        });

    let nav = window.use_keyed_state(SharedString::from("board-highlight-nav"), cx, |_, _| {
        BoardHighlightNav {
            last_target: None,
            horiz_scroll: ScrollHandle::new(),
            col_scrolls: std::array::from_fn(|_| ScrollHandle::new()),
        }
    });
    let (last_target, horiz_scroll, col_scrolls) = {
        let nav_state = nav.read(cx);
        (
            nav_state.last_target.clone(),
            nav_state.horiz_scroll.clone(),
            nav_state.col_scrolls.clone(),
        )
    };

    let store_handle = cx
        .try_global::<BoardStoreHandle>()
        .and_then(|handle| handle.0.upgrade());
    let highlighted_card_id = highlighted_task.as_deref().and_then(|target| {
        let store_state = store_handle.as_ref().map(|store| store.read(cx).state());
        let team_ids = store_state.map(|s| &s.team_ids);
        view.columns
            .iter()
            .flat_map(|col| col.cards.iter())
            .find(|card| matches_highlighted_task(Some(target), card.id, team_ids))
            .map(|card| card.id)
    });
    let mut matched_target: Option<(usize, usize, FocusHandle)> = None;

    let col_count = view.columns.len();
    let total_width = 2.0 * inset
        + (col_count as f32) * LAYOUT_BOARD_COLUMN_WIDTH
        + (col_count.saturating_sub(1) as f32) * SPACE_3;
    let mut columns = div()
        .flex()
        .gap(px(SPACE_3))
        .w(px(total_width))
        .h_full()
        .px(px(inset));
    for (col_idx, column) in view.columns.into_iter().enumerate() {
        let count = column.cards.len();
        let title = column.column.title();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(SIZE_CONTROL_COMFORTABLE))
            .px(px(SPACE_1))
            .child(
                div()
                    .text_style(TYPE_TITLE_SM)
                    .text_color(p.text.primary)
                    .child(title),
            )
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(count.to_string()),
            );
        let mut cards_col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(header);
        if column.cards.is_empty() {
            cards_col = cards_col.child(
                div()
                    .debug_selector(|| "board-empty".into())
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py(px(SPACE_2))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child(EMPTY_COLUMN_TEXT),
            );
        } else {
            let mut cards_scroll = ScrollArea::new(format!("board-column-scroll-{title}"))
                .axis(ScrollAxis::Vertical)
                .focusable(false)
                .handle(col_scrolls[col_idx].clone());
            for (card_idx, card) in column.cards.into_iter().enumerate() {
                let focus = row_focus(window, cx, format!("board-card-{}", card.id.0));
                let card_id = card.id;
                let is_selected = selected_task == Some(card_id);
                let is_highlighted = highlighted_card_id == Some(card_id);
                if is_highlighted {
                    matched_target = Some((col_idx, card_idx, focus.clone()));
                }
                let click_shell = shell.clone();
                let built = board_card(team, &card, column.column, owner, shell, focus);
                let select_el = div()
                    .id(format!("board-card-select-{}", card.id.0))
                    .debug_selector(|| "board-card-select".to_owned())
                    .cursor_pointer()
                    .rounded(px(RADIUS_LG))
                    .when(is_selected, |el| el.border_2().border_color(p.border.focus))
                    .on_click(move |_, _, cx| {
                        let _ = click_shell.update(cx, |shell, cx| {
                            shell.select_board_task(owner, card_id, cx);
                        });
                    })
                    .child(built);
                let card_el = if is_highlighted {
                    let accent: Hsla = p.accent.r#default.into();
                    let highlight_wrap = div()
                        .id(format!("board-card-highlight-{}", card.id.0))
                        .debug_selector(|| "board-card-highlighted".to_owned())
                        .rounded(px(RADIUS_LG))
                        .border_2()
                        .border_color(accent)
                        .child(select_el);
                    if reduce_motion {
                        let mut halo = accent;
                        halo.a *= 0.35;
                        highlight_wrap
                            .shadow(vec![BoxShadow {
                                color: halo,
                                offset: point(px(0.), px(0.)),
                                blur_radius: px(10.),
                                spread_radius: px(3.),
                                inset: false,
                            }])
                            .into_any_element()
                    } else {
                        highlight_wrap
                            .with_animation(
                                format!("board-card-pulse-{}", card.id.0),
                                Animation::new(Duration::from_millis(1200)).repeat(),
                                move |el, delta| {
                                    let wave = 1.0 - (2.0 * delta - 1.0).abs();
                                    let mut border = accent;
                                    border.a *= 0.6 + 0.4 * wave;
                                    let mut halo = accent;
                                    halo.a *= 0.18 + 0.32 * wave;
                                    el.border_color(border).shadow(vec![BoxShadow {
                                        color: halo,
                                        offset: point(px(0.), px(0.)),
                                        blur_radius: px(6.0 + 6.0 * wave),
                                        spread_radius: px(1.0 + 3.0 * wave),
                                        inset: false,
                                    }])
                                },
                            )
                            .into_any_element()
                    }
                } else {
                    select_el.into_any_element()
                };
                cards_scroll = cards_scroll.child(
                    div()
                        .when(card_idx > 0, |el| el.pt(px(SPACE_2)))
                        .child(card_el),
                );
            }
            cards_col = cards_col.child(div().flex_1().min_h_0().child(cards_scroll));
        }
        columns = columns.child(
            div()
                .id(format!("board-column-{title}"))
                .role(Role::List)
                .aria_label(BoardColumn::accessible_name(title, count))
                .debug_selector(|| "board-column".into())
                .flex()
                .flex_col()
                .flex_none()
                .w(px(LAYOUT_BOARD_COLUMN_WIDTH))
                .h_full()
                .p(px(SPACE_2))
                .gap(px(SPACE_2))
                .rounded(px(RADIUS_LG))
                .bg(p.surface.sunken)
                .child(cards_col),
        );
    }

    if let (Some(target), Some((col_idx, card_idx, card_focus))) =
        (highlighted_task.as_deref(), matched_target)
    {
        if last_target.as_deref() != Some(target) {
            let target_owned = target.to_owned();
            nav.update(cx, |nav_state, _| {
                nav_state.last_target = Some(target_owned);
            });
            scroll_column_into_view(&horiz_scroll, inset, col_idx);
            col_scrolls[col_idx].scroll_to_item(card_idx);
            let next_horiz = horiz_scroll.clone();
            let next_col = col_scrolls[col_idx].clone();
            window.on_next_frame(move |window, cx| {
                scroll_column_into_view(&next_horiz, inset, col_idx);
                next_col.scroll_to_item(card_idx);
                window.focus(&card_focus, cx);
                window.refresh();
            });
        }
    } else if highlighted_task.is_none() && last_target.is_some() {
        nav.update(cx, |nav_state, _| {
            nav_state.last_target = None;
        });
    }

    let detail = selected_task.and_then(|task_id| {
        let store_state = store_handle.as_ref().map(|store| store.read(cx).state());
        build_task_detail(teams_state, store_state, owner, task_id)
    });
    let detail_panel = detail.map(|detail| {
        board_task_detail_panel(detail, team, shell, teams_state.is_connected(), window, cx)
    });

    let clear_shell = shell.clone();
    div()
        .flex()
        .flex_1()
        .size_full()
        .min_h_0()
        .gap(px(SPACE_4))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = clear_shell.update(cx, |shell, cx| {
                if shell.model.teams().highlighted_task().is_some() {
                    shell.model.teams_mut().clear_highlighted_task();
                    cx.notify();
                }
            });
        })
        .child(
            div().flex_1().min_w_0().min_h_0().child(
                ScrollArea::new("board-columns")
                    .axis(ScrollAxis::Horizontal)
                    .handle(horiz_scroll)
                    .child(columns),
            ),
        )
        .children(detail_panel)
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
    if let (Some(initial), Some(current)) = (
        card.initial_bot.as_deref(),
        card.bot
            .as_deref()
            .or_else(|| card.swarm.as_ref().and_then(|s| s.worker_name.as_deref())),
    ) {
        built = built.badge(format!("{initial} → {current}"), BadgeTone::Neutral);
    }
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
        if key == "enter" {
            let opened = shell
                .update(cx, |shell, cx| {
                    if shell.model.teams().pick().is_none() {
                        shell.select_board_task(owner, task, cx);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if opened {
                window.prevent_default();
                return;
            }
        }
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

struct PendingApprovalView {
    request_id: String,
    seq: u64,
    tool: String,
    input_summary: String,
    can_always: bool,
}

struct DetailRoomUpdate {
    speaker: String,
    text: String,
}

struct DetailSessionState {
    execution: &'static str,
    live: bool,
    activity: Option<String>,
    kind: String,
    model: Option<String>,
    notes: Vec<String>,
}

struct DetailTranscriptEntry {
    label: String,
    body: String,
    is_user: bool,
}

struct TaskDetailView {
    task: crate::model::teams::Task,
    team_key: Option<String>,
    task_key: Option<String>,
    assignee: Option<String>,
    initial_bot: Option<String>,
    mention_handle: Option<String>,
    state_label: &'static str,
    state_tone: BadgeTone,
    branch: Option<String>,
    error: Option<String>,
    error_code: Option<String>,
    session_id: Option<String>,
    session_live: bool,
    session_state: Option<DetailSessionState>,
    exit_summary: Option<String>,
    pending_approval: Option<PendingApprovalView>,
    last_notice: Option<String>,
    last_bot_message: Option<String>,
    transcript_entries: Vec<DetailTranscriptEntry>,
    room_updates: Vec<DetailRoomUpdate>,
}

#[derive(Clone, Copy)]
enum BoardTaskAction {
    Stop,
    Finish,
}

fn build_task_detail(
    teams: &TeamsState,
    store: Option<&StoreState>,
    owner: BoardOwner,
    task_id: TaskId,
) -> Option<TaskDetailView> {
    let team_id = match owner {
        BoardOwner::Team(team) | BoardOwner::Project(team, _) => team,
    };
    let team_row = teams.team(team_id)?;
    let task = teams
        .tasks(owner)?
        .iter()
        .find(|item| item.id == task_id)?
        .clone();

    let assignee = task
        .bot
        .and_then(|bot_id| team_row.bot(bot_id).map(|b| b.name.clone()))
        .or_else(|| task.swarm.as_ref().and_then(|s| s.worker_name.clone()));
    let initial_bot = teams.initial_bot_for_task(team_id, &task, assignee.as_deref());
    let mention_handle = assignee.clone();

    let team_key = store.and_then(|s| s.team_ids.key(team_id.0).map(str::to_owned));
    let task_key = store.and_then(|s| s.team_ids.key(task_id.0).map(str::to_owned));

    let board_card_wire = store.and_then(|s| {
        let tk = task_key.as_deref()?;
        let team_key = team_key.as_deref()?;
        let record = s.teams.as_ref()?.iter().find(|r| r.team.id == team_key)?;
        record
            .board
            .columns
            .iter()
            .chain(record.projects.iter().flat_map(|p| p.board.columns.iter()))
            .flat_map(|col| col.cards.iter())
            .find(|c| c.id == tk)
            .cloned()
    });

    let (state_label, state_tone) = match board_card_wire.as_ref().map(|c| c.state) {
        Some(CardState::NotStarted) => ("Open", BadgeTone::Neutral),
        Some(CardState::Working) => ("Running", BadgeTone::Accent),
        Some(CardState::Waiting) => ("Waiting for you", BadgeTone::Warning),
        Some(CardState::Stopped) => ("Stopped", BadgeTone::Warning),
        Some(CardState::Stuck) => ("Stuck", BadgeTone::Danger),
        Some(CardState::Done) => ("Done", BadgeTone::Success),
        Some(CardState::Unknown) | None => match task.column {
            Column::Open => ("Open", BadgeTone::Neutral),
            Column::Running => ("Running", BadgeTone::Accent),
            Column::Waiting => ("Waiting for you", BadgeTone::Warning),
            Column::Done => ("Done", BadgeTone::Success),
        },
    };

    let session = store.and_then(|s| {
        resolve_task_session(
            s,
            team_key.as_deref(),
            task_key.as_deref(),
            board_card_wire.as_ref(),
            &task,
        )
    });
    let session_id = session.as_ref().map(|s| s.id.clone());
    let session_live = session
        .as_ref()
        .is_some_and(|s| s.execution.state != TerminalState::Exited);
    let session_state = session.map(format_session_state);
    let exit_summary = session.and_then(format_session_exit);

    let transcript = store.and_then(|s| {
        let sid = session_id.as_deref()?;
        s.chat.get(sid)
    });
    let pending_approval = transcript.and_then(|chat| {
        chat.items().iter().rev().find_map(|item| match &item.body {
            ChatItemBody::Approval(approval) if approval.state == ApprovalState::Pending => {
                Some(PendingApprovalView {
                    request_id: approval.request_id.clone(),
                    seq: item.seq,
                    tool: approval.tool.clone(),
                    input_summary: approval.input_summary.clone(),
                    can_always: approval.can_always,
                })
            }
            _ => None,
        })
    });
    let last_notice = transcript.and_then(|chat| {
        chat.items().iter().rev().find_map(|item| match &item.body {
            ChatItemBody::Notice { level, text }
                if matches!(level, NoticeLevel::Error | NoticeLevel::Warning)
                    && !text.trim().is_empty() =>
            {
                Some(text.trim().to_owned())
            }
            _ => None,
        })
    });
    let transcript_entries = transcript
        .map(|chat| build_transcript_entries(chat, assignee.as_deref()))
        .unwrap_or_default();
    let last_bot_message = session
        .as_ref()
        .and_then(|s| s.result.as_deref().or(s.meta.preview.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .filter(|msg| {
            transcript_entries
                .iter()
                .rev()
                .find(|entry| !entry.is_user)
                .is_none_or(|entry| entry.body != *msg)
        })
        .or_else(|| {
            transcript_entries.is_empty().then(|| {
                transcript.and_then(|chat| {
                    chat.items().iter().rev().find_map(|item| match &item.body {
                        ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                            Some(text.trim().to_owned())
                        }
                        _ => None,
                    })
                })
            })?
        });

    let room_updates = store
        .and_then(|s| {
            let tkey = team_key.as_deref()?;
            let kkey = task_key.as_deref()?;
            let read = s.team_rooms.get(tkey)?;
            let lines = read.room.as_ref().ok()?;
            let mut matched: Vec<DetailRoomUpdate> = lines
                .iter()
                .filter(|msg| msg.task.as_ref().map(|t| t.id.as_str()) == Some(kkey))
                .map(|msg| DetailRoomUpdate {
                    speaker: msg.bot_name.clone().unwrap_or_else(|| match msg.author {
                        RoomAuthor::Person => "You".to_owned(),
                        RoomAuthor::Bot => "Bot".to_owned(),
                        RoomAuthor::Unknown => "Team".to_owned(),
                    }),
                    text: msg.text.clone(),
                })
                .collect();
            if matched.len() > 4 {
                matched = matched.split_off(matched.len() - 4);
            }
            Some(matched)
        })
        .unwrap_or_default();

    let error = board_card_wire
        .as_ref()
        .and_then(|c| c.error.clone())
        .or_else(|| task.note.clone());
    let error_code = board_card_wire.as_ref().and_then(|c| c.error_code.clone());
    let branch = board_card_wire
        .as_ref()
        .and_then(|c| c.branch.clone())
        .or_else(|| task.swarm.as_ref().and_then(|s| s.branch.clone()));

    Some(TaskDetailView {
        task,
        team_key,
        task_key,
        assignee,
        initial_bot,
        mention_handle,
        state_label,
        state_tone,
        branch,
        error,
        error_code,
        session_id,
        session_live,
        session_state,
        exit_summary,
        pending_approval,
        last_notice,
        last_bot_message,
        transcript_entries,
        room_updates,
    })
}

fn format_session_state(session: &AgentSession) -> DetailSessionState {
    let live = session.execution.state != TerminalState::Exited;
    let execution = match session.execution.state {
        TerminalState::Live => "Live",
        TerminalState::Exited => "Exited",
        TerminalState::Unverifiable => "Unverifiable",
        TerminalState::Unknown => "Unknown",
    };
    let activity = session.activity.as_ref().map(|activity| {
        let state = match activity.state {
            ActivityState::Working => "Working",
            ActivityState::Waiting => "Waiting for input",
            ActivityState::Idle => "Idle",
            ActivityState::Done => match activity.outcome {
                Some(Outcome::Success) => "Done · Success",
                Some(Outcome::Failure) => "Done · Failure",
                Some(Outcome::Cancelled) => "Done · Cancelled",
                Some(Outcome::Interrupted) => "Done · Interrupted",
                Some(Outcome::Unknown) | None => "Done",
            },
            ActivityState::Unknown => "Unknown",
        };
        state.to_owned()
    });
    DetailSessionState {
        execution,
        live,
        activity,
        kind: session.kind.clone(),
        model: session.meta.model.clone(),
        notes: session.notes.clone(),
    }
}

fn build_transcript_entries(
    chat: &crate::model::chat_transcript::ChatTranscript,
    assignee: Option<&str>,
) -> Vec<DetailTranscriptEntry> {
    let speaker = assignee.unwrap_or("Assistant");
    let mut entries = Vec::new();
    for item in chat.items() {
        match &item.body {
            ChatItemBody::UserMessage { text } if !text.trim().is_empty() => {
                entries.push(DetailTranscriptEntry {
                    label: "Prompt".to_owned(),
                    body: text.trim().to_owned(),
                    is_user: true,
                });
            }
            ChatItemBody::AssistantMessage { text, state } => {
                let trimmed = text.trim();
                let body = if trimmed.is_empty() && *state == MessageState::Running {
                    "Writing response...".to_owned()
                } else if trimmed.is_empty() {
                    continue;
                } else {
                    trimmed.to_owned()
                };
                entries.push(DetailTranscriptEntry {
                    label: speaker.to_owned(),
                    body,
                    is_user: false,
                });
            }
            ChatItemBody::Thinking { text, .. } if !text.trim().is_empty() => {
                entries.push(DetailTranscriptEntry {
                    label: "Thinking".to_owned(),
                    body: text.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::ToolUse(tool) => {
                let status = match tool.status {
                    ToolStatus::Started | ToolStatus::Updated => "running",
                    ToolStatus::Completed => "completed",
                    ToolStatus::Failed => "failed",
                    ToolStatus::Interrupted => "interrupted",
                    ToolStatus::Unknown => "unknown",
                };
                let mut parts = Vec::new();
                if !tool.input_summary.trim().is_empty() {
                    parts.push(tool.input_summary.trim().to_owned());
                }
                if let Some(out) = tool
                    .output_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(out.to_owned());
                }
                entries.push(DetailTranscriptEntry {
                    label: format!("Tool · {} ({status})", tool.name),
                    body: parts.join("\n"),
                    is_user: false,
                });
            }
            ChatItemBody::Subagent {
                description,
                agent_type,
                status,
                ..
            } => {
                let status = match status {
                    SubagentStatus::Running => "running",
                    SubagentStatus::Completed => "completed",
                    SubagentStatus::Failed => "failed",
                    SubagentStatus::Interrupted => "interrupted",
                    SubagentStatus::Unknown => "unknown",
                };
                let kind = agent_type.as_deref().unwrap_or("Subagent");
                entries.push(DetailTranscriptEntry {
                    label: format!("{kind} ({status})"),
                    body: description.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::Plan { entries: steps, .. } if !steps.is_empty() => {
                let body = steps
                    .iter()
                    .map(|step| {
                        let mark = match step.status {
                            PlanStatus::Completed => "[x]",
                            PlanStatus::InProgress => "[~]",
                            PlanStatus::Pending | PlanStatus::Unknown => "[ ]",
                        };
                        format!("{mark} {}", step.text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                entries.push(DetailTranscriptEntry {
                    label: "Plan".to_owned(),
                    body,
                    is_user: false,
                });
            }
            ChatItemBody::Diff {
                path,
                status,
                patch,
                ..
            } => {
                let status = match status {
                    DiffStatus::Added => "added",
                    DiffStatus::Modified => "modified",
                    DiffStatus::Deleted => "deleted",
                    DiffStatus::Renamed => "renamed",
                    DiffStatus::Unknown => "changed",
                };
                entries.push(DetailTranscriptEntry {
                    label: format!("File · {path} ({status})"),
                    body: patch.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::Approval(approval) if approval.state != ApprovalState::Pending => {
                let state = match approval.state {
                    ApprovalState::Allowed => "allowed",
                    ApprovalState::Denied => "denied",
                    ApprovalState::Cancelled => "cancelled",
                    ApprovalState::Pending | ApprovalState::Unknown => "pending",
                };
                entries.push(DetailTranscriptEntry {
                    label: format!("Approval · {} ({state})", approval.tool),
                    body: approval.input_summary.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::Notice { level, text } if !text.trim().is_empty() => {
                let level_label = match level {
                    NoticeLevel::Info => "info",
                    NoticeLevel::Warning => "warning",
                    NoticeLevel::Error => "error",
                    NoticeLevel::Unknown => "notice",
                };
                entries.push(DetailTranscriptEntry {
                    label: format!("Notice ({level_label})"),
                    body: text.trim().to_owned(),
                    is_user: false,
                });
            }
            _ => {}
        }
    }
    entries
}

fn resolve_task_session<'a>(
    store: &'a StoreState,
    team_key: Option<&str>,
    task_key: Option<&str>,
    card: Option<&massorca_protocol::methods::teams::BoardCard>,
    task: &crate::model::teams::Task,
) -> Option<&'a AgentSession> {
    if let (Some(tkey), Some(kkey)) = (team_key, task_key)
        && let Some(swarm_read) = store.team_swarms.get(tkey)
        && let Ok(swarm) = &swarm_read.state
    {
        let worker_session = swarm
            .active_workers
            .iter()
            .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
            .find(|w| w.task_id.as_deref() == Some(kkey))
            .and_then(|w| w.session_id.as_deref());
        if let Some(sid) = worker_session
            && let Some(found) = store.agents.iter().find(|s| s.id == sid)
        {
            return Some(found);
        }
    }
    let workspace_id = card.and_then(|c| c.workspace_id.as_deref());
    store
        .agents
        .iter()
        .filter(|session| {
            session.title.as_deref() == Some(task.title.as_str())
                && workspace_id.is_none_or(|ws| session.workspace_id == ws)
        })
        .max_by_key(|session| session.created_at_ms)
}

fn format_session_exit(session: &AgentSession) -> Option<String> {
    if session.execution.state != TerminalState::Exited {
        return None;
    }
    let Some(exit) = &session.execution.exit else {
        return Some("Session exited without reporting a completion status.".to_owned());
    };
    let mut parts = Vec::new();
    match exit.reason {
        ExitReason::Exited => parts.push("Exited".to_owned()),
        ExitReason::Killed => parts.push("Killed".to_owned()),
        ExitReason::ServiceStopped => parts.push("Service stopped".to_owned()),
        ExitReason::HostLost => parts.push("Host lost".to_owned()),
        ExitReason::Unknown => parts.push("Stopped".to_owned()),
    }
    if let Some(code) = exit.code {
        parts.push(format!("code {code}"));
    }
    if let Some(signal) = &exit.signal {
        parts.push(format!("signal {signal}"));
    }
    if session
        .activity
        .as_ref()
        .is_some_and(|a| a.state == ActivityState::Done && a.outcome == Some(Outcome::Success))
    {
        return None;
    }
    Some(parts.join(" · "))
}

fn board_task_detail_panel(
    detail: TaskDetailView,
    team: TeamId,
    shell: &WeakEntity<Shell>,
    connected: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;

    let close_shell = shell.clone();
    let header = div()
        .debug_selector(|| "board-detail-header".to_owned())
        .flex()
        .flex_none()
        .items_start()
        .justify_between()
        .gap(px(SPACE_2))
        .pb(px(SPACE_3))
        .border_b_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_style(TYPE_TITLE_SM)
                        .text_color(p.text.primary)
                        .child(detail.task.title.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(Badge::tag(detail.state_label).tone(detail.state_tone))
                        .children(detail.assignee.as_ref().map(|who| {
                            let label = match detail.initial_bot.as_deref() {
                                Some(initial) => format!("{initial} → {who}"),
                                None => who.clone(),
                            };
                            div()
                                .debug_selector(|| "board-detail-assignee".to_owned())
                                .child(Badge::tag(label).tone(BadgeTone::Neutral))
                        }))
                        .children(
                            detail
                                .branch
                                .as_ref()
                                .map(|branch| Badge::tag(branch.clone()).tone(BadgeTone::Info)),
                        ),
                ),
        )
        .child(
            Button::new("board-detail-close", "Close")
                .leading_icon(IconName::X)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = close_shell.update(cx, |shell, cx| {
                        shell.clear_board_task(cx);
                    });
                }),
        );

    // Diagnostic / Reason section: error, approval prompt, exit state, last bot message, room updates.
    let mut reason_card = div()
        .debug_selector(|| "board-detail-reason".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken);

    let mut has_diagnostic = false;
    if let Some(error) = &detail.error {
        has_diagnostic = true;
        let label = match &detail.error_code {
            Some(code) => format!("Error ({code})"),
            None => "Error".to_owned(),
        };
        reason_card = reason_card
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.status.danger_fg)
                    .child(label),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.primary)
                    .child(error.clone()),
            );
    }

    if let Some(exit_text) = &detail.exit_summary {
        has_diagnostic = true;
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.status.warning_fg)
                .child(exit_text.clone()),
        );
    }

    if let Some(notice) = &detail.last_notice {
        has_diagnostic = true;
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.status.warning_fg)
                .child(notice.clone()),
        );
    }

    if let Some(approval) = &detail.pending_approval {
        has_diagnostic = true;
        let approve_shell = shell.clone();
        let deny_shell = shell.clone();
        let session_allow = detail.session_id.clone().unwrap_or_default();
        let session_deny = session_allow.clone();
        let req_allow = approval.request_id.clone();
        let req_deny = approval.request_id.clone();
        let seq = approval.seq;
        let allow_scope = if approval.can_always {
            Some(ApprovalScope::Once)
        } else {
            None
        };
        reason_card = reason_card
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.status.warning_fg)
                    .child(format!("Approval requested: {}", approval.tool)),
            )
            .when(!approval.input_summary.trim().is_empty(), |el| {
                el.child(
                    div()
                        .text_style(TYPE_MONO)
                        .text_color(p.text.secondary)
                        .child(approval.input_summary.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        Button::new("board-detail-approve", "Approve")
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Compact)
                            .disabled(!connected || session_allow.is_empty())
                            .on_click(move |_, cx| {
                                let _ = approve_shell.update(cx, |shell, cx| {
                                    shell.answer_board_approval(
                                        ChatApprovalAnswerParams {
                                            session: session_allow.clone(),
                                            request_id: req_allow.clone(),
                                            decision: ApprovalDecision::Allow,
                                            scope: allow_scope,
                                            message: None,
                                            seq: Some(seq),
                                        },
                                        cx,
                                    );
                                });
                            }),
                    )
                    .child(
                        Button::new("board-detail-deny", "Deny")
                            .variant(ButtonVariant::Danger)
                            .size(ButtonSize::Compact)
                            .disabled(!connected || session_deny.is_empty())
                            .on_click(move |_, cx| {
                                let _ = deny_shell.update(cx, |shell, cx| {
                                    shell.answer_board_approval(
                                        ChatApprovalAnswerParams {
                                            session: session_deny.clone(),
                                            request_id: req_deny.clone(),
                                            decision: ApprovalDecision::Deny,
                                            scope: None,
                                            message: Some(
                                                "Denied from Board task detail.".to_owned(),
                                            ),
                                            seq: Some(seq),
                                        },
                                        cx,
                                    );
                                });
                            }),
                    ),
            );
    }

    if let Some(session_state) = &detail.session_state {
        has_diagnostic = true;
        let mut session_badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                Badge::tag(session_state.execution).tone(if session_state.live {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                }),
            )
            .children(
                session_state
                    .activity
                    .as_ref()
                    .map(|activity| Badge::tag(activity.clone()).tone(BadgeTone::Info)),
            )
            .when(!session_state.kind.is_empty(), |row| {
                row.child(Badge::tag(session_state.kind.clone()).tone(BadgeTone::Neutral))
            })
            .children(
                session_state
                    .model
                    .as_ref()
                    .map(|model| Badge::tag(model.clone()).tone(BadgeTone::Neutral)),
            );
        for note in &session_state.notes {
            if !note.trim().is_empty() {
                session_badges = session_badges.child(
                    div()
                        .w_full()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(note.clone()),
                );
            }
        }
        reason_card = reason_card.child(
            div()
                .debug_selector(|| "board-detail-session-activity".to_owned())
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child("Session activity"),
                )
                .child(session_badges),
        );
    }

    if let Some(last_msg) = &detail.last_bot_message {
        has_diagnostic = true;
        reason_card = reason_card
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child("Latest output"),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.primary)
                    .child(last_msg.clone()),
            );
    }

    if !detail.transcript_entries.is_empty() {
        has_diagnostic = true;
        let mut transcript_col = div()
            .debug_selector(|| "board-detail-transcript".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child("Session transcript"),
            );
        for entry in &detail.transcript_entries {
            transcript_col = transcript_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(if entry.is_user {
                                p.accent.fg
                            } else {
                                p.text.secondary
                            })
                            .child(entry.label.clone()),
                    )
                    .when(!entry.body.is_empty(), |el| {
                        el.child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.primary)
                                .child(entry.body.clone()),
                        )
                    }),
            );
        }
        reason_card = reason_card.child(transcript_col);
    }

    if !detail.room_updates.is_empty() {
        has_diagnostic = true;
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.secondary)
                .child("Room activity"),
        );
        for update in &detail.room_updates {
            reason_card = reason_card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.secondary)
                            .child(update.speaker.clone()),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.primary)
                            .child(update.text.clone()),
                    ),
            );
        }
    }

    if !has_diagnostic {
        let fallback = match detail.task.column {
            Column::Waiting => {
                "Task stopped or is waiting for your input. Retry or send instructions below."
            }
            Column::Running => "Task is currently running.",
            Column::Open => "Task has not started yet.",
            Column::Done => "Task completed.",
        };
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(fallback),
        );
    }

    // Action buttons row (kept pinned above scroll area so Retry / Stop / Mark done stay reachable)
    let mut actions = div()
        .debug_selector(|| "board-detail-actions".to_owned())
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2));
    if let Some(task_key) = detail.task_key.clone() {
        if matches!(detail.task.column, Column::Waiting | Column::Open) {
            let retry_shell = shell.clone();
            let reopen_first = detail.task.column == Column::Waiting;
            let tkey = task_key.clone();
            actions = actions.child(
                Button::new("board-detail-retry", "Retry")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Compact)
                    .disabled(!connected)
                    .on_click(move |_, cx| {
                        let _ = retry_shell.update(cx, |shell, cx| {
                            shell.retry_board_task(tkey.clone(), reopen_first, cx);
                        });
                    }),
            );
        }
        if detail.task.column == Column::Running {
            let stop_shell = shell.clone();
            let tkey = task_key.clone();
            actions = actions.child(
                Button::new("board-detail-stop", "Stop")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .disabled(!connected)
                    .on_click(move |_, cx| {
                        let _ = stop_shell.update(cx, |shell, cx| {
                            shell.run_board_task_action(tkey.clone(), BoardTaskAction::Stop, cx);
                        });
                    }),
            );
        }
        if detail.task.column != Column::Done {
            let finish_shell = shell.clone();
            actions = actions.child(
                Button::new("board-detail-finish", "Mark done")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .disabled(!connected)
                    .on_click(move |_, cx| {
                        let _ = finish_shell.update(cx, |shell, cx| {
                            shell.run_board_task_action(
                                task_key.clone(),
                                BoardTaskAction::Finish,
                                cx,
                            );
                        });
                    }),
            );
        }
    }
    if let Some(swarm) = &detail.task.swarm
        && let Some(bb) = &swarm.bring_back
        && matches!(
            bb.status,
            BringBackStatus::Conflict | BringBackStatus::Failed | BringBackStatus::Pending
        )
    {
        let label = if bb.status == BringBackStatus::Pending {
            "Bring back"
        } else {
            "Retry bring back"
        };
        let bb_shell = shell.clone();
        let mt_id = swarm.mission_task_id.clone();
        actions = actions.child(
            Button::new("board-detail-bring-back", label)
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .disabled(!connected)
                .on_click(move |_, cx| {
                    let _ = bb_shell.update(cx, |shell, cx| {
                        shell.bring_back_swarm_task(team, mt_id.clone(), cx);
                    });
                }),
        );
    }

    let reply_box = (connected
        && detail.task.column != Column::Done
        && (detail.session_live || detail.team_key.is_some()))
    .then(|| {
        let reply_field =
            window.use_keyed_state(SharedString::from("board-detail-reply"), cx, |_, cx| {
                TextField::new(cx).placeholder("Reply to worker or send instructions...")
            });
        let send_field = reply_field.clone();
        let send_shell = shell.clone();
        let send_session = detail
            .session_live
            .then(|| detail.session_id.clone())
            .flatten();
        let send_team = detail.team_key.clone();
        let send_mention = detail.mention_handle.clone();

        let enter_field = reply_field.clone();
        let enter_shell = shell.clone();
        let enter_session = send_session.clone();
        let enter_team = send_team.clone();
        let enter_mention = send_mention.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .pt(px(SPACE_2))
            .border_t_1()
            .border_color(p.border.subtle)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key.as_str() == "enter" {
                    let text = enter_field.read(cx).text().trim().to_owned();
                    if !text.is_empty() {
                        enter_field.update(cx, |field, cx| field.set_text("", window, cx));
                        let _ = enter_shell.update(cx, |shell, cx| {
                            shell.send_board_task_reply(
                                enter_session.clone(),
                                enter_team.clone(),
                                enter_mention.clone(),
                                text,
                                cx,
                            );
                        });
                        window.prevent_default();
                    }
                }
            })
            .child(reply_field.clone())
            .child(
                div().flex().justify_end().child(
                    Button::new("board-detail-send", "Send")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Compact)
                        .on_click(move |window, cx| {
                            let text = send_field.read(cx).text().trim().to_owned();
                            if text.is_empty() {
                                return;
                            }
                            send_field.update(cx, |field, cx| field.set_text("", window, cx));
                            let _ = send_shell.update(cx, |shell, cx| {
                                shell.send_board_task_reply(
                                    send_session.clone(),
                                    send_team.clone(),
                                    send_mention.clone(),
                                    text,
                                    cx,
                                );
                            });
                        }),
                ),
            )
    });

    div()
        .debug_selector(|| "board-task-detail".to_owned())
        .flex()
        .flex_col()
        .flex_none()
        .w(px(360.))
        .h_full()
        .mr(px(SPACE_5))
        .p(px(SPACE_4))
        .gap(px(SPACE_3))
        .rounded(px(RADIUS_LG))
        .border_1()
        .border_color(p.border.default)
        .bg(p.surface.raised)
        .child(header)
        .child(actions)
        .child(
            div().flex_1().min_h_0().child(
                ScrollArea::new("board-task-detail-scroll")
                    .axis(ScrollAxis::Vertical)
                    .child(reason_card),
            ),
        )
        .children(reply_box)
        .into_any_element()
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
        let had_highlight = teams.highlighted_task().is_some();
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
            "escape" if had_highlight => {
                teams.clear_highlighted_task();
                true
            }
            _ => {
                if had_highlight {
                    teams.clear_highlighted_task();
                }
                false
            }
        };
        cx.notify();
        handled
    }

    /// Opens `team`'s Board and highlights + focuses `task_id` until the user interacts or leaves.
    pub(in crate::shell) fn open_board_task(
        &mut self,
        team: TeamId,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        cx.set_global(BoardStoreHandle(self.store.downgrade()));
        let mapped_id = self
            .store
            .read(cx)
            .state()
            .team_ids
            .get(&task_id)
            .map(TaskId);
        if let Some(mapped) = mapped_id
            && self
                .model
                .teams()
                .tasks(BoardOwner::Team(team))
                .is_some_and(|tasks| tasks.iter().any(|t| t.id == mapped))
            && self
                .model
                .teams()
                .board_view(BoardOwner::Team(team))
                .is_some_and(|view| {
                    !view
                        .columns
                        .iter()
                        .flat_map(|col| col.cards.iter())
                        .any(|c| c.id == mapped)
                })
        {
            let _ = self
                .model
                .teams_mut()
                .set_board_filter(team, ProjectFilter::All);
        }
        self.model.teams_mut().open_board_task(team, task_id);
        self.model.open_team_page(TeamPage::Board(team));
        cx.notify();
    }

    /// Opens `task` in the Board task/session detail panel and starts watching its chat transcript when live/chat.
    pub(super) fn select_board_task(
        &mut self,
        owner: BoardOwner,
        task: TaskId,
        cx: &mut Context<Self>,
    ) {
        cx.set_global(BoardStoreHandle(self.store.downgrade()));
        if self
            .model
            .teams_mut()
            .select_board_task(owner, task)
            .is_err()
        {
            return;
        }
        if let Some(service) = self.service.clone() {
            let team_id = match owner {
                BoardOwner::Team(t) | BoardOwner::Project(t, _) => t,
            };
            let state = self.store.read(cx).state();
            if let Some(tkey) = state.team_ids.key(team_id.0).map(str::to_owned)
                && !state.team_rooms.contains_key(&tkey)
            {
                service.read_team_room(tkey);
            }
            if let Some(task_model) = self
                .model
                .teams()
                .tasks(owner)
                .and_then(|tasks| tasks.iter().find(|t| t.id == task))
            {
                let team_key = state.team_ids.key(team_id.0);
                let task_key = state.team_ids.key(task.0);
                let card = state.teams.as_ref().and_then(|teams| {
                    let tkey = team_key?;
                    let kkey = task_key?;
                    let rec = teams.iter().find(|r| r.team.id == tkey)?;
                    rec.board
                        .columns
                        .iter()
                        .chain(rec.projects.iter().flat_map(|p| p.board.columns.iter()))
                        .flat_map(|c| c.cards.iter())
                        .find(|c| c.id == kkey)
                });
                if let Some(session) =
                    resolve_task_session(state, team_key, task_key, card, task_model)
                    && session.run == RunType::Chat
                {
                    service.watch_chat(&session.id);
                }
            }
        }
        cx.notify();
    }

    /// Closes the Board task/session detail panel.
    pub(super) fn clear_board_task(&mut self, cx: &mut Context<Self>) {
        self.model.teams_mut().clear_board_task();
        cx.notify();
    }

    /// Approves or denies a pending chat permission request directly from the Board task detail panel.
    fn answer_board_approval(&mut self, params: ChatApprovalAnswerParams, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Err(refusal) = service.agent_chat_answer(params).await {
                this.update(cx, |shell, cx| {
                    shell.model.teams_mut().set_notice(Some(refusal.message()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Reopens (when waiting/stopped) and starts a Board task directly from the detail panel.
    fn retry_board_task(&mut self, task_key: String, reopen_first: bool, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = if reopen_first {
                match service.reopen_task(task_key.clone()).await {
                    Ok(_) => service.start_task(task_key).await,
                    Err(err) => Err(err),
                }
            } else {
                service.start_task(task_key).await
            };
            if let Err(refusal) = result {
                this.update(cx, |shell, cx| {
                    shell.model.teams_mut().set_notice(Some(refusal.message()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Stops or finishes a Board task from the detail panel.
    fn run_board_task_action(
        &mut self,
        task_key: String,
        action: BoardTaskAction,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        self.answer_drop(cx, async move {
            match action {
                BoardTaskAction::Stop => service.stop_task(task_key).await,
                BoardTaskAction::Finish => service.finish_task(task_key).await,
            }
        });
    }

    /// Sends guidance or a reply directly to the live session, or to the Conference Room mentioning the assignee.
    fn send_board_task_reply(
        &mut self,
        session_id: Option<String>,
        team_key: Option<String>,
        mention_handle: Option<String>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let err = if let Some(session) = session_id {
                service
                    .agent_prompt(AgentPromptParams {
                        session,
                        text,
                        force: false,
                        attachments: Vec::new(),
                    })
                    .await
                    .err()
            } else if let Some(team) = team_key {
                let formatted = match mention_handle {
                    Some(name) if !text.trim_start().starts_with('@') => {
                        format!("@{name} {text}")
                    }
                    _ => text,
                };
                service
                    .post_to_team_room(TeamRoomPostParams {
                        team,
                        text: formatted,
                        bot: None,
                        to: None,
                        session: None,
                        agent_token: None,
                        start: None,
                        reply_to: None,
                        ask: None,
                        route: Some(true),
                    })
                    .await
                    .err()
            } else {
                None
            };
            if let Some(refusal) = err {
                this.update(cx, |shell, cx| {
                    shell.model.teams_mut().set_notice(Some(refusal.message()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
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
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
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
                        session_id: None,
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
                        session_id: None,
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
            session_id: None,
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
            session_id: None,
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

    #[gpui::test]
    fn clicking_stopped_or_waiting_board_card_opens_detail_panel_with_actions(
        cx: &mut TestAppContext,
    ) {
        use crate::service::fixtures::team;
        use crate::service::{ChatCommand, Command, StoreUpdate, TeamSwarmRead, TeamsRead};
        use crate::shell::service_tests::{click, draw, rig};
        use massorca_protocol::methods::agents::{
            Activity, ActivitySource, ActivityState, AgentSession, Execution,
        };
        use massorca_protocol::methods::chat::{
            Approval, ApprovalDecision, ApprovalState, ChatCursor, ChatEvent, ChatItem,
            ChatItemBody, ChatSnapshot, RunType,
        };
        use massorca_protocol::methods::tasks::{CardState, Column as WireColumn};
        use massorca_protocol::methods::teams::{
            Board, BoardCard as WireBoardCard, BoardColumn as WireBoardColumn, MissionStatus,
            MissionTask, MissionTaskQueueState, MonitorState, SwarmCharacter, SwarmWorker,
            SwarmWorkerStatus, TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState,
        };
        use massorca_protocol::methods::terminals::{ExitReason, TerminalExit, TerminalState};

        let (mut rig, cx) = rig(cx, &[]);
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        let mut record = team("t1", "QA");
        record.board = Board {
            team_id: "t1".into(),
            project_id: None,
            columns: vec![WireBoardColumn {
                column: WireColumn::Waiting,
                cards: vec![WireBoardCard {
                    id: "k-stop".into(),
                    title: "Inspect @project:duwest".into(),
                    bot: None,
                    bot_id: None,
                    state: CardState::Stopped,
                    last_known: false,
                    error: Some("Read-only session stopped before reporting".into()),
                    error_code: Some("agent.exited".into()),
                    session_id: Some("s-javier".into()),
                    workspace_id: Some("ws-duwest".into()),
                    branch: None,
                    at_ms: 10,
                }],
            }],
        };

        let worker = SwarmWorker {
            id: "w-javier".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "Javier".into(),
            role: "Reviewer".into(),
            brief: "Inspect @project:duwest".into(),
            character: SwarmCharacter::Circle,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: true,
            status: SwarmWorkerStatus::Running,
            task_id: Some("k-stop".into()),
            session_id: Some("s-javier".into()),
            workspace_id: Some("ws-duwest".into()),
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 10,
            closed_at_ms: None,
        };
        let mt = MissionTask {
            id: "mt-1".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k-stop".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w-javier".into()),
            worker_name: Some("Javier".into()),
            worker_character: Some(SwarmCharacter::Circle),
            session_id: Some("s-javier".into()),
            role: "Reviewer".into(),
            brief: "Inspect @project:duwest".into(),
            read_only: true,
            queue_state: MissionTaskQueueState::Running,
            queue_position: 1,
            workspace_id: Some("ws-duwest".into()),
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 10,
        };

        let session = AgentSession {
            id: "s-javier".into(),
            kind: "claude".into(),
            workspace_id: "ws-duwest".into(),
            title: Some("Inspect @project:duwest".into()),
            read_only: true,
            run: RunType::Chat,
            created_at_ms: 1,
            execution: Execution {
                state: TerminalState::Live,
                exit: Some(TerminalExit {
                    code: None,
                    signal: None,
                    reason: ExitReason::Exited,
                    at_ms: 9,
                }),
            },
            activity: Some(Activity {
                state: ActivityState::Waiting,
                outcome: None,
                source: ActivitySource::Output,
                at_ms: 9,
                seen_at_ms: None,
            }),
            ..Default::default()
        };

        rig.updates
            .send(StoreUpdate::AgentsResync(vec![session]))
            .expect("agents");
        rig.updates
            .send(StoreUpdate::Chat {
                session: "s-javier".into(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    cursor: ChatCursor {
                        epoch: "e1".into(),
                        seq: 1,
                    },
                    items: vec![ChatItem {
                        id: "item-1".into(),
                        position: 1,
                        seq: 1,
                        turn: None,
                        parent: None,
                        at_ms: 5,
                        body: ChatItemBody::Approval(Approval {
                            request_id: "req-1".into(),
                            tool: "Bash".into(),
                            input_summary: "git log -n 5".into(),
                            truncated: false,
                            tool_use_id: None,
                            can_always: false,
                            suggestions: Vec::new(),
                            state: ApprovalState::Pending,
                            scope: None,
                            settled_at_ms: None,
                        }),
                    }],
                    has_older: false,
                    latest_turn: None,
                    activity: None,
                })),
            })
            .expect("chat snapshot");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    monitor_state: MonitorState::Awake,
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: Vec::new(),
                    missions: vec![TeamMission {
                        id: "m1".into(),
                        team_id: "t1".into(),
                        room_message_id: None,
                        title: "Inspect".into(),
                        goal: "Inspect @project:duwest".into(),
                        status: MissionStatus::Active,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Awake,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt],
                        workers: vec![worker.clone()],
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        closed_at_ms: None,
                    }],
                    active_workers: vec![worker],
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 1,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("swarm");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        assert!(cx.debug_bounds("board-task-detail").is_none());
        click(cx, "board-card-select");
        draw(cx);

        assert!(cx.debug_bounds("board-task-detail").is_some());
        assert!(cx.debug_bounds("board-detail-reason").is_some());
        assert!(cx.debug_bounds("board-detail-session-activity").is_some());
        assert!(
            cx.debug_bounds("button:board-detail-open-session")
                .is_none(),
            "inoperative Open session button must be removed from Board detail panel"
        );
        assert!(cx.debug_bounds("button:board-detail-approve").is_some());
        assert!(cx.debug_bounds("button:board-detail-deny").is_some());
        assert!(cx.debug_bounds("button:board-detail-retry").is_some());

        click(cx, "button:board-detail-approve");
        let approval_decision =
            std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
                Command::Chat(ChatCommand::Answer { params, reply }) => {
                    let decision = params.decision;
                    let _ = reply.send(Ok(ChatItem {
                        id: "item-1".into(),
                        position: 1,
                        seq: 2,
                        turn: None,
                        parent: None,
                        at_ms: 6,
                        body: ChatItemBody::Approval(Approval {
                            request_id: params.request_id,
                            tool: "Bash".into(),
                            input_summary: "git log -n 5".into(),
                            truncated: false,
                            tool_use_id: None,
                            can_always: false,
                            suggestions: Vec::new(),
                            state: ApprovalState::Allowed,
                            scope: params.scope,
                            settled_at_ms: Some(6),
                        }),
                    }));
                    Some(decision)
                }
                _ => None,
            });
        assert_eq!(approval_decision, Some(ApprovalDecision::Allow));
        cx.run_until_parked();

        click(cx, "button:board-detail-retry");
        let cmds: Vec<_> = std::iter::from_fn(|| rig.script.next()).collect();
        assert!(cmds.iter().any(|c| matches!(
            c,
            Command::Team(crate::service::TeamCommand::TaskReopen { task, .. }) if task == "k-stop"
        )));

        click(cx, "button:board-detail-close");
        draw(cx);
        assert!(cx.debug_bounds("board-task-detail").is_none());
    }

    #[gpui::test]
    fn open_board_task_highlights_focuses_scrolls_and_clears_on_interaction_or_leaving(
        cx: &mut TestAppContext,
    ) {
        use crate::model::canvas::Canvas;
        use crate::service::fixtures::team;
        use crate::service::{StoreUpdate, TeamsRead};
        use crate::shell::service_tests::{draw, rig};
        use massorca_protocol::methods::tasks::{CardState, Column as WireColumn};
        use massorca_protocol::methods::teams::{
            Board, BoardCard as WireBoardCard, BoardColumn as WireBoardColumn,
        };

        let (rig, cx) = rig(cx, &[]);
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        let mut record = team("t1", "QA");
        record.board = Board {
            team_id: "t1".into(),
            project_id: None,
            columns: vec![
                WireBoardColumn {
                    column: WireColumn::Open,
                    cards: vec![WireBoardCard {
                        id: "k-open".into(),
                        title: "Open card".into(),
                        bot: None,
                        bot_id: None,
                        state: CardState::NotStarted,
                        last_known: false,
                        error: None,
                        error_code: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        at_ms: 1,
                    }],
                },
                WireBoardColumn {
                    column: WireColumn::Done,
                    cards: vec![WireBoardCard {
                        id: "k-done".into(),
                        title: "Target done card".into(),
                        bot: None,
                        bot_id: None,
                        state: CardState::Done,
                        last_known: false,
                        error: None,
                        error_code: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        at_ms: 2,
                    }],
                },
            ],
        };
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        rig.shell.update(cx, |shell, cx| {
            shell.open_board_task(TeamId(1), "k-done".into(), cx);
        });
        draw(cx);
        cx.update(|window, cx| window.simulate_next_frame(cx));
        draw(cx);
        cx.run_until_parked();
        draw(cx);

        let target_id = rig.shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().canvas(),
                Canvas::Team(TeamPage::Board(TeamId(1)))
            );
            assert_eq!(shell.model().teams().highlighted_task(), Some("k-done"));
            shell
                .model()
                .teams()
                .team(TeamId(1))
                .unwrap()
                .tasks
                .iter()
                .find(|t| t.title == "Target done card")
                .unwrap()
                .id
        });
        let highlighted_bounds = cx
            .debug_bounds("board-card-highlighted")
            .expect("target card is visually highlighted");
        assert!(
            highlighted_bounds.right() <= px(800.),
            "highlighted card scrolled into viewport: {highlighted_bounds:?}"
        );
        let is_focused = cx.update(|window, cx| window.focused(cx).is_some());
        assert!(is_focused, "highlighted card receives keyboard focus");

        // Leaving the Board clears the highlight so returning via Sidebar does not re-highlight.
        rig.shell.update(cx, |shell, cx| {
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(shell.model().teams().highlighted_task(), None);
        });
        rig.shell.update(cx, |shell, cx| {
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        assert!(cx.debug_bounds("board-card-highlighted").is_none());

        // Highlighting again and pressing Escape through window focus clears the highlight.
        rig.shell.update(cx, |shell, cx| {
            shell.open_board_task(TeamId(1), "k-done".into(), cx);
        });
        draw(cx);
        cx.update(|window, cx| window.simulate_next_frame(cx));
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("board-card-highlighted").is_some());

        cx.simulate_keystrokes("escape");
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(shell.model().teams().highlighted_task(), None);
        });
        assert!(cx.debug_bounds("board-card-highlighted").is_none());
        let _ = target_id;
    }

    #[gpui::test]
    fn board_card_and_detail_panel_show_initial_and_completing_bot_without_duplication(
        cx: &mut TestAppContext,
    ) {
        use crate::service::fixtures::team;
        use crate::service::{StoreUpdate, TeamSwarmRead, TeamsRead};
        use crate::shell::service_tests::{draw, rig};
        use massorca_protocol::methods::tasks::{CardState, Column as WireColumn};
        use massorca_protocol::methods::teams::{
            Board, BoardCard as WireBoardCard, BoardColumn as WireBoardColumn, Bot as WireBot,
            MissionStatus, MissionTask, MissionTaskQueueState, MonitorState, TeamCharacter,
            TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState,
        };

        let (rig, cx) = rig(cx, &[]);
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        let mut record = team("t1", "QA");
        record.bots = vec![
            WireBot {
                id: "b-javier".into(),
                team_id: "t1".into(),
                name: "Javier".into(),
                job: "Backend".into(),
                kind: "codex".into(),
                model: None,
                effort: None,
                lead: false,
                created_at_ms: 1,
                skills: Vec::new(),
                character: TeamCharacter::Circle,
            },
            WireBot {
                id: "b-estrellita".into(),
                team_id: "t1".into(),
                name: "Estrellita".into(),
                job: "Backend".into(),
                kind: "claude".into(),
                model: None,
                effort: None,
                lead: false,
                created_at_ms: 2,
                skills: Vec::new(),
                character: TeamCharacter::Diamond,
            },
        ];
        record.board = Board {
            team_id: "t1".into(),
            project_id: None,
            columns: vec![WireBoardColumn {
                column: WireColumn::Done,
                cards: vec![
                    WireBoardCard {
                        id: "k-handoff".into(),
                        title: "Reassigned task".into(),
                        bot: Some("Estrellita".into()),
                        bot_id: Some("b-estrellita".into()),
                        state: CardState::Done,
                        last_known: false,
                        error: None,
                        error_code: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        at_ms: 300,
                    },
                    WireBoardCard {
                        id: "k-same".into(),
                        title: "Same bot task".into(),
                        bot: Some("Estrellita".into()),
                        bot_id: Some("b-estrellita".into()),
                        state: CardState::Done,
                        last_known: false,
                        error: None,
                        error_code: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        at_ms: 400,
                    },
                ],
            }],
        };

        let mt_initial = MissionTask {
            id: "mt-1".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-failed".into()),
            bot_id: Some("b-javier".into()),
            bot_name: Some("Javier".into()),
            worker_id: None,
            worker_name: None,
            worker_character: None,
            session_id: None,
            role: "Backend".into(),
            brief: "Fix race".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Failed,
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 100,
            updated_at_ms: 150,
        };
        let mt_handoff = MissionTask {
            id: "mt-2".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-handoff".into()),
            bot_id: Some("b-estrellita".into()),
            bot_name: Some("Estrellita".into()),
            worker_id: None,
            worker_name: None,
            worker_character: None,
            session_id: None,
            role: "Backend".into(),
            brief: "Fix race".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 2,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 200,
            updated_at_ms: 300,
        };
        let mt_same = MissionTask {
            id: "mt-3".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-same".into()),
            bot_id: Some("b-estrellita".into()),
            bot_name: Some("Estrellita".into()),
            worker_id: None,
            worker_name: None,
            worker_character: None,
            session_id: None,
            role: "Docs".into(),
            brief: "Document fix".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 3,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 350,
            updated_at_ms: 400,
        };

        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    monitor_state: MonitorState::Sleeping,
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: Vec::new(),
                    missions: vec![TeamMission {
                        id: "m-1".into(),
                        team_id: "t1".into(),
                        room_message_id: None,
                        title: "Race fix".into(),
                        goal: "Fix race".into(),
                        status: MissionStatus::Completed,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Sleeping,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt_initial, mt_handoff, mt_same],
                        workers: Vec::new(),
                        created_at_ms: 100,
                        updated_at_ms: 400,
                        closed_at_ms: Some(400),
                    }],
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
            .expect("swarm");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        assert!(
            cx.debug_bounds("board-card-badge").is_some(),
            "handoff card renders initial -> completing bot badge"
        );

        let (handoff_id, same_id) = rig.shell.read_with(cx, |shell, _| {
            let board_view = shell
                .model()
                .teams()
                .board_view(BoardOwner::Team(TeamId(1)))
                .unwrap();
            let done_cards = &board_view.columns[3].cards;
            let handoff = done_cards
                .iter()
                .find(|c| c.title == "Reassigned task")
                .unwrap();
            let same = done_cards
                .iter()
                .find(|c| c.title == "Same bot task")
                .unwrap();
            assert_eq!(handoff.initial_bot.as_deref(), Some("Javier"));
            assert_eq!(handoff.bot.as_deref(), Some("Estrellita"));
            assert_eq!(same.initial_bot, None);
            assert_eq!(same.bot.as_deref(), Some("Estrellita"));
            (handoff.id, same.id)
        });

        rig.shell.update(cx, |shell, cx| {
            shell.select_board_task(BoardOwner::Team(TeamId(1)), handoff_id, cx);
        });
        draw(cx);
        assert!(cx.debug_bounds("board-task-detail").is_some());
        assert!(cx.debug_bounds("board-detail-assignee").is_some());
        rig.shell.read_with(cx, |shell, cx| {
            let store = shell.store.read(cx).state();
            let detail = build_task_detail(
                shell.model().teams(),
                Some(store),
                BoardOwner::Team(TeamId(1)),
                handoff_id,
            )
            .unwrap();
            assert_eq!(detail.initial_bot.as_deref(), Some("Javier"));
            assert_eq!(detail.assignee.as_deref(), Some("Estrellita"));

            let same_detail = build_task_detail(
                shell.model().teams(),
                Some(store),
                BoardOwner::Team(TeamId(1)),
                same_id,
            )
            .unwrap();
            assert_eq!(same_detail.initial_bot, None);
            assert_eq!(same_detail.assignee.as_deref(), Some("Estrellita"));
        });
    }

    #[gpui::test]
    fn board_detail_panel_displays_inline_session_activity_and_full_transcript_without_open_session(
        cx: &mut TestAppContext,
    ) {
        use crate::service::fixtures::team;
        use crate::service::{StoreUpdate, TeamSwarmRead, TeamsRead};
        use crate::shell::service_tests::{click, draw, rig};
        use massorca_protocol::methods::agents::{
            Activity, ActivitySource, ActivityState, AgentSession, Execution, Outcome, SessionMeta,
        };
        use massorca_protocol::methods::chat::{
            ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, DiffStatus, MessageState,
            NoticeLevel, RunType, ToolStatus, ToolUse,
        };
        use massorca_protocol::methods::tasks::{CardState, Column as WireColumn};
        use massorca_protocol::methods::teams::{
            Board, BoardCard as WireBoardCard, BoardColumn as WireBoardColumn, MissionStatus,
            MissionTask, MissionTaskQueueState, MonitorState, SwarmCharacter, SwarmWorker,
            SwarmWorkerStatus, TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState,
        };
        use massorca_protocol::methods::terminals::TerminalState;

        let (rig, cx) = rig(cx, &[]);
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        let mut record = team("t1", "QA");
        record.board = Board {
            team_id: "t1".into(),
            project_id: None,
            columns: vec![WireBoardColumn {
                column: WireColumn::Done,
                cards: vec![WireBoardCard {
                    id: "k-chat".into(),
                    title: "Audit diff".into(),
                    bot: None,
                    bot_id: None,
                    state: CardState::Done,
                    last_known: false,
                    error: None,
                    error_code: None,
                    session_id: Some("s-audit".into()),
                    workspace_id: Some("ws-1".into()),
                    branch: Some("swarm/audit".into()),
                    at_ms: 20,
                }],
            }],
        };
        let worker = SwarmWorker {
            id: "w-1".into(),
            team_id: "t1".into(),
            mission_id: "m-1".into(),
            name: "Auditor".into(),
            role: "Reviewer".into(),
            brief: "Audit diff".into(),
            character: SwarmCharacter::Triangle,
            kind: "claude".into(),
            model: Some("claude-sonnet-4".into()),
            effort: None,
            read_only: true,
            status: SwarmWorkerStatus::Completed,
            task_id: Some("k-chat".into()),
            session_id: Some("s-audit".into()),
            workspace_id: Some("ws-1".into()),
            branch: Some("swarm/audit".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 20,
            closed_at_ms: Some(20),
        };
        let mt = MissionTask {
            id: "mt-audit".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-chat".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w-1".into()),
            worker_name: Some("Auditor".into()),
            worker_character: Some(SwarmCharacter::Triangle),
            session_id: Some("s-audit".into()),
            role: "Reviewer".into(),
            brief: "Audit diff".into(),
            read_only: true,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 1,
            workspace_id: Some("ws-1".into()),
            branch: Some("swarm/audit".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 20,
        };
        let session = AgentSession {
            id: "s-audit".into(),
            kind: "claude".into(),
            workspace_id: "ws-1".into(),
            title: Some("Audit diff".into()),
            read_only: true,
            run: RunType::Chat,
            created_at_ms: 1,
            execution: Execution {
                state: TerminalState::Exited,
                exit: None,
            },
            activity: Some(Activity {
                state: ActivityState::Done,
                outcome: Some(Outcome::Success),
                source: ActivitySource::Hook,
                at_ms: 20,
                seen_at_ms: None,
            }),
            result: Some("Final summary ready.".into()),
            meta: SessionMeta {
                model: Some("claude-sonnet-4".into()),
                ..Default::default()
            },
            ..Default::default()
        };

        rig.updates
            .send(StoreUpdate::AgentsResync(vec![session]))
            .expect("agents");
        rig.updates
            .send(StoreUpdate::Chat {
                session: "s-audit".into(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    cursor: ChatCursor {
                        epoch: "e1".into(),
                        seq: 4,
                    },
                    items: vec![
                        ChatItem {
                            id: "i1".into(),
                            position: 1,
                            seq: 1,
                            turn: None,
                            parent: None,
                            at_ms: 2,
                            body: ChatItemBody::UserMessage {
                                text: "Review src/lib.rs".into(),
                            },
                        },
                        ChatItem {
                            id: "i2".into(),
                            position: 2,
                            seq: 2,
                            turn: None,
                            parent: None,
                            at_ms: 3,
                            body: ChatItemBody::ToolUse(ToolUse {
                                tool_use_id: "tu-1".into(),
                                name: "Read".into(),
                                input_summary: "src/lib.rs".into(),
                                status: ToolStatus::Completed,
                                output_summary: Some("42 lines".into()),
                                truncated: false,
                            }),
                        },
                        ChatItem {
                            id: "i3".into(),
                            position: 3,
                            seq: 3,
                            turn: None,
                            parent: None,
                            at_ms: 4,
                            body: ChatItemBody::Diff {
                                path: "src/lib.rs".into(),
                                status: DiffStatus::Modified,
                                old_path: None,
                                patch: "+fixed".into(),
                                truncated: false,
                            },
                        },
                        ChatItem {
                            id: "i4".into(),
                            position: 4,
                            seq: 4,
                            turn: None,
                            parent: None,
                            at_ms: 5,
                            body: ChatItemBody::Notice {
                                level: NoticeLevel::Info,
                                text: "Checks passed".into(),
                            },
                        },
                        ChatItem {
                            id: "i5".into(),
                            position: 5,
                            seq: 5,
                            turn: None,
                            parent: None,
                            at_ms: 6,
                            body: ChatItemBody::AssistantMessage {
                                text: "Final summary ready.".into(),
                                state: MessageState::Completed,
                            },
                        },
                    ],
                    has_older: false,
                    latest_turn: None,
                    activity: None,
                })),
            })
            .expect("chat");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    monitor_state: MonitorState::Sleeping,
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: Vec::new(),
                    missions: vec![TeamMission {
                        id: "m-1".into(),
                        team_id: "t1".into(),
                        room_message_id: None,
                        title: "Audit".into(),
                        goal: "Audit diff".into(),
                        status: MissionStatus::Completed,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Sleeping,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt],
                        workers: vec![worker],
                        created_at_ms: 1,
                        updated_at_ms: 20,
                        closed_at_ms: Some(20),
                    }],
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
            .expect("swarm");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        click(cx, "board-card-select");
        draw(cx);

        assert!(cx.debug_bounds("board-task-detail").is_some());
        assert!(cx.debug_bounds("board-detail-session-activity").is_some());
        assert!(cx.debug_bounds("board-detail-transcript").is_some());
        assert!(
            cx.debug_bounds("button:board-detail-open-session")
                .is_none(),
            "Open session button must not exist"
        );

        rig.shell.read_with(cx, |shell, cx| {
            let store = shell.store.read(cx).state();
            let task_id = shell
                .model()
                .teams()
                .selected_board_task(BoardOwner::Team(TeamId(1)))
                .expect("selected task");
            let detail = build_task_detail(
                shell.model().teams(),
                Some(store),
                BoardOwner::Team(TeamId(1)),
                task_id,
            )
            .expect("detail");
            let sstate = detail.session_state.as_ref().expect("session state");
            assert_eq!(sstate.execution, "Exited");
            assert_eq!(sstate.activity.as_deref(), Some("Done · Success"));
            assert_eq!(sstate.model.as_deref(), Some("claude-sonnet-4"));
            assert_eq!(detail.transcript_entries.len(), 5);
            assert_eq!(detail.transcript_entries[0].label, "Prompt");
            assert_eq!(
                detail.transcript_entries[1].label,
                "Tool · Read (completed)"
            );
            assert_eq!(
                detail.transcript_entries[2].label,
                "File · src/lib.rs (modified)"
            );
            assert_eq!(detail.transcript_entries[3].label, "Notice (info)");
            assert_eq!(detail.transcript_entries[4].label, "Auditor");
            assert_eq!(detail.last_bot_message, None);
        });
    }
}
