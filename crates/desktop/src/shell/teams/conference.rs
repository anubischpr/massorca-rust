//! The Conference room of a team (bt-conference-room, screens 4.2, decision 0102): its header with the team pill and
//! the bots, the thread of the room with its task, routine and choice cards, and a composer whose receiver picks the
//! bot a line naming none goes to.

use std::collections::BTreeMap;
use std::fmt;

use super::super::Shell;
use super::room_mentions::{MentionSuggestions, suggestions_row};
use super::{bot_character_state, team_character_state, team_pill, team_shape};
use crate::model::canvas::Canvas;
use crate::model::teams::{
    BotId, EMPTY_ROOM, NO_BOTS, RoomChild, RoomLine, RoomTask, RoomView, Speaker, Team, TeamId,
    TeamPage, receiver, room_view,
};
use crate::service::{NO_CARDS, Refusal};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Pixels, Point,
    Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use jiff::tz::TimeZone;
use massorca_protocol::methods::team_room::{RoomCard, TeamRoomAnswerParams, TeamRoomPostParams};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::card::{Card, CardPadding};
use massorca_ui::components::checkbox::Checkbox;
use massorca_ui::components::menu::{MenuEntry, MenuEvent, MenuItem, MenuView};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{
    RADIUS_LG, SIZE_AVATAR_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, TYPE_BODY,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// What the room says when the shell has no service behind it.
const NO_SERVICE: &str = "The Conference room needs a connected MassOrca service.";
/// The name a choice card is posted under.
const ROOM_SPEAKER: &str = "Conference room";

/// The room's state the shell keeps: the composer of the team on screen, each team's picked receiver, and why the
/// last line was refused.
#[derive(Default)]
pub(in crate::shell) struct RoomPage {
    composer: Option<RoomComposer>,
    picks: BTreeMap<TeamId, BotId>,
    sending: bool,
    notice: Option<(TeamId, String)>,
    /// A refused line's text, put back in the field on the next draw.
    restore: Option<String>,
    /// The choice card whose answer is on its way.
    answering: Option<String>,
    /// Start at once is off: a person's next task waits in Todo.
    hold: bool,
    /// The bot line the next line replies to: its team, its id and its quote (decision 0122).
    reply: Option<(TeamId, String, String)>,
    /// Just ask is on: the next line asks a bot without making a task.
    ask: bool,
    /// The room reads asked for, by the service's team id, so each team is read once per open page.
    requested: Option<String>,
    pub(in crate::shell) receiver_menu: Option<OpenReceiverMenu>,
    /// What the composer's last `@` word can name (AUTO-13).
    pub(in crate::shell) mentions: MentionSuggestions,
}

impl fmt::Debug for RoomPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomPage")
            .field(
                "team",
                &self.composer.as_ref().map(|composer| composer.team),
            )
            .field("picks", &self.picks)
            .field("sending", &self.sending)
            .field("notice", &self.notice)
            .field("hold", &self.hold)
            .field("reply", &self.reply)
            .field("ask", &self.ask)
            .field("answering", &self.answering)
            .field("receiver_menu", &self.receiver_menu.is_some())
            .finish_non_exhaustive()
    }
}

struct RoomComposer {
    team: TeamId,
    field: Entity<TextField>,
    _events: Subscription,
}

/// The receiver menu on screen: the team's bots, and where it opened.
pub(in crate::shell) struct OpenReceiverMenu {
    pub(in crate::shell) menu: Entity<MenuView>,
    pub(in crate::shell) at: Point<Pixels>,
    _subscription: Subscription,
}

/// What the Conference page draws.
pub(in crate::shell) struct RoomFrame {
    team: Team,
    view: RoomView,
    field: Entity<TextField>,
    /// The bot a line naming none goes to, and whether it is the lead.
    receiver: Option<(String, bool)>,
    sending: bool,
    notice: Option<String>,
    /// Whether a person's task starts at once.
    at_once: bool,
    /// The choice card whose answer is on its way.
    answering: Option<String>,
    /// The host answers choice cards (`team-room/2`).
    answers_cards: bool,
    /// The host answers replies and questions (`team-room/3`).
    answers_replies: bool,
    /// "Mara is typing…" while a bot works.
    typing: Option<String>,
    /// The quote of the bot line the next line replies to.
    replying: Option<String>,
    /// Whether Just ask is on.
    ask: bool,
    /// What the composer's last `@` word can name.
    mentions: Vec<massorca_protocol::methods::team_room::RoomMention>,
    shell: WeakEntity<Shell>,
}

