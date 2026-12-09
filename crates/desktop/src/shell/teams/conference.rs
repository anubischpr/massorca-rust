//! The Conference room of a team (bt-conference-room, screens 4.2, decision 0102): its header with the team pill and
//! the bots, the thread of the room with its task, routine and choice cards, and a composer whose receiver picks the
//! bot a line naming none goes to.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use super::super::Shell;
use super::room_mentions::{
    MentionSuggestions, effective_team_character, parse_room_inline_mentions,
    room_inline_pill_specs,
};
use super::swarm_panel::active_work_groups_panel;
use super::{bot_character_state, swarm_shape, team_character_state, team_pill, team_shape};
use crate::model::canvas::Canvas;
use crate::model::shell::HostReach;
use crate::model::teams::{
    BotId, EMPTY_ROOM, NO_BOTS, RoomChild, RoomLine, RoomTask, RoomView, Speaker, Team, TeamId,
    TeamPage, receiver, room_view,
};
use crate::service::NO_CARDS;
use crate::shell::start_page::agent_brands;
use gpui::{
    AnyElement, App, AppContext, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle,
    DispatchPhase, Element, ElementId, Entity, FocusHandle, Focusable, GlobalElementId, Hsla,
    IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, Render, SharedString, Size, Style, Styled, Subscription,
    WeakEntity, Window, div, point, prelude::*, px, size,
};
use jiff::tz::TimeZone;
use massorca_protocol::methods::team_room::{
    RoomAuthor, RoomCard, TeamRoomAnswerParams, TeamRoomPostParams,
};
use massorca_protocol::methods::teams::{
    SwarmSenderKind, SwarmWorkerStatus, SystemRoleKind, TeamAccess, TeamCharacter,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::card::{Card, CardPadding};
use massorca_ui::components::composer::{AccessMode, Composer, ComposerEvent};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::menu::MenuView;
use massorca_ui::components::model_picker::{AgentBrand, Choice, PickerState};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark, TeamShape};
use massorca_ui::components::text_editing::layout::{
    InlineLayout, InlinePaint, InlinePillSpec, InlineShapeRequest, inline_mention_pill,
};
use massorca_ui::components::text_editing::{TextBuffer, normalize_line_breaks};
use massorca_ui::components::tooltip::TooltipTrigger;
use massorca_ui::style::Surface;
use massorca_ui::tokens::{
    Color, LAYOUT_CONVERSATION_READING, RADIUS_FULL, RADIUS_LG, SIZE_AVATAR_MD, SPACE_1, SPACE_2,
    SPACE_3, SPACE_4, SPACE_5, TYPE_BODY, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
    TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// What the room says when the shell has no service behind it.
const NO_SERVICE: &str = "The Conference room needs a connected MassOrca service.";
/// The name a choice card is posted under.
const ROOM_SPEAKER: &str = "Conference room";

/// The room's state the shell keeps: the composer of the team on screen, active message text
/// selection, and any non-send refusal notice.
#[derive(Default)]
pub(in crate::shell) struct RoomPage {
    composer: Option<RoomComposer>,
    sending: bool,
    notice: Option<(TeamId, String)>,
    /// The choice card whose answer is on its way.
    answering: Option<String>,
    /// The bot line the next line replies to: its team, its id and its quote (decision 0122).
    reply: Option<(TeamId, String, String)>,
    /// The room reads asked for, by the service's team id, so each team is read once per open page.
    requested: Option<String>,
    /// The Swarm reads asked for, by the service's team id, when Swarm Mode is offered.
    swarm_requested: Option<String>,
    /// Teams whose Active Work Groups header panel is collapsed.
    collapsed_work_groups: BTreeSet<TeamId>,
    /// Mission id currently being cancelled.
    cancelling_mission: Option<String>,
    /// Mission task id currently running manual bring-back retry.
    bringing_back: Option<String>,
    /// Immediate optimistic typing indicator shown between send and the next server read.
    optimistic_typing: Option<OptimisticTyping>,
    /// Active selectable message text in the room so only one message holds selection at once.
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    /// Legacy receiver menu slot kept empty (`shell/mod.rs` reads it as `None`).
    pub(in crate::shell) receiver_menu: Option<OpenReceiverMenu>,
    /// What the composer's last `@` word can name (AUTO-13).
    pub(in crate::shell) mentions: MentionSuggestions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OptimisticTyping {
    team: TeamId,
    target: String,
    read_number_at_send: u64,
}

impl fmt::Debug for RoomPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomPage")
            .field(
                "team",
                &self.composer.as_ref().map(|composer| composer.team),
            )
            .field("sending", &self.sending)
            .field("notice", &self.notice)
            .field("reply", &self.reply)
            .field("answering", &self.answering)
            .finish_non_exhaustive()
    }
}

struct RoomComposer {
    team: TeamId,
    composer: Entity<Composer>,
    _events: Subscription,
}

/// Legacy receiver menu handle kept for `shell/mod.rs` overlay plumbing (always `None`).
pub(in crate::shell) struct OpenReceiverMenu {
    pub(in crate::shell) menu: Entity<MenuView>,
    pub(in crate::shell) at: Point<Pixels>,
}

/// What the Conference page draws.
pub(in crate::shell) struct RoomFrame {
    pub(super) team: Team,
    view: RoomView,
    composer: Entity<Composer>,
    notice: Option<String>,
    /// The choice card whose answer is on its way.
    answering: Option<String>,
    /// The host answers choice cards (`team-room/2`).
    answers_cards: bool,
    /// The host answers replies and questions (`team-room/3`).
    answers_replies: bool,
    /// Active Coordinator / Monitor / worker / bot typing indicators in the thread.
    typing: Vec<TypingEntry>,
    /// The quote of the bot line the next line replies to.
    replying: Option<String>,
    /// Brand colours keyed by agent kind id for coloring bot/role names.
    brands: BTreeMap<String, AgentBrand>,
    /// Shared tracker so only one room message keeps an active text selection.
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    /// Whether Swarm Mode (`team-swarm/1` / Coordinator & Monitor) is available.
    pub(super) swarm_offered: bool,
    /// Whether the Active Work Groups panel is collapsed for this team.
    pub(super) work_groups_collapsed: bool,
    /// Mission id currently being cancelled.
    pub(super) cancelling_mission: Option<String>,
    /// Mission task id currently retrying bring-back.
    pub(super) bringing_back: Option<String>,
    pub(super) shell: WeakEntity<Shell>,
}

