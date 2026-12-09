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
use super::room_mentions::MentionSuggestions;
use super::swarm_panel::active_work_groups_panel;
use super::{
    bot_character_state, coordinator_character_state, monitor_character_state, swarm_shape,
    swarm_worker_character_state, team_character_state, team_pill, team_shape,
};
use crate::model::canvas::Canvas;
use crate::model::teams::{
    BotId, EMPTY_ROOM, NO_BOTS, RoomChild, RoomLine, RoomTask, RoomView, Speaker, Team, TeamId,
    TeamPage, receiver, room_view,
};
use crate::service::NO_CARDS;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Pixels, Point,
    SharedString, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use jiff::tz::TimeZone;
use massorca_protocol::methods::team_room::{
    RoomAuthor, RoomCard, TeamRoomAnswerParams, TeamRoomPostParams,
};
use massorca_protocol::methods::teams::{
    SwarmSenderKind, SwarmWorkerStatus, SystemRoleKind, TeamAccess,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::card::{Card, CardPadding};
use massorca_ui::components::composer::{AccessMode, Composer, ComposerEvent};
use massorca_ui::components::menu::{MenuEntry, MenuEvent, MenuItem, MenuView};
use massorca_ui::components::model_picker::{Choice, PickerState};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark, TeamShape};
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, RADIUS_FULL, RADIUS_LG, SIZE_AVATAR_MD, SPACE_1, SPACE_2, SPACE_3,
    SPACE_4, SPACE_5, TYPE_BODY, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// What the room says when the shell has no service behind it.
const NO_SERVICE: &str = "The Conference room needs a connected MassOrca service.";
/// The name a choice card is posted under.
const ROOM_SPEAKER: &str = "Conference room";

/// The room's state the shell keeps: the composer of the team on screen, each team's picked receiver, and any
/// non-send refusal notice.
#[derive(Default)]
pub(in crate::shell) struct RoomPage {
    composer: Option<RoomComposer>,
    picks: BTreeMap<TeamId, BotId>,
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
            .field("picks", &self.picks)
            .field("sending", &self.sending)
            .field("notice", &self.notice)
            .field("reply", &self.reply)
            .field("answering", &self.answering)
            .field("receiver_menu", &self.receiver_menu.is_some())
            .finish_non_exhaustive()
    }
}