impl Shell {
    /// The Conference page's frame, while the Canvas shows a Conference room. Opening a team's room reads it once; the
    /// service's `team.room_changed` keeps it fresh.
    pub(in crate::shell) fn room_frame(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<RoomFrame> {
        let Canvas::Team(TeamPage::Conference(team_id)) = self.model.canvas() else {
            self.room_page.requested = None;
            return None;
        };
        let team = self.model.teams().team(team_id)?.clone();
        let key = self.team_key(team_id, cx);
        let (mut answers_cards, mut answers_replies, mut typing) = (false, false, None);
        let view = match (&self.service, &key) {
            (Some(service), Some(key)) => {
                if self.room_page.requested.as_deref() != Some(key.as_str()) {
                    self.room_page.requested = Some(key.clone());
                    service.read_team_room(key.clone());
                }
                let state = self.store.read(cx).state();
                if let Some(read) = state.team_rooms.get(key) {
                    answers_cards = read.answers_cards;
                    answers_replies = read.answers_replies;
                    typing = typing_text(&read.typing);
                }
                room_view(
                    state.team_rooms.get(key),
                    &team,
                    &state.team_ids,
                    &TimeZone::system(),
                )
            }
            _ => RoomView::Unavailable(NO_SERVICE.to_owned()),
        };
        let field = self.room_field(team_id, window, cx);
        if let Some(text) = self.room_page.restore.take() {
            field.update(cx, |field, cx| field.set_text(text, window, cx));
        }
        let picked = self.room_page.picks.get(&team_id).copied();
        let receiver = receiver(&team, picked)
            .and_then(|bot| team.bot(bot))
            .map(|bot| (bot.name.clone(), team.lead == Some(bot.id)));
        let notice = self
            .room_page
            .notice
            .as_ref()
            .filter(|(team, _)| *team == team_id)
            .map(|(_, text)| text.clone());
        Some(RoomFrame {
            team,
            view,
            field,
            receiver,
            sending: self.room_page.sending,
            notice,
            at_once: !self.room_page.hold,
            answering: self.room_page.answering.clone(),
            answers_cards,
            answers_replies,
            typing,
            replying: self
                .room_page
                .reply
                .as_ref()
                .filter(|(team, _, _)| *team == team_id && answers_replies)
                .map(|(_, _, quote)| quote.clone()),
            ask: self.room_page.ask && answers_replies,
            mentions: self.mentions_of(team_id),
            shell: cx.entity().downgrade(),
        })
    }

    /// Makes the next line of `team`'s room a reply to the bot line `line`, quoted as `quote`.
    pub(in crate::shell) fn reply_to_room_line(
        &mut self,
        team: TeamId,
        line: String,
        quote: String,
        cx: &mut Context<Self>,
    ) {
        self.room_page.reply = Some((team, line, quote));
        cx.notify();
    }

    /// The composer field of `team`'s room, once it has one.
    pub(in crate::shell) fn room_composer_field(&self, team: TeamId) -> Option<Entity<TextField>> {
        self.room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
            .map(|composer| composer.field.clone())
    }

    /// The composer field of `team`'s room; a new team gets a new field.
    fn room_field(
        &mut self,
        team: TeamId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextField> {
        if let Some(composer) = self
            .room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
        {
            return composer.field.clone();
        }
        let field = cx.new(|cx| {
            TextField::new(cx)
                .label("Message the team")
                .placeholder("Ask the team, or name a bot with @")
        });
        let events =
            cx.subscribe_in(
                &field,
                window,
                move |shell, field, event, window, cx| match event {
                    TextFieldEvent::Submitted => shell.send_room_line(team, window, cx),
                    TextFieldEvent::Changed => {
                        let text = field.read(cx).text().to_owned();
                        shell.suggest_mentions(team, &text, cx);
                    }
                },
            );
        self.room_page.composer = Some(RoomComposer {
            team,
            field: field.clone(),
            _events: events,
        });
        field
    }

    /// Posts the composer's text to `team`'s room. The field empties at once and takes the text back if the service
    /// refuses it.
    pub(in crate::shell) fn send_room_line(
        &mut self,
        team: TeamId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composer) = self
            .room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
        else {
            return;
        };
        let text = composer.field.read(cx).text().trim().to_owned();
        if text.is_empty() || self.room_page.sending {
            return;
        }
        let (Some(service), Some(key), Some(team_data)) = (
            self.service.clone(),
            self.team_key(team, cx),
            self.model.teams().team(team).cloned(),
        ) else {
            return;
        };
        let picked = self.room_page.picks.get(&team).copied();
        let to = receiver(&team_data, picked).and_then(|bot| {
            self.store
                .read(cx)
                .state()
                .team_ids
                .key(bot.0)
                .map(str::to_owned)
        });
        composer
            .field
            .clone()
            .update(cx, |field, cx| field.clear_text(window, cx));
        self.room_page.sending = true;
        self.room_page.notice = None;
        cx.notify();
        // Only a host with `team-room/3` answers a reply or a question; an older one would make them tasks.
        let replies = self
            .store
            .read(cx)
            .state()
            .team_rooms
            .get(&key)
            .is_some_and(|read| read.answers_replies);
        let reply_to = self
            .room_page
            .reply
            .take()
            .filter(|(reply_team, _, _)| *reply_team == team && replies)
            .map(|(_, line, _)| line);
        let params = TeamRoomPostParams {
            team: key,
            text: text.clone(),
            bot: None,
            to,
            session: None,
            agent_token: None,
            start: self.room_page.hold.then_some(false),
            reply_to,
            ask: (self.room_page.ask && replies).then_some(true),
            // Without a receiver picked, a host that routes places the line; the lead is only the fallback (AUTO-13).
            route: (picked.is_none() && !self.room_page.ask).then_some(true),
        };
        cx.spawn(async move |this, cx| {
            let answer = service.post_to_team_room(params).await;
            this.update(cx, |shell, cx| {
                shell.room_page.sending = false;
                if let Err(refusal) = answer {
                    shell.room_page.notice = Some((team, refusal_text(&refusal)));
                    shell.room_page.restore = Some(text);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Answers the choice card `message` of `team`'s room with `choice`. A refusal shows above the composer.
    pub(in crate::shell) fn answer_room_card(
        &mut self,
        team: TeamId,
        message: String,
        choice: String,
        cx: &mut Context<Self>,
    ) {
        if self.room_page.answering.is_some() {
            return;
        }
        let (Some(service), Some(key)) = (self.service.clone(), self.team_key(team, cx)) else {
            return;
        };
        self.room_page.answering = Some(message.clone());
        self.room_page.notice = None;
        cx.notify();
        let params = TeamRoomAnswerParams {
            team: key,
            message,
            choice,
        };
        cx.spawn(async move |this, cx| {
            let answer = service.answer_team_room_card(params).await;
            this.update(cx, |shell, cx| {
                shell.room_page.answering = None;
                if let Err(refusal) = answer {
                    shell.room_page.notice =
                        Some((team, format!("Not answered: {}", refusal.sentence())));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the menu of the bots a line naming none can go to, at the pointer.
    pub(in crate::shell) fn open_receiver_menu(
        &mut self,
        team: TeamId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(team_data) = self.model.teams().team(team) else {
            return;
        };
        let chosen = receiver(team_data, self.room_page.picks.get(&team).copied());
        let bots: Vec<BotId> = team_data.bots.iter().map(|bot| bot.id).collect();
        let entries: Vec<MenuEntry> = team_data
            .bots
            .iter()
            .map(|bot| {
                let label = if team_data.lead == Some(bot.id) {
                    format!("{} (lead)", bot.name)
                } else {
                    bot.name.clone()
                };
                MenuItem::new(label).checked(Some(bot.id) == chosen).into()
            })
            .collect();
        let menu = cx.new(|cx| MenuView::new(entries, window, cx).with_layer(OverlayLayer::Page));
        let subscription =
            cx.subscribe_in(&menu, window, move |shell, _, event: &MenuEvent, _, cx| {
                shell.room_page.receiver_menu = None;
                if let MenuEvent::Chosen(choice) = event
                    && let Some(bot) = bots.get(choice.row)
                {
                    shell.room_page.picks.insert(team, *bot);
                }
                cx.notify();
            });
        self.room_page.receiver_menu = Some(OpenReceiverMenu {
            menu,
            at: window.mouse_position(),
            _subscription: subscription,
        });
        cx.notify();
    }
}

/// The sentence a refused line shows above the composer.
fn refusal_text(refusal: &Refusal) -> String {
    format!("Not sent: {}", refusal.sentence())
}

/// The room's typing line: "Mara is typing…", "Mara and Bruno are typing…"; none while no bot works.
fn typing_text(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!("{one} is typing…")),
        [rest @ .., last] => Some(format!("{} and {last} are typing…", rest.join(", "))),
    }
}

/// The Conference room page.
pub(in crate::shell) fn conference_page(
    frame: RoomFrame,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let team_id = frame.team.id;
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_3))
        .px(px(SPACE_5))
        .py(px(SPACE_3))
        .border_b_1()
        .border_color(theme.palette.border.subtle)
        .debug_selector(|| "room-header".to_owned())
        .child(
            div()
                .text_style(TYPE_TITLE_SM)
                .text_color(theme.palette.text.primary)
                .child("Conference room"),
        )
        .child(team_pill(
            TeamPage::Conference(team_id),
            &frame.team.name,
            frame.team.character,
            team_character_state(&frame.team),
            &frame.shell,
            window,
            cx,
        ))
        .child(div().flex_1())
        .child(bots_row(&frame.team, &theme));
    let thread =
        match &frame.view {
            RoomView::Loading => note("Reading the room…", &theme).into_any_element(),
            RoomView::Unavailable(sentence) => note(sentence, &theme).into_any_element(),
            RoomView::Lines(lines) if lines.is_empty() => note(EMPTY_ROOM, &theme)
                .debug_selector(|| "room-empty".to_owned())
                .into_any_element(),
            RoomView::Lines(lines) => div()
                .flex()
                .flex_col()
                .gap(px(SPACE_4))
                .children(lines.iter().map(|line| line_view(line, &frame, &theme)))
                .children(frame.typing.clone().map(|typing| {
                    note(&typing, &theme).debug_selector(|| "room-typing".to_owned())
                }))
                .into_any_element(),
        };
    let ready = matches!(frame.view, RoomView::Lines(_)) && !frame.team.bots.is_empty();
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(
            div().flex_1().min_h_0().child(
                ScrollArea::new("room-thread")
                    .axis(ScrollAxis::Vertical)
                    .child(div().px(px(SPACE_5)).py(px(SPACE_4)).child(thread)),
            ),
        )
        .child(composer(&frame, ready, &theme))
        .into_any_element()
}

/// The team's bots as their characters, then how many there are.
fn bots_row(team: &Team, theme: &Theme) -> impl IntoElement {
    let count = match team.bots.len() {
        1 => "1 bot".to_owned(),
        count => format!("{count} bots"),
    };
    div()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .children(team.bots.iter().map(|bot| {
            TeamCharacterMark::new(team_shape(bot.character), bot.name.clone())
                .id(format!("room-header-bot-char-{}", bot.id.0))
                .size(22.0)
                .state(bot_character_state(team, bot.id))
        }))
        .child(
            div()
                .ml(px(SPACE_1))
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(count),
        )
}

/// One line: a person's bubble on the right, or a bot's row with its character, name, Lead tag, time, and its task,
/// routine or choice card.
fn line_view(line: &RoomLine, frame: &RoomFrame, theme: &Theme) -> AnyElement {
    let (team, shell) = (&frame.team, &frame.shell);
    let palette = theme.palette;
    match &line.speaker {
        Speaker::Person => div()
            .flex()
            .justify_end()
            .child(
                div()
                    .max_w(px(560.))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .rounded(px(RADIUS_LG))
                    .bg(palette.surface.raised)
                    .text_style(TYPE_BODY)
                    .text_color(palette.text.primary)
                    .debug_selector(|| "room-person-line".to_owned())
                    .children(line.quote.as_deref().map(|quote| quote_view(quote, theme)))
                    .child(line.text.clone()),
            )
            .into_any_element(),
        speaker => {
            let (name, lead, character) = match speaker {
                Speaker::Bot {
                    name,
                    lead,
                    character,
                } => (name.clone(), *lead, *character),
                Speaker::Room => (ROOM_SPEAKER.to_owned(), false, team.character),
                _ => ("A removed bot".to_owned(), false, team.character),
            };
            let meta = div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(palette.text.primary)
                        .child(name.clone()),
                )
                .when(lead, |meta| {
                    meta.child(Badge::tag("Lead").tone(BadgeTone::Accent))
                })
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(palette.text.tertiary)
                        .child(line.time.clone()),
                );
            // A bot's own line can be replied to, which asks that bot (decision 0122).
            let reply = matches!(speaker, Speaker::Bot { .. }) && frame.answers_replies;
            let meta = meta.when(reply, |meta| {
                let (shell, team, id) = (shell.clone(), team.id, line.id.clone());
                let quote = format!("{name}: {}", line.text);
                meta.child(
                    Button::new(format!("room-reply-{}", line.id), "Reply")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .on_click(move |_, cx| {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.reply_to_room_line(team, id.clone(), quote.clone(), cx);
                            });
                        }),
                )
            });
            let body = div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .min_w_0()
                .child(meta)
                .children(line.quote.as_deref().map(|quote| quote_view(quote, theme)))
                .child(
                    div()
                        .text_style(TYPE_BODY)
                        .text_color(palette.text.primary)
                        .child(line.text.clone()),
                )
                .children(
                    line.task
                        .as_ref()
                        .map(|task| task_card(task, team.id, &line.id, shell, theme)),
                )
                .children(line.routine.as_ref().map(|routine| {
                    routine_card(
                        &routine.name,
                        &routine.when,
                        team.id,
                        &line.id,
                        shell,
                        theme,
                    )
                }))
                .children(line.card.as_ref().map(|card| {
                    choice_card(
                        card,
                        &line.id,
                        CardState {
                            busy: frame.answering.is_some(),
                            answers: frame.answers_cards,
                        },
                        team.id,
                        shell,
                        theme,
                    )
                }));
            div()
                .flex()
                .gap(px(SPACE_3))
                .debug_selector(|| "room-bot-line".to_owned())
                .child(
                    TeamCharacterMark::new(team_shape(character), name)
                        .id(format!("room-line-char-{}", line.id))
                        .size(SIZE_AVATAR_MD)
                        .state(if matches!(speaker, Speaker::Bot { .. }) {
                            CharacterState::Idle
                        } else {
                            CharacterState::Unreachable
                        }),
                )
                .child(body)
                .into_any_element()
        }
    }
}

/// The line a reply quotes, above its text.
fn quote_view(quote: &str, theme: &Theme) -> impl IntoElement {
    div()
        .pl(px(SPACE_2))
        .border_l_1()
        .border_color(theme.palette.border.subtle)
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.text.secondary)
        .debug_selector(|| "room-quote".to_owned())
        .child(quote.to_owned())
}

/// The card of the task a line is about, with the way to its Board and the children it delegated (decision 0128).
fn task_card(
    task: &RoomTask,
    team: TeamId,
    line: &str,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let shell = shell.clone();
    let mut card = Card::new(format!("room-task-{line}"))
        .padding(CardPadding::Compact)
        .title(task.title.clone())
        .child(Badge::tag(task.column));
    for child in &task.children {
        card = card.child(delegated_child_row(child, theme));
    }
    div().max_w(px(420.)).child(
        card.footer_action(
            Button::new(format!("room-open-board-{line}"), "Open on Board")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.model.open_team_page(TeamPage::Board(team));
                        cx.notify();
                    });
                }),
        ),
    )
}