impl Shell {
    /// The Conference page's frame, while the Canvas shows a Conference room. Opening a team's room reads it once; the
    /// service's `team.room_changed` keeps it fresh.
    pub(in crate::shell) fn room_frame(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<RoomFrame> {
        let Canvas::Team(TeamPage::Conference(team_id)) = self.model.canvas() else {
            self.room_page.requested = None;
            self.room_page.swarm_requested = None;
            return None;
        };
        let team = self.model.teams().team(team_id)?.clone();
        let swarm_offered = self.model.teams().is_swarm_offered() || team.swarm.is_some();
        let key = self.team_key(team_id, cx);
        let (mut answers_cards, mut answers_replies, mut typing_names) = (false, false, Vec::new());
        let view = match (&self.service, &key) {
            (Some(service), Some(key)) => {
                if self.room_page.requested.as_deref() != Some(key.as_str()) {
                    self.room_page.requested = Some(key.clone());
                    service.read_team_room(key.clone());
                }
                if swarm_offered
                    && team.swarm.is_none()
                    && self.room_page.swarm_requested.as_deref() != Some(key.as_str())
                {
                    self.room_page.swarm_requested = Some(key.clone());
                    service.read_team_swarm(key.clone());
                }
                let state = self.store.read(cx).state();
                if let Some(read) = state.team_rooms.get(key) {
                    answers_cards = read.answers_cards;
                    answers_replies = read.answers_replies;
                    typing_names = read.typing.clone();
                    if self
                        .room_page
                        .optimistic_typing
                        .as_ref()
                        .is_some_and(|opt| {
                            opt.team == team_id && read.number > opt.read_number_at_send
                        })
                    {
                        self.room_page.optimistic_typing = None;
                    }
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
        if matches!(view, RoomView::Lines(_))
            && let Some(opt) = self
                .room_page
                .optimistic_typing
                .as_ref()
                .filter(|opt| opt.team == team_id)
            && !typing_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&opt.target))
        {
            typing_names.push(opt.target.clone());
        }
        let brands = {
            let state = self.store.read(cx).state();
            let (installed, catalogue) = state.extension_lists();
            agent_brands(installed, catalogue)
        };
        let typing = typing_entries(&typing_names, &team);
        let composer = self.room_composer(team_id, cx);
        let (access_modes, access_selected, access_details) = team_access_options(team.access);
        composer.update(cx, |composer, cx| {
            // Keep the Conference Room composer always unlocked while background tasks run.
            composer.set_busy(false, cx);
            composer.set_access_modes(access_modes, access_selected, cx);
            composer.set_access_details(access_details, cx);
            if team.bots.is_empty() && !swarm_offered {
                composer.set_disabled_reason(Some(NO_BOTS.into()), cx);
                composer.set_send_unavailable(None, cx);
            } else {
                composer.set_disabled_reason(None, cx);
                let unavailable = match &view {
                    RoomView::Lines(_) => None,
                    RoomView::Loading => Some(SharedString::from("Reading the room…")),
                    RoomView::Unavailable(sentence) => Some(SharedString::from(sentence.clone())),
                };
                composer.set_send_unavailable(unavailable, cx);
            }
        });
        let notice = self
            .room_page
            .notice
            .as_ref()
            .filter(|(team, _)| *team == team_id)
            .map(|(_, text)| text.clone());
        Some(RoomFrame {
            team,
            view,
            composer,
            notice,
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
            brands,
            active_selection: self.room_page.active_selection.clone(),
            swarm_offered,
            work_groups_collapsed: self.room_page.collapsed_work_groups.contains(&team_id),
            cancelling_mission: self.room_page.cancelling_mission.clone(),
            bringing_back: self.room_page.bringing_back.clone(),
            shell: cx.entity().downgrade(),
        })
    }

    /// Toggles the collapsible Active Work Groups panel in `team`'s Conference Room.
    pub(super) fn toggle_work_groups(&mut self, team: TeamId, cx: &mut Context<Self>) {
        if !self.room_page.collapsed_work_groups.remove(&team) {
            self.room_page.collapsed_work_groups.insert(team);
        }
        cx.notify();
    }

    /// Cancels an active or planning Swarm mission from the Active Work Groups panel.
    pub(super) fn cancel_swarm_mission(
        &mut self,
        team: TeamId,
        mission: String,
        cx: &mut Context<Self>,
    ) {
        if self.room_page.cancelling_mission.is_some() {
            return;
        }
        let (Some(service), Some(key)) = (self.service.clone(), self.team_key(team, cx)) else {
            return;
        };
        self.room_page.cancelling_mission = Some(mission.clone());
        self.room_page.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let answer = service.cancel_team_mission(key, mission).await;
            this.update(cx, |shell, cx| {
                shell.room_page.cancelling_mission = None;
                if let Err(refusal) = answer {
                    shell.room_page.notice = Some((team, refusal.message()));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Retries or triggers `team.swarm_bring_back` for a mission task from the Room or Board.
    pub(in crate::shell) fn bring_back_swarm_task(
        &mut self,
        team: TeamId,
        mission_task: String,
        cx: &mut Context<Self>,
    ) {
        if self.room_page.bringing_back.is_some() {
            return;
        }
        let (Some(service), Some(key)) = (self.service.clone(), self.team_key(team, cx)) else {
            return;
        };
        self.room_page.bringing_back = Some(mission_task.clone());
        self.room_page.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let answer = service.bring_back_mission_task(key, mission_task).await;
            this.update(cx, |shell, cx| {
                shell.room_page.bringing_back = None;
                if let Err(refusal) = answer {
                    let message = refusal.message();
                    shell.room_page.notice = Some((team, message.clone()));
                    shell.model.teams_mut().set_notice(Some(message));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes the next line of `team`'s room a reply to the line `line`, quoted as `quote`.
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

    /// Quotes an excerpt from a room line into the composer, preserving `reply_to` and the quote
    /// banner when replies are supported.
    fn quote_room_line(
        &mut self,
        team: TeamId,
        target: RoomQuoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = target.excerpt.trim();
        if trimmed.is_empty() {
            return;
        }
        let quote = format!("{}: {trimmed}", target.speaker);
        if target.answers_replies {
            self.reply_to_room_line(team, target.line, quote, cx);
        } else {
            let composer = self.room_composer(team, cx);
            composer.update(cx, |composer, cx| {
                let existing = composer.draft(cx);
                let formatted = quoted_markdown_block(&quote);
                let next = if existing.trim().is_empty() {
                    format!("{formatted}\n")
                } else {
                    format!("{formatted}\n\n{existing}")
                };
                composer.set_draft(&next, cx);
            });
            cx.notify();
        }
        self.focus_room_composer(team, window, cx);
    }

    /// Focuses the active Conference Room composer for `team`.
    fn focus_room_composer(&mut self, team: TeamId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(composer) = self
            .room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
        {
            let entity = composer.composer.clone();
            entity.update(cx, |composer, cx| composer.focus(window, cx));
        }
    }

    /// The shared `Composer` entity of `team`'s room, once created.
    #[cfg(test)]
    pub(in crate::shell) fn room_composer_entity(&self, team: TeamId) -> Option<Entity<Composer>> {
        self.room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
            .map(|composer| composer.composer.clone())
    }

    /// The shared `Composer` of `team`'s room; a new team gets a fresh composer.
    fn room_composer(&mut self, team: TeamId, cx: &mut Context<Self>) -> Entity<Composer> {
        if let Some(composer) = self
            .room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
        {
            return composer.composer.clone();
        }
        let picker = PickerState::new(
            Vec::new(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        let composer = cx.new(|cx| {
            Composer::new(picker, team_access_modes(), cx)
                .placeholder("Ask the team, or name a bot with @", cx)
                .label("Message the team", cx)
                .mention_labels(
                    "Mention bots, teams, projects, or files",
                    "Searching team bots, projects, and files…",
                    "No matching bots, teams, projects, or files",
                )
                .attach(false)
                .model_picker(false)
                .voice(false)
                .queueing(false)
        });
        let events = cx.subscribe(
            &composer,
            move |shell, composer, event: &ComposerEvent, cx| match event {
                ComposerEvent::Send(text) => {
                    shell.send_room_line(team, text.clone(), composer.clone(), cx);
                }
                ComposerEvent::RetrySend => {
                    let text = composer.read(cx).composed_draft(cx);
                    shell.send_room_line(team, text, composer.clone(), cx);
                }
                ComposerEvent::AccessChanged(index) => {
                    shell.set_team_access(team, team_access_from_index(*index), cx);
                }
                ComposerEvent::MentionQuery(query) => {
                    shell.suggest_mentions(team, query.clone(), &composer, cx);
                }
                _ => {}
            },
        );
        self.room_page.composer = Some(RoomComposer {
            team,
            composer: composer.clone(),
            _events: events,
        });
        composer
    }

    /// Posts the composer's text to `team`'s room. The draft stays until the service accepts it; a refusal
    /// shows directly inside the composer with Retry.
    pub(in crate::shell) fn send_room_line(
        &mut self,
        team: TeamId,
        raw_text: String,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let text = raw_text.trim().to_owned();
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
        let swarm_offered = self.model.teams().is_swarm_offered() || team_data.swarm.is_some();
        // Without a `To:` dropdown, targeting a specific bot uses `@`; otherwise Swarm Mode defaults to Coordinator.
        let chosen = if swarm_offered {
            None
        } else {
            receiver(&team_data, None)
        };
        let to = chosen.and_then(|bot| {
            self.store
                .read(cx)
                .state()
                .team_ids
                .key(bot.0)
                .map(str::to_owned)
        });
        let read_number_at_send = self
            .store
            .read(cx)
            .state()
            .team_rooms
            .get(&key)
            .map_or(0, |read| read.number);
        composer.update(cx, |composer, cx| composer.set_error(None, cx));
        self.room_page.sending = true;
        self.room_page.notice = None;
        self.room_page.optimistic_typing =
            optimistic_typing_target(&team_data, &text, chosen, swarm_offered).map(|target| {
                OptimisticTyping {
                    team,
                    target,
                    read_number_at_send,
                }
            });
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
            text,
            bot: None,
            to,
            session: None,
            agent_token: None,
            start: None,
            reply_to,
            ask: None,
            // Without an explicit receiver, a host that routes places the line; Coordinator handles Swarm Mode.
            route: Some(true),
        };
        cx.spawn(async move |this, cx| {
            let answer = service.post_to_team_room(params).await;
            this.update(cx, |shell, cx| {
                shell.room_page.sending = false;
                let clear_optimistic = match &answer {
                    Err(_) => true,
                    Ok(posted) => posted
                        .messages
                        .iter()
                        .any(|message| message.author != RoomAuthor::Person),
                };
                if clear_optimistic
                    && shell
                        .room_page
                        .optimistic_typing
                        .as_ref()
                        .is_some_and(|opt| opt.team == team)
                {
                    shell.room_page.optimistic_typing = None;
                }
                composer.update(cx, |composer, cx| match answer {
                    Ok(_) => {
                        composer.set_error(None, cx);
                        composer.set_draft("", cx);
                    }
                    Err(refusal) => {
                        composer.set_error(Some(refusal.sentence().into()), cx);
                    }
                });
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
}

fn team_access_modes() -> Vec<AccessMode> {
    vec![
        AccessMode {
            name: "Ask for permission".into(),
            icon: IconName::Shield,
            bypass: false,
        },
        AccessMode {
            name: "Full access".into(),
            icon: IconName::Shield,
            bypass: true,
        },
    ]
}

fn team_access_options(access: TeamAccess) -> (Vec<AccessMode>, usize, Vec<Option<SharedString>>) {
    if access == TeamAccess::Unknown {
        return (Vec::new(), 0, Vec::new());
    }
    let selected = usize::from(access == TeamAccess::Full);
    let details = vec![
        Some("Bots may ask for permission".into()),
        Some("Bots run without asking for permission".into()),
    ];
    (team_access_modes(), selected, details)
}

fn team_access_from_index(index: usize) -> TeamAccess {
    if index == 1 {
        TeamAccess::Full
    } else {
        TeamAccess::Default
    }
}

struct RoomQuoteTarget {
    line: String,
    speaker: String,
    excerpt: String,
    answers_replies: bool,
}

fn quoted_markdown_block(text: &str) -> String {
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Effective character for the team and its Coordinator (Team == Coordinator).
fn team_effective_character(team: &Team) -> TeamCharacter {
    effective_team_character(team)
}

/// Avatar state for already-published messages in the room thread: `Idle`, or `Unreachable` when
/// the host cannot be reached. `Working` is reserved exclusively for active `typing_rows`.
fn published_message_character_state(reach: HostReach) -> CharacterState {
    if matches!(reach, HostReach::Unreachable { .. }) {
        CharacterState::Unreachable
    } else {
        CharacterState::Idle
    }
}

/// Picks the brand color (`first` or `second`) with higher contrast against `surface`.
fn brand_name_color(brand: &AgentBrand, surface: Color) -> Color {
    match brand.second {
        Some(second) if second.contrast(surface) > brand.first.contrast(surface) => second,
        _ => brand.first,
    }
}

/// Resolves the agent kind id for a speaker so its name can use its agent brand color.
fn speaker_agent_kind<'a>(speaker: &Speaker, team: &'a Team) -> Option<&'a str> {
    match speaker {
        Speaker::Bot { bot_id, name, .. } => bot_id
            .and_then(|id| team.bot(id))
            .or_else(|| team.bots.iter().find(|b| b.name.eq_ignore_ascii_case(name)))
            .map(|bot| bot.kind.as_str()),
        Speaker::Swarm {
            kind,
            sender_id,
            name,
            ..
        } => match kind {
            SwarmSenderKind::Coordinator => team
                .system_role(SystemRoleKind::Coordinator)
                .map(|role| role.kind.as_str()),
            SwarmSenderKind::Monitor => team
                .system_role(SystemRoleKind::Monitor)
                .map(|role| role.kind.as_str()),
            SwarmSenderKind::Worker => team.swarm.as_ref().and_then(|swarm| {
                sender_id
                    .as_deref()
                    .and_then(|sid| {
                        swarm
                            .active_workers
                            .iter()
                            .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                            .find(|w| w.id == sid)
                    })
                    .or_else(|| {
                        swarm
                            .active_workers
                            .iter()
                            .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                            .find(|w| w.name.eq_ignore_ascii_case(name))
                    })
                    .map(|worker| worker.kind.as_str())
            }),
            SwarmSenderKind::Unknown => None,
        },
        Speaker::Person | Speaker::Room | Speaker::Gone => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TypingEntry {
    name: String,
    shape: TeamShape,
    label: String,
}

/// Resolves active typing names (`Coordinator`, `Monitor`, workers, or team bots) to their character shapes and labels.
fn typing_entries(names: &[String], team: &Team) -> Vec<TypingEntry> {
    let mut seen: Vec<String> = Vec::new();
    let mut entries = Vec::new();
    for name in names {
        if seen
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            continue;
        }
        seen.push(name.clone());
        let (shape, label) = if name.eq_ignore_ascii_case("coordinator") {
            let shape = team_shape(team_effective_character(team));
            (shape, "Coordinator is thinking…".to_owned())
        } else if name.eq_ignore_ascii_case("monitor") {
            let shape = team
                .system_role(SystemRoleKind::Monitor)
                .map(|r| swarm_shape(r.character))
                .unwrap_or(TeamShape::Diamond);
            (shape, "Monitor is typing…".to_owned())
        } else if let Some(worker) = team.swarm.as_ref().and_then(|s| {
            s.active_workers
                .iter()
                .chain(s.missions.iter().flat_map(|m| m.workers.iter()))
                .find(|w| w.name.eq_ignore_ascii_case(name))
        }) {
            (swarm_shape(worker.character), format!("{name} is typing…"))
        } else if let Some(bot) = team.bots.iter().find(|b| b.name.eq_ignore_ascii_case(name)) {
            (team_shape(bot.character), format!("{name} is typing…"))
        } else {
            (team_shape(team.character), format!("{name} is typing…"))
        };
        entries.push(TypingEntry {
            name: name.clone(),
            shape,
            label,
        });
    }
    entries
}

/// Predicts who will start working immediately on send for optimistic typing feedback.
fn optimistic_typing_target(
    team: &Team,
    text: &str,
    chosen_bot: Option<BotId>,
    swarm_offered: bool,
) -> Option<String> {
    let mut mentions_team = false;
    for token in text.split_whitespace() {
        let Some(after) = token.strip_prefix('@') else {
            continue;
        };
        let clean = after.trim_end_matches([',', ';', ':', ')', '!', '?', '.']);
        if clean.is_empty() {
            continue;
        }
        let lower = clean.to_ascii_lowercase();
        if lower.starts_with("team:") {
            mentions_team = true;
            continue;
        }
        if lower.starts_with("project:") || lower.starts_with("file:") {
            continue;
        }
        if swarm_offered && lower == "coordinator" {
            return Some("Coordinator".to_owned());
        }
        if swarm_offered && lower == "monitor" {
            return Some("Monitor".to_owned());
        }
        if let Some(worker) = team.swarm.as_ref().and_then(|s| {
            s.active_workers.iter().find(|w| {
                !matches!(w.status, SwarmWorkerStatus::Archived)
                    && w.name.eq_ignore_ascii_case(clean)
            })
        }) {
            return Some(worker.name.clone());
        }
        if let Some(bot) = team
            .bots
            .iter()
            .find(|b| b.name.eq_ignore_ascii_case(clean))
        {
            return Some(bot.name.clone());
        }
    }
    if let Some(bot) = chosen_bot.and_then(|id| team.bot(id)) {
        return Some(bot.name.clone());
    }
    if swarm_offered && !mentions_team {
        return Some("Coordinator".to_owned());
    }
    None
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
            team_effective_character(&frame.team),
            team_character_state(&frame.team),
            &frame.shell,
            window,
            cx,
        ))
        .child(div().flex_1())
        .child(bots_row(&frame.team, &theme));
    let thread = match &frame.view {
        RoomView::Loading => note("Reading the room…", &theme).into_any_element(),
        RoomView::Unavailable(sentence) => note(sentence, &theme).into_any_element(),
        RoomView::Lines(lines) if lines.is_empty() && frame.typing.is_empty() => {
            note(EMPTY_ROOM, &theme)
                .debug_selector(|| "room-empty".to_owned())
                .into_any_element()
        }
        RoomView::Lines(lines) => div()
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            .children(
                lines
                    .iter()
                    .enumerate()
                    .map(|(index, line)| line_view(index, line, &frame, &theme, window, cx)),
            )
            .when(!frame.typing.is_empty(), |thread| {
                thread.child(typing_rows(&frame.typing, &theme, window, cx))
            })
            .into_any_element(),
    };
    let show_work_groups = frame.swarm_offered || frame.team.swarm.is_some();
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .when(show_work_groups, |page| {
            page.child(active_work_groups_panel(&frame, &theme))
        })
        .child(
            div().flex_1().min_h_0().child(
                ScrollArea::new("room-thread")
                    .axis(ScrollAxis::Vertical)
                    .child(div().px(px(SPACE_5)).py(px(SPACE_4)).child(thread)),
            ),
        )
        .child(composer_dock(&frame, &theme))
        .into_any_element()
}

/// The team's permanent bots as their characters, then how many there are, plus an ephemeral worker count if active.
fn bots_row(team: &Team, theme: &Theme) -> impl IntoElement {
    let count = match team.bots.len() {
        1 => "1 bot".to_owned(),
        count => format!("{count} bots"),
    };
    let ephemeral_active = team.swarm.as_ref().map_or(0, |s| {
        s.active_workers
            .iter()
            .filter(|w| !matches!(w.status, SwarmWorkerStatus::Archived))
            .count()
    });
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
        .when(ephemeral_active > 0, |row| {
            row.child(Badge::tag(format!("+{ephemeral_active} ephemeral")).tone(BadgeTone::Info))
        })
}

/// Read-only selectable and copyable (`Ctrl+C` / `Cmd+C`) message body text in the Conference Room,
/// rendering parsed `@` mention tokens as rich inline pills while keeping clean multiline selection.
struct SelectableMessage {
    id: ElementId,
    selector: String,
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    pills: Vec<InlinePillSpec>,
    shaped: Option<Rc<InlineLayout>>,
    bounds: Option<Bounds<Pixels>>,
    selecting: bool,
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    shell: WeakEntity<Shell>,
}

impl Focusable for SelectableMessage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SelectableMessage {
    fn new(
        id: ElementId,
        selector: String,
        text: &str,
        pills: Vec<InlinePillSpec>,
        active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
        shell: WeakEntity<Shell>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id,
            selector,
            focus_handle: cx.focus_handle(),
            buffer: TextBuffer::new(normalize_line_breaks(text)),
            pills,
            shaped: None,
            bounds: None,
            selecting: false,
            active_selection,
            shell,
        }
    }

    fn set_content_if_changed(
        &mut self,
        text: &str,
        pills: Vec<InlinePillSpec>,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_line_breaks(text);
        let text_changed = self.buffer.text() != normalized;
        let pills_changed = self.pills != pills;
        if text_changed || pills_changed {
            if text_changed {
                self.buffer.set_text(&normalized);
            }
            self.pills = pills;
            self.shaped = None;
            cx.notify();
        }
    }

    fn selected_text(&self) -> Option<String> {
        let selected = self.buffer.selected_text();
        if selected.is_empty() {
            None
        } else {
            Some(selected.to_owned())
        }
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.buffer.selected().is_empty() {
            let cursor = self.buffer.cursor();
            self.buffer.move_to(cursor);
            self.notify_shell(cx);
            cx.notify();
        }
    }

    fn copy_selection(&self, cx: &App) -> bool {
        let selected = self.buffer.selected_text();
        if selected.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        true
    }

    fn copy_selection_or_all(&self, cx: &App) {
        let selected = self.buffer.selected_text();
        let text = if selected.is_empty() {
            self.buffer.text().to_owned()
        } else {
            selected.to_owned()
        };
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn claim_active_selection(&self, cx: &mut Context<Self>) {
        let current_id = cx.entity_id();
        let previous = self
            .active_selection
            .borrow_mut()
            .replace(cx.entity().downgrade());
        if let Some(prev) = previous.and_then(|weak| weak.upgrade())
            && prev.entity_id() != current_id
        {
            prev.update(cx, |msg, cx| msg.clear_selection(cx));
        }
    }

    fn notify_shell(&self, cx: &mut App) {
        let _ = self.shell.update(cx, |_, cx| cx.notify());
    }

    fn shape_inline(
        &self,
        wrap_width: Option<Pixels>,
        pills: &[(std::ops::Range<usize>, Size<Pixels>)],
        window: &Window,
        cx: &App,
    ) -> InlineLayout {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let color = Hsla::from(cx.theme().palette.text.primary);
        InlineLayout::shape(
            InlineShapeRequest {
                text: self.buffer.text(),
                font: style.font(),
                font_size,
                line_height,
                color,
                wrap_width,
                spans: &[],
                pills,
            },
            window,
        )
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return self.buffer.cursor();
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        self.buffer.snap_to_grapheme(shaped.offset_for_point(at))
    }

    fn pill_at(&self, position: Point<Pixels>) -> Option<std::ops::Range<usize>> {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return None;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        shaped.pill_range_for_point(at)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.claim_active_selection(cx);
        self.selecting = true;
        let prev = self.buffer.selected();
        let index = self.index_at(event.position);
        let pill = self.pill_at(event.position);
        match (event.click_count, event.modifiers.shift) {
            (1, true) => self.buffer.select_to(index),
            (2, _) => {
                if let Some(range) = pill {
                    self.buffer.move_to(range.start);
                    self.buffer.select_to(range.end);
                } else {
                    self.buffer.select_word_at(index);
                }
            }
            (n, _) if n >= 3 => self.buffer.select_line_at(index),
            _ => self.buffer.move_to(index),
        }
        if self.buffer.selected() != prev {
            self.notify_shell(cx);
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        let prev = self.buffer.selected();
        let index = self.index_at(event.position);
        self.buffer.select_to(index);
        if self.buffer.selected() != prev {
            self.notify_shell(cx);
            cx.notify();
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mods = event.keystroke.modifiers;
        if mods.secondary(cx) && !mods.alt && !mods.shift {
            match event.keystroke.key.as_str() {
                "c" => {
                    if self.copy_selection(cx) {
                        cx.stop_propagation();
                    }
                }
                "a" => {
                    self.claim_active_selection(cx);
                    self.buffer.select_all();
                    self.notify_shell(cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
        } else if event.keystroke.key == "escape"
            && !mods.control
            && !mods.alt
            && !mods.platform
            && !self.buffer.selected().is_empty()
        {
            self.clear_selection(cx);
            cx.stop_propagation();
        }
    }
}

impl Render for SelectableMessage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = self.selector.clone();
        div()
            .id(self.id.clone())
            .debug_selector(move || selector.clone())
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .text_style(TYPE_BODY)
            .text_color(cx.theme().palette.text.primary)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .child(SelectableMessageElement {
                message: cx.entity(),
            })
    }
}

struct SelectableMessageElement {
    message: Entity<SelectableMessage>,
}

struct SelectableRequestState {
    pills: Vec<AnyElement>,
    pill_sizes: Vec<(std::ops::Range<usize>, Size<Pixels>)>,
}

struct SelectablePrepaint {
    shaped: Rc<InlineLayout>,
    selection: Vec<gpui::PaintQuad>,
    pills: Vec<AnyElement>,
}

impl Element for SelectableMessageElement {
    type RequestLayoutState = SelectableRequestState;
    type PrepaintState = SelectablePrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (selected, specs) = {
            let msg = self.message.read(cx);
            (msg.buffer.selected(), msg.pills.clone())
        };
        let mut pills = Vec::with_capacity(specs.len());
        let mut pill_sizes = Vec::with_capacity(specs.len());
        for spec in &specs {
            let pill_selected = selected.start < spec.range.end && selected.end > spec.range.start;
            let mut el = inline_mention_pill(spec, pill_selected, cx);
            let measured = el.layout_as_root(
                size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                window,
                cx,
            );
            pills.push(el);
            pill_sizes.push((spec.range.clone(), measured));
        }

        let style = Style::default();
        let message = self.message.clone();
        let sizes = pill_sizes.clone();
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let wrap_width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent => Some(px(0.)),
                AvailableSpace::MaxContent => None,
            });
            let shaped = message
                .read(cx)
                .shape_inline(wrap_width, &sizes, window, cx);
            let width = known.width.unwrap_or(shaped.content_width);
            size(width, shaped.content_height)
        });
        (layout, SelectableRequestState { pills, pill_sizes })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> SelectablePrepaint {
        let palette = cx.theme().palette;
        let shaped = Rc::new(self.message.read(cx).shape_inline(
            Some(bounds.size.width),
            &state.pill_sizes,
            window,
            cx,
        ));
        let selected = self.message.read(cx).buffer.selected();
        let selection = if !selected.is_empty() {
            shaped.selection_quads(selected, bounds.origin, Hsla::from(palette.selection.bg))
        } else {
            Vec::new()
        };
        let mut pills = std::mem::take(&mut state.pills);
        shaped.prepaint_pills(&mut pills, bounds.origin, window, cx);
        let stored = shaped.clone();
        self.message.update(cx, |msg, _| {
            msg.bounds = Some(bounds);
            msg.shaped = Some(stored);
        });
        SelectablePrepaint {
            shaped,
            selection,
            pills,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut SelectablePrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let selecting = self.message.read(cx).selecting;
        if selecting {
            let msg_move = self.message.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && !bounds.contains(&event.position) {
                    msg_move.update(cx, |msg, cx| msg.mouse_move(event, window, cx));
                }
            });
            let msg_up = self.message.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    msg_up.update(cx, |msg, cx| msg.mouse_up(event, window, cx));
                }
            });
        }
        let selection = std::mem::take(&mut prepaint.selection);
        prepaint.shaped.paint(
            InlinePaint {
                bounds,
                origin: bounds.origin,
                selection,
                pills: &mut prepaint.pills,
                caret: None,
            },
            window,
            cx,
        );
    }
}

/// Compact always-visible Copy and Reply/Quote icon buttons for a room message bubble.
fn message_action_icons(
    line: &RoomLine,
    speaker_name: String,
    selected_text: Option<&str>,
    selectable: Option<Entity<SelectableMessage>>,
    frame: &RoomFrame,
) -> Vec<AnyElement> {
    if line.text.is_empty() {
        return Vec::new();
    }
    let has_selection = selected_text.is_some();
    let quote_source = selected_text.unwrap_or(line.text.as_str()).to_owned();
    let team_id = frame.team.id;
    let answers_replies = frame.answers_replies;
    let mut icons = Vec::with_capacity(2);
    if let Some(msg) = selectable.clone() {
        let copy_btn = IconButton::new(format!("room-copy-{}", line.id), IconName::Copy, "Copy")
            .size(ButtonSize::Compact)
            .surface(Surface::Canvas)
            .on_click(move |_, cx| {
                msg.read(cx).copy_selection_or_all(cx);
            });
        icons.push(
            TooltipTrigger::new(format!("room-copy-tip-{}", line.id), "Copy", copy_btn)
                .into_any_element(),
        );
    }
    let reply_tip = if has_selection {
        "Quote selection"
    } else {
        "Reply"
    };
    let shell = frame.shell.clone();
    let id = line.id.clone();
    let clear_msg = selectable;
    let reply_btn = IconButton::new(
        format!("room-reply-{}", line.id),
        IconName::MessageSquare,
        reply_tip,
    )
    .size(ButtonSize::Compact)
    .surface(Surface::Canvas)
    .on_click(move |window, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.quote_room_line(
                team_id,
                RoomQuoteTarget {
                    line: id.clone(),
                    speaker: speaker_name.clone(),
                    excerpt: quote_source.clone(),
                    answers_replies,
                },
                window,
                cx,
            );
        });
        if let Some(msg) = &clear_msg {
            msg.update(cx, |msg, cx| msg.clear_selection(cx));
        }
    });
    icons.push(
        TooltipTrigger::new(format!("room-reply-tip-{}", line.id), reply_tip, reply_btn)
            .into_any_element(),
    );
    icons
}

/// One line: a person's bubble on the right, or a bot's row with its character, name, Lead tag, time,
/// selectable text with inline mention pills, Copy/Reply icon buttons, and its task, routine or choice card.
fn line_view(
    index: usize,
    line: &RoomLine,
    frame: &RoomFrame,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (team, shell) = (&frame.team, &frame.shell);
    let palette = theme.palette;
    let selectable = (!line.text.is_empty()).then(|| {
        let parsed_mentions = parse_room_inline_mentions(&line.text, team);
        let inline_pills = room_inline_pill_specs(&line.id, &parsed_mentions, team);
        let state_id = ElementId::Name(SharedString::from(format!(
            "room-msg-text:{}:{index}:{}",
            team.id.0, line.id
        )));
        let selector = format!("room-message-text-{}", line.id);
        let active_selection = frame.active_selection.clone();
        let shell_weak = shell.clone();
        let initial_text = line.text.clone();
        let initial_pills = inline_pills.clone();
        let entity = window.use_keyed_state(state_id.clone(), cx, |_, cx| {
            SelectableMessage::new(
                state_id,
                selector,
                &initial_text,
                initial_pills,
                active_selection,
                shell_weak,
                cx,
            )
        });
        entity.update(cx, |msg, cx| {
            msg.set_content_if_changed(&line.text, inline_pills, cx)
        });
        entity
    });
    let selected_text = selectable
        .as_ref()
        .and_then(|msg| msg.read(cx).selected_text());

    match &line.speaker {
        Speaker::Person => {
            let action_icons = message_action_icons(
                line,
                "You".to_owned(),
                selected_text.as_deref(),
                selectable.clone(),
                frame,
            );
            let actions = div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(palette.text.tertiary)
                        .child(line.time.clone()),
                )
                .children(action_icons);
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(SPACE_1))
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
                        .when_some(selectable, |bubble, msg| bubble.child(msg)),
                )
                .child(actions)
                .into_any_element()
        }
        speaker => {
            let published_state = published_message_character_state(team.reach);
            let (name, badge, character, char_state) = match speaker {
                Speaker::Bot {
                    name,
                    lead,
                    character,
                    ..
                } => (
                    name.clone(),
                    lead.then_some(("Lead", BadgeTone::Accent)),
                    *character,
                    published_state,
                ),
                Speaker::Swarm {
                    kind,
                    name,
                    character,
                    ..
                } => {
                    let badge = match kind {
                        SwarmSenderKind::Coordinator => Some(("Coordinator", BadgeTone::Accent)),
                        SwarmSenderKind::Monitor => Some(("Monitor", BadgeTone::Info)),
                        SwarmSenderKind::Worker => Some(("Worker", BadgeTone::Neutral)),
                        SwarmSenderKind::Unknown => None,
                    };
                    let character = match kind {
                        SwarmSenderKind::Coordinator => team_effective_character(team),
                        _ => *character,
                    };
                    (name.clone(), badge, character, published_state)
                }
                Speaker::Room => (
                    ROOM_SPEAKER.to_owned(),
                    None,
                    team_effective_character(team),
                    published_state,
                ),
                _ => (
                    "A removed bot".to_owned(),
                    None,
                    team_effective_character(team),
                    CharacterState::Unreachable,
                ),
            };
            let name_color = speaker_agent_kind(speaker, team)
                .and_then(|kind| frame.brands.get(kind))
                .map_or(palette.text.primary, |brand| {
                    brand_name_color(brand, palette.surface.canvas)
                });
            let action_icons = message_action_icons(
                line,
                name.clone(),
                selected_text.as_deref(),
                selectable.clone(),
                frame,
            );
            let meta = div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .mr(px(SPACE_1))
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(name_color)
                        .debug_selector({
                            let id = line.id.clone();
                            move || format!("room-speaker-name-{id}")
                        })
                        .child(name.clone()),
                )
                .when_some(badge, |meta, (tag, tone)| {
                    meta.child(div().mr(px(SPACE_1)).child(Badge::tag(tag).tone(tone)))
                })
                .child(
                    div()
                        .mr(px(SPACE_1))
                        .text_style(TYPE_CAPTION)
                        .text_color(palette.text.tertiary)
                        .child(line.time.clone()),
                )
                .children(action_icons);
            let body = div()
                .flex()
                .flex_1()
                .flex_col()
                .gap(px(SPACE_1))
                .min_w_0()
                .child(meta)
                .children(line.quote.as_deref().map(|quote| quote_view(quote, theme)))
                .when_some(selectable, |body, msg| body.child(msg))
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
                    div()
                        .flex_none()
                        .debug_selector({
                            let id = line.id.clone();
                            move || format!("room-line-char-{id}")
                        })
                        .child(
                            TeamCharacterMark::new(team_shape(character), name)
                                .id(format!("room-line-char-{}", line.id))
                                .size(SIZE_AVATAR_MD)
                                .state(char_state),
                        ),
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

/// The Conference room composer dock: optional non-send notice or reply banner centered above the shared
/// Workspaces `Composer`.
fn composer_dock(frame: &RoomFrame, theme: &Theme) -> impl IntoElement {
    let mut strip = div()
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .mx_auto()
        .px(px(SPACE_4))
        .flex()
        .flex_col()
        .gap(px(SPACE_2));
    let mut has_strip = false;
    if let Some(text) = &frame.notice {
        has_strip = true;
        strip = strip.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.status.danger_fg)
                .debug_selector(|| "room-notice".to_owned())
                .child(text.clone()),
        );
    }
    if let Some(quote) = &frame.replying {
        has_strip = true;
        let cancel = frame.shell.clone();
        strip = strip.child(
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
                ),
        );
    }
    div()
        .flex_none()
        .pb(px(SPACE_3))
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .when(has_strip, |dock| dock.child(strip))
        .child(frame.composer.clone())
}

fn note(text: &str, theme: &Theme) -> gpui::Div {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.tertiary)
        .child(text.to_owned())
}

static TYPING_EPOCH: OnceLock<Instant> = OnceLock::new();
const TYPING_PULSE_PERIOD_SECS: f32 = 1.2;

/// Animated typing bubble/rows for active Coordinator, Monitor, workers, or bots.
fn typing_rows(
    entries: &[TypingEntry],
    theme: &Theme,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let reduced = cx.reduce_motion();
    let dot_opacities = if reduced {
        [0.75_f32; 3]
    } else {
        window.request_animation_frame();
        let elapsed = TYPING_EPOCH
            .get_or_init(Instant::now)
            .elapsed()
            .as_secs_f32();
        [0, 1, 2].map(|idx| {
            let phase =
                ((elapsed / TYPING_PULSE_PERIOD_SECS) - (idx as f32) * 0.18).rem_euclid(1.0);
            let wave = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
            0.25 + 0.75 * wave
        })
    };

    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .debug_selector(|| "room-typing".to_owned())
        .children(entries.iter().enumerate().map(|(index, entry)| {
            let dots = div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .debug_selector(move || format!("room-typing-dots-{index}"))
                .children(dot_opacities.into_iter().map(|opacity| {
                    div()
                        .size(px(5.0))
                        .rounded(px(RADIUS_FULL))
                        .bg(theme.palette.text.tertiary)
                        .opacity(opacity)
                }));
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_3))
                .debug_selector(move || format!("room-typing-row-{index}"))
                .child(
                    div()
                        .flex_none()
                        .debug_selector(move || format!("room-typing-char-{index}"))
                        .child(
                            TeamCharacterMark::new(entry.shape, entry.name.clone())
                                .id(format!("room-typing-char-{index}"))
                                .size(SIZE_AVATAR_MD)
                                .state(CharacterState::Working),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(RADIUS_LG))
                        .bg(theme.palette.surface.raised)
                        .border_1()
                        .border_color(theme.palette.border.subtle)
                        .child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(theme.palette.text.secondary)
                                .child(entry.label.clone()),
                        )
                        .child(dots),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::TeamPage;
    use crate::service::fixtures::team;
    use crate::service::{
        Command, Refusal, RoomCommand, StoreUpdate, SwarmCommand, TeamRoomRead, TeamSwarmRead,
        TeamsRead,
    };
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::team_room::{RoomAuthor, TeamRoomMessage};
    use massorca_protocol::methods::teams::{
        Bot as WireBot, MissionStatus, MissionTask, MissionTaskQueueState, MonitorState,
        SwarmCharacter, SwarmWorker, SwarmWorkerStatus, SystemRoleKind, TeamLaneQueue, TeamMission,
        TeamRoomSwarmSender, TeamSwarmConfig, TeamSwarmState, TeamSystemRole,
    };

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
    fn conference_uses_shared_composer_without_start_at_once_or_just_ask(cx: &mut TestAppContext) {
        use crate::service::TeamCommand;

        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("composer-column").is_some());
        assert!(cx.debug_bounds("composer-primary").is_some());
        assert!(cx.debug_bounds("composer-access").is_some());
        assert!(
            cx.debug_bounds("button:room-receiver").is_none(),
            "To: recipient selector dropdown is removed"
        );
        assert!(
            cx.debug_bounds("room-start").is_none(),
            "Start at once checkbox is removed"
        );
        assert!(
            cx.debug_bounds("room-ask").is_none(),
            "Just ask checkbox is removed"
        );
        let composer = rig
            .shell
            .read_with(cx, |shell, _| shell.room_composer_entity(TeamId(1)))
            .expect("room has shared Composer");
        composer.update(cx, |_, cx| {
            cx.emit(ComposerEvent::AccessChanged(0));
        });
        cx.run_until_parked();
        let set_access = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Team(TeamCommand::SetAccess { team, access, .. }) => Some((team, access)),
            _ => None,
        });
        assert_eq!(set_access, Some(("t1".into(), TeamAccess::Default)));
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
        type_line(&rig, cx, "Add magic link sign-in");
        click(cx, "composer-primary");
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
            cx.debug_bounds("composer-error").is_some(),
            "the refusal shows inside the composer"
        );
        rig.shell.read_with(cx, |shell, cx| {
            let composer = shell
                .room_composer_entity(TeamId(1))
                .expect("the room has its composer");
            assert_eq!(
                composer.read(cx).draft(cx),
                "Add magic link sign-in",
                "the text stays in the composer"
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
        click(cx, "composer-primary");
        while let Some(command) = rig.script.next() {
            assert!(
                !matches!(command, Command::Room(RoomCommand::Post { .. })),
                "a room the service cannot read sends nothing"
            );
        }
    }

    #[gpui::test]
    fn without_a_receiver_dropdown_at_mention_targets_bot_and_plain_text_defaults_to_coordinator(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::team_room::TeamRoomPosted;

        let (mut rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        record.bots = vec![bot("b1", "Mara", false), bot("b2", "Bruno", true)];
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(swarm_snapshot(false)),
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
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("button:room-receiver").is_none());

        // Plain message without `@` defaults to Coordinator (`to: None`, `route: Some(true)`).
        type_line(&rig, cx, "Summarize status");
        click(cx, "composer-primary");
        let (params, reply) = std::iter::from_fn(|| rig.script.next())
            .find_map(|cmd| match cmd {
                Command::Room(RoomCommand::Post { params, reply }) => Some((params, reply)),
                _ => None,
            })
            .expect("Send posts plain message");
        assert_eq!(params.to, None);
        assert_eq!(params.route, Some(true));
        let _ = reply.send(Ok(TeamRoomPosted {
            messages: Vec::new(),
        }));
        cx.run_until_parked();

        // Targeting a specific bot uses `@BotName` directly in the text/chips.
        type_line(&rig, cx, "@Mara check the logs");
        click(cx, "composer-primary");
        draw(cx);
        let opt_target = rig.shell.read_with(cx, |shell, _| {
            shell
                .room_page
                .optimistic_typing
                .as_ref()
                .map(|opt| opt.target.clone())
        });
        assert_eq!(opt_target.as_deref(), Some("Mara"));
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts @Mara message");
        };
        assert_eq!(params.text, "@Mara check the logs");
        assert_eq!(params.to, None);
        assert_eq!(params.route, Some(true));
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
        type_line(&rig, cx, "Check the logs");
        click(cx, "composer-primary");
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
        rig.shell.update(cx, |shell, cx| {
            let composer = shell
                .room_composer_entity(TeamId(1))
                .expect("the room has its composer");
            composer.update(cx, |composer, cx| composer.set_draft(text, cx));
        });
    }

    #[gpui::test]
    fn a_working_bot_types_and_a_reply_to_its_line_sends_reply_without_just_ask(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(replies_read(true, &["Mara"]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-typing").is_some(), "Mara is typing…");
        assert!(cx.debug_bounds("room-typing-char-0").is_some());
        assert!(cx.debug_bounds("room-typing-dots-0").is_some());
        assert!(cx.debug_bounds("room-ask").is_none());

        click(cx, "icon-button:room-reply-Parsed");
        assert!(cx.debug_bounds("room-replying").is_some());
        type_line(&rig, cx, "Why so slow?");
        click(cx, "composer-primary");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the reply");
        };
        assert_eq!(params.reply_to.as_deref(), Some("Parsed"));
        assert_eq!(params.ask, None);

        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-replying").is_none(), "sent once");
    }

    #[gpui::test]
    fn a_host_without_replies_quotes_into_composer_without_reply_banner_and_offers_no_just_ask(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = open_room(cx);
        rig.updates
            .send(replies_read(false, &[]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-bot-line").is_some());
        assert!(cx.debug_bounds("icon-button:room-copy-Parsed").is_some());
        assert!(cx.debug_bounds("icon-button:room-reply-Parsed").is_some());
        assert!(cx.debug_bounds("button:room-reply-Parsed").is_none());
        assert!(cx.debug_bounds("room-ask").is_none());
        assert!(cx.debug_bounds("room-typing").is_none());

        click(cx, "icon-button:room-reply-Parsed");
        assert!(cx.debug_bounds("room-replying").is_none());
        rig.shell.read_with(cx, |shell, cx| {
            let composer = shell.room_composer_entity(TeamId(1)).expect("composer");
            assert_eq!(composer.read(cx).draft(cx), "> Mara: Parsed\n");
        });
    }

    #[gpui::test]
    fn an_at_word_inserts_inline_mention_pills_and_sends_structured_tokens(
        cx: &mut TestAppContext,
    ) {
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
            mentions: vec![
                RoomMention {
                    kind: RoomMentionKind::Bot,
                    id: "b1".into(),
                    label: "Mara".into(),
                    insert: "@Mara".into(),
                    project: None,
                },
                RoomMention {
                    kind: RoomMentionKind::Team,
                    id: "t2".into(),
                    label: "Design".into(),
                    insert: "@team:Design".into(),
                    project: None,
                },
                RoomMention {
                    kind: RoomMentionKind::File,
                    id: "src/lib.rs".into(),
                    label: "src/lib.rs".into(),
                    insert: "@file:src/lib.rs".into(),
                    project: Some("Core".into()),
                },
            ],
        }));
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("composer-mention-menu").is_some(),
            "shared Composer mention popover opens"
        );
        assert!(
            cx.debug_bounds("composer-mention-bot-char-0").is_some(),
            "bot row renders its TeamCharacterMark icon"
        );
        assert!(cx.debug_bounds("composer-mention-bot-char-1").is_none());
        assert!(cx.debug_bounds("composer-mention-file-icon-2").is_some());

        // Pick Mara -> inserts `@Mara ` inline at cursor inside TextArea (no top tag row).
        click(cx, "composer-mention-row-0");
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, cx| {
            let composer = shell.room_composer_entity(TeamId(1)).expect("the composer");
            assert_eq!(composer.read(cx).draft(cx), "ask @Mara ");
            assert_eq!(composer.read(cx).mention_chips().len(), 1);
        });
        assert!(cx.debug_bounds("composer-mention-menu").is_none());
        assert!(cx.debug_bounds("composer-mention-chip-1").is_none());
        assert!(cx.debug_bounds("composer-inline-mention-1").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-char-1").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-kind-1").is_some());

        // Add a Project mention pill inline after typing further.
        let composer = rig
            .shell
            .read_with(cx, |shell, _| shell.room_composer_entity(TeamId(1)))
            .expect("the composer");
        composer.update_in(cx, |composer, window, cx| composer.focus(window, cx));
        cx.run_until_parked();
        cx.simulate_input("about @du");
        cx.run_until_parked();
        let mut answered_mentions = false;
        while let Some(cmd) = rig.script.next() {
            if let Command::Room(RoomCommand::Mentions { reply, .. }) = cmd {
                answered_mentions = true;
                let _ = reply.send(Ok(RoomMentions {
                    mentions: vec![RoomMention {
                        kind: RoomMentionKind::Project,
                        id: "p1".into(),
                        label: "duwest".into(),
                        insert: "@project:duwest".into(),
                        project: None,
                    }],
                }));
            }
        }
        assert!(answered_mentions, "second @ word asks for suggestions");
        cx.run_until_parked();
        draw(cx);
        click(cx, "composer-mention-row-0");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("composer-inline-mention-1").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-2").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-icon-2").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-kind-2").is_some());

        // Sending preserves both inline structured tokens in place.
        click(cx, "composer-primary");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the serialized inline mention tokens");
        };
        assert_eq!(params.text, "ask @Mara about @project:duwest");
    }

    fn swarm_snapshot(running: bool) -> TeamSwarmState {
        let worker_status = if running {
            SwarmWorkerStatus::Running
        } else {
            SwarmWorkerStatus::Completed
        };
        let worker = SwarmWorker {
            id: "w1".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "parser-worker".into(),
            role: "Parser".into(),
            brief: "Parse logs".into(),
            character: SwarmCharacter::Hexagon,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: worker_status,
            task_id: Some("k1".into()),
            session_id: Some("s1".into()),
            workspace_id: None,
            branch: Some("swarm/parser".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
        };
        let mt_running = MissionTask {
            id: "mt1".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k1".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w1".into()),
            worker_name: Some("parser-worker".into()),
            worker_character: Some(SwarmCharacter::Hexagon),
            role: "Parser".into(),
            brief: "Parse logs".into(),
            read_only: false,
            queue_state: if running {
                MissionTaskQueueState::Running
            } else {
                MissionTaskQueueState::Done
            },
            queue_position: 1,
            workspace_id: None,
            branch: Some("swarm/parser".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: vec![
                TeamSystemRole {
                    id: "t1:coordinator".into(),
                    team_id: "t1".into(),
                    role: SystemRoleKind::Coordinator,
                    character: SwarmCharacter::Triangle,
                    kind: "claude".into(),
                    model: None,
                    effort: None,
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
            monitor_state: if running {
                MonitorState::Awake
            } else {
                MonitorState::Sleeping
            },
            missions: vec![TeamMission {
                id: "m1".into(),
                team_id: "t1".into(),
                room_message_id: None,
                title: "Refactor parser".into(),
                goal: "Split parser into modules and verify tests".into(),
                status: if running {
                    MissionStatus::Active
                } else {
                    MissionStatus::Completed
                },
                coordinator_session_id: None,
                monitor_state: if running {
                    MonitorState::Awake
                } else {
                    MonitorState::Sleeping
                },
                monitor_last_check_at_ms: None,
                tasks: vec![mt_running.clone()],
                workers: vec![worker.clone()],
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            active_workers: vec![worker],
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: u32::from(running),
                queued_count: 1,
                running: if running {
                    vec![mt_running]
                } else {
                    Vec::new()
                },
                queued: Vec::new(),
            },
            room_senders: vec![TeamRoomSwarmSender {
                message_id: "coord-msg".into(),
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t1:coordinator".into()),
                name: "Coordinator".into(),
                character: SwarmCharacter::Triangle,
            }],
        }
    }

    #[gpui::test]
    fn active_work_groups_panel_collapses_expands_and_keeps_composer_always_unlocked(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[]);
        // Zero permanent user bots — Swarm Coordinator + ephemeral worker are active.
        let record = team("t1", "Desarrollo");
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(swarm_snapshot(true)),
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
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        let coord_line = line(RoomAuthor::Bot, None, "coord-msg");
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 1,
                answers_cards: true,
                answers_replies: true,
                typing: vec!["Coordinator".into(), "parser-worker".into()],
                delegations: Vec::new(),
                room: Ok(vec![coord_line]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // Collapsible Active Work Groups panel renders mission, monitor, counts, and ephemeral workers.
        assert!(cx.debug_bounds("room-work-groups").is_some());
        assert!(cx.debug_bounds("room-work-groups-counts").is_some());
        assert!(cx.debug_bounds("room-monitor-state").is_some());
        assert!(cx.debug_bounds("room-work-groups-body").is_some());
        assert!(cx.debug_bounds("room-work-group").is_some());
        assert!(cx.debug_bounds("room-ephemeral-workers").is_some());
        assert!(cx.debug_bounds("room-bot-line").is_some());

        // Collapsing hides the body and clicking again restores it.
        click(cx, "room-work-groups-toggle");
        assert!(cx.debug_bounds("room-work-groups-body").is_none());
        click(cx, "room-work-groups-toggle");
        assert!(cx.debug_bounds("room-work-groups-body").is_some());

        // Composer remains unlocked while missions/workers/typing are active (even with 0 user bots).
        assert!(cx.debug_bounds("room-notice").is_none());
        type_line(&rig, cx, "@Co");
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("composer-mention-menu").is_some(),
            "@Coordinator mention suggestion renders immediately in shared popover"
        );
        assert!(
            cx.debug_bounds("composer-mention-bot-char-0").is_some(),
            "@Coordinator renders its TeamCharacterMark"
        );
        type_line(&rig, cx, "@Coordinator status?");
        click(cx, "composer-primary");
        let posted = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Room(RoomCommand::Post { params, .. }) => Some(params),
            _ => None,
        });
        let params = posted.expect("composer stays unlocked and posts during active Swarm mission");
        assert_eq!(params.text, "@Coordinator status?");

        // Cancelling the mission from the work group panel dispatches team.mission_cancel.
        click(cx, "button:room-mission-cancel-m1");
        let cancelled = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Swarm(SwarmCommand::CancelMission { team, params, .. }) => {
                Some((team, params.mission))
            }
            _ => None,
        });
        assert_eq!(cancelled, Some(("t1".into(), "m1".into())));
    }

    #[gpui::test]
    fn swarm_mode_defaults_to_coordinator_with_non_empty_bots_and_shows_optimistic_animated_typing(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::team_room::TeamRoomPosted;

        let (mut rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        // Multiple bots with no lead would show "To: choose on a card" without Swarm Mode.
        record.bots = vec![bot("b1", "Mara", false), bot("b2", "Bruno", true)];
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(swarm_snapshot(false)),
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
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        rig.updates
            .send(room_read(Vec::new()))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // No `To:` dropdown exists; Swarm Mode defaults to Coordinator automatically.
        assert!(cx.debug_bounds("button:room-receiver").is_none());

        // Sending without picking a bot or `@bot` routes to Coordinator (to = None, route = Some(true))
        // and immediately renders the optimistic animated Coordinator typing row before server reply.
        type_line(&rig, cx, "Plan the release");
        click(cx, "composer-primary");
        draw(cx);
        assert!(
            cx.debug_bounds("room-typing").is_some(),
            "optimistic typing row shows immediately on send"
        );
        assert!(cx.debug_bounds("room-typing-row-0").is_some());
        assert!(cx.debug_bounds("room-typing-char-0").is_some());
        assert!(cx.debug_bounds("room-typing-dots-0").is_some());

        let (params, reply) = std::iter::from_fn(|| rig.script.next())
            .find_map(|cmd| match cmd {
                Command::Room(RoomCommand::Post { params, reply }) => Some((params, reply)),
                _ => None,
            })
            .expect("Send posts the message");
        assert_eq!(params.to, None);
        assert_eq!(params.route, Some(true));

        let person_line = line(RoomAuthor::Person, None, "Plan the release");
        let _ = reply.send(Ok(TeamRoomPosted {
            messages: vec![person_line.clone()],
        }));
        cx.run_until_parked();
        draw(cx);
        // Optimistic typing stays until the newer TeamRoomRead arrives.
        assert!(cx.debug_bounds("room-typing").is_some());

        // Server read reconciles with Coordinator + Monitor typing, then clears when idle.
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: vec!["Coordinator".into(), "Monitor".into()],
                delegations: Vec::new(),
                room: Ok(vec![person_line.clone()]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-typing-row-0").is_some());
        assert!(cx.debug_bounds("room-typing-row-1").is_some());

        let coord_reply = line(RoomAuthor::Bot, None, "coord-msg");
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 3,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(vec![person_line, coord_reply]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-typing").is_none(),
            "typing row clears once server read reports no active typers"
        );
    }

    #[gpui::test]
    fn bot_and_swarm_names_use_contrast_checked_agent_brand_colors_in_light_and_dark_themes(
        cx: &mut TestAppContext,
    ) {
        use crate::service::ExtensionsRead;
        use massorca_protocol::methods::extensions::{
            AgentItem, Banner, ExtensionItem, ExtensionState, Listing, Risk, UninstallEffects,
        };
        use massorca_ui::Appearance;

        // Pure color contrast selection works across dark & light surfaces.
        let brand = AgentBrand {
            first: Color::rgba8(0x18, 0x18, 0x1b, 1.0),
            second: Some(Color::rgba8(0xf5, 0x9e, 0x0b, 1.0)),
        };
        assert_eq!(
            brand_name_color(&brand, Theme::new(Appearance::Dark).palette.surface.canvas),
            brand.second.unwrap()
        );
        assert_eq!(
            brand_name_color(&brand, Theme::new(Appearance::Light).palette.surface.canvas),
            brand.first
        );

        let (rig, cx) = open_room(cx);
        let claude_pkg = ExtensionItem {
            id: "massorca.claude".to_owned(),
            name: "Claude".to_owned(),
            description: "Claude agent".to_owned(),
            version: "1.0.0".to_owned(),
            publisher: "massorca".to_owned(),
            state: ExtensionState::Enabled,
            installed: None,
            listing: Listing {
                category: "agents".to_owned(),
                banner: Some(Banner {
                    colors: vec!["#18181b".to_owned(), "#f59e0b".to_owned()],
                    ..crate::service::fixtures::base_banner()
                }),
                ..crate::service::fixtures::base_listing()
            },
            permissions: Vec::new(),
            risk: Risk {
                ..crate::service::fixtures::base_risk()
            },
            readme: None,
            agents: vec![AgentItem {
                id: "claude".to_owned(),
                ..crate::service::fixtures::base_agent_item()
            }],
            programs: Vec::new(),
            detected: None,
            settings: Vec::new(),
            uninstall: UninstallEffects {
                ..crate::service::fixtures::base_uninstall_effects()
            },
            problem: None,
        };
        rig.updates
            .send(StoreUpdate::Extensions(ExtensionsRead {
                number: 1,
                installed: Ok(vec![claude_pkg]),
                catalogue: Ok(Vec::new()),
                history: Default::default(),
            }))
            .expect("store listens");
        rig.updates
            .send(room_read(vec![line(
                RoomAuthor::Bot,
                Some(("b1", "Mara")),
                "Brand color check",
            )]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-speaker-name-Brand color check")
                .is_some()
        );

        // Verify resolved RoomFrame carries brand colors and picks contrast-checked colors in both themes.
        rig.shell.update_in(cx, |shell, window, cx| {
            Theme::set(Appearance::Light, cx);
            let frame = shell.room_frame(window, cx).expect("room frame");
            let claude_brand = frame.brands.get("claude").expect("claude brand resolved");
            assert_eq!(
                brand_name_color(claude_brand, cx.theme().palette.surface.canvas),
                claude_brand.first
            );
            Theme::set(Appearance::Dark, cx);
            assert_eq!(
                brand_name_color(claude_brand, cx.theme().palette.surface.canvas),
                claude_brand.second.unwrap()
            );
        });
    }

    #[gpui::test]
    fn message_bodies_are_selectable_copyable_with_ctrl_c_and_always_show_copy_and_reply_icon_buttons(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = open_room(cx);
        rig.updates
            .send(room_read(vec![
                line(RoomAuthor::Person, None, "alpha beta gamma"),
                line(RoomAuthor::Bot, Some(("b1", "Mara")), "hello world snippet"),
            ]))
            .expect("the store listens");
        cx.run_until_parked();
        draw(cx);

        // Always-visible compact Copy & Reply icon buttons exist from the start on user and bot bubbles,
        // with no loose Copy / Reply / Quote text buttons.
        assert!(
            cx.debug_bounds("icon-button:room-copy-alpha beta gamma")
                .is_some()
        );
        assert!(
            cx.debug_bounds("icon-button:room-reply-alpha beta gamma")
                .is_some()
        );
        assert!(
            cx.debug_bounds("icon-button:room-copy-hello world snippet")
                .is_some()
        );
        assert!(
            cx.debug_bounds("icon-button:room-reply-hello world snippet")
                .is_some()
        );
        assert!(
            cx.debug_bounds("button:room-copy-hello world snippet")
                .is_none()
        );
        assert!(
            cx.debug_bounds("button:room-reply-hello world snippet")
                .is_none()
        );
        assert!(
            cx.debug_bounds("button:room-quote-hello world snippet")
                .is_none()
        );

        // Clicking Copy without an active selection copies the full message text.
        click(cx, "icon-button:room-copy-hello world snippet");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("hello world snippet")
        );

        let bot_text_bounds = cx
            .debug_bounds("room-message-text-hello world snippet")
            .expect("bot message renders selectable text");
        // Drag-select a substring of the message body, then verify Ctrl+C / Cmd+C copies it.
        let start_point = point(
            bot_text_bounds.left() + px(1.0),
            bot_text_bounds.top() + bot_text_bounds.size.height * 0.5,
        );
        let end_point = point(
            bot_text_bounds.left() + px(38.0),
            bot_text_bounds.top() + bot_text_bounds.size.height * 0.5,
        );
        cx.simulate_mouse_move(start_point, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(
            start_point,
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            end_point,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_up(end_point, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);

        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("Ctrl+C / Cmd+C copies selected text");
        assert!(!copied.is_empty());
        assert!("hello world snippet".starts_with(&copied));

        // Quote selection into the composer preserving `reply_to` and the quote banner.
        click(cx, "icon-button:room-reply-hello world snippet");
        assert!(cx.debug_bounds("room-replying").is_some());
        let banner_quote = rig
            .shell
            .read_with(cx, |shell, _| shell.room_page.reply.clone());
        assert_eq!(
            banner_quote,
            Some((
                TeamId(1),
                "hello world snippet".to_owned(),
                format!("Mara: {copied}")
            ))
        );
        type_line(&rig, cx, "Confirming");
        click(cx, "composer-primary");
        let Some(Command::Room(RoomCommand::Post { params, reply })) = rig.script.next() else {
            panic!("Send posts quoted reply");
        };
        assert_eq!(params.reply_to.as_deref(), Some("hello world snippet"));
        assert_eq!(params.text, "Confirming");
        let _ = reply.send(Ok(massorca_protocol::methods::team_room::TeamRoomPosted {
            messages: Vec::new(),
        }));
        cx.run_until_parked();

        // Replying to a person's message without selection also populates the quote banner & reply_to.
        assert!(
            cx.debug_bounds("room-message-text-alpha beta gamma")
                .is_some()
        );
        click(cx, "icon-button:room-reply-alpha beta gamma");
        let person_quote = rig
            .shell
            .read_with(cx, |shell, _| shell.room_page.reply.clone());
        assert_eq!(
            person_quote,
            Some((
                TeamId(1),
                "alpha beta gamma".to_owned(),
                "You: alpha beta gamma".to_owned()
            ))
        );
    }

    #[gpui::test]
    fn multiline_and_paragraph_drag_selection_copies_full_selection_and_renders_inline_mention_pills(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        record.team.character = TeamCharacter::Blob;
        record.bots = vec![bot("b1", "Mara", false)];
        let mut swarm = swarm_snapshot(true);
        swarm.system_roles[0].character = SwarmCharacter::Hexagon;

        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(swarm),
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
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        let multiline_body = "First line with @project:duwest and @Mara.\n\nSecond paragraph mentions @file:src/main.rs, @team:Core, @Coordinator, @Monitor, and @parser-worker across multiple lines.";
        let mut coord_msg = line(RoomAuthor::Bot, None, multiline_body);
        coord_msg.id = "coord-msg".into();
        let mut monitor_msg = line(RoomAuthor::Bot, None, "Monitor status OK");
        monitor_msg.id = "monitor-msg".into();
        monitor_msg.bot_name = Some("Monitor".into());

        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 1,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(vec![coord_msg, monitor_msg]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // Team header character resolves consistently from Coordinator character (`Hexagon`).
        assert!(cx.debug_bounds("team-pill").is_some());
        rig.shell.read_with(cx, |shell, _| {
            let t = shell.model.teams().team(TeamId(1)).expect("team");
            assert_eq!(team_effective_character(t), TeamCharacter::Hexagon);
        });

        // Copy & Reply icon buttons appear on Coordinator and Monitor bubbles too.
        assert!(cx.debug_bounds("icon-button:room-copy-coord-msg").is_some());
        assert!(
            cx.debug_bounds("icon-button:room-reply-coord-msg")
                .is_some()
        );
        assert!(
            cx.debug_bounds("icon-button:room-copy-monitor-msg")
                .is_some()
        );
        assert!(
            cx.debug_bounds("icon-button:room-reply-monitor-msg")
                .is_some()
        );

        // Rich inline mention pills render inside the Coordinator bubble.
        for (pill_sel, kind_sel) in [
            (
                "room-inline-mention-coord-msg-0",
                "room-inline-mention-kind-coord-msg-0",
            ),
            (
                "room-inline-mention-coord-msg-1",
                "room-inline-mention-kind-coord-msg-1",
            ),
            (
                "room-inline-mention-coord-msg-2",
                "room-inline-mention-kind-coord-msg-2",
            ),
            (
                "room-inline-mention-coord-msg-3",
                "room-inline-mention-kind-coord-msg-3",
            ),
            (
                "room-inline-mention-coord-msg-4",
                "room-inline-mention-kind-coord-msg-4",
            ),
            (
                "room-inline-mention-coord-msg-5",
                "room-inline-mention-kind-coord-msg-5",
            ),
            (
                "room-inline-mention-coord-msg-6",
                "room-inline-mention-kind-coord-msg-6",
            ),
        ] {
            assert!(
                cx.debug_bounds(pill_sel).is_some(),
                "inline pill {pill_sel} renders"
            );
            assert!(
                cx.debug_bounds(kind_sel).is_some(),
                "inline pill {kind_sel} renders kind label"
            );
        }
        assert!(
            cx.debug_bounds("room-inline-mention-icon-coord-msg-0")
                .is_some()
        );
        assert!(
            cx.debug_bounds("room-inline-mention-char-coord-msg-1")
                .is_some()
        );
        assert!(
            cx.debug_bounds("room-inline-mention-file-icon-coord-msg-2")
                .is_some()
        );
        assert!(
            cx.debug_bounds("room-inline-mention-icon-coord-msg-3")
                .is_some()
        );
        assert!(
            cx.debug_bounds("room-inline-mention-char-coord-msg-4")
                .is_some()
        );
        assert!(
            cx.debug_bounds("room-inline-mention-char-coord-msg-5")
                .is_some()
        );
        assert!(
            cx.debug_bounds("room-inline-mention-char-coord-msg-6")
                .is_some()
        );

        // Drag vertically from top-left of multiline message down past the bottom of the last paragraph.
        let bounds = cx
            .debug_bounds("room-message-text-coord-msg")
            .expect("multiline message bounds");
        assert!(f32::from(bounds.size.height) >= 40.0);
        let drag_start = point(bounds.left() + px(1.0), bounds.top() + px(4.0));
        let drag_end = point(bounds.right() + px(24.0), bounds.bottom() + px(18.0));
        cx.simulate_mouse_move(drag_start, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(drag_start, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(
            drag_end,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_up(drag_end, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);

        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("Ctrl+C / Cmd+C copies full multiline selection");
        assert_eq!(copied, multiline_body);
    }

    #[gpui::test]
    fn published_messages_stay_idle_while_only_active_typing_rows_animate(cx: &mut TestAppContext) {
        use crate::model::shell::HostReach;
        use massorca_protocol::methods::tasks::{CardState, Column as WireColumn};
        use massorca_protocol::methods::teams::{BoardCard, BoardColumn};

        assert_eq!(
            published_message_character_state(HostReach::Connected),
            CharacterState::Idle
        );
        assert_eq!(
            published_message_character_state(HostReach::Unreachable { minutes: 1 }),
            CharacterState::Unreachable
        );

        let (rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        // Team character differs in fixture, but Coordinator's Hexagon character must govern Team == Coordinator.
        record.team.character = TeamCharacter::Blob;
        record.bots = vec![bot("b1", "Mara", false)];
        record.board.columns = vec![BoardColumn {
            column: WireColumn::Running,
            cards: vec![BoardCard {
                id: "task-1".into(),
                title: "Running work".into(),
                bot_id: Some("b1".into()),
                bot: Some("Mara".into()),
                state: CardState::Working,
                last_known: false,
                error: None,
                error_code: None,
                workspace_id: None,
                branch: None,
                at_ms: 1,
            }],
        }];
        let mut swarm = swarm_snapshot(true);
        swarm.system_roles[0].character = SwarmCharacter::Hexagon;
        swarm.room_senders[0].character = SwarmCharacter::Square; // stale sender snapshot

        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(swarm),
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
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 1,
                answers_cards: true,
                answers_replies: true,
                typing: vec!["Coordinator".into()],
                delegations: Vec::new(),
                room: Ok(vec![
                    line(RoomAuthor::Bot, Some(("b1", "Mara")), "bot-msg"),
                    line(RoomAuthor::Bot, None, "coord-msg"),
                ]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // Team == Coordinator character consistency.
        rig.shell.read_with(cx, |shell, _| {
            let t = shell.model.teams().team(TeamId(1)).expect("team");
            assert_eq!(team_effective_character(t), TeamCharacter::Hexagon);
        });
        assert!(cx.debug_bounds("room-line-char-bot-msg").is_some());
        assert!(cx.debug_bounds("room-line-char-coord-msg").is_some());
        assert!(cx.debug_bounds("room-typing-char-0").is_some());
        assert!(cx.debug_bounds("room-typing-dots-0").is_some());
    }
}