struct RoomComposer {
    team: TeamId,
    composer: Entity<Composer>,
    receiver: Rc<RefCell<ReceiverControlState>>,
    _events: Subscription,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ReceiverControlState {
    label: String,
    enabled: bool,
}

/// The receiver menu on screen: the team's bots, and where it opened.
pub(in crate::shell) struct OpenReceiverMenu {
    pub(in crate::shell) menu: Entity<MenuView>,
    pub(in crate::shell) at: Point<Pixels>,
    _subscription: Subscription,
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
        let typing = typing_entries(&typing_names, &team);
        let (composer, receiver_state) = self.room_composer(team_id, cx);
        let ready = matches!(view, RoomView::Lines(_)) && (!team.bots.is_empty() || swarm_offered);
        let picked = self.room_page.picks.get(&team_id).copied();
        let receiver = room_receiver(&team, picked, swarm_offered)
            .and_then(|bot| team.bot(bot))
            .map(|bot| (bot.name.clone(), team.lead == Some(bot.id)));
        let receiver_label = match &receiver {
            Some((name, true)) => format!("Lead bot: {name}"),
            Some((name, false)) => format!("To: {name}"),
            None if swarm_offered => "To: Coordinator".to_owned(),
            None if !team.bots.is_empty() => "To: choose on a card".to_owned(),
            None => "No bot".to_owned(),
        };
        let next_receiver = ReceiverControlState {
            label: receiver_label,
            enabled: ready && !team.bots.is_empty(),
        };
        let receiver_changed = {
            let mut current = receiver_state.borrow_mut();
            if *current == next_receiver {
                false
            } else {
                *current = next_receiver;
                true
            }
        };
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
            if receiver_changed {
                cx.notify();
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
    fn room_composer(
        &mut self,
        team: TeamId,
        cx: &mut Context<Self>,
    ) -> (Entity<Composer>, Rc<RefCell<ReceiverControlState>>) {
        if let Some(composer) = self
            .room_page
            .composer
            .as_ref()
            .filter(|composer| composer.team == team)
        {
            return (composer.composer.clone(), composer.receiver.clone());
        }
        let picker = PickerState::new(
            Vec::new(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        let receiver = Rc::new(RefCell::new(ReceiverControlState::default()));
        let receiver_control = receiver.clone();
        let pick_shell = cx.entity().downgrade();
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
                .leading_control(move |_, _| {
                    let state = receiver_control.borrow();
                    let label = state.label.clone();
                    let enabled = state.enabled;
                    let pick = pick_shell.clone();
                    Button::new("room-receiver", label)
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .trailing_icon(IconName::ChevronDown)
                        .disabled(!enabled)
                        .on_click(move |window, cx| {
                            let _ = pick.update(cx, |shell, cx| {
                                shell.open_receiver_menu(team, window, cx);
                            });
                        })
                        .into_any_element()
                })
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
            receiver: receiver.clone(),
            _events: events,
        });
        (composer, receiver)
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
        let picked = self.room_page.picks.get(&team).copied();
        let chosen = room_receiver(&team_data, picked, swarm_offered);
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
            route: (picked.is_none() || chosen.is_none()).then_some(true),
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
        let swarm_offered = self.model.teams().is_swarm_offered() || team_data.swarm.is_some();
        let picked = self.room_page.picks.get(&team).copied();
        let chosen = room_receiver(team_data, picked, swarm_offered);
        let bots: Vec<BotId> = team_data.bots.iter().map(|bot| bot.id).collect();
        let mut entries: Vec<MenuEntry> = team_data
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
        let auto_row = if swarm_offered {
            let row = entries.len();
            entries.push(
                MenuItem::new("Auto (Coordinator routes)")
                    .checked(picked.is_none())
                    .into(),
            );
            Some(row)
        } else {
            None
        };
        let menu = cx.new(|cx| MenuView::new(entries, window, cx).with_layer(OverlayLayer::Page));
        let subscription =
            cx.subscribe_in(&menu, window, move |shell, _, event: &MenuEvent, _, cx| {
                shell.room_page.receiver_menu = None;
                if let MenuEvent::Chosen(choice) = event {
                    if auto_row == Some(choice.row) {
                        shell.room_page.picks.remove(&team);
                    } else if let Some(bot) = bots.get(choice.row) {
                        shell.room_page.picks.insert(team, *bot);
                    }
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

/// The explicit bot receiver for `team`, or `None` when Swarm Mode routes via Coordinator by default.
fn room_receiver(team: &Team, picked: Option<BotId>, swarm_offered: bool) -> Option<BotId> {
    let picked = picked.filter(|bot| team.bot(*bot).is_some());
    if swarm_offered {
        picked
    } else {
        receiver(team, picked)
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
            let shape = team
                .system_role(SystemRoleKind::Coordinator)
                .map(|r| swarm_shape(r.character))
                .unwrap_or_else(|| team_shape(team.character));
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
            frame.team.character,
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
            .children(lines.iter().map(|line| line_view(line, &frame, &theme)))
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
            let (name, badge, character, char_state) = match speaker {
                Speaker::Bot {
                    bot_id,
                    name,
                    lead,
                    character,
                } => (
                    name.clone(),
                    lead.then_some(("Lead", BadgeTone::Accent)),
                    *character,
                    bot_id.map_or(CharacterState::Idle, |id| bot_character_state(team, id)),
                ),
                Speaker::Swarm {
                    kind,
                    sender_id,
                    name,
                    character,
                } => {
                    let badge = match kind {
                        SwarmSenderKind::Coordinator => Some(("Coordinator", BadgeTone::Accent)),
                        SwarmSenderKind::Monitor => Some(("Monitor", BadgeTone::Info)),
                        SwarmSenderKind::Worker => Some(("Worker", BadgeTone::Neutral)),
                        SwarmSenderKind::Unknown => None,
                    };
                    let state = match kind {
                        SwarmSenderKind::Coordinator => coordinator_character_state(team),
                        SwarmSenderKind::Monitor => monitor_character_state(team),
                        SwarmSenderKind::Worker => sender_id
                            .as_deref()
                            .and_then(|sid| {
                                team.swarm.as_ref().and_then(|s| {
                                    s.active_workers
                                        .iter()
                                        .chain(s.missions.iter().flat_map(|m| m.workers.iter()))
                                        .find(|w| w.id == sid)
                                })
                            })
                            .map_or(CharacterState::Idle, |w| {
                                swarm_worker_character_state(w.status, team.reach)
                            }),
                        SwarmSenderKind::Unknown => CharacterState::Idle,
                    };
                    (name.clone(), badge, *character, state)
                }
                Speaker::Room => (
                    ROOM_SPEAKER.to_owned(),
                    None,
                    team.character,
                    CharacterState::Idle,
                ),
                _ => (
                    "A removed bot".to_owned(),
                    None,
                    team.character,
                    CharacterState::Unreachable,
                ),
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
                .when_some(badge, |meta, (tag, tone)| {
                    meta.child(Badge::tag(tag).tone(tone))
                })
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(palette.text.tertiary)
                        .child(line.time.clone()),
                );
            // A bot or Swarm participant's line can be replied to (decision 0122).
            let reply = matches!(speaker, Speaker::Bot { .. } | Speaker::Swarm { .. })
                && frame.answers_replies;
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
                        .state(char_state),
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
        assert!(cx.debug_bounds("button:room-receiver").is_some());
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
        type_line(&rig, cx, "Check the logs");
        click(cx, "composer-primary");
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

        click(cx, "button:room-reply-Parsed");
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
    fn an_at_word_inserts_visual_mention_chips_and_sends_structured_tokens(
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

        // Pick Mara -> removes `@ma` from TextArea and adds chip 1 with TeamCharacterMark + detail.
        click(cx, "composer-mention-row-0");
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, cx| {
            let composer = shell.room_composer_entity(TeamId(1)).expect("the composer");
            assert_eq!(composer.read(cx).draft(cx), "ask ");
            assert_eq!(composer.read(cx).mention_chips().len(), 1);
        });
        assert!(cx.debug_bounds("composer-mention-menu").is_none());
        assert!(cx.debug_bounds("composer-mention-chip-1").is_some());
        assert!(cx.debug_bounds("composer-mention-chip-char-1").is_some());
        assert!(cx.debug_bounds("composer-mention-chip-detail-1").is_some());
        assert!(cx.debug_bounds("composer-mention-remove-1").is_some());

        // Add a Project mention chip as well while preserving existing chips.
        rig.shell.update(cx, |shell, cx| {
            let composer = shell.room_composer_entity(TeamId(1)).expect("the composer");
            composer.update(cx, |composer, cx| {
                let mut text = composer.draft(cx);
                text.push_str("@du");
                composer.set_draft(&text, cx);
            });
        });
        cx.run_until_parked();
        let Some(Command::Room(RoomCommand::Mentions { reply, .. })) = rig.script.next() else {
            panic!("second @ word asks for suggestions");
        };
        let _ = reply.send(Ok(RoomMentions {
            mentions: vec![RoomMention {
                kind: RoomMentionKind::Project,
                id: "p1".into(),
                label: "duwest".into(),
                insert: "@project:duwest".into(),
                project: None,
            }],
        }));
        cx.run_until_parked();
        draw(cx);
        click(cx, "composer-mention-row-0");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("composer-mention-chip-2").is_some());
        assert!(cx.debug_bounds("composer-mention-chip-icon-2").is_some());
        assert!(cx.debug_bounds("composer-mention-chip-detail-2").is_some());

        // Remove chip 1 (`@Mara`) via its `×` button and send with remaining `@project:duwest` chip.
        click(cx, "composer-mention-remove-1");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("composer-mention-chip-1").is_none());
        assert!(cx.debug_bounds("composer-mention-chip-2").is_some());

        click(cx, "composer-primary");
        let Some(Command::Room(RoomCommand::Post { params, .. })) = rig.script.next() else {
            panic!("Send posts the serialized mention tokens");
        };
        assert_eq!(params.text, "@project:duwest ask");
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

        // Default recipient is ALWAYS "To: Coordinator" when swarm_offered is true.
        let receiver_label = rig.shell.read_with(cx, |shell, _| {
            shell
                .room_page
                .composer
                .as_ref()
                .expect("composer exists")
                .receiver
                .borrow()
                .label
                .clone()
        });
        assert_eq!(receiver_label, "To: Coordinator");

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
}