/// One child a task card lists: its title, its state, where it works, and its last report (decision 0129).
fn delegated_child_row(child: &RoomChild, theme: &Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.text.secondary)
        .debug_selector(|| "room-delegated-child".to_owned())
        .child(child.row_text())
}

/// The "Routine created" card of a routine a line scheduled (audit C5), with the way to the team's Routines.
fn routine_card(
    name: &str,
    when: &str,
    team: TeamId,
    line: &str,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let shell = shell.clone();
    div().max_w(px(420.)).child(
        Card::new(format!("room-routine-{line}"))
            .padding(CardPadding::Compact)
            .icon(IconName::Repeat)
            .title("Routine created")
            .child(
                div()
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(theme.palette.text.primary)
                    .child(name.to_owned()),
            )
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(theme.palette.text.secondary)
                    .debug_selector(|| "room-routine-when".to_owned())
                    .child(when.to_owned()),
            )
            .footer_action(
                Button::new(format!("room-view-routine-{line}"), "View routine")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.model.open_team_page(TeamPage::Routines(team));
                            cx.notify();
                        });
                    }),
            ),
    )
}

/// Whether a choice card's options can be pressed: none while an answer is on its way, and none on a host without
/// `team-room/2`.
struct CardState {
    busy: bool,
    answers: bool,
}

/// A choice card (decision 0121): a button per option while it waits, else the option it was answered with. A host that
/// cannot answer cards gets a note instead of the buttons.
fn choice_card(
    card: &RoomCard,
    line: &str,
    state: CardState,
    team: TeamId,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let body =
        match card.answer.as_deref() {
            Some(answer) => {
                let label = card
                    .options
                    .iter()
                    .find(|option| option.choice == answer)
                    .map_or(answer, |option| option.label.as_str());
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(theme.palette.text.secondary)
                    .debug_selector(|| "room-card-answer".to_owned())
                    .child(format!("Answered: {label}"))
            }
            None if !state.answers => div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.secondary)
                .debug_selector(|| "room-card-unanswerable".to_owned())
                .child(NO_CARDS),
            None => div().flex().flex_wrap().gap(px(SPACE_2)).children(
                card.options.iter().enumerate().map(|(index, option)| {
                    let (shell, message, choice) =
                        (shell.clone(), line.to_owned(), option.choice.clone());
                    Button::new(format!("room-card-{line}-{index}"), option.label.clone())
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Compact)
                        .disabled(state.busy)
                        .on_click(move |_, cx| {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.answer_room_card(team, message.clone(), choice.clone(), cx);
                            });
                        })
                }),
            ),
        };
    div().max_w(px(560.)).child(
        Card::new(format!("room-card-{line}"))
            .padding(CardPadding::Compact)
            .title("Who should take this?")
            .child(body),
    )
}

/// The composer: the refusal of the last line, the line it replies to, the field, the receiver, Start at once, Just ask
/// and Send.
fn composer(frame: &RoomFrame, ready: bool, theme: &Theme) -> impl IntoElement {
    let team = frame.team.id;
    let (send, pick, hold) = (
        frame.shell.clone(),
        frame.shell.clone(),
        frame.shell.clone(),
    );
    let reason = if frame.team.bots.is_empty() {
        Some(NO_BOTS.to_owned())
    } else {
        frame.notice.clone()
    };
    let receiver = match &frame.receiver {
        Some((name, true)) => format!("Lead bot: {name}"),
        Some((name, false)) => format!("To: {name}"),
        None if !frame.team.bots.is_empty() => "To: choose on a card".to_owned(),
        None => "No bot".to_owned(),
    };
    div()
        .flex()
        .flex_none()
        .flex_col()
        .gap(px(SPACE_2))
        .px(px(SPACE_5))
        .py(px(SPACE_3))
        .border_t_1()
        .border_color(theme.palette.border.subtle)
        .children(reason.map(|text| {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .debug_selector(|| "room-notice".to_owned())
                .child(text)
        }))
        .children(frame.replying.clone().map(|quote| {
            let cancel = frame.shell.clone();
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .debug_selector(|| "room-replying".to_owned())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_style(TYPE_BODY_SM)
                        .text_color(theme.palette.text.secondary)
                        .child(format!("Replying to {quote}")),
                )
                .child(
                    Button::new("room-reply-cancel", "Cancel")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .on_click(move |_, cx| {
                            let _ = cancel.update(cx, |shell, cx| {
                                shell.room_page.reply = None;
                                cx.notify();
                            });
                        }),
                )
        }))
        .children(suggestions_row(team, &frame.mentions, &frame.shell, theme))
        .child(frame.field.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(
                    Button::new("room-receiver", receiver)
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .trailing_icon(IconName::ChevronDown)
                        .disabled(!ready)
                        .on_click(move |window, cx| {
                            let _ = pick.update(cx, |shell, cx| {
                                shell.open_receiver_menu(team, window, cx);
                            });
                        }),
                )
                .child(
                    div().debug_selector(|| "room-start".to_owned()).child(
                        Checkbox::new("room-start", frame.at_once)
                            .label("Start at once")
                            .disabled(!ready)
                            .on_change(move |checked, _, cx| {
                                let _ = hold.update(cx, |shell, cx| {
                                    shell.room_page.hold = !checked;
                                    cx.notify();
                                });
                            }),
                    ),
                )
                .when(frame.answers_replies, |row| {
                    let ask = frame.shell.clone();
                    row.child(
                        div().debug_selector(|| "room-ask".to_owned()).child(
                            Checkbox::new("room-ask", frame.ask)
                                .label("Just ask")
                                .disabled(!ready)
                                .on_change(move |checked, _, cx| {
                                    let _ = ask.update(cx, |shell, cx| {
                                        shell.room_page.ask = checked;
                                        cx.notify();
                                    });
                                }),
                        ),
                    )
                })
                .child(div().flex_1())
                .child(
                    div().debug_selector(|| "room-send".to_owned()).child(
                        Button::new("room-send", "Send")
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Compact)
                            .loading(frame.sending)
                            .disabled(!ready || frame.sending)
                            .on_click(move |window, cx| {
                                let _ = send.update(cx, |shell, cx| {
                                    shell.send_room_line(team, window, cx);
                                });
                            }),
                    ),
                ),
        )
}

fn note(text: &str, theme: &Theme) -> gpui::Div {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.tertiary)
        .child(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::TeamPage;
    use crate::service::fixtures::team;
    use crate::service::{Command, RoomCommand, StoreUpdate, TeamRoomRead, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::team_room::{RoomAuthor, TeamRoomMessage};
    use massorca_protocol::methods::teams::Bot as WireBot;

    fn bot(id: &str, name: &str, lead: bool) -> WireBot {
        WireBot {
            id: id.into(),
            team_id: "t1".into(),
            name: name.into(),
            job: "Builds".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead,
            created_at_ms: 1,
            skills: Vec::new(),
            character: massorca_protocol::methods::teams::TeamCharacter::Triangle,
        }
    }

    /// A connected shell showing team t1's Conference room, whose bots are Mara and Bruno, the lead.
    fn open_room(
        cx: &mut TestAppContext,
    ) -> (crate::shell::service_tests::Rig, &mut VisualTestContext) {
        let (mut rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        record.bots = vec![bot("b1", "Mara", false), bot("b2", "Bruno", true)];
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        let Some(Command::Room(RoomCommand::Read { team })) = rig.script.next() else {
            panic!("opening the room reads it");
        };
        assert_eq!(team, "t1");
        (rig, cx)
    }

    fn line(author: RoomAuthor, bot: Option<(&str, &str)>, text: &str) -> TeamRoomMessage {
        TeamRoomMessage {
            id: text.into(),
            team_id: "t1".into(),
            author,
            bot_id: bot.map(|(id, _)| id.into()),
            bot_name: bot.map(|(_, name)| name.into()),
            text: text.into(),
            ..crate::service::fixtures::base_team_room_message()
        }
    }

    #[gpui::test]
    fn start_at_once_off_sends_a_line_whose_task_waits_in_todo(cx: &mut TestAppContext) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        click(cx, "room-start");
        rig.shell.update_in(cx, |shell, window, cx| {
            let field = shell
                .room_page
                .composer
                .as_ref()
                .map(|composer| composer.field.clone())
                .expect("the room has its composer");
            field.update(cx, |field, cx| {
                field.set_text("Parse the headers", window, cx)
            });
        });
        click(cx, "room-send");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the line");
        };
        assert_eq!(params.start, Some(false));
    }

    #[gpui::test]
    fn a_routine_the_room_scheduled_shows_its_card_and_opens_the_routines(cx: &mut TestAppContext) {
        use crate::model::navigation::Page;
        use massorca_protocol::methods::teams::{Routine, RoutineCadence};

        let (rig, cx) = open_room(cx);
        let mut answer = line(RoomAuthor::Bot, Some(("b1", "Mara")), "scheduled");
        answer.routine = Some(Routine {
            id: "r1".into(),
            team_id: "t1".into(),
            bot_id: Some("b1".into()),
            name: "Back up the docs".into(),
            prompt: "Back up the docs tomorrow at 09:00".into(),
            cadence: RoutineCadence::Once,
            time: "09:00".into(),
            weekday: None,
            month_day: None,
            run_date: Some("2099-01-02".into()),
            zone: None,
            zone_used: None,
            paused: false,
            starts_as_admin: false,
            next_run_at_ms: Some(1),
            created_at_ms: 1,
        });
        rig.updates
            .send(room_read(vec![answer]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-routine-when").is_some());
        click(cx, "button:room-view-routine-scheduled");
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().navigation().page,
                Page::Team(TeamPage::Routines(TeamId(1)))
            );
        });
    }

    fn room_read(lines: Vec<TeamRoomMessage>) -> StoreUpdate {
        StoreUpdate::TeamRoom(TeamRoomRead {
            team: "t1".into(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(lines),
        })
    }

    #[gpui::test]
    fn an_empty_room_says_what_to_do_and_a_read_draws_its_lines(cx: &mut TestAppContext) {
        let (rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-empty").is_some(),
            "the empty room's line"
        );

        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(vec![
                    line(RoomAuthor::Person, None, "We need sign-in"),
                    line(
                        RoomAuthor::Bot,
                        Some(("b2", "Bruno")),
                        "Added to the Board: sign-in",
                    ),
                ]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-person-line").is_some());
        assert!(cx.debug_bounds("room-bot-line").is_some());
        assert!(
            cx.debug_bounds("badge-tag").is_some(),
            "the lead's Lead tag"
        );
        assert!(cx.debug_bounds("room-empty").is_none());
    }

    #[gpui::test]
    fn a_line_goes_to_the_lead_and_a_refused_one_comes_back_with_why(cx: &mut TestAppContext) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            let field = shell
                .room_page
                .composer
                .as_ref()
                .map(|composer| composer.field.clone())
                .expect("the room has its composer");
            field.update(cx, |field, cx| {
                field.set_text("Add magic link sign-in", window, cx)
            });
        });
        click(cx, "room-send");
        let Some(Command::Room(RoomCommand::Post { params, reply })) = rig.script.next() else {
            panic!("Send posts the line");
        };
        assert_eq!(params.team, "t1");
        assert_eq!(params.text, "Add magic link sign-in");
        assert_eq!(params.to.as_deref(), Some("b2"), "the lead receives it");
        assert_eq!(params.route, Some(true), "a host that routes places it");
        assert_eq!(params.bot, None);
        assert_eq!(params.start, None, "a task starts at once by default");
        let _ = reply.send(Err(Refusal::Failed {
            code: "task.no_bot".into(),
            message: "Add a bot to this team first.".into(),
        }));
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-notice").is_some(),
            "the refusal shows"
        );
        rig.shell.read_with(cx, |shell, cx| {
            let field = shell
                .room_page
                .composer
                .as_ref()
                .map(|composer| composer.field.clone())
                .expect("the room has its composer");
            assert_eq!(
                field.read(cx).text(),
                "Add magic link sign-in",
                "the text comes back"
            );
        });
    }

    #[gpui::test]
    fn a_service_without_a_room_says_so_and_sends_nothing(cx: &mut TestAppContext) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 1,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Err(Refusal::Failed {
                    code: "service.capability_missing".into(),
                    message: crate::service::NO_ROOM.into(),
                }),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        click(cx, "room-send");
        while let Some(command) = rig.script.next() {
            assert!(
                !matches!(command, Command::Room(RoomCommand::Post { .. })),
                "a room the service cannot read sends nothing"
            );
        }
    }

    #[gpui::test]
    fn the_receiver_picked_takes_lines_that_name_no_bot(cx: &mut TestAppContext) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_receiver_menu(TeamId(1), window, cx);
        });
        let menu = rig.shell.read_with(cx, |shell, _| {
            shell
                .room_page
                .receiver_menu
                .as_ref()
                .map(|open| open.menu.clone())
                .expect("the receiver menu opens")
        });
        menu.update(cx, |_, cx| {
            cx.emit(MenuEvent::Chosen(
                massorca_ui::components::menu::MenuChoice {
                    row: 0,
                    child: None,
                },
            ));
        });
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            let field = shell
                .room_page
                .composer
                .as_ref()
                .map(|composer| composer.field.clone())
                .expect("the room has its composer");
            field.update(cx, |field, cx| field.set_text("Check the logs", window, cx));
        });
        click(cx, "room-send");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the line");
        };
        assert_eq!(
            params.to.as_deref(),
            Some("b1"),
            "Mara, picked in the composer"
        );
        assert_eq!(params.route, None, "a picked receiver is not routed");
    }

    #[gpui::test]
    fn a_choice_card_answers_with_its_option_and_shows_a_refusal(cx: &mut TestAppContext) {
        use massorca_protocol::methods::team_room::{RoomChoice, RoomChoiceKind};

        let (mut rig, cx) = open_room(cx);
        let mut card = line(RoomAuthor::Bot, None, "asked");
        card.card = Some(RoomCard {
            request_id: "m1".into(),
            options: vec![
                RoomChoice {
                    choice: "bot:b1".into(),
                    kind: RoomChoiceKind::Bot,
                    label: "Mara".into(),
                },
                RoomChoice {
                    choice: "todo".into(),
                    kind: RoomChoiceKind::Todo,
                    label: "Keep in this team's Todo".into(),
                },
            ],
            answer: None,
        });
        rig.updates
            .send(room_read(vec![card.clone()]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        click(cx, "button:room-card-asked-1");
        let Some(Command::Room(RoomCommand::Answer { params, reply })) = rig.script.next() else {
            panic!("an option answers the card");
        };
        assert_eq!(
            (
                params.team.as_str(),
                params.message.as_str(),
                params.choice.as_str()
            ),
            ("t1", "asked", "todo")
        );
        let _ = reply.send(Err(Refusal::Failed {
            code: "team.room_card_answered".into(),
            message: "this choice card was answered already".into(),
        }));
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-notice").is_some(),
            "the refusal shows"
        );

        let mut answered = card;
        if let Some(card) = answered.card.as_mut() {
            card.answer = Some("todo".into());
        }
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(vec![answered]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-card-answer").is_some());
        assert!(
            cx.debug_bounds("button:room-card-asked-0").is_none(),
            "an answered card offers nothing"
        );
    }

    #[gpui::test]
    fn without_a_lead_or_a_pick_a_line_of_several_bots_names_no_receiver(cx: &mut TestAppContext) {
        let (mut rig, cx) = open_room(cx);
        let mut record = team("t1", "Desarrollo");
        record.bots = vec![bot("b1", "Mara", false), bot("b2", "Bruno", false)];
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 2,
                teams: Ok(vec![record]),
            }))
            .expect("the store listens");
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            let field = shell
                .room_page
                .composer
                .as_ref()
                .map(|composer| composer.field.clone())
                .expect("the room has its composer");
            field.update(cx, |field, cx| field.set_text("Check the logs", window, cx));
        });
        click(cx, "room-send");
        let params = loop {
            match rig.script.next() {
                Some(Command::Room(RoomCommand::Post { params, .. })) => break params,
                Some(_) => {}
                None => panic!("Send posts the line"),
            }
        };
        assert_eq!(params.to, None, "the service answers with a choice card");
    }

    #[gpui::test]
    fn a_host_without_card_answers_shows_a_card_with_no_options(cx: &mut TestAppContext) {
        use massorca_protocol::methods::team_room::{RoomChoice, RoomChoiceKind};

        let (rig, cx) = open_room(cx);
        let mut card = line(RoomAuthor::Bot, None, "asked");
        card.card = Some(RoomCard {
            request_id: "m1".into(),
            options: vec![RoomChoice {
                choice: "todo".into(),
                kind: RoomChoiceKind::Todo,
                label: "Keep in this team's Todo".into(),
            }],
            answer: None,
        });
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 1,
                answers_cards: false,
                answers_replies: false,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(vec![card]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-card-unanswerable").is_some());
        assert!(
            cx.debug_bounds("button:room-card-asked-0").is_none(),
            "an older host gets no answer"
        );
    }

    fn replies_read(answers_replies: bool, typing: &[&str]) -> StoreUpdate {
        StoreUpdate::TeamRoom(TeamRoomRead {
            team: "t1".into(),
            number: 1,
            answers_cards: true,
            answers_replies,
            typing: typing.iter().map(|name| (*name).to_owned()).collect(),
            delegations: Vec::new(),
            room: Ok(vec![line(RoomAuthor::Bot, Some(("b1", "Mara")), "Parsed")]),
        })
    }

    fn type_line(rig: &crate::shell::service_tests::Rig, cx: &mut VisualTestContext, text: &str) {
        rig.shell.update_in(cx, |shell, window, cx| {
            let field = shell
                .room_page
                .composer
                .as_ref()
                .map(|composer| composer.field.clone())
                .expect("the room has its composer");
            field.update(cx, |field, cx| field.set_text(text, window, cx));
        });
    }

    #[gpui::test]
    fn a_working_bot_types_and_a_reply_to_its_line_or_just_ask_asks_without_a_task(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(replies_read(true, &["Mara"]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-typing").is_some(), "Mara is typing…");

        click(cx, "button:room-reply-Parsed");
        assert!(cx.debug_bounds("room-replying").is_some());
        type_line(&rig, cx, "Why so slow?");
        click(cx, "room-send");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the reply");
        };
        assert_eq!(params.reply_to.as_deref(), Some("Parsed"));
        assert_eq!(params.ask, None);

        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-replying").is_none(), "sent once");
        click(cx, "room-ask");
        type_line(&rig, cx, "What is left?");
        click(cx, "room-send");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the question");
        };
        assert_eq!((params.reply_to, params.ask), (None, Some(true)));
    }

    #[gpui::test]
    fn a_host_without_replies_offers_no_reply_and_no_just_ask(cx: &mut TestAppContext) {
        let (rig, cx) = open_room(cx);
        rig.updates
            .send(replies_read(false, &[]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-bot-line").is_some());
        assert!(cx.debug_bounds("button:room-reply-Parsed").is_none());
        assert!(cx.debug_bounds("room-ask").is_none());
        assert!(cx.debug_bounds("room-typing").is_none());
    }

    #[gpui::test]
    fn an_at_word_asks_what_it_can_name_and_a_picked_mention_replaces_it(cx: &mut TestAppContext) {
        use massorca_protocol::methods::team_room::{RoomMention, RoomMentionKind, RoomMentions};
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        type_line(&rig, cx, "ask @ma");
        cx.run_until_parked();
        let Some(Command::Room(RoomCommand::Mentions { params, reply })) = rig.script.next() else {
            panic!("an @ word asks for suggestions");
        };
        assert_eq!((params.team.as_str(), params.query.as_str()), ("t1", "ma"));
        let _ = reply.send(Ok(RoomMentions {
            mentions: vec![RoomMention {
                kind: RoomMentionKind::Bot,
                id: "b1".into(),
                label: "Mara".into(),
                insert: "@Mara".into(),
                project: None,
            }],
        }));
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-mentions").is_some(),
            "the suggestions show"
        );
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.pick_mention(TeamId(1), "@Mara", window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, cx| {
            let field = shell.room_composer_field(TeamId(1)).expect("the composer");
            assert_eq!(field.read(cx).text(), "ask @Mara ");
        });
        assert!(
            cx.debug_bounds("room-mentions").is_none(),
            "a space ends the word"
        );
    }
}
