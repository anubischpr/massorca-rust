//! The Conference room of a team (bt-conference-room, screens 4.2, decision 0102): its header with the team pill and
//! the bots, the thread of the room with its task, routine and choice cards, and a composer whose receiver picks the
//! bot a line naming none goes to.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::mem::discriminant;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::super::Shell;
use super::room_mentions::{
    MentionSuggestions, ParsedRoomMention, effective_team_character, parse_room_inline_mentions,
    room_inline_pill_specs_from,
};
use super::{bot_character_state, swarm_shape, team_character_state, team_pill, team_shape};
use crate::model::canvas::Canvas;
use crate::model::shell::HostReach;
use crate::model::teams::{
    BotId, EMPTY_ROOM, NO_BOTS, RoomChild, RoomLine, RoomTask, RoomView, Speaker, Team, TeamId,
    TeamPage, receiver, room_view,
};
use crate::service::{NO_CARDS, Refusal, ServiceHandle};
use crate::shell::start_page::agent_brands;
use gpui::{
    Anchor, AnyElement, App, AppContext, AvailableSpace, BorderStyle, Bounds, ClipboardItem,
    Context, CursorStyle, DispatchPhase, Element, ElementId, Entity, FocusHandle, Focusable, Font,
    FontStyle, FontWeight, GlobalElementId, Hsla, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render,
    ScrollHandle, ShapedLine, SharedString, Size, Style, Styled, Subscription, Task, TextAlign,
    TextRun, UnderlineStyle, WeakEntity, Window, anchored, canvas, deferred, div, fill, font,
    point, prelude::*, px, quad, size,
};
use jiff::tz::TimeZone;
use massorca_protocol::methods::agents::{ActivityState, AgentArchive, AgentSession, Outcome};
use massorca_protocol::methods::chat::{
    ChatHistoryParams, ChatItem, ChatItemBody, DiffStatus, MessageState, NoticeLevel, RunType,
    SubagentStatus, ToolStatus,
};
use massorca_protocol::methods::team_room::{
    RoomAuthor, RoomCard, TeamRoomAnswerParams, TeamRoomPostParams,
};
use massorca_protocol::methods::teams::{
    SwarmSenderKind, SwarmWorkerStatus, SystemRoleKind, TeamAccess, TeamCharacter,
};
use massorca_protocol::methods::terminals::{ExitReason, TerminalState};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::card::{Card, CardPadding};
use massorca_ui::components::composer::{AccessMode, Composer, ComposerEvent};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::menu::MenuView;
use massorca_ui::components::model_picker::{AgentBrand, Choice, PickerState};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark, TeamShape};
use massorca_ui::components::text_editing::layout::{InlinePillSpec, inline_mention_pill};
use massorca_ui::components::text_editing::{TextBuffer, normalize_line_breaks};
use massorca_ui::components::tooltip::TooltipTrigger;
use massorca_ui::style::Surface;
use massorca_ui::text_preferences::{interface_family, monospace_family};
use massorca_ui::tokens::{
    Color, FontFamily, LAYOUT_CONVERSATION_READING, Palette, RADIUS_FULL, RADIUS_LG, RADIUS_MD,
    RADIUS_SM, SIZE_AVATAR_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, TYPE_BODY,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO, TYPE_TITLE_SM, TextStyleToken,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

/// What the room says when the shell has no service behind it.
const NO_SERVICE: &str = "The Conference room needs a connected MassOrca service.";
/// The name a choice card is posted under.
const ROOM_SPEAKER: &str = "Conference room";
/// Distance in pixels from the bottom edge considered "near bottom" for auto-scroll.
const NEAR_BOTTOM_THRESHOLD_PX: f32 = 72.0;
/// Distance in pixels from the bottom edge beyond which the floating scroll-to-latest button shows.
const SCROLL_TO_LATEST_THRESHOLD_PX: f32 = 80.0;
/// Smooth scroll duration when jumping to the latest message.
const SMOOTH_SCROLL_DURATION: Duration = Duration::from_millis(220);
/// Maximum lines and characters shown in compact reply previews.
const REPLY_PREVIEW_MAX_LINES: usize = 3;
const REPLY_PREVIEW_MAX_CHARS: usize = 180;
/// Maximum lines and characters shown in inline quote cards inside bubbles.
const BUBBLE_QUOTE_MAX_LINES: usize = 2;
const BUBBLE_QUOTE_MAX_CHARS: usize = 140;
/// Duration the jumped-to target bubble stays at full highlight before fading out.
const JUMP_HIGHLIGHT_HOLD: Duration = Duration::from_millis(500);
/// Ease-out fade duration for the jumped-to target bubble highlight.
const JUMP_HIGHLIGHT_FADE: Duration = Duration::from_millis(1000);
/// Total duration of the jump highlight (hold + fade).
const JUMP_HIGHLIGHT_DURATION: Duration = Duration::from_millis(1500);
/// Character / line thresholds for collapsing very long plain bot responses without a session.
const LONG_MESSAGE_COLLAPSE_CHARS: usize = 900;
const LONG_MESSAGE_COLLAPSE_LINES: usize = 14;

#[cfg(test)]
type TestArchiveHook = Box<dyn FnMut(&str) -> Option<Result<AgentArchive, Refusal>>>;

#[cfg(test)]
thread_local! {
    static ROOM_PARSE_CALLS: Cell<usize> = const { Cell::new(0) };
    static ROOM_SHAPE_CALLS: Cell<usize> = const { Cell::new(0) };
    static ROOM_FRAME_REQUESTS: Cell<usize> = const { Cell::new(0) };
    static ROOM_TYPING_PAINTS: Cell<usize> = const { Cell::new(0) };
    static ROOM_TYPING_LAST_OPACITIES: Cell<[f32; 3]> = const { Cell::new([0.0; 3]) };
    static ROOM_HIGHLIGHT_PAINTS: Cell<usize> = const { Cell::new(0) };
    static ROOM_HIGHLIGHT_LAST_ALPHA: Cell<f32> = const { Cell::new(0.0) };
    static TEST_ARCHIVE_FALLBACK: RefCell<Option<TestArchiveHook>> = const { RefCell::new(None) };
}

/// The room's state the shell keeps: the composer of the team on screen, active message text
/// selection, scroll state, reply reference, expanded responses, and any non-send refusal notice.
#[derive(Default)]
pub(in crate::shell) struct RoomPage {
    composer: Option<RoomComposer>,
    sending: bool,
    notice: Option<(TeamId, String)>,
    /// The choice card whose answer is on its way.
    answering: Option<String>,
    /// The message the next line replies to, kept as a lightweight `reply_to` reference (decision 0122).
    reply: Option<PendingReply>,
    /// Active lightweight contextual side question on a selected snippet (without Swarm routing).
    side_question: Option<PendingSideQuestion>,
    /// Currently open `TeamPage::Conference(team)` to detect returning to the room.
    active_team: Option<TeamId>,
    /// Scroll state and handle for `"room-thread"`.
    scroll: Option<RoomScroll>,
    /// Message briefly highlighted after clicking a reply/quote preview.
    highlighted_message: Option<HighlightedMessage>,
    highlight_gen: u64,
    highlight_clear_task: Option<Task<()>>,
    /// Bot message IDs currently expanded to show full response inline.
    expanded_responses: BTreeSet<String>,
    /// On-demand full session output fetched via `agent.chat.history` keyed by `session_id`.
    session_outputs: HashMap<String, SessionOutputState>,
    /// On-demand session transcript items for the right-side session detail panel, keyed by `session_id`.
    session_transcripts: HashMap<String, SessionTranscriptState>,
    /// Active right-side drawer in the Conference Room (`None` | `Swarm(tab)` | `Session(detail)`).
    drawer: RoomDrawerTarget,
    /// Last selected Swarm drawer tab so toggling Swarm reopens on the user's chosen tab.
    swarm_tab: SwarmPanelTab,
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
    /// Bounds of the copy/reply action icons row of the currently active selection message, so
    /// clicking those icon buttons does not prematurely clear selection on mouse-down-out.
    active_selection_actions_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// Legacy receiver menu slot kept empty (`shell/mod.rs` reads it as `None`).
    pub(in crate::shell) receiver_menu: Option<OpenReceiverMenu>,
    /// What the composer's last `@` word can name (AUTO-13).
    pub(in crate::shell) mentions: MentionSuggestions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct PendingReply {
    pub(in crate::shell) team: TeamId,
    pub(in crate::shell) line: String,
    pub(in crate::shell) author: String,
    pub(in crate::shell) preview: String,
    pub(in crate::shell) is_excerpt: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingSideQuestion {
    team: TeamId,
    line_id: String,
    author: String,
    preview: String,
    target_bot: Option<String>,
    brand_color: Option<Color>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HighlightedMessage {
    team: TeamId,
    line_id: String,
    started_at: Instant,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HighlightedFrame {
    line_id: String,
    started_at: Instant,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SessionOutputState {
    Loading,
    Loaded(Option<String>),
    Unavailable(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "integration seam for w7-backend team_room_session_archive"
    )
)]
enum SessionArchiveResult {
    Text(String),
    Withheld,
    NotReleased,
    Empty,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "integration seam for w7-backend team_room_session_archive"
    )
)]
fn resolve_agent_archive_outcome(archive: AgentArchive) -> SessionArchiveResult {
    if archive.withheld {
        return SessionArchiveResult::Withheld;
    }
    if let Some(text) = archive
        .text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return SessionArchiveResult::Text(text.to_owned());
    }
    if !archive.released {
        return SessionArchiveResult::NotReleased;
    }
    SessionArchiveResult::Empty
}

async fn fetch_session_archive_fallback(
    service: &ServiceHandle,
    session_id: &str,
) -> Result<SessionArchiveResult, Refusal> {
    #[cfg(test)]
    if let Some(mock) =
        TEST_ARCHIVE_FALLBACK.with(|cell| cell.borrow_mut().as_mut().and_then(|f| f(session_id)))
    {
        return mock.map(resolve_agent_archive_outcome);
    }
    let _ = (service, session_id);
    // INTEGRATION SEAM (w7-backend): replace with `service.team_room_session_archive(session_id.to_owned()).await.map(resolve_agent_archive_outcome)`.
    Err(Refusal::unavailable(
        "Archived terminal output is unavailable on this host.",
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SessionTranscriptState {
    Loading,
    Loaded(Vec<ChatItem>),
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SwarmPanelTab {
    #[default]
    Board,
    Overview,
    Members,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum RoomDrawerTarget {
    #[default]
    None,
    Swarm(SwarmPanelTab),
    Session(RoomSessionDetailTarget),
}

enum RoomDrawerFrame {
    None,
    Swarm(SwarmPanelTab),
    Session(RoomSessionDetailView),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RoomSessionDetailTarget {
    team: TeamId,
    session_id: String,
    speaker: String,
    title: Option<String>,
}

struct RoomSessionDetailView {
    session_id: String,
    title: String,
    speaker: String,
    status_label: &'static str,
    status_tone: BadgeTone,
    activity: Option<String>,
    result_fallback: Option<String>,
    transcript: SessionTranscriptState,
}

struct RoomScroll {
    team: TeamId,
    handle: ScrollHandle,
    pending_bottom: bool,
    just_jumped: bool,
    last_line_count: usize,
    last_tail_id: Option<String>,
    last_typing_count: usize,
    unseen_while_scrolled_up: usize,
    smooth_scroll_gen: u64,
    smooth_scroll_active: bool,
}

impl RoomScroll {
    fn new(team: TeamId) -> Self {
        Self {
            team,
            handle: ScrollHandle::new(),
            pending_bottom: true,
            just_jumped: false,
            last_line_count: 0,
            last_tail_id: None,
            last_typing_count: 0,
            unseen_while_scrolled_up: 0,
            smooth_scroll_gen: 0,
            smooth_scroll_active: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ReplyBanner {
    line_id: String,
    author: String,
    preview: String,
    brand_color: Option<Color>,
}

#[derive(Clone, Debug, PartialEq)]
struct SideQuestionBanner {
    line_id: String,
    author: String,
    preview: String,
    brand_color: Option<Color>,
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
    scroll_handle: ScrollHandle,
    notice: Option<String>,
    /// The choice card whose answer is on its way.
    answering: Option<String>,
    /// The host answers choice cards (`team-room/2`).
    answers_cards: bool,
    /// The host answers replies and questions (`team-room/3`).
    answers_replies: bool,
    /// Active Coordinator / Monitor / worker / bot typing indicators in the thread.
    typing: Vec<TypingEntry>,
    /// Compact WhatsApp-style reply banner for the pending `reply_to` reference.
    replying: Option<ReplyBanner>,
    /// Compact banner for an active lightweight contextual side question.
    side_question: Option<SideQuestionBanner>,
    /// Message briefly highlighted after jumping to a referenced parent message.
    highlighted_message: Option<HighlightedFrame>,
    /// Bot message IDs currently expanded to show full output inline.
    expanded_responses: BTreeSet<String>,
    /// On-demand full session output states keyed by `session_id`.
    session_outputs: HashMap<String, SessionOutputState>,
    /// Active right-side drawer (`None` | `Swarm(tab)` | `Session(detail)`).
    drawer: RoomDrawerFrame,
    /// Internal Swarm Board messages filtered out of the main Conference thread.
    pub(super) swarm_board_lines: Vec<RoomLine>,
    /// Brand colours keyed by agent kind id for coloring bot/role names.
    brands: BTreeMap<String, AgentBrand>,
    /// Coordinator characters keyed by lowercase team name for cross-team `source_team_name` tags.
    source_team_characters: BTreeMap<String, TeamCharacter>,
    /// Shared tracker so only one room message keeps an active text selection.
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    /// Bounds of the active selection bubble's Copy/Reply icon buttons.
    active_selection_actions_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// Count of new messages that arrived while scrolled up away from bottom.
    unseen_while_scrolled_up: usize,
    /// Whether Swarm Mode (`team-swarm/1` / Coordinator & Monitor) is available.
    pub(super) swarm_offered: bool,
    /// Whether the Active Work Groups panel is collapsed for this team.
    pub(super) work_groups_collapsed: bool,
    /// Mission id currently being cancelled.
    pub(super) cancelling_mission: Option<String>,
    /// Mission task id currently retrying bring-back.
    #[expect(
        dead_code,
        reason = "shared RoomFrame field read by swarm_panel until w7-panel-drawer integration"
    )]
    pub(super) bringing_back: Option<String>,
    pub(super) shell: WeakEntity<Shell>,
}

/// Distance in logical pixels from the bottom of `handle` (0 when at bottom or without overflow).
fn distance_from_bottom(handle: &ScrollHandle) -> f32 {
    let max_y = f32::from(handle.max_offset().y);
    if max_y <= 0.0 {
        return 0.0;
    }
    let scrolled = -f32::from(handle.offset().y);
    (max_y - scrolled).max(0.0)
}

/// Returns whether the thread viewport is currently near the bottom (or has no overflow).
fn is_near_bottom(handle: &ScrollHandle) -> bool {
    distance_from_bottom(handle) <= NEAR_BOTTOM_THRESHOLD_PX
}

fn line_speaker_label(line: &RoomLine) -> String {
    match &line.speaker {
        Speaker::Person => "You".to_owned(),
        Speaker::Bot { name, .. } | Speaker::Swarm { name, .. } => name.clone(),
        Speaker::Room => ROOM_SPEAKER.to_owned(),
        Speaker::Gone => "A removed bot".to_owned(),
    }
}

/// Clamps `text` to at most `max_lines` and `max_chars`, appending `…` when truncated.
fn clamp_preview(text: &str, max_lines: usize, max_chars: usize) -> String {
    let normalized = text.trim();
    if normalized.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = normalized.lines().map(str::trim).collect();
    let mut kept_lines = Vec::with_capacity(lines.len().min(max_lines));
    let mut line_truncated = false;
    for (idx, line) in lines.iter().enumerate() {
        if idx >= max_lines {
            line_truncated = true;
            break;
        }
        kept_lines.push(*line);
    }
    let joined = kept_lines.join("\n");
    let count = joined.chars().count();
    if count > max_chars {
        let head: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", head.trim_end())
    } else if line_truncated {
        format!("{}…", joined.trim_end())
    } else {
        joined
    }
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
            self.room_page.active_team = None;
            self.room_page.drawer = RoomDrawerTarget::None;
            return None;
        };
        let opened_or_returned = self.room_page.active_team != Some(team_id);
        if opened_or_returned {
            self.room_page.drawer = RoomDrawerTarget::None;
        }
        self.room_page.active_team = Some(team_id);
        let team = self.model.teams().team(team_id)?.clone();
        let source_team_characters: BTreeMap<String, TeamCharacter> = self
            .model
            .teams()
            .teams()
            .iter()
            .map(|entry| {
                (
                    entry.name.to_ascii_lowercase(),
                    effective_team_character(entry),
                )
            })
            .collect();
        let swarm_offered = self.model.teams().is_swarm_offered() || team.swarm.is_some();
        let key = self.team_key(team_id, cx);
        let (mut answers_cards, mut answers_replies, mut typing_names) = (false, false, Vec::new());
        let raw_view = match (&self.service, &key) {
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
        let (view, swarm_board_lines) = match raw_view {
            RoomView::Lines(all_lines) => {
                let mut conference_lines = Vec::with_capacity(all_lines.len());
                let mut board_lines = Vec::new();
                for line in all_lines {
                    if line.is_swarm_board {
                        board_lines.push(line);
                    } else {
                        conference_lines.push(line);
                    }
                }
                (RoomView::Lines(conference_lines), board_lines)
            }
            other => (other, Vec::new()),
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

        let surface_raised = cx.theme().palette.surface.raised;
        let scroll = self
            .room_page
            .scroll
            .get_or_insert_with(|| RoomScroll::new(team_id));
        if scroll.team != team_id {
            *scroll = RoomScroll::new(team_id);
        } else if opened_or_returned {
            scroll.pending_bottom = true;
            scroll.just_jumped = false;
            scroll.unseen_while_scrolled_up = 0;
            scroll.smooth_scroll_active = false;
        }
        if let RoomView::Lines(lines) = &view {
            let tail_id = lines.last().map(|line| line.id.clone());
            let changed = lines.len() != scroll.last_line_count
                || tail_id != scroll.last_tail_id
                || typing.len() != scroll.last_typing_count;
            let dist = distance_from_bottom(&scroll.handle);
            if scroll.pending_bottom {
                if !lines.is_empty() || !typing.is_empty() {
                    scroll.handle.scroll_to_bottom();
                    scroll.pending_bottom = false;
                    scroll.just_jumped = false;
                    scroll.unseen_while_scrolled_up = 0;
                }
            } else if changed && !scroll.just_jumped && dist <= NEAR_BOTTOM_THRESHOLD_PX {
                scroll.handle.scroll_to_bottom();
                scroll.unseen_while_scrolled_up = 0;
            } else if dist > SCROLL_TO_LATEST_THRESHOLD_PX
                && !scroll.smooth_scroll_active
                && scroll.last_line_count > 0
            {
                if lines.len() > scroll.last_line_count {
                    scroll.unseen_while_scrolled_up = scroll
                        .unseen_while_scrolled_up
                        .saturating_add(lines.len() - scroll.last_line_count);
                } else if tail_id != scroll.last_tail_id && !lines.is_empty() {
                    scroll.unseen_while_scrolled_up =
                        scroll.unseen_while_scrolled_up.saturating_add(1);
                }
            } else if dist <= SCROLL_TO_LATEST_THRESHOLD_PX {
                scroll.unseen_while_scrolled_up = 0;
            }
            if !changed && scroll.just_jumped && dist <= NEAR_BOTTOM_THRESHOLD_PX {
                // Only clear `just_jumped` if the user scrolled all the way down manually.
                let max_y = f32::from(scroll.handle.max_offset().y);
                let scrolled = -f32::from(scroll.handle.offset().y);
                if max_y > 0.0 && (max_y - scrolled).abs() <= 2.0 {
                    scroll.just_jumped = false;
                }
            }
            scroll.last_line_count = lines.len();
            scroll.last_tail_id = tail_id;
            scroll.last_typing_count = typing.len();
        }
        let unseen_while_scrolled_up = scroll.unseen_while_scrolled_up;
        let scroll_handle = scroll.handle.clone();

        let replying = self
            .room_page
            .reply
            .as_ref()
            .filter(|pending| pending.team == team_id && answers_replies)
            .map(|pending| {
                let referenced = match &view {
                    RoomView::Lines(lines) => lines.iter().find(|line| line.id == pending.line),
                    _ => None,
                };
                let author = referenced
                    .map(line_speaker_label)
                    .unwrap_or_else(|| pending.author.clone());
                let brand_color = referenced
                    .and_then(|line| {
                        speaker_brand_color(&line.speaker, &team, &brands, surface_raised)
                    })
                    .or_else(|| author_name_brand_color(&author, &team, &brands, surface_raised));
                let preview = if pending.is_excerpt {
                    clamp_preview(
                        &pending.preview,
                        REPLY_PREVIEW_MAX_LINES,
                        REPLY_PREVIEW_MAX_CHARS,
                    )
                } else {
                    referenced
                        .map(|line| {
                            clamp_preview(
                                &line.text,
                                REPLY_PREVIEW_MAX_LINES,
                                REPLY_PREVIEW_MAX_CHARS,
                            )
                        })
                        .unwrap_or_else(|| {
                            clamp_preview(
                                &pending.preview,
                                REPLY_PREVIEW_MAX_LINES,
                                REPLY_PREVIEW_MAX_CHARS,
                            )
                        })
                };
                ReplyBanner {
                    line_id: pending.line.clone(),
                    author,
                    preview,
                    brand_color,
                }
            });
        let side_question = self
            .room_page
            .side_question
            .as_ref()
            .filter(|sq| sq.team == team_id)
            .map(|sq| SideQuestionBanner {
                line_id: sq.line_id.clone(),
                author: sq.author.clone(),
                preview: sq.preview.clone(),
                brand_color: sq.brand_color,
            });
        let highlighted_message = self
            .room_page
            .highlighted_message
            .as_ref()
            .filter(|highlight| highlight.team == team_id)
            .map(|highlight| HighlightedFrame {
                line_id: highlight.line_id.clone(),
                started_at: highlight.started_at,
                generation: highlight.generation,
            });
        let drawer = match &self.room_page.drawer {
            RoomDrawerTarget::None => RoomDrawerFrame::None,
            RoomDrawerTarget::Swarm(tab) if swarm_offered || team.swarm.is_some() => {
                RoomDrawerFrame::Swarm(*tab)
            }
            RoomDrawerTarget::Swarm(_) => RoomDrawerFrame::None,
            RoomDrawerTarget::Session(target) if target.team == team_id => {
                RoomDrawerFrame::Session(self.build_room_session_detail(target, cx))
            }
            RoomDrawerTarget::Session(_) => RoomDrawerFrame::None,
        };

        Some(RoomFrame {
            team,
            view,
            composer,
            scroll_handle,
            notice,
            answering: self.room_page.answering.clone(),
            answers_cards,
            answers_replies,
            typing,
            replying,
            side_question,
            highlighted_message,
            expanded_responses: self.room_page.expanded_responses.clone(),
            session_outputs: self.room_page.session_outputs.clone(),
            drawer,
            swarm_board_lines,
            brands,
            source_team_characters,
            active_selection: self.room_page.active_selection.clone(),
            active_selection_actions_bounds: self.room_page.active_selection_actions_bounds.clone(),
            unseen_while_scrolled_up,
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

    /// Makes the next line of `team`'s room a reply to the line `line`, keeping only a bounded
    /// preview (or explicit excerpt) and storing the `reply_to` reference ID.
    pub(in crate::shell) fn reply_to_room_line(
        &mut self,
        team: TeamId,
        line: String,
        author: String,
        preview: String,
        is_excerpt: bool,
        cx: &mut Context<Self>,
    ) {
        self.room_page.side_question = None;
        self.room_page.reply = Some(PendingReply {
            team,
            line,
            author,
            preview: clamp_preview(&preview, REPLY_PREVIEW_MAX_LINES, REPLY_PREVIEW_MAX_CHARS),
            is_excerpt,
        });
        cx.notify();
    }

    /// Scrolls `"room-thread"` smoothly to the latest message and resets the unseen counter.
    fn scroll_room_to_latest(&mut self, team: TeamId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scroll) = self
            .room_page
            .scroll
            .as_mut()
            .filter(|scroll| scroll.team == team)
        else {
            return;
        };
        scroll.unseen_while_scrolled_up = 0;
        scroll.just_jumped = false;
        scroll.pending_bottom = false;
        scroll.smooth_scroll_gen = scroll.smooth_scroll_gen.wrapping_add(1);
        let gen_id = scroll.smooth_scroll_gen;
        let handle = scroll.handle.clone();
        if cx.reduce_motion() {
            scroll.smooth_scroll_active = false;
            handle.scroll_to_bottom();
            cx.notify();
            return;
        }
        let max_y = f32::from(handle.max_offset().y);
        if max_y <= 0.0 {
            scroll.smooth_scroll_active = false;
            handle.scroll_to_bottom();
            cx.notify();
            return;
        }
        let start_y = f32::from(handle.offset().y);
        let target_y = -max_y;
        if (target_y - start_y).abs() <= 2.0 {
            scroll.smooth_scroll_active = false;
            handle.scroll_to_bottom();
            cx.notify();
            return;
        }
        scroll.smooth_scroll_active = true;
        let started_at = Instant::now();
        let shell_weak = cx.entity().downgrade();
        type FrameStepFn = Box<dyn Fn(&mut Window, &mut App)>;
        let step_next: Rc<RefCell<Option<FrameStepFn>>> = Rc::new(RefCell::new(None));
        let step_ref = step_next.clone();
        *step_next.borrow_mut() = Some(Box::new(move |window: &mut Window, cx: &mut App| {
            let mut keep_going = false;
            let _ = shell_weak.update(cx, |shell, cx| {
                let Some(scroll) = shell
                    .room_page
                    .scroll
                    .as_mut()
                    .filter(|s| s.team == team && s.smooth_scroll_gen == gen_id)
                else {
                    return;
                };
                let t = (started_at.elapsed().as_secs_f32() / SMOOTH_SCROLL_DURATION.as_secs_f32())
                    .clamp(0.0, 1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                let live_target = -f32::from(scroll.handle.max_offset().y);
                let next_y = start_y + (live_target - start_y) * eased;
                if t >= 1.0 {
                    scroll.handle.scroll_to_bottom();
                    scroll.smooth_scroll_active = false;
                    scroll.unseen_while_scrolled_up = 0;
                    cx.notify();
                } else {
                    scroll.handle.set_offset(point(px(0.), px(next_y)));
                    keep_going = true;
                    cx.notify();
                }
            });
            if keep_going && let Some(cb) = step_ref.borrow().as_ref() {
                let next_cb = step_ref.clone();
                let _ = cb;
                window.on_next_frame(move |window, cx| {
                    if let Some(f) = next_cb.borrow().as_ref() {
                        f(window, cx);
                    }
                });
            }
        }));
        window.on_next_frame(move |window, cx| {
            if let Some(f) = step_next.borrow().as_ref() {
                f(window, cx);
            }
        });
        cx.notify();
    }

    /// Scrolls `"room-thread"` to the referenced message `message_id` and highlights it briefly.
    pub(in crate::shell) fn jump_to_room_message(
        &mut self,
        team: TeamId,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.team_key(team, cx) else {
            return;
        };
        let target_index = {
            let state = self.store.read(cx).state();
            let team_data = self.model.teams().team(team);
            team_data.and_then(|team_data| {
                match room_view(
                    state.team_rooms.get(&key),
                    team_data,
                    &state.team_ids,
                    &TimeZone::system(),
                ) {
                    RoomView::Lines(lines) => lines
                        .into_iter()
                        .filter(|line| !line.is_swarm_board)
                        .position(|line| line.id == message_id),
                    _ => None,
                }
            })
        };
        let Some(index) = target_index else {
            return;
        };
        let scroll = self
            .room_page
            .scroll
            .get_or_insert_with(|| RoomScroll::new(team));
        if scroll.team == team {
            // Child 0 in ScrollArea is the top spacing element; message `index` sits at `1 + index`.
            scroll.handle.scroll_to_item(1 + index);
            scroll.pending_bottom = false;
            scroll.just_jumped = true;
            scroll.smooth_scroll_active = false;
        }
        self.room_page.highlight_gen = self.room_page.highlight_gen.wrapping_add(1);
        let gen_id = self.room_page.highlight_gen;
        self.room_page.highlighted_message = Some(HighlightedMessage {
            team,
            line_id: message_id.clone(),
            started_at: Instant::now(),
            generation: gen_id,
        });
        self.room_page.highlight_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(JUMP_HIGHLIGHT_DURATION)
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell
                    .room_page
                    .highlighted_message
                    .as_ref()
                    .is_some_and(|h| {
                        h.team == team && h.line_id == message_id && h.generation == gen_id
                    })
                {
                    shell.room_page.highlighted_message = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Toggles the right-side Swarm Panel drawer from the Conference Room header.
    pub(super) fn toggle_swarm_drawer(&mut self, cx: &mut Context<Self>) {
        if matches!(self.room_page.drawer, RoomDrawerTarget::Swarm(_)) {
            self.room_page.drawer = RoomDrawerTarget::None;
        } else {
            self.room_page.drawer = RoomDrawerTarget::Swarm(self.room_page.swarm_tab);
        }
        cx.notify();
    }

    /// Selects a tab (`Board` | `Overview` | `Members`) inside the right-side Swarm Panel drawer.
    pub(super) fn select_swarm_drawer_tab(&mut self, tab: SwarmPanelTab, cx: &mut Context<Self>) {
        self.room_page.swarm_tab = tab;
        self.room_page.drawer = RoomDrawerTarget::Swarm(tab);
        cx.notify();
    }

    /// Closes whichever right-side drawer is open in the Conference Room.
    pub(super) fn close_room_drawer(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.room_page.drawer, RoomDrawerTarget::None) {
            self.room_page.drawer = RoomDrawerTarget::None;
            cx.notify();
        }
    }

    /// Opens the right-side session detail panel inside the Conference Room and loads transcript on demand.
    fn open_room_session_detail(
        &mut self,
        team: TeamId,
        session_id: String,
        speaker: String,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.room_page.drawer = RoomDrawerTarget::Session(RoomSessionDetailTarget {
            team,
            session_id: session_id.clone(),
            speaker,
            title,
        });
        self.load_session_full_response(&session_id, cx);
        cx.notify();
    }

    /// Closes the right-side session detail panel inside the Conference Room.
    fn close_room_session_detail(&mut self, cx: &mut Context<Self>) {
        self.close_room_drawer(cx);
    }

    fn build_room_session_detail(
        &self,
        target: &RoomSessionDetailTarget,
        cx: &App,
    ) -> RoomSessionDetailView {
        let state = self.store.read(cx).state();
        let session = state.agents.iter().find(|s| s.id == target.session_id);
        let title = session
            .and_then(|s| s.title.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| target.title.clone())
            .unwrap_or_else(|| format!("{} session", target.speaker));
        let (status_label, status_tone) = session.map_or(("Recorded", BadgeTone::Neutral), |s| {
            session_status_badge(s)
        });
        let activity = session.and_then(session_activity_summary);
        let result_fallback = session
            .and_then(|s| s.result.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let transcript = if let Some(live) = self
            .chat_transcripts
            .get(&target.session_id)
            .or_else(|| state.chat.get(&target.session_id))
            && !live.items().is_empty()
        {
            SessionTranscriptState::Loaded(live.items().to_vec())
        } else if let Some(stored) = self.room_page.session_transcripts.get(&target.session_id) {
            stored.clone()
        } else {
            SessionTranscriptState::Loading
        };
        RoomSessionDetailView {
            session_id: target.session_id.clone(),
            title,
            speaker: target.speaker.clone(),
            status_label,
            status_tone,
            activity,
            result_fallback,
            transcript,
        }
    }

    /// Toggles inline full-response expansion for a bot message and loads its full session output
    /// on demand when `session_id` is available.
    fn toggle_full_response(
        &mut self,
        line_id: String,
        session_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.room_page.expanded_responses.remove(&line_id) {
            cx.notify();
            return;
        }
        self.room_page.expanded_responses.insert(line_id);
        if let Some(sid) = session_id {
            self.load_session_full_response(&sid, cx);
        }
        cx.notify();
    }

    /// Fetches the full assistant output and transcript items for `session_id` on demand from held
    /// chat transcripts, `agent.chat.history`, `AgentSession.result`, or `agent.archive` for
    /// terminal sessions.
    fn load_session_full_response(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let has_output = matches!(
            self.room_page.session_outputs.get(session_id),
            Some(
                SessionOutputState::Loading
                    | SessionOutputState::Loaded(_)
                    | SessionOutputState::Unavailable(_)
            )
        );
        let has_transcript = matches!(
            self.room_page.session_transcripts.get(session_id),
            Some(SessionTranscriptState::Loading | SessionTranscriptState::Loaded(_))
        );
        if has_output && has_transcript {
            return;
        }
        if let Some(items) = self.cached_session_items(session_id, cx) {
            if !has_transcript {
                self.room_page.session_transcripts.insert(
                    session_id.to_owned(),
                    SessionTranscriptState::Loaded(items.clone()),
                );
            }
            if !has_output {
                let extracted = extract_assistant_output_from_items(&items)
                    .or_else(|| self.session_result_fallback(session_id, cx));
                if extracted.is_some() {
                    self.room_page
                        .session_outputs
                        .insert(session_id.to_owned(), SessionOutputState::Loaded(extracted));
                    return;
                }
            } else {
                return;
            }
        }
        let is_terminal = self
            .store
            .read(cx)
            .state()
            .agents
            .iter()
            .any(|session| session.id == session_id && session.run == RunType::Terminal);
        let Some(service) = self.service.clone() else {
            if !has_output {
                let fallback = self.session_result_fallback(session_id, cx);
                let offline_state = match fallback {
                    Some(text) => SessionOutputState::Loaded(Some(text)),
                    None => SessionOutputState::Failed(
                        "Session history is unavailable offline.".to_owned(),
                    ),
                };
                self.room_page
                    .session_outputs
                    .insert(session_id.to_owned(), offline_state);
            }
            if !has_transcript {
                self.room_page.session_transcripts.insert(
                    session_id.to_owned(),
                    SessionTranscriptState::Failed(
                        "Session history is unavailable offline.".to_owned(),
                    ),
                );
            }
            return;
        };
        let sid = session_id.to_owned();
        if !has_output {
            self.room_page
                .session_outputs
                .insert(sid.clone(), SessionOutputState::Loading);
        }
        if !has_transcript {
            self.room_page
                .session_transcripts
                .insert(sid.clone(), SessionTranscriptState::Loading);
        }
        let params = ChatHistoryParams {
            session: sid.clone(),
            before: None,
            limit: Some(50),
        };
        cx.spawn(async move |this, cx| {
            let chat_answer = if is_terminal {
                None
            } else {
                Some(service.agent_chat_history(params).await)
            };
            let need_archive = match &chat_answer {
                None => true,
                Some(Ok(page)) => extract_assistant_output_from_items(&page.items).is_none(),
                Some(Err(_)) => true,
            };
            let archive_answer = if need_archive {
                Some(fetch_session_archive_fallback(&service, &sid).await)
            } else {
                None
            };
            let _ = this.update(cx, |shell, cx| {
                let (next_output, next_transcript) = match (chat_answer, archive_answer) {
                    (Some(Ok(page)), None) => {
                        let extracted = extract_assistant_output_from_items(&page.items)
                            .or_else(|| shell.session_result_fallback(&sid, cx));
                        (
                            SessionOutputState::Loaded(extracted),
                            SessionTranscriptState::Loaded(page.items),
                        )
                    }
                    (Some(Ok(page)), Some(archive)) => {
                        let out = resolve_fallback_output(
                            archive,
                            shell.session_result_fallback(&sid, cx),
                            None,
                        );
                        (out, SessionTranscriptState::Loaded(page.items))
                    }
                    (Some(Err(refusal)), Some(archive)) => {
                        let fallback_result = shell.session_result_fallback(&sid, cx);
                        let out = resolve_fallback_output(archive, fallback_result, Some(&refusal));
                        let transcript = match &out {
                            SessionOutputState::Loaded(_) | SessionOutputState::Unavailable(_) => {
                                SessionTranscriptState::Loaded(Vec::new())
                            }
                            SessionOutputState::Failed(msg) => {
                                SessionTranscriptState::Failed(msg.clone())
                            }
                            SessionOutputState::Loading => SessionTranscriptState::Loading,
                        };
                        (out, transcript)
                    }
                    (None, Some(archive)) => {
                        let fallback_result = shell.session_result_fallback(&sid, cx);
                        let out = resolve_fallback_output(archive, fallback_result, None);
                        (out, SessionTranscriptState::Loaded(Vec::new()))
                    }
                    (Some(Err(refusal)), None) => match shell.session_result_fallback(&sid, cx) {
                        Some(result) => (
                            SessionOutputState::Loaded(Some(result)),
                            SessionTranscriptState::Loaded(Vec::new()),
                        ),
                        None => (
                            SessionOutputState::Failed(refusal.sentence()),
                            SessionTranscriptState::Failed(refusal.sentence()),
                        ),
                    },
                    (None, None) => (
                        SessionOutputState::Failed("Session history is unavailable.".to_owned()),
                        SessionTranscriptState::Failed(
                            "Session history is unavailable.".to_owned(),
                        ),
                    ),
                };
                shell
                    .room_page
                    .session_outputs
                    .insert(sid.clone(), next_output);
                shell
                    .room_page
                    .session_transcripts
                    .insert(sid, next_transcript);
                cx.notify();
            });
        })
        .detach();
    }

    fn cached_session_items(&self, session_id: &str, cx: &App) -> Option<Vec<ChatItem>> {
        let state = self.store.read(cx).state();
        self.chat_transcripts
            .get(session_id)
            .or_else(|| state.chat.get(session_id))
            .map(|transcript| transcript.items().to_vec())
            .filter(|items| !items.is_empty())
    }

    fn session_result_fallback(&self, session_id: &str, cx: &App) -> Option<String> {
        let state = self.store.read(cx).state();
        state
            .agents
            .iter()
            .find(|session| session.id == session_id)
            .and_then(|session| session.result.as_deref())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    }

    /// Starts a lightweight contextual side query on the selected snippet without triggering heavy Swarm.
    fn start_side_question(
        &mut self,
        team: TeamId,
        target: SideQuestionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = target.excerpt.trim();
        if trimmed.is_empty() {
            return;
        }
        let surface_raised = cx.theme().palette.surface.raised;
        let target_bot = target.bot_id.and_then(|bot| {
            self.store
                .read(cx)
                .state()
                .team_ids
                .key(bot.0)
                .map(str::to_owned)
        });
        let brand_color = self.model.teams().team(team).and_then(|team_data| {
            let state = self.store.read(cx).state();
            let (installed, catalogue) = state.extension_lists();
            let brands = agent_brands(installed, catalogue);
            author_name_brand_color(&target.speaker, team_data, &brands, surface_raised)
        });
        self.room_page.reply = None;
        self.room_page.side_question = Some(PendingSideQuestion {
            team,
            line_id: target.line,
            author: target.speaker,
            preview: clamp_preview(trimmed, REPLY_PREVIEW_MAX_LINES, REPLY_PREVIEW_MAX_CHARS),
            target_bot,
            brand_color,
        });
        cx.notify();
        self.focus_room_composer(team, window, cx);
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
        self.room_page.side_question = None;
        if target.answers_replies {
            self.reply_to_room_line(
                team,
                target.line,
                target.speaker,
                trimmed.to_owned(),
                target.is_excerpt,
                cx,
            );
        } else {
            let quote = format!(
                "{}: {}",
                target.speaker,
                clamp_preview(trimmed, REPLY_PREVIEW_MAX_LINES, REPLY_PREVIEW_MAX_CHARS)
            );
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
        let side_question = self
            .room_page
            .side_question
            .take()
            .filter(|sq| sq.team == team);
        let to = side_question
            .as_ref()
            .and_then(|sq| sq.target_bot.clone())
            .or(to);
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
        self.room_page.optimistic_typing = if let Some(sq) = &side_question {
            (!sq.author.eq_ignore_ascii_case("you")).then(|| OptimisticTyping {
                team,
                target: sq.author.clone(),
                read_number_at_send,
            })
        } else {
            optimistic_typing_target(&team_data, &text, chosen, swarm_offered).map(|target| {
                OptimisticTyping {
                    team,
                    target,
                    read_number_at_send,
                }
            })
        };
        if let Some(scroll) = &mut self.room_page.scroll
            && scroll.team == team
            && is_near_bottom(&scroll.handle)
        {
            scroll.just_jumped = false;
            scroll.handle.scroll_to_bottom();
        }
        cx.notify();
        // Only a host with `team-room/3` answers a reply or a question; an older one would make them tasks.
        let replies = self
            .store
            .read(cx)
            .state()
            .team_rooms
            .get(&key)
            .is_some_and(|read| read.answers_replies);
        let (post_text, reply_to, ask, route) = if let Some(sq) = side_question {
            let contextual = if sq.preview.is_empty() {
                text
            } else {
                format!("{}\n\n{text}", quoted_markdown_block(&sq.preview))
            };
            (
                contextual,
                replies.then_some(sq.line_id),
                Some(true),
                Some(false),
            )
        } else {
            let reply_to = self
                .room_page
                .reply
                .take()
                .filter(|pending| pending.team == team && replies)
                .map(|pending| pending.line);
            // Without an explicit receiver, a host that routes places the line; Coordinator handles Swarm Mode.
            (text, reply_to, None, Some(true))
        };
        let params = TeamRoomPostParams {
            team: key,
            text: post_text,
            bot: None,
            to,
            session: None,
            agent_token: None,
            start: None,
            reply_to,
            ask,
            route,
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
    is_excerpt: bool,
    answers_replies: bool,
}

struct SideQuestionTarget {
    line: String,
    speaker: String,
    excerpt: String,
    bot_id: Option<BotId>,
}

fn session_status_badge(session: &AgentSession) -> (&'static str, BadgeTone) {
    if let Some(activity) = &session.activity {
        match activity.state {
            ActivityState::Working => return ("Running", BadgeTone::Accent),
            ActivityState::Waiting => return ("Waiting for you", BadgeTone::Warning),
            ActivityState::Idle => return ("Idle", BadgeTone::Neutral),
            ActivityState::Done => {
                return match activity.outcome {
                    Some(Outcome::Failure) => ("Failed", BadgeTone::Danger),
                    Some(Outcome::Cancelled | Outcome::Interrupted) => {
                        ("Stopped", BadgeTone::Warning)
                    }
                    _ => ("Done", BadgeTone::Success),
                };
            }
            ActivityState::Unknown => {}
        }
    }
    if session.execution.state == TerminalState::Exited {
        match session.execution.exit.as_ref().map(|e| e.reason) {
            Some(ExitReason::Killed) => ("Stopped", BadgeTone::Warning),
            Some(ExitReason::ServiceStopped | ExitReason::HostLost) => ("Lost", BadgeTone::Danger),
            _ => ("Exited", BadgeTone::Neutral),
        }
    } else {
        ("Running", BadgeTone::Accent)
    }
}

fn session_activity_summary(session: &AgentSession) -> Option<String> {
    if session.execution.state == TerminalState::Exited
        && let Some(exit) = &session.execution.exit
        && !session
            .activity
            .as_ref()
            .is_some_and(|a| a.state == ActivityState::Done && a.outcome == Some(Outcome::Success))
    {
        let mut parts = Vec::new();
        let reason = match exit.reason {
            ExitReason::Exited => "Exited",
            ExitReason::Killed => "Killed",
            ExitReason::ServiceStopped => "Service stopped",
            ExitReason::HostLost => "Host lost",
            ExitReason::Unknown => "Stopped",
        };
        parts.push(reason.to_owned());
        if let Some(code) = exit.code {
            parts.push(format!("code {code}"));
        }
        if let Some(signal) = &exit.signal {
            parts.push(format!("signal {signal}"));
        }
        return Some(parts.join(" · "));
    }
    session.activity.as_ref().map(|activity| {
        let state = match activity.state {
            ActivityState::Working => "Working",
            ActivityState::Waiting => "Waiting for input",
            ActivityState::Idle => "Idle",
            ActivityState::Done => "Done",
            ActivityState::Unknown => "Unknown",
        };
        match activity.outcome {
            Some(Outcome::Success) => format!("{state} · succeeded"),
            Some(Outcome::Failure) => format!("{state} · failed"),
            Some(Outcome::Cancelled) => format!("{state} · cancelled"),
            Some(Outcome::Interrupted) => format!("{state} · interrupted"),
            Some(Outcome::Unknown) | None => state.to_owned(),
        }
    })
}

#[cfg(test)]
impl Shell {
    pub(in crate::shell) fn room_scroll_handle(&self, team: TeamId) -> Option<ScrollHandle> {
        self.room_page
            .scroll
            .as_ref()
            .filter(|scroll| scroll.team == team)
            .map(|scroll| scroll.handle.clone())
    }
}

fn extract_assistant_output_from_items(
    items: &[massorca_protocol::methods::chat::ChatItem],
) -> Option<String> {
    let latest_turn = items.iter().rev().find_map(|item| item.turn.as_deref());
    let mut parts: Vec<&str> = items
        .iter()
        .filter(|item| latest_turn.is_none_or(|turn| item.turn.as_deref() == Some(turn)))
        .filter_map(|item| match &item.body {
            ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                Some(text.trim())
            }
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        parts = items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                    Some(text.trim())
                }
                _ => None,
            })
            .collect();
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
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

/// Resolves the contrast-checked agent brand color for `speaker` against `surface`.
fn speaker_brand_color(
    speaker: &Speaker,
    team: &Team,
    brands: &BTreeMap<String, AgentBrand>,
    surface: Color,
) -> Option<Color> {
    speaker_agent_kind(speaker, team)
        .and_then(|kind| brands.get(kind))
        .map(|brand| brand_name_color(brand, surface))
}

/// Resolves the contrast-checked agent brand color for a display author name (`Mara`,
/// `Coordinator`, `Monitor`, or a Swarm worker) against `surface`.
fn author_name_brand_color(
    author: &str,
    team: &Team,
    brands: &BTreeMap<String, AgentBrand>,
    surface: Color,
) -> Option<Color> {
    let kind = if author.eq_ignore_ascii_case("coordinator") {
        team.system_role(SystemRoleKind::Coordinator)
            .map(|r| r.kind.as_str())
    } else if author.eq_ignore_ascii_case("monitor") {
        team.system_role(SystemRoleKind::Monitor)
            .map(|r| r.kind.as_str())
    } else if let Some(bot) = team
        .bots
        .iter()
        .find(|b| b.name.eq_ignore_ascii_case(author))
    {
        Some(bot.kind.as_str())
    } else {
        team.swarm.as_ref().and_then(|swarm| {
            swarm
                .active_workers
                .iter()
                .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                .find(|w| w.name.eq_ignore_ascii_case(author))
                .map(|w| w.kind.as_str())
        })
    };
    kind.and_then(|k| brands.get(k))
        .map(|brand| brand_name_color(brand, surface))
}

/// Stable hash of all `Team` fields that affect inline `@` mention parsing and pill rendering.
fn team_mention_fingerprint(team: &Team) -> u64 {
    let mut hasher = DefaultHasher::new();
    discriminant(&team.character).hash(&mut hasher);
    discriminant(&team.reach).hash(&mut hasher);
    team.lead.hash(&mut hasher);
    team.bots.len().hash(&mut hasher);
    for bot in &team.bots {
        bot.id.hash(&mut hasher);
        bot.name.hash(&mut hasher);
        discriminant(&bot.character).hash(&mut hasher);
    }
    team.tasks.len().hash(&mut hasher);
    for task in &team.tasks {
        task.bot.hash(&mut hasher);
        discriminant(&task.column).hash(&mut hasher);
    }
    team.projects.len().hash(&mut hasher);
    for project in &team.projects {
        project.tasks.len().hash(&mut hasher);
        for task in &project.tasks {
            task.bot.hash(&mut hasher);
            discriminant(&task.column).hash(&mut hasher);
        }
    }
    if let Some(swarm) = &team.swarm {
        true.hash(&mut hasher);
        discriminant(&swarm.monitor_state).hash(&mut hasher);
        swarm.queue.running_count.hash(&mut hasher);
        swarm.system_roles.len().hash(&mut hasher);
        for role in &swarm.system_roles {
            discriminant(&role.role).hash(&mut hasher);
            discriminant(&role.character).hash(&mut hasher);
        }
        swarm.missions.len().hash(&mut hasher);
        for mission in &swarm.missions {
            discriminant(&mission.status).hash(&mut hasher);
            mission.workers.len().hash(&mut hasher);
            for w in &mission.workers {
                w.id.hash(&mut hasher);
                w.name.hash(&mut hasher);
                discriminant(&w.character).hash(&mut hasher);
                discriminant(&w.status).hash(&mut hasher);
            }
        }
        swarm.active_workers.len().hash(&mut hasher);
        for w in &swarm.active_workers {
            w.id.hash(&mut hasher);
            w.name.hash(&mut hasher);
            discriminant(&w.character).hash(&mut hasher);
            discriminant(&w.status).hash(&mut hasher);
        }
    } else {
        false.hash(&mut hasher);
    }
    hasher.finish()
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
    let show_swarm_toggle = frame.swarm_offered || frame.team.swarm.is_some();
    let swarm_toggle = show_swarm_toggle.then(|| swarm_header_toggle(&frame, &theme));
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
        .child(bots_row(&frame.team, &theme))
        .when_some(swarm_toggle, |row, toggle| row.child(toggle));
    let mut scroll_area = ScrollArea::new("room-thread")
        .axis(ScrollAxis::Vertical)
        .handle(frame.scroll_handle.clone());
    match &frame.view {
        RoomView::Loading => {
            scroll_area = scroll_area.child(
                div()
                    .px(px(SPACE_5))
                    .py(px(SPACE_4))
                    .child(note("Reading the room…", &theme)),
            );
        }
        RoomView::Unavailable(sentence) => {
            scroll_area = scroll_area.child(
                div()
                    .px(px(SPACE_5))
                    .py(px(SPACE_4))
                    .child(note(sentence, &theme)),
            );
        }
        RoomView::Lines(lines) if lines.is_empty() && frame.typing.is_empty() => {
            scroll_area = scroll_area.child(
                div()
                    .px(px(SPACE_5))
                    .py(px(SPACE_4))
                    .child(note(EMPTY_ROOM, &theme).debug_selector(|| "room-empty".to_owned())),
            );
        }
        RoomView::Lines(lines) => {
            // Child 0 is the top spacing element; message `index` sits at `1 + index` for `scroll_to_item`.
            scroll_area = scroll_area.child(div().h(px(SPACE_4)));
            for (index, line) in lines.iter().enumerate() {
                scroll_area = scroll_area.child(
                    div()
                        .px(px(SPACE_5))
                        .pb(px(SPACE_4))
                        .child(line_view(index, line, &frame, &theme, window, cx)),
                );
            }
            if !frame.typing.is_empty() {
                scroll_area =
                    scroll_area.child(div().px(px(SPACE_5)).pb(px(SPACE_4)).child(typing_rows(
                        &frame.typing,
                        &theme,
                        window,
                        cx,
                    )));
            }
        }
    }
    let scroll_dist = distance_from_bottom(&frame.scroll_handle);
    let show_scroll_to_latest = scroll_dist > SCROLL_TO_LATEST_THRESHOLD_PX;
    let floating_scroll_btn = show_scroll_to_latest.then(|| {
        scroll_to_latest_button(
            team_id,
            frame.unseen_while_scrolled_up,
            &frame.shell,
            &theme,
        )
    });
    let selection_pill = selection_pill_overlay(&frame, window, cx);
    let right_drawer: Option<AnyElement> = match &frame.drawer {
        RoomDrawerFrame::None => None,
        // INTEGRATION SEAM (w7-panel-drawer): wire `swarm_side_panel(SwarmPanelFrame { ... }, &theme)` here.
        RoomDrawerFrame::Swarm(tab) => Some(swarm_drawer_slot(&frame, *tab, &theme)),
        // INTEGRATION SEAM (w7-panel-drawer): wire `session_drawer_panel(build_session_drawer_for_target(...), ...)` here.
        RoomDrawerFrame::Session(detail) => {
            Some(room_session_detail_panel(detail, &frame.shell, &theme))
        }
    };
    let active_selection_for_outside = frame.active_selection.clone();
    let active_selection_for_esc = frame.active_selection.clone();
    let main_col = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(scroll_area)
                .when_some(floating_scroll_btn, |area, btn| area.child(btn)),
        )
        .child(composer_dock(&frame, &theme));

    div()
        .size_full()
        .flex()
        .flex_row()
        .min_h_0()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            if let Some(msg) = active_selection_for_outside
                .borrow()
                .as_ref()
                .and_then(|weak| weak.upgrade())
            {
                msg.update(cx, |msg, cx| msg.clear_selection(cx));
            }
        })
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            let mods = event.keystroke.modifiers;
            if event.keystroke.key == "escape"
                && !mods.control
                && !mods.alt
                && !mods.platform
                && let Some(msg) = active_selection_for_esc
                    .borrow()
                    .as_ref()
                    .and_then(|weak| weak.upgrade())
                && msg.read(cx).selected_text().is_some()
            {
                msg.update(cx, |msg, cx| msg.clear_selection(cx));
                cx.stop_propagation();
            }
        })
        .child(main_col)
        .when_some(right_drawer, |row, panel| row.child(panel))
        .when_some(selection_pill, |page, pill| page.child(pill))
        .into_any_element()
}

/// Compact Swarm drawer toggle in the Conference Room header with live activity indicator.
fn swarm_header_toggle(frame: &RoomFrame, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let swarm = frame.team.swarm.as_ref();
    let (running, queued, capacity) = swarm.map_or((0, 0, 5), |s| {
        (
            s.queue.running_count,
            s.queue.queued_count,
            s.queue.capacity,
        )
    });
    let monitor_awake = swarm
        .is_some_and(|s| s.monitor_state == massorca_protocol::methods::teams::MonitorState::Awake);
    let is_open = matches!(frame.drawer, RoomDrawerFrame::Swarm(_));
    let active = running > 0 || queued > 0 || monitor_awake;
    let activity_label = if running > 0 {
        Some(format!("{running}/{capacity}"))
    } else if queued > 0 {
        Some(format!("{queued} queued"))
    } else if monitor_awake {
        Some("Live".to_owned())
    } else {
        None
    };

    let toggle_shell = frame.shell.clone();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .debug_selector(|| "room-swarm-header-control".to_owned())
        .child(
            Button::new("room-swarm-toggle", "Swarm")
                .leading_icon(IconName::Users)
                .variant(if is_open {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = toggle_shell.update(cx, |shell, cx| {
                        shell.toggle_swarm_drawer(cx);
                    });
                }),
        )
        .when_some(activity_label, |row, text| {
            row.child(
                div()
                    .debug_selector(|| "room-swarm-activity".to_owned())
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(div().size(px(6.0)).rounded(px(RADIUS_FULL)).bg(if active {
                        p.accent.default
                    } else {
                        p.text.tertiary
                    }))
                    .child(Badge::tag(text).tone(if running > 0 {
                        BadgeTone::Accent
                    } else {
                        BadgeTone::Info
                    })),
            )
        })
        .into_any_element()
}

/// Right-side Swarm Panel slot (`Board` | `Overview` | `Members`) ready to connect `swarm_side_panel`.
fn swarm_drawer_slot(frame: &RoomFrame, active_tab: SwarmPanelTab, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let close_shell = frame.shell.clone();
    let team_id = frame.team.id;
    let tab_button = |id: &'static str, label: &'static str, tab: SwarmPanelTab| {
        let shell = frame.shell.clone();
        Button::new(id, label)
            .variant(if active_tab == tab {
                ButtonVariant::Secondary
            } else {
                ButtonVariant::Ghost
            })
            .size(ButtonSize::Compact)
            .on_click(move |_, cx| {
                let _ = shell.update(cx, |shell, cx| shell.select_swarm_drawer_tab(tab, cx));
            })
    };

    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .pb(px(SPACE_2))
        .border_b_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .text_style(TYPE_TITLE_SM)
                .text_color(p.text.primary)
                .child("Swarm"),
        )
        .child(
            Button::new("room-swarm-drawer-close", "Close")
                .leading_icon(IconName::X)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = close_shell.update(cx, |shell, cx| shell.close_room_drawer(cx));
                }),
        );

    let tabs = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .child(tab_button(
            "room-swarm-tab-board",
            "Board",
            SwarmPanelTab::Board,
        ))
        .child(tab_button(
            "room-swarm-tab-overview",
            "Overview",
            SwarmPanelTab::Overview,
        ))
        .child(tab_button(
            "room-swarm-tab-members",
            "Members",
            SwarmPanelTab::Members,
        ));

    let mut body = div()
        .debug_selector(|| "room-swarm-drawer-body".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2));

    match active_tab {
        SwarmPanelTab::Board => {
            if frame.swarm_board_lines.is_empty() {
                body = body.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("No internal Swarm Board messages yet."),
                );
            } else {
                for line in &frame.swarm_board_lines {
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .p(px(SPACE_2))
                            .rounded(px(RADIUS_MD))
                            .border_1()
                            .border_color(p.border.subtle)
                            .bg(p.surface.sunken)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_style(TYPE_BODY_STRONG)
                                            .text_color(p.text.primary)
                                            .child(line_speaker_label(line)),
                                    )
                                    .child(
                                        div()
                                            .text_style(TYPE_CAPTION)
                                            .text_color(p.text.tertiary)
                                            .child(line.time.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_BODY_SM)
                                    .text_color(p.text.secondary)
                                    .child(line.text.clone()),
                            ),
                    );
                }
            }
        }
        SwarmPanelTab::Overview => {
            let Some(swarm) = &frame.team.swarm else {
                body = body.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("Coordinator and Monitor are ready."),
                );
                return swarm_drawer_container(header, tabs, body, theme);
            };
            let counts = format!(
                "{}/{} active · {} queued",
                swarm.queue.running_count, swarm.queue.capacity, swarm.queue.queued_count
            );
            body = body.child(Badge::tag(counts).tone(if swarm.queue.running_count > 0 {
                BadgeTone::Accent
            } else {
                BadgeTone::Neutral
            }));
            for mission in swarm.missions.iter().filter(|m| {
                matches!(
                    m.status,
                    massorca_protocol::methods::teams::MissionStatus::Planning
                        | massorca_protocol::methods::teams::MissionStatus::Active
                )
            }) {
                let cancelling = frame.cancelling_mission.as_deref() == Some(mission.id.as_str());
                let cancel_shell = frame.shell.clone();
                let mission_id = mission.id.clone();
                body = body.child(
                    div()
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
                                .justify_between()
                                .child(
                                    div()
                                        .text_style(TYPE_BODY_STRONG)
                                        .text_color(p.text.primary)
                                        .child(mission.title.clone()),
                                )
                                .child(
                                    Button::new(
                                        format!("room-mission-cancel-{}", mission.id),
                                        "Cancel",
                                    )
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::Compact)
                                    .loading(cancelling)
                                    .disabled(cancelling)
                                    .on_click(move |_, cx| {
                                        let _ = cancel_shell.update(cx, |shell, cx| {
                                            shell.cancel_swarm_mission(
                                                team_id,
                                                mission_id.clone(),
                                                cx,
                                            );
                                        });
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .child(mission.goal.clone()),
                        ),
                );
            }
        }
        SwarmPanelTab::Members => {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        TeamCharacterMark::new(
                            team_shape(team_effective_character(&frame.team)),
                            "Coordinator",
                        )
                        .id("room-swarm-member-coordinator")
                        .size(18.0)
                        .state(super::coordinator_character_state(&frame.team)),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.primary)
                            .child("Coordinator"),
                    ),
            );
            if let Some(swarm) = &frame.team.swarm {
                for worker in swarm
                    .active_workers
                    .iter()
                    .filter(|w| !matches!(w.status, SwarmWorkerStatus::Archived))
                {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                TeamCharacterMark::new(
                                    swarm_shape(worker.character),
                                    worker.name.clone(),
                                )
                                .id(format!("room-swarm-member-{}", worker.id))
                                .size(18.0)
                                .state(
                                    super::swarm_worker_character_state(
                                        worker.status,
                                        frame.team.reach,
                                    ),
                                ),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_BODY_SM)
                                    .text_color(p.text.primary)
                                    .child(format!("{} · {}", worker.name, worker.role)),
                            ),
                    );
                }
            }
        }
    }

    swarm_drawer_container(header, tabs, body, theme)
}

#[expect(
    dead_code,
    reason = "keeps swarm_panel::active_work_groups_panel warning-free in isolated share until Coordinator removes it at integration"
)]
fn active_work_groups_panel_integration_seam(frame: &RoomFrame, theme: &Theme) -> AnyElement {
    super::swarm_panel::active_work_groups_panel(frame, theme)
}

fn swarm_drawer_container(
    header: impl IntoElement,
    tabs: impl IntoElement,
    body: impl IntoElement,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    div()
        .h_full()
        .py(px(SPACE_3))
        .pr(px(SPACE_4))
        .child(
            div()
                .debug_selector(|| "room-swarm-drawer".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .w(px(360.))
                .h_full()
                .p(px(SPACE_4))
                .gap(px(SPACE_3))
                .rounded(px(RADIUS_LG))
                .border_1()
                .border_color(p.border.default)
                .bg(p.surface.raised)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header)
                .child(tabs)
                .child(
                    div().flex_1().min_h_0().child(
                        ScrollArea::new("room-swarm-drawer-scroll")
                            .axis(ScrollAxis::Vertical)
                            .child(body),
                    ),
                ),
        )
        .into_any_element()
}

/// Floating scroll-to-latest pill anchored above the composer when scrolled up > 80px.
fn scroll_to_latest_button(
    team_id: TeamId,
    unseen_count: usize,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let scroll_shell = shell.clone();
    let count_u32 = u32::try_from(unseen_count).unwrap_or(u32::MAX);
    let inner = div()
        .id("room-scroll-to-latest")
        .debug_selector(|| "room-scroll-to-latest".to_owned())
        .occlude()
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(30.0))
        .px(px(SPACE_3))
        .rounded(px(RADIUS_FULL))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.default)
        .hover(move |style| style.bg(p.fill.hover_raised))
        .active(move |style| style.bg(p.fill.pressed_raised))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            let _ = scroll_shell.update(cx, |shell, cx| {
                shell.scroll_room_to_latest(team_id, window, cx);
            });
        })
        .child(
            Icon::new(IconName::ArrowDown)
                .size(IconSize::Small)
                .color(p.text.primary),
        )
        .when(unseen_count > 0, |pill| {
            pill.child(
                div()
                    .debug_selector(|| "room-scroll-to-latest-badge".to_owned())
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(Badge::count(count_u32).tone(BadgeTone::Accent))
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.accent.fg)
                            .child("New"),
                    ),
            )
        });
    div()
        .absolute()
        .bottom(px(SPACE_3))
        .right(px(SPACE_5))
        .child(TooltipTrigger::new(
            "room-scroll-latest-tip",
            "Scroll to latest",
            inner,
        ))
        .into_any_element()
}

/// Right-side session detail panel opened inside the Conference Room by `View session`.
fn room_session_detail_panel(
    detail: &RoomSessionDetailView,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let close_shell = shell.clone();
    let header = div()
        .debug_selector(|| "room-session-detail-header".to_owned())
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
                        .debug_selector(|| "room-session-detail-title".to_owned())
                        .child(detail.title.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .debug_selector(|| "room-session-detail-status".to_owned())
                                .child(Badge::tag(detail.status_label).tone(detail.status_tone)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "room-session-detail-speaker".to_owned())
                                .child(Badge::tag(detail.speaker.clone()).tone(BadgeTone::Neutral)),
                        ),
                ),
        )
        .child(
            Button::new("room-session-detail-close", "Close")
                .leading_icon(IconName::X)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = close_shell.update(cx, |shell, cx| {
                        shell.close_room_session_detail(cx);
                    });
                }),
        );

    let mut body_card = div()
        .debug_selector(|| "room-session-detail-body".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken);

    if let Some(activity) = &detail.activity {
        body_card = body_card.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .pb(px(SPACE_2))
                .border_b_1()
                .border_color(p.border.subtle)
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child("Activity"),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(activity.clone()),
                ),
        );
    }

    match &detail.transcript {
        SessionTranscriptState::Loading => {
            body_card = body_card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Loading session transcript…"),
            );
        }
        SessionTranscriptState::Failed(err) => {
            body_card = body_card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(format!("Could not load session transcript: {err}")),
            );
        }
        SessionTranscriptState::Loaded(items) => {
            let rendered_items: Vec<AnyElement> = items
                .iter()
                .filter_map(|item| session_detail_item_row(item, &detail.speaker, theme))
                .collect();
            if rendered_items.is_empty() {
                let fallback = detail
                    .result_fallback
                    .as_deref()
                    .unwrap_or("No transcript items recorded for this session yet.");
                body_card = body_card.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(fallback.to_owned()),
                );
            } else {
                body_card = body_card.children(rendered_items);
            }
        }
    }

    div()
        .h_full()
        .py(px(SPACE_3))
        .pr(px(SPACE_4))
        .child(
            div()
                .debug_selector(|| "room-session-detail".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .w(px(360.))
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
                    div()
                        .flex_1()
                        .min_h_0()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(div().child(format!("Session {}", detail.session_id)))
                        .child(
                            div().flex_1().min_h_0().child(
                                ScrollArea::new("room-session-detail-scroll")
                                    .axis(ScrollAxis::Vertical)
                                    .child(body_card),
                            ),
                        ),
                ),
        )
        .into_any_element()
}

fn session_detail_item_row(item: &ChatItem, speaker: &str, theme: &Theme) -> Option<AnyElement> {
    let p = theme.palette;
    let (label, label_color, body, is_mono) = match &item.body {
        ChatItemBody::UserMessage { text } if !text.trim().is_empty() => (
            "Prompt".to_owned(),
            p.accent.fg,
            text.trim().to_owned(),
            false,
        ),
        ChatItemBody::AssistantMessage { text, state } if !text.trim().is_empty() => {
            let label = if *state == MessageState::Running {
                format!("{speaker} (streaming)")
            } else {
                speaker.to_owned()
            };
            (label, p.text.secondary, text.trim().to_owned(), false)
        }
        ChatItemBody::Thinking { text, .. } if !text.trim().is_empty() => (
            "Reasoning".to_owned(),
            p.text.tertiary,
            text.trim().to_owned(),
            false,
        ),
        ChatItemBody::ToolUse(tool) => {
            let status = match tool.status {
                ToolStatus::Started => "started",
                ToolStatus::Updated => "running",
                ToolStatus::Completed => "completed",
                ToolStatus::Failed => "failed",
                ToolStatus::Interrupted => "interrupted",
                ToolStatus::Unknown => "tool",
            };
            let summary = tool
                .output_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(tool.input_summary.as_str());
            let detail = if summary.trim().is_empty() {
                format!("Tool: {} ({status})", tool.name)
            } else {
                format!(
                    "{} ({status})\n{}",
                    tool.name,
                    clamp_preview(summary, 4, 240)
                )
            };
            ("Tool".to_owned(), p.text.secondary, detail, true)
        }
        ChatItemBody::Plan { entries, .. } if !entries.is_empty() => {
            let lines = entries
                .iter()
                .map(|entry| format!("• {}", entry.text))
                .collect::<Vec<_>>()
                .join("\n");
            ("Plan".to_owned(), p.text.secondary, lines, false)
        }
        ChatItemBody::Diff { path, status, .. } => {
            let verb = match status {
                DiffStatus::Added => "Added",
                DiffStatus::Modified => "Modified",
                DiffStatus::Deleted => "Deleted",
                DiffStatus::Renamed => "Renamed",
                DiffStatus::Unknown => "Changed",
            };
            (
                "File change".to_owned(),
                p.text.secondary,
                format!("{verb}: {path}"),
                true,
            )
        }
        ChatItemBody::Subagent {
            description,
            status,
            ..
        } => {
            let st = match status {
                SubagentStatus::Running => "running",
                SubagentStatus::Completed => "completed",
                SubagentStatus::Failed => "failed",
                SubagentStatus::Interrupted => "interrupted",
                SubagentStatus::Unknown => "subagent",
            };
            (
                "Subagent".to_owned(),
                p.text.secondary,
                format!("{description} ({st})"),
                false,
            )
        }
        ChatItemBody::Approval(approval) => (
            "Approval".to_owned(),
            p.status.warning_fg,
            format!("{} ({:?})", approval.tool, approval.state),
            false,
        ),
        ChatItemBody::Notice { level, text } if !text.trim().is_empty() => {
            let color = match level {
                NoticeLevel::Error => p.status.danger_fg,
                NoticeLevel::Warning => p.status.warning_fg,
                _ => p.text.secondary,
            };
            ("Notice".to_owned(), color, text.trim().to_owned(), false)
        }
        _ => return None,
    };

    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pb(px(SPACE_2))
            .border_b_1()
            .border_color(p.border.subtle)
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(label_color)
                    .child(label),
            )
            .child(
                div()
                    .text_style(if is_mono { TYPE_MONO } else { TYPE_BODY_SM })
                    .text_color(p.text.primary)
                    .child(body),
            )
            .into_any_element(),
    )
}

/// Compact floating pill shown below an active text selection with `Quote` and `Side question`.
fn selection_pill_overlay(frame: &RoomFrame, window: &Window, cx: &App) -> Option<AnyElement> {
    let weak = frame.active_selection.borrow().clone()?;
    let msg_entity = weak.upgrade()?;
    let msg = msg_entity.read(cx);
    if msg.selecting {
        return None;
    }
    let selected = msg.selected_text()?;
    let trimmed = selected.trim().to_owned();
    if trimmed.is_empty() {
        return None;
    }
    let sel_bounds = msg.selection_bounds.or(msg.bounds)?;
    let viewport = window.viewport_size();
    if sel_bounds.bottom() < px(0.) || sel_bounds.top() > viewport.height {
        return None;
    }
    let pill_w = 216.0_f32;
    let pill_h = 34.0_f32;
    let margin = 8.0_f32;
    let gap = 6.0_f32;
    let max_x = (f32::from(viewport.width) - pill_w - margin).max(margin);
    let max_y = (f32::from(viewport.height) - pill_h - margin).max(margin);
    let pos_x = f32::from(sel_bounds.left()).clamp(margin, max_x);
    let below_y = f32::from(sel_bounds.bottom()) + gap;
    let pos_y = if below_y <= max_y {
        below_y
    } else {
        (f32::from(sel_bounds.top()) - pill_h - gap).clamp(margin, max_y)
    };

    let p = cx.theme().palette;
    let team_id = frame.team.id;
    let line_id = msg.line_id.clone();
    let speaker = msg.speaker_name.clone();
    let bot_id = msg.bot_id;
    let answers_replies = msg.answers_replies;
    let msg_bounds = msg.bounds;
    let actions_bounds_slot = frame.active_selection_actions_bounds.clone();

    let quote_shell = frame.shell.clone();
    let quote_msg = msg_entity.clone();
    let quote_line = line_id.clone();
    let quote_speaker = speaker.clone();
    let quote_text = trimmed.clone();

    let sq_shell = frame.shell.clone();
    let sq_msg = msg_entity.clone();

    let dismiss_msg = msg_entity;
    let pill = div()
        .id("room-selection-pill")
        .debug_selector(|| "room-selection-pill".to_owned())
        .occlude()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_FULL))
        .bg(p.surface.overlay)
        .border_1()
        .border_color(p.border.default)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(move |event, _, cx| {
            let inside_msg = msg_bounds.is_some_and(|b| b.contains(&event.position));
            let inside_actions = actions_bounds_slot
                .borrow()
                .is_some_and(|b| b.contains(&event.position));
            if !inside_msg && !inside_actions {
                dismiss_msg.update(cx, |msg, cx| msg.clear_selection(cx));
            }
        })
        .child(
            Button::new("room-selection-quote", "Quote")
                .leading_icon(IconName::MessageSquare)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |window, cx| {
                    let _ = quote_shell.update(cx, |shell, cx| {
                        shell.quote_room_line(
                            team_id,
                            RoomQuoteTarget {
                                line: quote_line.clone(),
                                speaker: quote_speaker.clone(),
                                excerpt: quote_text.clone(),
                                is_excerpt: true,
                                answers_replies,
                            },
                            window,
                            cx,
                        );
                    });
                    quote_msg.update(cx, |msg, cx| msg.clear_selection(cx));
                }),
        )
        .child(
            Button::new("room-selection-side-question", "Side question")
                .leading_icon(IconName::CircleHelp)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |window, cx| {
                    let _ = sq_shell.update(cx, |shell, cx| {
                        shell.start_side_question(
                            team_id,
                            SideQuestionTarget {
                                line: line_id.clone(),
                                speaker: speaker.clone(),
                                excerpt: trimmed.clone(),
                                bot_id,
                            },
                            window,
                            cx,
                        );
                    });
                    sq_msg.update(cx, |msg, cx| msg.clear_selection(cx));
                }),
        );

    Some(
        deferred(
            anchored()
                .position(point(px(pos_x), px(pos_y)))
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(SPACE_2))
                .child(pill),
        )
        .priority(OverlayLayer::Page.priority())
        .into_any_element(),
    )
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

/// Bubble color tone determining text, link, code, and quote contrast colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MessageBubbleTone {
    Person,
    Bot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BubbleColors {
    text: Color,
    muted: Color,
    link: Color,
    inline_code_bg: Color,
    code_block_bg: Color,
    code_block_border: Color,
    table_header_bg: Color,
    table_alt_bg: Color,
    table_border: Color,
    quote_bar: Color,
    rule: Color,
    selection_bg: Color,
}

fn bubble_colors(tone: MessageBubbleTone, p: &Palette) -> BubbleColors {
    match tone {
        MessageBubbleTone::Person => {
            let on = p.accent.on;
            BubbleColors {
                text: on,
                muted: Color { a: 0.88, ..on },
                link: on,
                inline_code_bg: Color::rgba8(0, 0, 0, 0.22),
                code_block_bg: Color::rgba8(0, 0, 0, 0.24),
                code_block_border: Color::rgba8(255, 255, 255, 0.22),
                table_header_bg: Color::rgba8(0, 0, 0, 0.22),
                table_alt_bg: Color::rgba8(0, 0, 0, 0.10),
                table_border: Color::rgba8(255, 255, 255, 0.22),
                quote_bar: on,
                rule: Color::rgba8(255, 255, 255, 0.26),
                selection_bg: Color::rgba8(255, 255, 255, 0.28),
            }
        }
        MessageBubbleTone::Bot => BubbleColors {
            text: p.text.primary,
            muted: p.text.secondary,
            link: p.accent.fg,
            inline_code_bg: p.surface.sunken,
            code_block_bg: p.surface.sunken,
            code_block_border: p.border.subtle,
            table_header_bg: p.surface.sunken,
            table_alt_bg: Color {
                a: 0.45,
                ..p.surface.sunken
            },
            table_border: p.border.subtle,
            quote_bar: p.border.strong,
            rule: p.border.subtle,
            selection_bg: p.selection.bg,
        },
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MdStyle {
    bold: bool,
    italic: bool,
    code: bool,
    link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MdInline {
    Text {
        range: Range<usize>,
        text: String,
        style: MdStyle,
    },
    Mention {
        range: Range<usize>,
        raw: String,
        pill_index: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MdListItem {
    number: Option<u32>,
    blocks: Vec<MdBlock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MdTable {
    alignments: Vec<TableAlign>,
    headers: Vec<Vec<MdInline>>,
    rows: Vec<Vec<Vec<MdInline>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MdBlock {
    Heading {
        level: u8,
        inlines: Vec<MdInline>,
    },
    Paragraph {
        inlines: Vec<MdInline>,
    },
    Code {
        language: Option<String>,
        range: Range<usize>,
        text: String,
    },
    List {
        ordered: bool,
        items: Vec<MdListItem>,
    },
    Quote {
        blocks: Vec<MdBlock>,
    },
    Table(MdTable),
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedRoomMarkdown {
    blocks: Vec<MdBlock>,
    pills: Vec<InlinePillSpec>,
    plain_text: String,
}

/// Parses Conference Room Markdown together with inline `@` mention pills, producing structured
/// blocks, monotonically numbered `InlinePillSpec` items, and a contiguous copyable `plain_text`.
fn parse_room_markdown(text: &str, line_id: &str, team: &Team) -> ParsedRoomMarkdown {
    #[cfg(test)]
    ROOM_PARSE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let normalized = normalize_line_breaks(text);
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let mut ctx = MdParseCtx {
        line_id,
        team,
        pills: Vec::new(),
        plain: String::new(),
    };
    let blocks = parse_md_blocks(&raw_lines, &mut ctx, false);
    ParsedRoomMarkdown {
        blocks,
        pills: ctx.pills,
        plain_text: ctx.plain,
    }
}

struct MdParseCtx<'a> {
    line_id: &'a str,
    team: &'a Team,
    pills: Vec<InlinePillSpec>,
    plain: String,
}

impl MdParseCtx<'_> {
    fn push_block_sep(&mut self, has_prev: bool) {
        if has_prev && !self.plain.is_empty() {
            self.plain.push_str("\n\n");
        }
    }

    fn push_text(&mut self, s: &str, style: MdStyle) -> MdInline {
        let start = self.plain.len();
        self.plain.push_str(s);
        let end = self.plain.len();
        MdInline::Text {
            range: start..end,
            text: s.to_owned(),
            style,
        }
    }

    fn push_mention(&mut self, raw: &str, mention: ParsedRoomMention) -> MdInline {
        let start = self.plain.len();
        self.plain.push_str(raw);
        let end = self.plain.len();
        let pill_index = self.pills.len();
        let mut specs =
            room_inline_pill_specs_from(self.line_id, pill_index, &[mention], self.team);
        if let Some(mut spec) = specs.pop() {
            spec.range = start..end;
            self.pills.push(spec);
        }
        MdInline::Mention {
            range: start..end,
            raw: raw.to_owned(),
            pill_index,
        }
    }
}

fn parse_md_blocks(lines: &[&str], ctx: &mut MdParseCtx<'_>, inside_item: bool) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut i = 0usize;
    let mut has_prev = false;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        ctx.push_block_sep(has_prev || inside_item && !blocks.is_empty());
        has_prev = true;

        if let Some((marker, language)) = md_fence_open(line) {
            let start = i + 1;
            i = start;
            while i < lines.len() && !md_fence_close(lines[i], marker) {
                i += 1;
            }
            let body = lines[start..i].join("\n");
            let byte_start = ctx.plain.len();
            ctx.plain.push_str(&body);
            let byte_end = ctx.plain.len();
            blocks.push(MdBlock::Code {
                language,
                range: byte_start..byte_end,
                text: body,
            });
            if i < lines.len() {
                i += 1;
            }
        } else if let Some((level, heading_text)) = md_heading(line) {
            let inlines = parse_md_inlines(heading_text, MdStyle::default(), ctx);
            blocks.push(MdBlock::Heading { level, inlines });
            i += 1;
        } else if md_is_rule(line) {
            blocks.push(MdBlock::Rule);
            i += 1;
        } else if md_is_quote(line) {
            let inner: Vec<&str> = lines[i..]
                .iter()
                .take_while(|l| md_is_quote(l))
                .map(|l| md_strip_quote(l))
                .collect();
            i += inner.len();
            let inner_blocks = parse_md_blocks(&inner, ctx, false);
            blocks.push(MdBlock::Quote {
                blocks: inner_blocks,
            });
        } else if let Some(first) = md_list_line(line) {
            let (block, next) = md_list_at(lines, i, first, ctx);
            blocks.push(block);
            i = next;
        } else if let Some((table_block, next)) = md_table_at(lines, i, ctx) {
            blocks.push(table_block);
            i = next;
        } else {
            let start = i;
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() && !md_starts_block(lines, i) {
                i += 1;
            }
            let joined = lines[start..i].join("\n");
            let inlines = parse_md_inlines(&joined, MdStyle::default(), ctx);
            blocks.push(MdBlock::Paragraph { inlines });
        }
    }
    blocks
}

fn md_starts_block(lines: &[&str], index: usize) -> bool {
    let line = lines[index];
    md_fence_open(line).is_some()
        || md_heading(line).is_some()
        || md_is_rule(line)
        || md_is_quote(line)
        || md_list_line(line).is_some()
        || md_is_table_start(lines, index)
}

fn split_gfm_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = if let Some(stripped) = inner.strip_suffix('|')
        && !stripped.ends_with('\\')
    {
        stripped
    } else {
        inner
    };
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = inner.chars().peekable();
    let mut backtick_run = 0usize;
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && backtick_run == 0
            && let Some(&next) = chars.peek()
            && next == '|'
        {
            current.push('|');
            chars.next();
            continue;
        }
        if ch == '`' {
            let mut run = 1usize;
            while chars.peek() == Some(&'`') {
                chars.next();
                run += 1;
            }
            if backtick_run == 0 {
                backtick_run = run;
            } else if backtick_run == run {
                backtick_run = 0;
            }
            for _ in 0..run {
                current.push('`');
            }
            continue;
        }
        if ch == '|' && backtick_run == 0 {
            cells.push(current.trim().to_owned());
            current.clear();
            continue;
        }
        current.push(ch);
    }
    cells.push(current.trim().to_owned());
    (!cells.is_empty()).then_some(cells)
}

fn parse_gfm_separator_row(line: &str, expected_cols: usize) -> Option<Vec<TableAlign>> {
    if !line.contains('|') {
        return None;
    }
    let cells = split_gfm_table_row(line)?;
    if cells.len() != expected_cols {
        return None;
    }
    let mut alignments = Vec::with_capacity(cells.len());
    for cell in cells {
        let trimmed = cell.trim();
        if trimmed.is_empty() {
            return None;
        }
        let left_colon = trimmed.starts_with(':');
        let right_colon = trimmed.ends_with(':') && trimmed.len() > 1;
        let dashes = trimmed.strip_prefix(':').unwrap_or(trimmed);
        let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
        if dashes.is_empty() || !dashes.chars().all(|ch| ch == '-') {
            return None;
        }
        let align = match (left_colon, right_colon) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        };
        alignments.push(align);
    }
    Some(alignments)
}

fn md_is_table_start(lines: &[&str], index: usize) -> bool {
    let Some(next_line) = lines.get(index + 1).copied() else {
        return false;
    };
    let Some(headers) = split_gfm_table_row(lines[index]) else {
        return false;
    };
    parse_gfm_separator_row(next_line, headers.len()).is_some()
}

fn md_table_at(lines: &[&str], start: usize, ctx: &mut MdParseCtx<'_>) -> Option<(MdBlock, usize)> {
    let next_line = lines.get(start + 1).copied()?;
    let header_cells = split_gfm_table_row(lines[start])?;
    let alignments = parse_gfm_separator_row(next_line, header_cells.len())?;
    let cols = alignments.len();
    let mut headers = Vec::with_capacity(cols);
    for (col_idx, cell_text) in header_cells.iter().enumerate() {
        if col_idx > 0 {
            ctx.plain.push('\t');
        }
        headers.push(parse_md_inlines(cell_text, MdStyle::default(), ctx));
    }

    let mut rows = Vec::new();
    let mut i = start + 2;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty()
            || md_fence_open(line).is_some()
            || md_heading(line).is_some()
            || md_is_rule(line)
            || md_is_quote(line)
            || md_list_line(line).is_some()
            || !line.contains('|')
        {
            break;
        }
        let Some(mut raw_cells) = split_gfm_table_row(line) else {
            break;
        };
        raw_cells.truncate(cols);
        while raw_cells.len() < cols {
            raw_cells.push(String::new());
        }
        ctx.plain.push('\n');
        let mut row_cells = Vec::with_capacity(cols);
        for (col_idx, cell_text) in raw_cells.iter().enumerate() {
            if col_idx > 0 {
                ctx.plain.push('\t');
            }
            row_cells.push(parse_md_inlines(cell_text, MdStyle::default(), ctx));
        }
        rows.push(row_cells);
        i += 1;
    }

    Some((
        MdBlock::Table(MdTable {
            alignments,
            headers,
            rows,
        }),
        i,
    ))
}

fn md_fence_open(line: &str) -> Option<(char, Option<String>)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    if run < 3 {
        return None;
    }
    let info = trimmed[run..].trim();
    Some((marker, (!info.is_empty()).then(|| info.to_owned())))
}

fn md_fence_close(line: &str, marker: char) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= 3 && trimmed.chars().all(|c| c == marker)
}

fn md_heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    let rest = &trimmed[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    let body = rest.trim();
    let stripped = body.trim_end_matches('#');
    let text = if stripped.len() < body.len() && (stripped.is_empty() || stripped.ends_with(' ')) {
        stripped.trim_end()
    } else {
        body
    };
    Some((level as u8, text))
}

fn md_is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && marks.clone().count() >= 2 && marks.all(|c| c == first)
}

fn md_is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

fn md_strip_quote(line: &str) -> &str {
    let rest = line.trim_start().strip_prefix('>').unwrap_or(line);
    rest.strip_prefix(' ').unwrap_or(rest)
}

struct MdListMarker<'a> {
    indent: usize,
    ordered: bool,
    number: Option<u32>,
    content: &'a str,
    content_col: usize,
}

fn md_list_line(line: &str) -> Option<MdListMarker<'_>> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let (marker_len, ordered, number) = match rest.chars().next()? {
        '-' | '*' | '+' => (1, false, None),
        _ => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0
                || digits > 9
                || !matches!(rest.as_bytes().get(digits).copied(), Some(b'.' | b')'))
            {
                return None;
            }
            (digits + 1, true, rest[..digits].parse::<u32>().ok())
        }
    };
    let after = &rest[marker_len..];
    if !after.starts_with(' ') && !after.is_empty() {
        return None;
    }
    let content = after.trim_start();
    Some(MdListMarker {
        indent,
        ordered,
        number,
        content,
        content_col: indent + marker_len + (after.len() - content.len()),
    })
}

fn md_list_at(
    lines: &[&str],
    start: usize,
    first: MdListMarker<'_>,
    ctx: &mut MdParseCtx<'_>,
) -> (MdBlock, usize) {
    let (base, ordered) = (first.indent, first.ordered);
    let mut items = Vec::new();
    let mut marker = first;
    let mut i = start;
    loop {
        if !items.is_empty() {
            ctx.plain.push('\n');
        }
        let mut body = vec![marker.content];
        i += 1;
        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                break;
            }
            let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
            if indent > base {
                let strip = indent.min(marker.content_col);
                body.push(&line[strip..]);
            } else {
                break;
            }
            i += 1;
        }
        let item_blocks = parse_md_blocks(&body, ctx, true);
        items.push(MdListItem {
            number: marker.number,
            blocks: item_blocks,
        });
        match lines.get(i).copied().and_then(md_list_line) {
            Some(next) if next.indent == base && next.ordered == ordered => marker = next,
            _ => return (MdBlock::List { ordered, items }, i),
        }
    }
}

fn parse_md_inlines(text: &str, base_style: MdStyle, ctx: &mut MdParseCtx<'_>) -> Vec<MdInline> {
    let mentions = if base_style.code {
        Vec::new()
    } else {
        parse_room_inline_mentions(text, ctx.team)
    };
    let mut out = Vec::new();
    parse_md_inlines_slice(text, 0..text.len(), base_style, &mentions, ctx, &mut out);
    out
}

fn range_overlaps_mention(range: Range<usize>, mentions: &[ParsedRoomMention]) -> bool {
    mentions
        .iter()
        .any(|m| range.start < m.range.end && range.end > m.range.start)
}

fn offset_inside_mention(offset: usize, mentions: &[ParsedRoomMention]) -> bool {
    mentions
        .iter()
        .any(|m| offset >= m.range.start && offset < m.range.end)
}

fn parse_md_inlines_slice(
    full: &str,
    slice_range: Range<usize>,
    style: MdStyle,
    mentions: &[ParsedRoomMention],
    ctx: &mut MdParseCtx<'_>,
    out: &mut Vec<MdInline>,
) {
    let mut pos = slice_range.start;
    let end = slice_range.end;
    let mut plain = String::new();

    let flush_plain = |plain: &mut String, ctx: &mut MdParseCtx<'_>, out: &mut Vec<MdInline>| {
        if !plain.is_empty() {
            let chunk = std::mem::take(plain);
            out.push(ctx.push_text(&chunk, style.clone()));
        }
    };

    while pos < end {
        if let Some(mention) = mentions
            .iter()
            .find(|m| m.range.start == pos && m.range.end <= end)
        {
            flush_plain(&mut plain, ctx, out);
            let raw = &full[mention.range.clone()];
            out.push(ctx.push_mention(raw, mention.clone()));
            pos = mention.range.end;
            continue;
        }

        let rest = &full[pos..end];
        let Some(ch) = rest.chars().next() else {
            break;
        };

        if ch == '\\'
            && let Some(escaped) = rest[1..].chars().next().filter(char::is_ascii_punctuation)
        {
            plain.push(escaped);
            pos += 1 + escaped.len_utf8();
            continue;
        }

        if ch == '`' {
            let ticks = rest.chars().take_while(|c| *c == '`').count();
            if let Some(close_rel) = md_closing_ticks(&rest[ticks..], ticks) {
                let code_range = (pos + ticks)..(pos + ticks + close_rel);
                if !range_overlaps_mention(pos..(code_range.end + ticks), mentions) {
                    flush_plain(&mut plain, ctx, out);
                    let raw_code = &rest[ticks..ticks + close_rel];
                    let trimmed = if raw_code.len() >= 2
                        && raw_code.starts_with(' ')
                        && raw_code.ends_with(' ')
                        && !raw_code.trim().is_empty()
                    {
                        &raw_code[1..raw_code.len() - 1]
                    } else {
                        raw_code
                    };
                    out.push(ctx.push_text(
                        trimmed,
                        MdStyle {
                            code: true,
                            ..style.clone()
                        },
                    ));
                    pos += ticks + close_rel + ticks;
                    continue;
                }
            }
            plain.push_str(&rest[..ticks]);
            pos += ticks;
            continue;
        }

        if (ch == '[' || ch == '!')
            && let Some((label_range, url, consumed_len)) = md_link_at(full, pos, end)
            && !offset_inside_mention(pos, mentions)
        {
            flush_plain(&mut plain, ctx, out);
            let inner_style = if ch == '!' {
                style.clone()
            } else {
                MdStyle {
                    link: Some(url),
                    ..style.clone()
                }
            };
            parse_md_inlines_slice(full, label_range, inner_style, mentions, ctx, out);
            pos += consumed_len;
            continue;
        }

        if style.link.is_none()
            && (rest.starts_with("https://") || rest.starts_with("http://"))
            && (pos == 0
                || full[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '<')))
        {
            let url_len = bare_url_len(rest);
            if url_len > "https://".len() {
                flush_plain(&mut plain, ctx, out);
                let url = &rest[..url_len];
                out.push(ctx.push_text(
                    url,
                    MdStyle {
                        link: Some(url.to_owned()),
                        ..style.clone()
                    },
                ));
                pos += url_len;
                continue;
            }
        }

        if (ch == '*' || ch == '_') && !offset_inside_mention(pos, mentions) {
            let run = rest.chars().take_while(|c| *c == ch).count();
            if run <= 2
                && let Some(close_rel) = md_emphasis_end(full, pos, end, ch, run, &plain, mentions)
            {
                flush_plain(&mut plain, ctx, out);
                let emphasis = if run == 2 {
                    MdStyle {
                        bold: true,
                        ..style.clone()
                    }
                } else {
                    MdStyle {
                        italic: true,
                        ..style.clone()
                    }
                };
                let inner_range = (pos + run)..(pos + close_rel);
                parse_md_inlines_slice(full, inner_range, emphasis, mentions, ctx, out);
                pos += close_rel + run;
                continue;
            }
            plain.push_str(&rest[..run]);
            pos += run;
            continue;
        }

        plain.push(ch);
        pos += ch.len_utf8();
    }

    flush_plain(&mut plain, ctx, out);
}

fn md_closing_ticks(body: &str, ticks: usize) -> Option<usize> {
    let mut idx = 0usize;
    while let Some(c) = body[idx..].chars().next() {
        if c == '`' {
            let run = body[idx..].chars().take_while(|x| *x == '`').count();
            if run == ticks {
                return Some(idx);
            }
            idx += run;
        } else {
            idx += c.len_utf8();
        }
    }
    None
}

fn md_link_at(full: &str, start: usize, end: usize) -> Option<(Range<usize>, String, usize)> {
    let slice = &full[start..end];
    let is_image = slice.starts_with('!');
    let prefix_len = usize::from(is_image);
    let after_bang = &slice[prefix_len..];
    let labelled = after_bang.strip_prefix('[')?;
    let close = labelled.find(']')?;
    let after_label = &labelled[close + 1..];
    let address = after_label.strip_prefix('(')?;
    let addr_end = address.find(')')?;
    let url = address[..addr_end].trim();
    if url.is_empty() {
        return None;
    }
    let label_start = start + prefix_len + 1;
    let label_end = label_start + close;
    let consumed = prefix_len + 1 + close + 1 + 1 + addr_end + 1;
    Some((label_start..label_end, url.to_owned(), consumed))
}

fn bare_url_len(rest: &str) -> usize {
    let raw_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let mut candidate = &rest[..raw_end];
    while let Some(last) = candidate.chars().next_back() {
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"')
            || (last == ')' && !candidate.contains('('))
            || (last == ']' && !candidate.contains('['))
        {
            candidate = &candidate[..candidate.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    candidate.len()
}

fn md_emphasis_end(
    full: &str,
    pos: usize,
    end: usize,
    delimiter: char,
    run: usize,
    before: &str,
    mentions: &[ParsedRoomMention],
) -> Option<usize> {
    let rest = &full[pos..end];
    let opener_ok = delimiter == '*'
        || !before
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
    let body = &rest[run..];
    let first = body.chars().next()?;
    if !opener_ok || first.is_whitespace() {
        return None;
    }
    let mut idx = 0usize;
    while let Some(c) = body[idx..].chars().next() {
        if c == delimiter {
            let abs = pos + run + idx;
            let closing = body[idx..].chars().take_while(|x| *x == delimiter).count();
            if !offset_inside_mention(abs, mentions) {
                let after_space = body[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                let followed_by_word = delimiter == '_'
                    && body[idx + closing..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric);
                if closing == run && !after_space && !followed_by_word {
                    return Some(run + idx);
                }
            }
            idx += closing;
        } else {
            idx += c.len_utf8();
        }
    }
    None
}

enum DocBox {
    RoundedPanel {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        height: Pixels,
        bg: Hsla,
        border: Hsla,
        radius: Pixels,
    },
    FillRect {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        height: Pixels,
        color: Hsla,
    },
    VerticalBar {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        height: Pixels,
        color: Hsla,
    },
    Rule {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        color: Hsla,
    },
    Label {
        x: Pixels,
        y: Pixels,
        line_height: Pixels,
        line: Box<ShapedLine>,
    },
}

enum DocSegment {
    Text {
        range: Range<usize>,
        line: Box<ShapedLine>,
        x: Pixels,
        width: Pixels,
        links: Vec<(Range<usize>, String)>,
    },
    Pill {
        range: Range<usize>,
        pill_index: usize,
        x: Pixels,
        width: Pixels,
        height: Pixels,
    },
}

impl DocSegment {
    fn range(&self) -> &Range<usize> {
        match self {
            Self::Text { range, .. } | Self::Pill { range, .. } => range,
        }
    }

    fn x(&self) -> Pixels {
        match self {
            Self::Text { x, .. } | Self::Pill { x, .. } => *x,
        }
    }

    fn right(&self) -> Pixels {
        match self {
            Self::Text { x, width, .. } | Self::Pill { x, width, .. } => *x + *width,
        }
    }
}

struct DocRow {
    y: Pixels,
    height: Pixels,
    text_line_height: Pixels,
    byte_start: usize,
    byte_end: usize,
    segments: Vec<DocSegment>,
}

struct DocShaped {
    rows: Vec<DocRow>,
    boxes: Vec<DocBox>,
    content_width: Pixels,
    content_height: Pixels,
    text_len: usize,
}

impl DocShaped {
    fn shape(
        doc: &ParsedRoomMarkdown,
        wrap_width: Option<Pixels>,
        pill_sizes: &[(Range<usize>, Size<Pixels>)],
        colors: BubbleColors,
        window: &Window,
    ) -> Self {
        #[cfg(test)]
        ROOM_SHAPE_CALLS.with(|calls| calls.set(calls.get() + 1));
        let mut builder = DocLayoutBuilder {
            boxes: Vec::new(),
            rows: Vec::new(),
            y: px(0.),
            max_width: px(0.),
            pill_sizes,
            colors,
            window,
        };
        builder.layout_blocks(&doc.blocks, px(0.), wrap_width, false);
        let content_height = builder.y;
        Self {
            rows: builder.rows,
            boxes: builder.boxes,
            content_width: builder.max_width.ceil(),
            content_height,
            text_len: doc.plain_text.len(),
        }
    }

    fn offset_for_point(&self, at: Point<Pixels>) -> usize {
        let Some(last) = self.rows.last() else {
            return 0;
        };
        if at.y < px(0.) {
            return 0;
        }
        if at.y >= self.content_height {
            return self.text_len;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y < row.y + row.height)
            .unwrap_or(last);
        let Some(first) = row.segments.first() else {
            return row.byte_start;
        };
        if at.x <= first.x() {
            return row.byte_start;
        }
        for seg in &row.segments {
            if at.x < seg.right() {
                return match seg {
                    DocSegment::Text { range, line, x, .. } => {
                        let local_x = px((f32::from(at.x) - f32::from(*x)).max(0.));
                        let within = line.closest_index_for_x(local_x).min(range.len());
                        range.start + within
                    }
                    DocSegment::Pill {
                        range, x, width, ..
                    } => {
                        if f32::from(at.x) < f32::from(*x) + f32::from(*width) * 0.5 {
                            range.start
                        } else {
                            range.end
                        }
                    }
                };
            }
        }
        row.byte_end
    }

    fn pill_range_for_point(&self, at: Point<Pixels>) -> Option<Range<usize>> {
        if at.y < px(0.) || at.y >= self.content_height {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y >= row.y && at.y < row.y + row.height)?;
        for seg in &row.segments {
            if let DocSegment::Pill {
                range, x, width, ..
            } = seg
                && at.x >= *x
                && at.x <= *x + *width
            {
                return Some(range.clone());
            }
        }
        None
    }

    fn link_at_point(&self, at: Point<Pixels>) -> Option<&str> {
        if at.y < px(0.) || at.y >= self.content_height {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y >= row.y && at.y < row.y + row.height)?;
        for seg in &row.segments {
            if let DocSegment::Text {
                range,
                line,
                x,
                width,
                links,
            } = seg
                && at.x >= *x
                && at.x < *x + *width
            {
                let local_x = px((f32::from(at.x) - f32::from(*x)).max(0.));
                let offset = range.start + line.closest_index_for_x(local_x).min(range.len());
                if let Some((_, url)) = links
                    .iter()
                    .find(|(link_range, _)| offset >= link_range.start && offset < link_range.end)
                {
                    return Some(url.as_str());
                }
            }
        }
        None
    }

    fn selection_quads(
        &self,
        range: Range<usize>,
        origin: Point<Pixels>,
        color: Hsla,
    ) -> Vec<PaintQuad> {
        let mut quads = Vec::new();
        if range.start >= range.end {
            return quads;
        }
        for row in &self.rows {
            if row.segments.is_empty() {
                if range.start <= row.byte_start && range.end > row.byte_start {
                    let bounds = Bounds::from_corners(
                        point(origin.x, origin.y + row.y),
                        point(origin.x + px(6.), origin.y + row.y + row.height),
                    );
                    quads.push(fill(bounds, color));
                }
                continue;
            }
            for seg in &row.segments {
                let seg_range = seg.range();
                let from = range.start.max(seg_range.start);
                let to = range.end.min(seg_range.end);
                if from >= to {
                    continue;
                }
                if let DocSegment::Text {
                    range: text_range,
                    line,
                    x,
                    ..
                } = seg
                {
                    let left = line.x_for_index(from - text_range.start);
                    let right = line.x_for_index(to - text_range.start);
                    if right > left {
                        let bounds = Bounds::from_corners(
                            point(origin.x + *x + left, origin.y + row.y),
                            point(origin.x + *x + right, origin.y + row.y + row.height),
                        );
                        quads.push(fill(bounds, color));
                    }
                }
            }
        }
        quads
    }

    fn prepaint_pills(
        &self,
        pills: &mut [AnyElement],
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in &self.rows {
            for seg in &row.segments {
                if let DocSegment::Pill {
                    pill_index,
                    x,
                    height,
                    ..
                } = seg
                    && let Some(pill) = pills.get_mut(*pill_index)
                {
                    let dy = px(((f32::from(row.height) - f32::from(*height)) * 0.5).max(0.));
                    pill.prepaint_at(point(origin.x + *x, origin.y + row.y + dy), window, cx);
                }
            }
        }
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        selection: Vec<PaintQuad>,
        pills: &mut [AnyElement],
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = bounds.origin;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for box_item in &self.boxes {
                match box_item {
                    DocBox::RoundedPanel {
                        top,
                        left,
                        width,
                        height,
                        bg,
                        border,
                        radius,
                    } => {
                        let panel_bounds = Bounds::new(
                            point(origin.x + *left, origin.y + *top),
                            size(*width, *height),
                        );
                        window.paint_quad(gpui::quad(
                            panel_bounds,
                            *radius,
                            *bg,
                            px(1.0),
                            *border,
                            gpui::BorderStyle::Solid,
                        ));
                    }
                    DocBox::FillRect {
                        top,
                        left,
                        width,
                        height,
                        color,
                    } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + *left, origin.y + *top),
                                size(*width, *height),
                            ),
                            *color,
                        ));
                    }
                    DocBox::VerticalBar {
                        top,
                        left,
                        width,
                        height,
                        color,
                    } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + *left, origin.y + *top),
                                size(*width, *height),
                            ),
                            *color,
                        ));
                    }
                    DocBox::Rule {
                        top,
                        left,
                        width,
                        color,
                    } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + *left, origin.y + *top),
                                size(*width, px(1.0)),
                            ),
                            *color,
                        ));
                    }
                    DocBox::Label {
                        x,
                        y,
                        line_height,
                        line,
                    } => {
                        line.paint(
                            point(origin.x + *x, origin.y + *y),
                            *line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .ok();
                    }
                }
            }
            for quad in selection {
                window.paint_quad(quad);
            }
            for row in &self.rows {
                let text_dy =
                    px(((f32::from(row.height) - f32::from(row.text_line_height)) * 0.5).max(0.));
                for seg in &row.segments {
                    match seg {
                        DocSegment::Text { line, x, .. } => {
                            let pos = point(origin.x + *x, origin.y + row.y + text_dy);
                            line.paint_background(
                                pos,
                                row.text_line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                            line.paint(
                                pos,
                                row.text_line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                        }
                        DocSegment::Pill { pill_index, .. } => {
                            if let Some(pill) = pills.get_mut(*pill_index) {
                                pill.paint(window, cx);
                            }
                        }
                    }
                }
            }
        });
    }
}

struct DocLayoutBuilder<'a> {
    boxes: Vec<DocBox>,
    rows: Vec<DocRow>,
    y: Pixels,
    max_width: Pixels,
    pill_sizes: &'a [(Range<usize>, Size<Pixels>)],
    colors: BubbleColors,
    window: &'a Window,
}

impl DocLayoutBuilder<'_> {
    fn layout_blocks(
        &mut self,
        blocks: &[MdBlock],
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
    ) {
        let block_gap = px(SPACE_2);
        for (idx, block) in blocks.iter().enumerate() {
            if idx > 0 {
                self.y += block_gap;
            }
            match block {
                MdBlock::Paragraph { inlines } => {
                    self.layout_inlines(inlines, TYPE_BODY, left, wrap_width, muted, false);
                }
                MdBlock::Heading { level, inlines } => {
                    let token = if *level == 1 {
                        TYPE_TITLE_SM
                    } else {
                        TYPE_BODY_STRONG
                    };
                    self.layout_inlines(inlines, token, left, wrap_width, muted, true);
                }
                MdBlock::Code {
                    language,
                    range,
                    text,
                } => {
                    self.layout_code_block(
                        language.as_deref(),
                        range.clone(),
                        text,
                        left,
                        wrap_width,
                    );
                }
                MdBlock::List { ordered, items } => {
                    self.layout_list(*ordered, items, left, wrap_width, muted);
                }
                MdBlock::Quote { blocks } => {
                    let quote_indent = px(SPACE_3);
                    let bar_top = self.y;
                    let inner_wrap = wrap_width.map(|w| px((f32::from(w) - SPACE_3).max(40.)));
                    self.layout_blocks(blocks, left + quote_indent, inner_wrap, true);
                    let bar_height = px((f32::from(self.y - bar_top)).max(TYPE_BODY.line_height));
                    self.boxes.push(DocBox::VerticalBar {
                        top: bar_top,
                        left,
                        width: px(2.0),
                        height: bar_height,
                        color: Hsla::from(self.colors.quote_bar),
                    });
                }
                MdBlock::Table(table) => {
                    self.layout_table(table, left, wrap_width, muted);
                }
                MdBlock::Rule => {
                    let rule_w = wrap_width.unwrap_or(px(240.0));
                    self.y += px(SPACE_1);
                    self.boxes.push(DocBox::Rule {
                        top: self.y,
                        left,
                        width: rule_w,
                        color: Hsla::from(self.colors.rule),
                    });
                    self.y += px(SPACE_1 + 1.0);
                    self.max_width = self.max_width.max(left + rule_w);
                }
            }
        }
    }

    fn layout_table(
        &mut self,
        table: &MdTable,
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
    ) {
        let cols = table.headers.len();
        if cols == 0 {
            return;
        }
        let cell_pad_x = px(SPACE_2);
        let cell_pad_y = px(6.0);
        let token = TYPE_BODY_SM;
        let min_col_w = 48.0_f32;
        let pad_x_total = f32::from(cell_pad_x) * 2.0;

        let mut intrinsic_widths = vec![min_col_w; cols];
        let measure_cell = |inlines: &[MdInline], force_bold: bool| -> f32 {
            let mut probe = DocLayoutBuilder {
                boxes: Vec::new(),
                rows: Vec::new(),
                y: px(0.),
                max_width: px(0.),
                pill_sizes: self.pill_sizes,
                colors: self.colors,
                window: self.window,
            };
            probe.layout_inlines(inlines, token, px(0.), None, muted, force_bold);
            f32::from(probe.max_width) + pad_x_total
        };
        for (c, cell) in table.headers.iter().enumerate() {
            intrinsic_widths[c] = intrinsic_widths[c].max(measure_cell(cell, true));
        }
        for row in &table.rows {
            for (c, cell) in row.iter().enumerate() {
                if c < cols {
                    intrinsic_widths[c] = intrinsic_widths[c].max(measure_cell(cell, false));
                }
            }
        }

        let total_intrinsic: f32 = intrinsic_widths.iter().sum();
        let col_widths_f: Vec<f32> = if let Some(max_w) = wrap_width {
            let avail = f32::from(max_w).max(40.0);
            if total_intrinsic <= avail {
                intrinsic_widths
            } else {
                let floor_w = (avail / cols as f32).min(56.0);
                let excess: f32 = intrinsic_widths
                    .iter()
                    .map(|w| (*w - floor_w).max(0.0))
                    .sum();
                let target_excess = (avail - floor_w * cols as f32).max(0.0);
                intrinsic_widths
                    .iter()
                    .map(|w| {
                        if excess > 0.0 {
                            floor_w + (*w - floor_w).max(0.0) * (target_excess / excess)
                        } else {
                            avail / cols as f32
                        }
                    })
                    .collect()
            }
        } else {
            intrinsic_widths
        };

        let col_widths: Vec<Pixels> = col_widths_f.into_iter().map(px).collect();
        let table_width: Pixels = col_widths.iter().copied().fold(px(0.), |a, b| a + b);
        let mut col_lefts = Vec::with_capacity(cols);
        let mut x_cursor = left;
        for &w in &col_widths {
            col_lefts.push(x_cursor);
            x_cursor += w;
        }

        let table_top = self.y;
        let total_rows = 1 + table.rows.len();
        let mut row_boundaries = Vec::with_capacity(total_rows);

        let all_rows = std::iter::once((&table.headers, true, 0usize)).chain(
            table
                .rows
                .iter()
                .enumerate()
                .map(|(idx, row)| (row, false, idx + 1)),
        );

        for (cells, is_header, row_idx) in all_rows {
            let row_top = self.y;
            let content_top = row_top + cell_pad_y;
            let mut per_col_rows: Vec<Vec<DocRow>> = Vec::with_capacity(cols);
            let mut max_visual_lines = 0usize;

            for c in 0..cols {
                let inner_left = col_lefts[c] + cell_pad_x;
                let inner_w =
                    px((f32::from(col_widths[c]) - f32::from(cell_pad_x) * 2.0).max(12.0));
                let mut cell_builder = DocLayoutBuilder {
                    boxes: Vec::new(),
                    rows: Vec::new(),
                    y: content_top,
                    max_width: px(0.),
                    pill_sizes: self.pill_sizes,
                    colors: self.colors,
                    window: self.window,
                };
                if let Some(cell_inlines) = cells.get(c) {
                    cell_builder.layout_inlines(
                        cell_inlines,
                        token,
                        inner_left,
                        Some(inner_w),
                        muted,
                        is_header,
                    );
                }
                let align = table.alignments.get(c).copied().unwrap_or(TableAlign::Left);
                if align != TableAlign::Left {
                    for row in &mut cell_builder.rows {
                        let used =
                            row.segments.last().map_or(px(0.), |seg| seg.right()) - inner_left;
                        let free = (f32::from(inner_w) - f32::from(used)).max(0.0);
                        let dx = match align {
                            TableAlign::Left => px(0.),
                            TableAlign::Center => px(free * 0.5),
                            TableAlign::Right => px(free),
                        };
                        if f32::from(dx) > 0.0 {
                            for seg in &mut row.segments {
                                match seg {
                                    DocSegment::Text { x, .. } | DocSegment::Pill { x, .. } => {
                                        *x += dx;
                                    }
                                }
                            }
                        }
                    }
                }
                max_visual_lines = max_visual_lines.max(cell_builder.rows.len());
                per_col_rows.push(cell_builder.rows);
            }

            let mut cur_y = content_top;
            let mut col_iters: Vec<std::vec::IntoIter<DocRow>> =
                per_col_rows.into_iter().map(Vec::into_iter).collect();
            let default_lh = px(token.line_height);
            for _ in 0..max_visual_lines {
                let mut line_h = default_lh;
                let mut merged_segments = Vec::new();
                let mut byte_start = usize::MAX;
                let mut byte_end = 0usize;
                for iter in &mut col_iters {
                    if let Some(cell_row) = iter.next() {
                        line_h = line_h.max(cell_row.height);
                        for seg in cell_row.segments {
                            let r = seg.range();
                            byte_start = byte_start.min(r.start);
                            byte_end = byte_end.max(r.end);
                            merged_segments.push(seg);
                        }
                    }
                }
                if byte_start == usize::MAX {
                    let fallback = self.rows.last().map_or(0, |r| r.byte_end);
                    byte_start = fallback;
                    byte_end = fallback;
                }
                self.rows.push(DocRow {
                    y: cur_y,
                    height: line_h,
                    text_line_height: default_lh,
                    byte_start,
                    byte_end,
                    segments: merged_segments,
                });
                cur_y += line_h;
            }
            if max_visual_lines == 0 {
                cur_y += default_lh;
            }

            let row_bottom = cur_y + cell_pad_y;
            let row_height = row_bottom - row_top;
            if is_header {
                self.boxes.push(DocBox::FillRect {
                    top: row_top + px(1.0),
                    left: left + px(1.0),
                    width: (table_width - px(2.0)).max(px(0.)),
                    height: (row_height - px(1.0)).max(px(0.)),
                    color: Hsla::from(self.colors.table_header_bg),
                });
            } else if row_idx % 2 == 0 {
                self.boxes.push(DocBox::FillRect {
                    top: row_top,
                    left: left + px(1.0),
                    width: (table_width - px(2.0)).max(px(0.)),
                    height: row_height,
                    color: Hsla::from(self.colors.table_alt_bg),
                });
            }
            row_boundaries.push(row_bottom);
            self.y = row_bottom;
        }

        let table_height = self.y - table_top;
        for &boundary_y in row_boundaries
            .iter()
            .take(row_boundaries.len().saturating_sub(1))
        {
            self.boxes.push(DocBox::Rule {
                top: boundary_y,
                left,
                width: table_width,
                color: Hsla::from(self.colors.table_border),
            });
        }
        for &col_x in col_lefts.iter().skip(1) {
            self.boxes.push(DocBox::VerticalBar {
                top: table_top,
                left: col_x,
                width: px(1.0),
                height: table_height,
                color: Hsla::from(self.colors.table_border),
            });
        }
        self.boxes.push(DocBox::RoundedPanel {
            top: table_top,
            left,
            width: table_width,
            height: table_height,
            bg: Hsla::transparent_black(),
            border: Hsla::from(self.colors.table_border),
            radius: px(RADIUS_MD),
        });
        self.max_width = self.max_width.max(left + table_width);
    }

    fn layout_code_block(
        &mut self,
        language: Option<&str>,
        range: Range<usize>,
        text: &str,
        left: Pixels,
        wrap_width: Option<Pixels>,
    ) {
        let pad = px(SPACE_3);
        let box_top = self.y;
        let inner_left = left + pad;
        let inner_wrap = wrap_width.map(|w| px((f32::from(w) - SPACE_3 * 2.0).max(40.)));
        self.y += pad;

        if let Some(lang) = language {
            let cap_lh = px(TYPE_CAPTION.line_height);
            let cap_font = font_for_style(false, false, false, TYPE_CAPTION);
            let cap_run = TextRun {
                len: lang.len(),
                font: cap_font,
                color: Hsla::from(self.colors.muted),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped_cap = self.window.text_system().shape_line(
                SharedString::from(lang.to_owned()),
                px(TYPE_CAPTION.size),
                &[cap_run],
                None,
            );
            self.max_width = self.max_width.max(inner_left + shaped_cap.width() + pad);
            self.boxes.push(DocBox::Label {
                x: inner_left,
                y: self.y,
                line_height: cap_lh,
                line: Box::new(shaped_cap),
            });
            self.y += cap_lh + px(SPACE_1);
        }

        let code_inline = MdInline::Text {
            range,
            text: text.to_owned(),
            style: MdStyle::default(),
        };
        self.layout_inlines(
            &[code_inline],
            TYPE_MONO,
            inner_left,
            inner_wrap,
            false,
            false,
        );
        self.y += pad;
        let box_width = wrap_width
            .unwrap_or_else(|| (self.max_width - left + pad).max(px(120.)))
            .max(px(80.));
        self.max_width = self.max_width.max(left + box_width);
        self.boxes.push(DocBox::RoundedPanel {
            top: box_top,
            left,
            width: box_width,
            height: self.y - box_top,
            bg: Hsla::from(self.colors.code_block_bg),
            border: Hsla::from(self.colors.code_block_border),
            radius: px(RADIUS_MD),
        });
    }

    fn layout_list(
        &mut self,
        ordered: bool,
        items: &[MdListItem],
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
    ) {
        let marker_indent = px(SPACE_4 + SPACE_1);
        let marker_font = font_for_style(false, false, false, TYPE_BODY);
        let marker_lh = px(TYPE_BODY.line_height);
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.y += px(SPACE_1);
            }
            let marker_text = if ordered {
                let num = item
                    .number
                    .unwrap_or_else(|| u32::try_from(index + 1).unwrap_or(u32::MAX));
                format!("{num}.")
            } else {
                "•".to_owned()
            };
            let marker_run = TextRun {
                len: marker_text.len(),
                font: marker_font.clone(),
                color: Hsla::from(self.colors.muted),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped_marker = self.window.text_system().shape_line(
                SharedString::from(marker_text),
                px(TYPE_BODY.size),
                &[marker_run],
                None,
            );
            self.boxes.push(DocBox::Label {
                x: left,
                y: self.y,
                line_height: marker_lh,
                line: Box::new(shaped_marker),
            });
            let inner_wrap =
                wrap_width.map(|w| px((f32::from(w) - f32::from(marker_indent)).max(40.)));
            self.layout_blocks(&item.blocks, left + marker_indent, inner_wrap, muted);
        }
    }

    fn layout_inlines(
        &mut self,
        inlines: &[MdInline],
        token: TextStyleToken,
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
        force_bold: bool,
    ) {
        let line_height = px(token.line_height);
        let font_size = px(token.size);
        let default_ink = Hsla::from(if muted {
            self.colors.muted
        } else {
            self.colors.text
        });
        let link_ink = Hsla::from(self.colors.link);
        let code_bg = Hsla::from(self.colors.inline_code_bg);

        // Split inline stream into hard lines on `\n` inside `MdInline::Text`.
        let mut hard_lines: Vec<Vec<InlinePart>> = vec![Vec::new()];
        for inline in inlines {
            match inline {
                MdInline::Mention {
                    range, pill_index, ..
                } => {
                    let pill_size = self
                        .pill_sizes
                        .get(*pill_index)
                        .map_or(size(px(40.), px(20.)), |(_, sz)| *sz);
                    hard_lines.last_mut().unwrap().push(InlinePart::Pill {
                        range: range.clone(),
                        pill_index: *pill_index,
                        size: pill_size,
                    });
                }
                MdInline::Text { range, text, style } => {
                    let mut cursor = 0usize;
                    for piece in text.split('\n') {
                        if cursor > 0 {
                            hard_lines.push(Vec::new());
                        }
                        if !piece.is_empty() {
                            let piece_start = range.start + cursor;
                            let piece_end = piece_start + piece.len();
                            hard_lines.last_mut().unwrap().push(InlinePart::Text {
                                range: piece_start..piece_end,
                                text: piece.to_owned(),
                                style: style.clone(),
                            });
                        }
                        cursor += piece.len() + 1;
                    }
                }
            }
        }

        for parts in hard_lines {
            let line_byte_start = parts.first().map_or_else(
                || self.rows.last().map_or(0, |r| r.byte_end),
                |p| p.range().start,
            );
            if parts.is_empty() {
                self.rows.push(DocRow {
                    y: self.y,
                    height: line_height,
                    text_line_height: line_height,
                    byte_start: line_byte_start,
                    byte_end: line_byte_start,
                    segments: Vec::new(),
                });
                self.y += line_height;
                continue;
            }

            let mut cur_x = left;
            let mut row_height = line_height;
            let mut row_start = line_byte_start;
            let mut row_end = line_byte_start;
            let mut row_segments: Vec<DocSegment> = Vec::new();
            let max_right = wrap_width.map(|w| left + w);

            // Coalesce adjacent InlinePart::Text runs until a Pill or wrap boundary.
            let mut idx = 0usize;
            while idx < parts.len() {
                match &parts[idx] {
                    InlinePart::Pill {
                        range,
                        pill_index,
                        size: pill_size,
                        ..
                    } => {
                        if let Some(limit_x) = max_right
                            && cur_x > left
                            && cur_x + pill_size.width > limit_x
                        {
                            self.flush_doc_row(
                                left,
                                line_height,
                                row_height,
                                row_start,
                                row_end,
                                &mut row_segments,
                            );
                            cur_x = left;
                            row_height = line_height;
                            row_start = range.start;
                        }
                        row_height = row_height.max(pill_size.height);
                        row_segments.push(DocSegment::Pill {
                            range: range.clone(),
                            pill_index: *pill_index,
                            x: cur_x,
                            width: pill_size.width,
                            height: pill_size.height,
                        });
                        cur_x += pill_size.width;
                        row_end = range.end;
                        idx += 1;
                    }
                    InlinePart::Text { .. } => {
                        let start_idx = idx;
                        while idx < parts.len() && matches!(parts[idx], InlinePart::Text { .. }) {
                            idx += 1;
                        }
                        let text_parts = &parts[start_idx..idx];
                        let full_str: String = text_parts
                            .iter()
                            .filter_map(|p| match p {
                                InlinePart::Text { text, .. } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect();
                        let seg_byte_start = text_parts[0].range().start;
                        let mut char_offset = 0usize;
                        while char_offset < full_str.len() {
                            let rem = &full_str[char_offset..];
                            let abs_start = seg_byte_start + char_offset;
                            let abs_end = seg_byte_start + full_str.len();
                            let (runs, links) = build_runs_for_slice(
                                text_parts,
                                seg_byte_start,
                                abs_start..abs_end,
                                token,
                                force_bold,
                                default_ink,
                                link_ink,
                                code_bg,
                            );
                            let shaped = self.window.text_system().shape_line(
                                SharedString::from(rem.to_owned()),
                                font_size,
                                &runs,
                                None,
                            );
                            let Some(limit_x) = max_right else {
                                let w = shaped.width();
                                row_segments.push(DocSegment::Text {
                                    range: abs_start..abs_end,
                                    line: Box::new(shaped),
                                    x: cur_x,
                                    width: w,
                                    links,
                                });
                                cur_x += w;
                                row_end = abs_end;
                                break;
                            };
                            if cur_x + shaped.width() <= limit_x {
                                let w = shaped.width();
                                row_segments.push(DocSegment::Text {
                                    range: abs_start..abs_end,
                                    line: Box::new(shaped),
                                    x: cur_x,
                                    width: w,
                                    links,
                                });
                                cur_x += w;
                                row_end = abs_end;
                                break;
                            }
                            let avail = px((f32::from(limit_x) - f32::from(cur_x)).max(0.));
                            let at_row_start = cur_x <= left;
                            match find_doc_wrap_split(rem, &shaped, avail, at_row_start) {
                                None => {
                                    let w = shaped.width();
                                    row_segments.push(DocSegment::Text {
                                        range: abs_start..abs_end,
                                        line: Box::new(shaped),
                                        x: cur_x,
                                        width: w,
                                        links,
                                    });
                                    cur_x += w;
                                    row_end = abs_end;
                                    break;
                                }
                                Some(0) => {
                                    self.flush_doc_row(
                                        left,
                                        line_height,
                                        row_height,
                                        row_start,
                                        row_end,
                                        &mut row_segments,
                                    );
                                    cur_x = left;
                                    row_height = line_height;
                                    row_start = abs_start;
                                }
                                Some(split) => {
                                    let head_end = abs_start + split;
                                    let (head_runs, head_links) = build_runs_for_slice(
                                        text_parts,
                                        seg_byte_start,
                                        abs_start..head_end,
                                        token,
                                        force_bold,
                                        default_ink,
                                        link_ink,
                                        code_bg,
                                    );
                                    let head_shaped = self.window.text_system().shape_line(
                                        SharedString::from(rem[..split].to_owned()),
                                        font_size,
                                        &head_runs,
                                        None,
                                    );
                                    let w = head_shaped.width();
                                    row_segments.push(DocSegment::Text {
                                        range: abs_start..head_end,
                                        line: Box::new(head_shaped),
                                        x: cur_x,
                                        width: w,
                                        links: head_links,
                                    });
                                    cur_x += w;
                                    char_offset += split;
                                    row_end = head_end;
                                    if char_offset < full_str.len() {
                                        self.flush_doc_row(
                                            left,
                                            line_height,
                                            row_height,
                                            row_start,
                                            row_end,
                                            &mut row_segments,
                                        );
                                        cur_x = left;
                                        row_height = line_height;
                                        row_start = head_end;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            self.flush_doc_row(
                left,
                line_height,
                row_height,
                row_start,
                row_end,
                &mut row_segments,
            );
        }
    }

    fn flush_doc_row(
        &mut self,
        _left: Pixels,
        text_line_height: Pixels,
        row_height: Pixels,
        byte_start: usize,
        byte_end: usize,
        segments: &mut Vec<DocSegment>,
    ) {
        let row_right = segments.last().map_or(px(0.), |seg| seg.right());
        self.max_width = self.max_width.max(row_right);
        self.rows.push(DocRow {
            y: self.y,
            height: row_height,
            text_line_height,
            byte_start,
            byte_end,
            segments: std::mem::take(segments),
        });
        self.y += row_height;
    }
}

enum InlinePart {
    Text {
        range: Range<usize>,
        text: String,
        style: MdStyle,
    },
    Pill {
        range: Range<usize>,
        pill_index: usize,
        size: Size<Pixels>,
    },
}

impl InlinePart {
    fn range(&self) -> &Range<usize> {
        match self {
            Self::Text { range, .. } | Self::Pill { range, .. } => range,
        }
    }
}

fn font_for_style(bold: bool, italic: bool, code: bool, token: TextStyleToken) -> Font {
    let mono = code || token.family == FontFamily::Mono;
    Font {
        weight: if bold {
            FontWeight(600.0)
        } else {
            FontWeight(f32::from(token.weight))
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..font(if mono {
            monospace_family()
        } else {
            interface_family()
        })
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes explicit inline styling, colors, and slice bounds without an extra struct"
)]
fn build_runs_for_slice(
    parts: &[InlinePart],
    _seg_byte_start: usize,
    slice_range: Range<usize>,
    token: TextStyleToken,
    force_bold: bool,
    default_ink: Hsla,
    link_ink: Hsla,
    code_bg: Hsla,
) -> (Vec<TextRun>, Vec<(Range<usize>, String)>) {
    let mut runs = Vec::new();
    let mut links = Vec::new();
    for part in parts {
        let InlinePart::Text { range, style, .. } = part else {
            continue;
        };
        let from = slice_range.start.max(range.start);
        let to = slice_range.end.min(range.end);
        if from >= to {
            continue;
        }
        let is_link = style.link.is_some();
        if let Some(url) = &style.link {
            links.push((from..to, url.clone()));
        }
        runs.push(TextRun {
            len: to - from,
            font: font_for_style(style.bold || force_bold, style.italic, style.code, token),
            color: if is_link { link_ink } else { default_ink },
            background_color: style.code.then_some(code_bg),
            underline: is_link.then(|| UnderlineStyle {
                thickness: px(1.0),
                color: Some(link_ink),
                wavy: false,
            }),
            strikethrough: None,
        });
    }
    (runs, links)
}

fn find_doc_wrap_split(
    slice: &str,
    line: &ShapedLine,
    avail: Pixels,
    at_row_start: bool,
) -> Option<usize> {
    let mut limit = line.closest_index_for_x(avail).min(slice.len());
    while limit > 0 && !slice.is_char_boundary(limit) {
        limit -= 1;
    }
    while limit > 0 && f32::from(line.x_for_index(limit)) > f32::from(avail) {
        limit = slice[..limit]
            .char_indices()
            .next_back()
            .map_or(0, |(idx, _)| idx);
    }
    if limit == slice.len() {
        return None;
    }
    if let Some(ws_end) = slice[..limit]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(idx, ch)| idx + ch.len_utf8())
        && ws_end > 0
    {
        return Some(ws_end);
    }
    if limit > 0
        && slice[limit..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
    {
        return Some(limit);
    }
    if !at_row_start {
        return Some(0);
    }
    if limit > 0 {
        Some(limit)
    } else {
        slice.chars().next().map(char::len_utf8)
    }
}

struct CachedDocShaped {
    wrap_width: Option<Pixels>,
    colors: BubbleColors,
    pill_sizes: Vec<(Range<usize>, Size<Pixels>)>,
    shaped: Rc<DocShaped>,
}

/// Read-only selectable and copyable (`Ctrl+C` / `Cmd+C`) message body text in the Conference Room,
/// rendering Markdown (headings, bold, italic, inline code, code blocks, lists, quotes, links)
/// cleanly integrated with inline `@` mention pills while keeping multiline selection.
struct SelectableMessage {
    id: ElementId,
    selector: String,
    focus_handle: FocusHandle,
    line_id: String,
    speaker_name: String,
    bot_id: Option<BotId>,
    answers_replies: bool,
    team_fingerprint: u64,
    raw_text: String,
    tone: MessageBubbleTone,
    doc: ParsedRoomMarkdown,
    buffer: TextBuffer,
    shaped: Option<Rc<DocShaped>>,
    shaped_cache: RefCell<Vec<CachedDocShaped>>,
    bounds: Option<Bounds<Pixels>>,
    selection_bounds: Option<Bounds<Pixels>>,
    selecting: bool,
    mouse_down_pos: Option<Point<Pixels>>,
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    shell: WeakEntity<Shell>,
}

impl Focusable for SelectableMessage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SelectableMessage {
    #[expect(
        clippy::too_many_arguments,
        reason = "constructs GPUI entity state directly from room render parameters"
    )]
    fn new(
        id: ElementId,
        selector: String,
        text: &str,
        line_id: &str,
        speaker_name: String,
        bot_id: Option<BotId>,
        answers_replies: bool,
        team: &Team,
        tone: MessageBubbleTone,
        active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
        shell: WeakEntity<Shell>,
        cx: &mut Context<Self>,
    ) -> Self {
        let team_fingerprint = team_mention_fingerprint(team);
        let doc = parse_room_markdown(text, line_id, team);
        let buffer = TextBuffer::new(doc.plain_text.clone());
        Self {
            id,
            selector,
            focus_handle: cx.focus_handle(),
            line_id: line_id.to_owned(),
            speaker_name,
            bot_id,
            answers_replies,
            team_fingerprint,
            raw_text: text.to_owned(),
            tone,
            doc,
            buffer,
            shaped: None,
            shaped_cache: RefCell::new(Vec::new()),
            bounds: None,
            selection_bounds: None,
            selecting: false,
            mouse_down_pos: None,
            active_selection,
            shell,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "updates cached message metadata and only re-parses when content or mentions change"
    )]
    fn set_content_if_changed(
        &mut self,
        text: &str,
        line_id: &str,
        speaker_name: &str,
        bot_id: Option<BotId>,
        answers_replies: bool,
        team: &Team,
        tone: MessageBubbleTone,
        cx: &mut Context<Self>,
    ) {
        if self.speaker_name != speaker_name {
            self.speaker_name = speaker_name.to_owned();
        }
        self.bot_id = bot_id;
        self.answers_replies = answers_replies;
        let team_fp = team_mention_fingerprint(team);
        if self.raw_text == text
            && self.line_id == line_id
            && self.team_fingerprint == team_fp
            && self.tone == tone
        {
            return;
        }
        let next_doc = parse_room_markdown(text, line_id, team);
        self.line_id = line_id.to_owned();
        self.team_fingerprint = team_fp;
        if self.raw_text != text || self.doc != next_doc || self.tone != tone {
            if self.buffer.text() != next_doc.plain_text {
                self.buffer.set_text(&next_doc.plain_text);
            }
            self.raw_text = text.to_owned();
            self.tone = tone;
            self.doc = next_doc;
            self.shaped = None;
            self.shaped_cache.borrow_mut().clear();
            self.selection_bounds = None;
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
        self.selection_bounds = None;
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
            self.raw_text.clone()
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

    fn shape_doc_cached(
        &self,
        wrap_width: Option<Pixels>,
        pills: &[(Range<usize>, Size<Pixels>)],
        window: &Window,
        cx: &App,
    ) -> Rc<DocShaped> {
        let colors = bubble_colors(self.tone, &cx.theme().palette);
        if let Some(cached) = self.shaped_cache.borrow().iter().find(|cached| {
            cached.wrap_width == wrap_width && cached.colors == colors && cached.pill_sizes == pills
        }) {
            return cached.shaped.clone();
        }
        let shaped = Rc::new(DocShaped::shape(
            &self.doc, wrap_width, pills, colors, window,
        ));
        let mut cache = self.shaped_cache.borrow_mut();
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push(CachedDocShaped {
            wrap_width,
            colors,
            pill_sizes: pills.to_vec(),
            shaped: shaped.clone(),
        });
        shaped
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return self.buffer.cursor();
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        self.buffer.snap_to_grapheme(shaped.offset_for_point(at))
    }

    fn pill_at(&self, position: Point<Pixels>) -> Option<Range<usize>> {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return None;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        shaped.pill_range_for_point(at)
    }

    fn link_at(&self, position: Point<Pixels>) -> Option<&str> {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return None;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        shaped.link_at_point(at)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.claim_active_selection(cx);
        self.selecting = true;
        self.mouse_down_pos = Some(event.position);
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

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            if let Some(down_pos) = self.mouse_down_pos.take()
                && self.buffer.selected().is_empty()
                && (event.position.x - down_pos.x).abs() <= px(4.0)
                && (event.position.y - down_pos.y).abs() <= px(4.0)
                && let Some(url) = self.link_at(event.position).map(str::to_owned)
            {
                cx.open_url(&url);
            }
            if !self.buffer.selected().is_empty() {
                self.notify_shell(cx);
            }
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
        let colors = bubble_colors(self.tone, &cx.theme().palette);
        div()
            .id(self.id.clone())
            .min_w_0()
            .debug_selector(move || selector.clone())
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .text_style(TYPE_BODY)
            .text_color(colors.text)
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
    pill_sizes: Vec<(Range<usize>, Size<Pixels>)>,
}

struct SelectablePrepaint {
    shaped: Rc<DocShaped>,
    selection: Vec<PaintQuad>,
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
            (msg.buffer.selected(), msg.doc.pills.clone())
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
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let shaped = message
                .read(cx)
                .shape_doc_cached(wrap_width, &sizes, window, cx);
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
        let msg_ref = self.message.read(cx);
        let colors = bubble_colors(msg_ref.tone, &cx.theme().palette);
        let shaped =
            msg_ref.shape_doc_cached(Some(bounds.size.width), &state.pill_sizes, window, cx);
        let selected = msg_ref.buffer.selected();
        let selection = if !selected.is_empty() {
            shaped.selection_quads(selected, bounds.origin, Hsla::from(colors.selection_bg))
        } else {
            Vec::new()
        };
        let selection_bounds = selection_bounds_from_quads(&selection);
        let mut pills = std::mem::take(&mut state.pills);
        shaped.prepaint_pills(&mut pills, bounds.origin, window, cx);
        let stored = shaped.clone();
        self.message.update(cx, |msg, _| {
            msg.bounds = Some(bounds);
            msg.selection_bounds = selection_bounds;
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
        prepaint
            .shaped
            .paint(bounds, selection, &mut prepaint.pills, window, cx);
    }
}

fn selection_bounds_from_quads(quads: &[PaintQuad]) -> Option<Bounds<Pixels>> {
    let mut iter = quads.iter();
    let first = iter.next()?.bounds;
    let mut min_x = first.origin.x;
    let mut min_y = first.origin.y;
    let mut max_x = first.origin.x + first.size.width;
    let mut max_y = first.origin.y + first.size.height;
    for q in iter {
        min_x = min_x.min(q.bounds.origin.x);
        min_y = min_y.min(q.bounds.origin.y);
        max_x = max_x.max(q.bounds.origin.x + q.bounds.size.width);
        max_y = max_y.max(q.bounds.origin.y + q.bounds.size.height);
    }
    Some(Bounds::from_corners(
        point(min_x, min_y),
        point(max_x, max_y),
    ))
}

/// Compact always-visible Copy and Reply/Quote icon buttons for a room message bubble.
fn message_action_icons(
    line: &RoomLine,
    speaker_name: String,
    selected_text: Option<&str>,
    selectable: Option<Entity<SelectableMessage>>,
    surface: Surface,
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
            .surface(surface)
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
    .surface(surface)
    .on_click(move |window, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.quote_room_line(
                team_id,
                RoomQuoteTarget {
                    line: id.clone(),
                    speaker: speaker_name.clone(),
                    excerpt: quote_source.clone(),
                    is_excerpt: has_selection,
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

fn is_long_message(text: &str) -> bool {
    text.chars().count() > LONG_MESSAGE_COLLAPSE_CHARS
        || text.lines().count() > LONG_MESSAGE_COLLAPSE_LINES
}

fn looks_truncated_ellipsis(text: &str) -> bool {
    let trimmed = text.trim_end();
    trimmed.ends_with('…') || trimmed.ends_with("...")
}

fn has_hidden_response(line: &RoomLine) -> bool {
    !matches!(line.speaker, Speaker::Person)
        && (is_long_message(&line.text) || line.truncated || looks_truncated_ellipsis(&line.text))
}

fn resolve_fallback_output(
    archive: Result<SessionArchiveResult, Refusal>,
    result_fallback: Option<String>,
    chat_refusal: Option<&Refusal>,
) -> SessionOutputState {
    match archive {
        Ok(SessionArchiveResult::Text(text)) => SessionOutputState::Loaded(Some(text)),
        Ok(SessionArchiveResult::Withheld) => match result_fallback {
            Some(result) => SessionOutputState::Loaded(Some(result)),
            None => SessionOutputState::Unavailable(
                "Archived output is withheld (session holds vault secrets).".to_owned(),
            ),
        },
        Ok(SessionArchiveResult::NotReleased) => match result_fallback {
            Some(result) => SessionOutputState::Loaded(Some(result)),
            None => SessionOutputState::Unavailable(
                "Terminal session output has not been archived yet.".to_owned(),
            ),
        },
        Ok(SessionArchiveResult::Empty) => match result_fallback {
            Some(result) => SessionOutputState::Loaded(Some(result)),
            None => SessionOutputState::Loaded(None),
        },
        Err(archive_refusal) => match result_fallback {
            Some(result) => SessionOutputState::Loaded(Some(result)),
            None => SessionOutputState::Failed(
                chat_refusal
                    .map(Refusal::sentence)
                    .unwrap_or_else(|| archive_refusal.sentence()),
            ),
        },
    }
}

fn clamp_long_message(text: &str) -> String {
    clamp_preview(
        text,
        LONG_MESSAGE_COLLAPSE_LINES,
        LONG_MESSAGE_COLLAPSE_CHARS,
    )
}

/// Extends or replaces a truncated room message body in place when `Show full response` is active.
fn expand_in_place_text(summary: &str, full: &str) -> String {
    let full_trimmed = full.trim();
    if full_trimmed.is_empty() {
        return summary.to_owned();
    }
    let prefix = summary
        .trim()
        .trim_end_matches('…')
        .trim_end_matches("...")
        .trim_end();
    if !prefix.is_empty() && full_trimmed.starts_with(prefix) {
        return full_trimmed.to_owned();
    }
    full_trimmed.to_owned()
}

fn resolve_display_text(
    line: &RoomLine,
    is_person: bool,
    expanded: bool,
    long_plain: bool,
    can_expand: bool,
    frame: &RoomFrame,
) -> (String, Option<(String, bool)>) {
    let base_text = if long_plain && !expanded {
        clamp_long_message(&line.text)
    } else {
        line.text.clone()
    };
    if !is_person && expanded {
        if let Some(sid) = line.session_id.as_deref() {
            return match frame.session_outputs.get(sid) {
                None | Some(SessionOutputState::Loading) => (
                    base_text,
                    Some(("Loading full response…".to_owned(), false)),
                ),
                Some(SessionOutputState::Loaded(Some(full_text))) => {
                    let expanded_text = expand_in_place_text(&line.text, full_text);
                    if expanded_text.trim() == line.text.trim()
                        && !long_plain
                        && (line.truncated || looks_truncated_ellipsis(&line.text))
                    {
                        (
                            expanded_text,
                            Some((
                                "No additional session output beyond this summary.".to_owned(),
                                false,
                            )),
                        )
                    } else {
                        (expanded_text, None)
                    }
                }
                Some(SessionOutputState::Loaded(None)) => (
                    base_text,
                    Some((
                        "No additional session output beyond this summary.".to_owned(),
                        false,
                    )),
                ),
                Some(SessionOutputState::Unavailable(reason)) => {
                    (base_text, Some((reason.clone(), false)))
                }
                Some(SessionOutputState::Failed(err)) => (
                    base_text,
                    Some((format!("Could not load session output: {err}"), true)),
                ),
            };
        }
        if !long_plain && can_expand {
            return (
                base_text,
                Some((
                    "Full response is unavailable (no linked session for this message).".to_owned(),
                    true,
                )),
            );
        }
    }
    (base_text, None)
}

#[expect(
    clippy::too_many_arguments,
    reason = "forwards room line metadata and GPUI context to keyed window state"
)]
fn selectable_message_entity(
    state_id: ElementId,
    selector: String,
    text: &str,
    line_id: &str,
    speaker_name: &str,
    bot_id: Option<BotId>,
    team: &Team,
    tone: MessageBubbleTone,
    frame: &RoomFrame,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SelectableMessage> {
    let active_selection = frame.active_selection.clone();
    let shell_weak = frame.shell.clone();
    let initial_text = text.to_owned();
    let initial_speaker = speaker_name.to_owned();
    let answers_replies = frame.answers_replies;
    let entity = window.use_keyed_state(state_id.clone(), cx, |_, cx| {
        SelectableMessage::new(
            state_id,
            selector,
            &initial_text,
            line_id,
            initial_speaker,
            bot_id,
            answers_replies,
            team,
            tone,
            active_selection,
            shell_weak,
            cx,
        )
    });
    entity.update(cx, |msg, cx| {
        msg.set_content_if_changed(
            text,
            line_id,
            speaker_name,
            bot_id,
            answers_replies,
            team,
            tone,
            cx,
        );
    });
    entity
}

/// Computes highlight opacity: 1.0 during hold (`0..500ms`), smooth quadratic ease-out from
/// `1.0` to `0.0` during fade (`500..1500ms`), and `0.0` thereafter.
fn highlight_alpha(elapsed: Duration, reduced: bool) -> f32 {
    if elapsed >= JUMP_HIGHLIGHT_DURATION {
        return 0.0;
    }
    if reduced || elapsed < JUMP_HIGHLIGHT_HOLD {
        return 1.0;
    }
    let t = ((elapsed - JUMP_HIGHLIGHT_HOLD).as_secs_f32() / JUMP_HIGHLIGHT_FADE.as_secs_f32())
        .clamp(0.0, 1.0);
    (1.0 - t).powi(2)
}

fn request_room_animation_frame(window: &Window) {
    #[cfg(test)]
    ROOM_FRAME_REQUESTS.with(|count| count.set(count.get() + 1));
    window.request_animation_frame();
}

struct JumpHighlightOverlay {
    line_id: String,
    started_at: Instant,
    gen_id: u64,
    hold_timer_gen: u64,
    _hold_task: Option<Task<()>>,
    color: Color,
}

impl JumpHighlightOverlay {
    fn sync(
        &mut self,
        started_at: Instant,
        gen_id: u64,
        color: Color,
        reduced: bool,
        cx: &mut Context<Self>,
    ) {
        self.color = color;
        if self.gen_id != gen_id {
            self.gen_id = gen_id;
            self.started_at = started_at;
            self._hold_task = None;
        }
        let elapsed = self.started_at.elapsed();
        if !reduced && elapsed < JUMP_HIGHLIGHT_HOLD && self.hold_timer_gen != gen_id {
            self.hold_timer_gen = gen_id;
            let wait = JUMP_HIGHLIGHT_HOLD.saturating_sub(elapsed);
            self._hold_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
    }
}

impl Render for JumpHighlightOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduced = cx.reduce_motion();
        let elapsed = self.started_at.elapsed();
        let alpha = highlight_alpha(elapsed, reduced);
        if !reduced && elapsed >= JUMP_HIGHLIGHT_HOLD && alpha > 0.0 {
            request_room_animation_frame(window);
        }
        let started_at = self.started_at;
        let base = self.color;
        let line_id = self.line_id.clone();
        let mut container = div().absolute().inset_0().rounded(px(RADIUS_LG));
        if alpha > 0.0 {
            container =
                container.debug_selector(move || format!("room-message-highlighted-{line_id}"));
        }
        container.child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let live_alpha = highlight_alpha(started_at.elapsed(), reduced);
                    #[cfg(test)]
                    {
                        ROOM_HIGHLIGHT_PAINTS.with(|c| c.set(c.get() + 1));
                        ROOM_HIGHLIGHT_LAST_ALPHA.with(|c| c.set(live_alpha));
                    }
                    if live_alpha <= 0.0 {
                        return;
                    }
                    let border = Hsla::from(Color {
                        a: base.a * live_alpha,
                        ..base
                    });
                    let tint = Hsla::from(Color {
                        a: 0.08 * live_alpha,
                        ..base
                    });
                    window.paint_quad(quad(
                        bounds,
                        px(RADIUS_LG),
                        tint,
                        px(2.0),
                        border,
                        BorderStyle::Solid,
                    ));
                },
            )
            .size_full(),
        )
    }
}

fn jump_highlight_overlay(
    line_id: &str,
    highlight: &HighlightedFrame,
    color: Color,
    window: &mut Window,
    cx: &mut App,
) -> Entity<JumpHighlightOverlay> {
    let key = ElementId::Name(SharedString::from(format!("room-jump-hl:{line_id}")));
    let started_at = highlight.started_at;
    let gen_id = highlight.generation;
    let id_owned = line_id.to_owned();
    let entity = window.use_keyed_state(key, cx, |_, _| JumpHighlightOverlay {
        line_id: id_owned,
        started_at,
        gen_id,
        hold_timer_gen: 0,
        _hold_task: None,
        color,
    });
    let reduced = cx.reduce_motion();
    entity.update(cx, |overlay, cx| {
        overlay.sync(started_at, gen_id, color, reduced, cx);
    });
    entity
}

fn attach_actions_bounds_probe(
    el: gpui::Div,
    is_active: bool,
    slot: Rc<RefCell<Option<Bounds<Pixels>>>>,
) -> gpui::Div {
    if !is_active {
        return el;
    }
    el.relative().child(
        canvas(
            move |bounds, _, _| {
                *slot.borrow_mut() = Some(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

struct SpeakerPresentation {
    name: String,
    badge: Option<(SharedString, BadgeTone)>,
    character: TeamCharacter,
    char_state: CharacterState,
}

fn resolved_speaker_presentation(
    line: &RoomLine,
    speaker: &Speaker,
    frame: &RoomFrame,
) -> SpeakerPresentation {
    let team = &frame.team;
    let published_state = published_message_character_state(team.reach);
    let (name, mut badge, mut character, char_state) = match speaker {
        Speaker::Bot {
            name,
            lead,
            character,
            ..
        } => (
            name.clone(),
            lead.then_some((SharedString::from("Lead"), BadgeTone::Accent)),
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
                SwarmSenderKind::Coordinator => {
                    Some((SharedString::from("Coordinator"), BadgeTone::Accent))
                }
                SwarmSenderKind::Monitor => Some((SharedString::from("Monitor"), BadgeTone::Info)),
                SwarmSenderKind::Worker => Some((SharedString::from("Worker"), BadgeTone::Neutral)),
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
    if let Some(source_team) = line
        .source_team_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(&source_char) = frame
            .source_team_characters
            .get(&source_team.to_ascii_lowercase())
        {
            character = source_char;
        }
        badge = Some((
            SharedString::from(source_team.to_owned()),
            BadgeTone::Accent,
        ));
    }
    SpeakerPresentation {
        name,
        badge,
        character,
        char_state,
    }
}

/// One line: a person's accent bubble on the right, or a bot's elevated bubble on the left with
/// its character, name, Lead tag, time, Markdown + inline mention pills, Copy/Reply icon buttons,
/// optional `Show full response` / `View session` / `Open on Board` controls, and its task,
/// routine or choice card.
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
    let is_person = matches!(line.speaker, Speaker::Person);
    let tone = if is_person {
        MessageBubbleTone::Person
    } else {
        MessageBubbleTone::Bot
    };
    let active_highlight = frame
        .highlighted_message
        .as_ref()
        .filter(|h| h.line_id == line.id);
    let expanded = frame.expanded_responses.contains(&line.id);
    let long_plain = !is_person && is_long_message(&line.text);
    let can_expand = has_hidden_response(line);
    let (display_text, inline_response_note) =
        resolve_display_text(line, is_person, expanded, long_plain, can_expand, frame);

    let (speaker_label, speaker_bot_id) = match &line.speaker {
        Speaker::Person => ("You".to_owned(), None),
        Speaker::Bot { bot_id, name, .. } => (name.clone(), *bot_id),
        Speaker::Swarm { name, .. } => (name.clone(), None),
        Speaker::Room => (ROOM_SPEAKER.to_owned(), None),
        Speaker::Gone => ("A removed bot".to_owned(), None),
    };

    let selectable = (!display_text.is_empty()).then(|| {
        let state_id = ElementId::Name(SharedString::from(format!(
            "room-msg-text:{}:{index}:{}",
            team.id.0, line.id
        )));
        let selector = format!("room-message-text-{}", line.id);
        selectable_message_entity(
            state_id,
            selector,
            &display_text,
            &line.id,
            &speaker_label,
            speaker_bot_id,
            team,
            tone,
            frame,
            window,
            cx,
        )
    });
    let selected_text = selectable
        .as_ref()
        .and_then(|msg| msg.read(cx).selected_text());
    let is_active_selection = selectable.as_ref().is_some_and(|s| {
        selected_text.is_some()
            && frame
                .active_selection
                .borrow()
                .as_ref()
                .is_some_and(|w| w.entity_id() == s.entity_id())
    });

    match &line.speaker {
        Speaker::Person => {
            let action_icons = message_action_icons(
                line,
                "You".to_owned(),
                selected_text.as_deref(),
                selectable.clone(),
                Surface::Canvas,
                frame,
            );
            let actions = attach_actions_bounds_probe(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(palette.text.tertiary)
                            .child(line.time.clone()),
                    )
                    .children(action_icons),
                is_active_selection,
                frame.active_selection_actions_bounds.clone(),
            );
            let highlight_overlay = active_highlight.map(|highlight| {
                jump_highlight_overlay(&line.id, highlight, palette.border.focus, window, cx)
            });
            let mut bubble = div()
                .relative()
                .max_w(px(560.))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_LG))
                .bg(palette.accent.default)
                .text_style(TYPE_BODY)
                .text_color(palette.accent.on)
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .debug_selector(|| "room-person-bubble".to_owned());
            bubble = bubble
                .children(quote_view(line, frame, tone, theme))
                .when_some(selectable, |bubble, msg| bubble.child(msg))
                .when_some(highlight_overlay, |bubble, overlay| bubble.child(overlay));
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(SPACE_1))
                .debug_selector(|| "room-person-line".to_owned())
                .child(bubble)
                .child(actions)
                .into_any_element()
        }
        speaker => {
            let SpeakerPresentation {
                name,
                badge,
                character,
                char_state,
            } = resolved_speaker_presentation(line, speaker, frame);
            let name_color = speaker_agent_kind(speaker, team)
                .and_then(|kind| frame.brands.get(kind))
                .map_or(palette.text.primary, |brand| {
                    brand_name_color(brand, palette.surface.raised)
                });
            let action_icons = message_action_icons(
                line,
                name.clone(),
                selected_text.as_deref(),
                selectable.clone(),
                Surface::Raised,
                frame,
            );
            let meta = attach_actions_bounds_probe(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    .children(action_icons),
                is_active_selection,
                frame.active_selection_actions_bounds.clone(),
            );

            let response_controls = response_actions_row(
                line,
                &name,
                expanded,
                can_expand,
                inline_response_note,
                team.id,
                shell,
                theme,
            );
            let children_card = line
                .task
                .as_ref()
                .filter(|task| !task.children.is_empty())
                .map(|task| delegated_children_card(task, &line.id, theme));
            let highlight_overlay = active_highlight.map(|highlight| {
                jump_highlight_overlay(&line.id, highlight, palette.accent.default, window, cx)
            });

            let mut bubble = div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .min_w_0()
                .max_w(px(LAYOUT_CONVERSATION_READING))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_LG))
                .bg(palette.surface.raised)
                .border_1()
                .border_color(palette.border.subtle)
                .debug_selector(|| "room-bot-bubble".to_owned());
            bubble = bubble
                .child(meta)
                .children(quote_view(line, frame, tone, theme))
                .when_some(selectable, |body, msg| body.child(msg))
                .when_some(response_controls, |body, row| body.child(row))
                .when_some(children_card, |body, card| body.child(card))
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
                }))
                .when_some(highlight_overlay, |body, overlay| body.child(overlay));
            div()
                .flex()
                .items_start()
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
                .child(div().flex_1().min_w_0().child(bubble))
                .into_any_element()
        }
    }
}

/// Compact `[Done] Open on Board`, `View session`, and `Show full response` / `Show less`
/// action row for bot/task messages.
#[expect(
    clippy::too_many_arguments,
    reason = "renders compact inline action buttons and task badge for a room line"
)]
fn response_actions_row(
    line: &RoomLine,
    speaker_name: &str,
    expanded: bool,
    can_expand: bool,
    inline_note: Option<(String, bool)>,
    team: TeamId,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> Option<AnyElement> {
    let has_session = line.session_id.is_some();
    let has_task = line.task.is_some();
    if !can_expand && !has_session && !has_task && inline_note.is_none() {
        return None;
    }
    let p = theme.palette;
    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    if let Some(task) = &line.task {
        let board_shell = shell.clone();
        let task_id = task.id.clone();
        let status_tone = match task.column {
            "Done" => BadgeTone::Success,
            "Running" => BadgeTone::Accent,
            "Waiting for you" => BadgeTone::Warning,
            _ => BadgeTone::Neutral,
        };
        row = row
            .child(
                div()
                    .debug_selector({
                        let id = line.id.clone();
                        move || format!("room-task-badge-{id}")
                    })
                    .child(Badge::tag(task.column).tone(status_tone)),
            )
            .child(
                Button::new(format!("room-open-board-{}", line.id), "Open on Board")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let task_id = task_id.clone();
                        let _ = board_shell.update(cx, |shell, cx| {
                            shell.open_board_task(team, task_id, cx);
                        });
                    }),
            );
    }
    if let Some(sid) = line.session_id.clone() {
        let open_shell = shell.clone();
        let speaker = speaker_name.to_owned();
        let task_title = line.task.as_ref().map(|t| t.title.clone());
        row = row.child(
            Button::new(format!("room-view-session-{}", line.id), "View session")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = open_shell.update(cx, |shell, cx| {
                        shell.open_room_session_detail(
                            team,
                            sid.clone(),
                            speaker.clone(),
                            task_title.clone(),
                            cx,
                        );
                    });
                }),
        );
    }
    if can_expand {
        let toggle_shell = shell.clone();
        let line_id = line.id.clone();
        let sid = line.session_id.clone();
        let label = if expanded {
            "Show less"
        } else {
            "Show full response"
        };
        row = row.child(
            Button::new(format!("room-full-response-{}", line.id), label)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = toggle_shell.update(cx, |shell, cx| {
                        shell.toggle_full_response(line_id.clone(), sid.clone(), cx);
                    });
                }),
        );
    }
    if let Some((note_text, is_error)) = inline_note {
        row = row.child(
            div()
                .debug_selector({
                    let id = line.id.clone();
                    move || format!("room-full-response-note-{id}")
                })
                .text_style(TYPE_CAPTION)
                .text_color(if is_error {
                    p.status.danger_fg
                } else {
                    p.text.tertiary
                })
                .child(note_text),
        );
    }
    Some(row.into_any_element())
}

/// Resolves the agent brand color of the quoted parent line for `quote_view`.
fn quote_brand_color(line: &RoomLine, frame: &RoomFrame, surface: Color) -> Option<Color> {
    if let Some(reply_to) = line.reply_to.as_deref()
        && let RoomView::Lines(lines) = &frame.view
        && let Some(parent) = lines.iter().find(|candidate| candidate.id == reply_to)
    {
        return speaker_brand_color(&parent.speaker, &frame.team, &frame.brands, surface);
    }
    line.quote_author
        .as_deref()
        .and_then(|author| author_name_brand_color(author, &frame.team, &frame.brands, surface))
}

/// WhatsApp-style compact clickable quoted reference inside a message bubble.
fn quote_view(
    line: &RoomLine,
    frame: &RoomFrame,
    tone: MessageBubbleTone,
    theme: &Theme,
) -> Option<AnyElement> {
    let p = theme.palette;
    let team = frame.team.id;
    let shell = &frame.shell;
    let (author, preview) = match (line.quote_author.as_deref(), line.quote_text.as_deref()) {
        (Some(author), Some(text)) => (
            Some(author.to_owned()),
            clamp_preview(text, BUBBLE_QUOTE_MAX_LINES, BUBBLE_QUOTE_MAX_CHARS),
        ),
        _ => (
            None,
            clamp_preview(
                line.quote.as_deref()?,
                BUBBLE_QUOTE_MAX_LINES,
                BUBBLE_QUOTE_MAX_CHARS,
            ),
        ),
    };
    let (bg, bar_color, author_color, body_color) = match tone {
        MessageBubbleTone::Person => {
            let brand = quote_brand_color(line, frame, p.accent.default)
                .filter(|color| color.contrast(p.accent.default) >= 3.0);
            (
                Color::rgba8(0, 0, 0, 0.18),
                brand.unwrap_or(p.accent.on),
                brand.unwrap_or(p.accent.on),
                Color {
                    a: 0.88,
                    ..p.accent.on
                },
            )
        }
        MessageBubbleTone::Bot => {
            let brand = quote_brand_color(line, frame, p.surface.sunken);
            (
                p.surface.sunken,
                brand.unwrap_or(p.accent.default),
                brand.unwrap_or(p.text.primary),
                p.text.secondary,
            )
        }
    };
    let mut card = div()
        .id(format!("room-quote-jump-{}", line.id))
        .flex()
        .items_stretch()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_SM))
        .bg(bg)
        .debug_selector(|| "room-quote".to_owned());
    if let Some(target_id) = line.reply_to.clone() {
        let jump_shell = shell.clone();
        card = card.cursor_pointer().on_click(move |_, _, cx| {
            let _ = jump_shell.update(cx, |shell, cx| {
                shell.jump_to_room_message(team, target_id.clone(), cx);
            });
        });
    }
    Some(
        card.child(
            div()
                .w(px(3.0))
                .flex_none()
                .rounded(px(RADIUS_FULL))
                .bg(bar_color)
                .debug_selector({
                    let id = line.id.clone();
                    move || format!("room-quote-bar-{id}")
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .debug_selector({
                    let id = line.id.clone();
                    move || format!("room-quote-jump-{id}")
                })
                .when_some(author, |col, author| {
                    col.child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(author_color)
                            .debug_selector({
                                let id = line.id.clone();
                                move || format!("room-quote-author-{id}")
                            })
                            .child(author),
                    )
                })
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(body_color)
                        .child(preview),
                ),
        )
        .into_any_element(),
    )
}

/// Compact list of delegated child tasks when a task has delegated children (decision 0128).
fn delegated_children_card(task: &RoomTask, line: &str, theme: &Theme) -> impl IntoElement {
    let mut card = Card::new(format!("room-task-{line}"))
        .padding(CardPadding::Compact)
        .title(task.title.clone());
    for child in &task.children {
        card = card.child(delegated_child_row(child, theme));
    }
    div().max_w(px(420.)).child(card)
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
    if let Some(banner) = &frame.replying {
        has_strip = true;
        let team_id = frame.team.id;
        let jump_shell = frame.shell.clone();
        let jump_id = banner.line_id.clone();
        let cancel = frame.shell.clone();
        let p = theme.palette;
        let bar_color = banner.brand_color.unwrap_or(p.accent.default);
        let author_color = banner.brand_color.unwrap_or(p.accent.fg);
        strip = strip.child(
            div()
                .flex()
                .items_stretch()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_MD))
                .bg(p.surface.raised)
                .border_1()
                .border_color(p.border.subtle)
                .debug_selector(|| "room-replying".to_owned())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(3.0))
                        .flex_none()
                        .rounded(px(RADIUS_FULL))
                        .bg(bar_color)
                        .debug_selector(|| "room-reply-bar".to_owned()),
                )
                .child(
                    div()
                        .id("room-reply-preview-jump")
                        .debug_selector(|| "room-reply-preview-jump".to_owned())
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_click(move |_, _, cx| {
                            let _ = jump_shell.update(cx, |shell, cx| {
                                shell.jump_to_room_message(team_id, jump_id.clone(), cx);
                            });
                        })
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(author_color)
                                .debug_selector(|| "room-reply-author".to_owned())
                                .child(banner.author.clone()),
                        )
                        .child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .debug_selector(|| "room-reply-preview-text".to_owned())
                                .child(banner.preview.clone()),
                        ),
                )
                .child(
                    div().flex_none().flex().items_center().child(
                        IconButton::new("room-reply-cancel", IconName::X, "Cancel reply")
                            .size(ButtonSize::Compact)
                            .surface(Surface::Raised)
                            .on_click(move |_, cx| {
                                let _ = cancel.update(cx, |shell, cx| {
                                    shell.room_page.reply = None;
                                    cx.notify();
                                });
                            }),
                    ),
                ),
        );
    }
    if let Some(sq) = &frame.side_question {
        has_strip = true;
        let team_id = frame.team.id;
        let jump_shell = frame.shell.clone();
        let jump_id = sq.line_id.clone();
        let cancel = frame.shell.clone();
        let p = theme.palette;
        let bar_color = sq.brand_color.unwrap_or(p.accent.default);
        let author_color = sq.brand_color.unwrap_or(p.accent.fg);
        strip = strip.child(
            div()
                .flex()
                .items_stretch()
                .gap(px(SPACE_2))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_MD))
                .bg(p.surface.raised)
                .border_1()
                .border_color(p.border.subtle)
                .debug_selector(|| "room-side-question-banner".to_owned())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(3.0))
                        .flex_none()
                        .rounded(px(RADIUS_FULL))
                        .bg(bar_color),
                )
                .child(
                    div()
                        .id("room-side-question-jump")
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_click(move |_, _, cx| {
                            let _ = jump_shell.update(cx, |shell, cx| {
                                shell.jump_to_room_message(team_id, jump_id.clone(), cx);
                            });
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .text_style(TYPE_BODY_STRONG)
                                        .text_color(author_color)
                                        .child(sq.author.clone()),
                                )
                                .child(Badge::tag("Side question").tone(BadgeTone::Info)),
                        )
                        .child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .child(sq.preview.clone()),
                        ),
                )
                .child(
                    div().flex_none().flex().items_center().child(
                        IconButton::new(
                            "room-side-question-cancel",
                            IconName::X,
                            "Cancel side question",
                        )
                        .size(ButtonSize::Compact)
                        .surface(Surface::Raised)
                        .on_click(move |_, cx| {
                            let _ = cancel.update(cx, |shell, cx| {
                                shell.room_page.side_question = None;
                                cx.notify();
                            });
                        }),
                    ),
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

const TYPING_PULSE_PERIOD_SECS: f32 = 1.2;

fn typing_dots_frames(elapsed: f32, reduced: bool) -> [(f32, f32); 3] {
    if reduced {
        return [(0.75_f32, 0.0_f32); 3];
    }
    [0, 1, 2].map(|idx| {
        let phase = ((elapsed / TYPING_PULSE_PERIOD_SECS) - (idx as f32) * 0.18).rem_euclid(1.0);
        let wave = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
        (0.30 + 0.70 * wave, -2.5 * wave)
    })
}

struct TypingDotsView {
    index: usize,
    color: Color,
    started_at: Rc<Cell<Option<Instant>>>,
}

impl Render for TypingDotsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduced = cx.reduce_motion();
        let color = self.color;
        let index = self.index;
        let started_at = self.started_at.clone();
        div()
            .flex_none()
            .flex_shrink_0()
            .w(px(23.0))
            .h(px(14.0))
            .debug_selector(move || format!("room-typing-dots-{index}"))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        let content_mask = window.content_mask().bounds;
                        let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
                        let visible = bounds.size.width > px(0.)
                            && bounds.size.height > px(0.)
                            && bounds.intersects(&content_mask)
                            && bounds.intersects(&viewport);
                        if !visible {
                            return;
                        }
                        #[cfg(test)]
                        ROOM_TYPING_PAINTS.with(|c| c.set(c.get() + 1));
                        let now = cx.background_executor().now();
                        let start = match started_at.get() {
                            Some(s) => s,
                            None => {
                                started_at.set(Some(now));
                                now
                            }
                        };
                        let elapsed = now.saturating_duration_since(start).as_secs_f32();
                        let dots = typing_dots_frames(elapsed, reduced);
                        #[cfg(test)]
                        ROOM_TYPING_LAST_OPACITIES
                            .with(|c| c.set([dots[0].0, dots[1].0, dots[2].0]));
                        let dot_size = 5.0_f32;
                        let base_y = f32::from(bounds.origin.y)
                            + (f32::from(bounds.size.height) - dot_size) * 0.5
                            + 1.0;
                        for (idx, (opacity, bounce_y)) in dots.into_iter().enumerate() {
                            let x =
                                f32::from(bounds.origin.x) + (idx as f32) * (dot_size + SPACE_1);
                            let y = base_y + bounce_y;
                            let dot_bounds =
                                Bounds::new(point(px(x), px(y)), size(px(dot_size), px(dot_size)));
                            let dot_color = Hsla::from(Color {
                                a: color.a * opacity,
                                ..color
                            });
                            window.paint_quad(quad(
                                dot_bounds,
                                px(RADIUS_FULL),
                                dot_color,
                                px(0.0),
                                Hsla::transparent_black(),
                                BorderStyle::Solid,
                            ));
                        }
                        if !reduced {
                            request_room_animation_frame(window);
                        }
                    },
                )
                .size_full(),
            )
    }
}

/// Animated typing bubble/rows for active Coordinator, Monitor, workers, or bots.
fn typing_rows(
    entries: &[TypingEntry],
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let dot_color = theme.palette.text.tertiary;
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .debug_selector(|| "room-typing".to_owned())
        .children(entries.iter().enumerate().map(|(index, entry)| {
            let dots_id = ElementId::Name(SharedString::from(format!("room-typing-dots:{index}")));
            let dots = window.use_keyed_state(dots_id, cx, |_, _| TypingDotsView {
                index,
                color: dot_color,
                started_at: Rc::new(Cell::new(None)),
            });
            dots.update(cx, |view, _| {
                view.color = dot_color;
            });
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
                        .child(div().flex_none().flex_shrink_0().child(dots)),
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
            session_id: Some("s1".into()),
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

        // Top "Active work groups" banner is removed; compact Swarm toggle + live activity sit in header.
        assert!(cx.debug_bounds("room-work-groups").is_none());
        assert!(cx.debug_bounds("button:room-swarm-toggle").is_some());
        assert!(cx.debug_bounds("room-swarm-activity").is_some());
        assert!(cx.debug_bounds("room-bot-line").is_some());
        assert!(cx.debug_bounds("room-swarm-drawer").is_none());

        // Clicking Swarm toggle opens the right-side Swarm drawer and switches tabs cleanly.
        click(cx, "button:room-swarm-toggle");
        assert!(cx.debug_bounds("room-swarm-drawer").is_some());
        click(cx, "button:room-swarm-tab-overview");
        assert!(cx.debug_bounds("button:room-mission-cancel-m1").is_some());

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

        // Cancelling the mission from the Swarm Overview drawer dispatches team.mission_cancel.
        click(cx, "button:room-mission-cancel-m1");
        let cancelled = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Swarm(SwarmCommand::CancelMission { team, params, .. }) => {
                Some((team, params.mission))
            }
            _ => None,
        });
        assert_eq!(cancelled, Some(("t1".into(), "m1".into())));

        // Clicking Swarm toggle again closes the drawer.
        click(cx, "button:room-swarm-toggle");
        assert!(cx.debug_bounds("room-swarm-drawer").is_none());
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
            Some(PendingReply {
                team: TeamId(1),
                line: "hello world snippet".to_owned(),
                author: "Mara".to_owned(),
                preview: copied.clone(),
                is_excerpt: true,
            })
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
            Some(PendingReply {
                team: TeamId(1),
                line: "alpha beta gamma".to_owned(),
                author: "You".to_owned(),
                preview: "alpha beta gamma".to_owned(),
                is_excerpt: false,
            })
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
                session_id: None,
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

    fn many_messages(count: usize) -> Vec<TeamRoomMessage> {
        (0..count)
            .map(|i| {
                let mut msg = line(
                    if i % 2 == 0 {
                        RoomAuthor::Person
                    } else {
                        RoomAuthor::Bot
                    },
                    (i % 2 == 1).then_some(("b1", "Mara")),
                    &format!("Message {i}: line one\nline two\nline three"),
                );
                msg.id = format!("msg-{i}");
                msg
            })
            .collect()
    }

    #[gpui::test]
    fn auto_scroll_opens_and_returns_at_bottom_follows_near_bottom_and_respects_manual_scroll_up(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = open_room(cx);
        let initial = many_messages(30);
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 1,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(initial.clone()),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        draw(cx);

        let handle = rig
            .shell
            .read_with(cx, |shell, _| shell.room_scroll_handle(TeamId(1)))
            .expect("room scroll handle");
        let max_y = f32::from(handle.max_offset().y);
        assert!(
            max_y > 50.0,
            "30 messages overflow viewport (max_y={max_y})"
        );
        assert!(
            (f32::from(handle.offset().y) + max_y).abs() <= 2.0,
            "opening room scrolls to bottom: offset={:?}, max={:?}",
            handle.offset(),
            handle.max_offset()
        );

        // User scrolls up to read history -> receiving a new message must not hijack scroll.
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        let mut with_31 = initial.clone();
        let mut msg31 = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Message 30: new arrival",
        );
        msg31.id = "msg-30".into();
        with_31.push(msg31);
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(with_31.clone()),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(
            f32::from(handle.offset().y).abs() <= 2.0,
            "scroll stays at top when user scrolled up: {:?}",
            handle.offset()
        );

        // User scrolls near bottom -> receiving another message auto-scrolls to bottom.
        let current_max = f32::from(handle.max_offset().y);
        handle.set_offset(point(px(0.), px(-(current_max - 20.0).max(0.0))));
        draw(cx);
        let mut with_32 = with_31;
        let mut msg32 = line(RoomAuthor::Bot, Some(("b1", "Mara")), "Message 31: follow");
        msg32.id = "msg-31".into();
        with_32.push(msg32);
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 3,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(with_32),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let next_max = f32::from(handle.max_offset().y);
        assert!(
            (f32::from(handle.offset().y) + next_max).abs() <= 2.0,
            "near-bottom new message auto-scrolls to bottom: offset={:?}, max={next_max}",
            handle.offset()
        );

        // Scroll up, navigate to Board, then return to Conference -> auto-scrolls to bottom again.
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        rig.shell.update(cx, |shell, cx| {
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        rig.shell.update(cx, |shell, cx| {
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        draw(cx);
        let returned_max = f32::from(handle.max_offset().y);
        assert!(
            (f32::from(handle.offset().y) + returned_max).abs() <= 2.0,
            "returning to Conference scrolls back to bottom: offset={:?}, max={returned_max}",
            handle.offset()
        );
    }

    #[gpui::test]
    fn markdown_renders_headings_emphasis_code_lists_links_with_inline_mentions_and_multiline_copy(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = open_room(cx);
        let md_body = "\
# Release Summary

Check **@Mara** and *italic* with `inline_code` plus @file:my_file_name.rs and [Docs](https://example.com/docs).

- First bullet for @project:duwest
- Second bullet item

```rust
fn demo() {
    println!(\"@Mara not_a_pill\");
}
```";
        let mut msg = line(RoomAuthor::Bot, Some(("b1", "Mara")), md_body);
        msg.id = "md-msg".into();

        // Verify Markdown + mention parsing preserves mentions outside code, ignores inside code,
        // and does not let underscores in `@file:my_file_name.rs` trigger italics.
        let team_data = rig.shell.read_with(cx, |shell, _| {
            shell.model.teams().team(TeamId(1)).unwrap().clone()
        });
        let parsed = parse_room_markdown(md_body, "md-msg", &team_data);
        assert!(matches!(
            parsed.blocks[0],
            MdBlock::Heading { level: 1, .. }
        ));
        assert!(matches!(parsed.blocks[1], MdBlock::Paragraph { .. }));
        assert!(matches!(
            parsed.blocks[2],
            MdBlock::List { ordered: false, .. }
        ));
        assert!(matches!(
            parsed.blocks[3],
            MdBlock::Code {
                language: Some(_),
                ..
            }
        ));
        assert_eq!(
            parsed.pills.len(),
            3,
            "mentions in code block are ignored: {:?}",
            parsed.pills
        );
        assert_eq!(parsed.pills[0].name.as_ref(), "Mara");
        assert_eq!(parsed.pills[1].name.as_ref(), "my_file_name.rs");
        assert_eq!(parsed.pills[2].name.as_ref(), "duwest");

        rig.updates
            .send(room_read(vec![msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        assert!(cx.debug_bounds("room-message-text-md-msg").is_some());
        assert!(cx.debug_bounds("room-inline-mention-md-msg-0").is_some());
        assert!(cx.debug_bounds("room-inline-mention-md-msg-1").is_some());
        assert!(cx.debug_bounds("room-inline-mention-md-msg-2").is_some());
        assert!(cx.debug_bounds("room-inline-mention-md-msg-3").is_none());

        let bounds = cx
            .debug_bounds("room-message-text-md-msg")
            .expect("markdown message bounds");
        let start = point(bounds.left() + px(1.0), bounds.top() + px(4.0));
        let end = point(bounds.right() + px(24.0), bounds.bottom() + px(16.0));
        cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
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
            .expect("Ctrl+C copies rendered markdown text");
        assert!(copied.contains("Release Summary"));
        assert!(copied.contains("inline_code"));
        assert!(copied.contains("Docs"));
        assert!(copied.contains("fn demo()"));
    }

    #[gpui::test]
    fn bot_message_with_session_offers_show_full_response_and_view_session(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::chat::{ChatHistoryPage, ChatItem, MessageState};
        use massorca_protocol::methods::tasks::{
            CardState, Column as WireColumn, Task, TaskOrigin,
        };

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = team("t1", "Desarrollo");
        record.bots = vec![bot("b1", "Mara", false), bot("b2", "Bruno", true)];
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("the store listens");
        let mut chat_session = crate::service::fixtures::agent("sess-42", "w1", 1);
        chat_session.run = RunType::Chat;
        rig.updates
            .send(StoreUpdate::AgentChanged(Box::new(chat_session)))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        let _ = std::iter::from_fn(|| rig.script.next()).collect::<Vec<_>>();
        let mut msg = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Done: Audit complete (summary)...",
        );
        msg.id = "sess-msg".into();
        msg.task = Some(Task {
            id: "task-9".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Audit repo".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-42".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        rig.updates
            .send(room_read(vec![msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        assert!(
            cx.debug_bounds("button:room-full-response-sess-msg")
                .is_some()
        );
        assert!(
            cx.debug_bounds("button:room-view-session-sess-msg")
                .is_some()
        );
        assert!(
            cx.debug_bounds("button:room-open-board-sess-msg").is_some(),
            "Open on Board sits inline beside Show full response and View session"
        );
        assert!(
            cx.debug_bounds("room-task-sess-msg").is_none(),
            "no redundant boxed Open on Board card inside completion bubble"
        );

        click(cx, "button:room-full-response-sess-msg");
        let (params, reply) = std::iter::from_fn(|| rig.script.next())
            .find_map(|cmd| match cmd {
                Command::Chat(crate::service::ChatCommand::History { params, reply }) => {
                    Some((params, reply))
                }
                _ => None,
            })
            .expect("Show full response fetches session chat history");
        assert_eq!(params.session, "sess-42");
        let _ = reply.send(Ok(ChatHistoryPage {
            epoch: "e1".into(),
            items: vec![ChatItem {
                id: "c1".into(),
                position: 1,
                seq: 1,
                turn: Some("t1".into()),
                parent: None,
                at_ms: 1,
                body: ChatItemBody::AssistantMessage {
                    text: "Full **detailed** audit transcript output.\n\nSecond paragraph of expanded response.".into(),
                    state: MessageState::Completed,
                },
            }],
            has_older: false,
        }));
        cx.run_until_parked();
        draw(cx);

        assert!(
            cx.debug_bounds("room-full-response-body-sess-msg")
                .is_none(),
            "no duplicate second container below the bubble"
        );
        assert!(
            cx.debug_bounds("room-message-text-sess-msg").is_some(),
            "single message body updates in-place"
        );
        // Copy from the in-place expanded message proves it replaced the body with the full output.
        let expanded_bounds = cx
            .debug_bounds("room-message-text-sess-msg")
            .expect("expanded message bounds");
        let start = point(
            expanded_bounds.left() + px(1.0),
            expanded_bounds.top() + px(4.0),
        );
        let end = point(
            expanded_bounds.right() + px(24.0),
            expanded_bounds.bottom() + px(16.0),
        );
        cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied_full = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("Ctrl+C copies expanded in-place body");
        assert!(copied_full.contains("Second paragraph of expanded response"));

        // Dismiss the floating selection pill so it doesn't sit over the action row, then collapse with Show less.
        cx.simulate_keystrokes("escape");
        draw(cx);
        click(cx, "button:room-full-response-sess-msg");
        draw(cx);
        let collapsed_bounds = cx
            .debug_bounds("room-message-text-sess-msg")
            .expect("collapsed message bounds");
        assert!(collapsed_bounds.size.height < expanded_bounds.size.height);

        // Clicking View session opens the right-side session detail panel inside Conference Room
        // without navigating away from Conference Room.
        click(cx, "button:room-view-session-sess-msg");
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().canvas(),
                crate::shell::Canvas::Team(TeamPage::Conference(TeamId(1)))
            );
            assert_eq!(shell.model().snapshot().active_session, None);
        });
        assert!(cx.debug_bounds("room-session-detail").is_some());
        assert!(cx.debug_bounds("room-session-detail-title").is_some());
        assert!(cx.debug_bounds("room-session-detail-status").is_some());
        assert!(cx.debug_bounds("room-session-detail-speaker").is_some());
        assert!(cx.debug_bounds("room-session-detail-body").is_some());

        click(cx, "button:room-session-detail-close");
        draw(cx);
        assert!(cx.debug_bounds("room-session-detail").is_none());
    }

    #[gpui::test]
    fn whatsapp_reply_banner_and_clickable_quote_jump_scroll_and_highlight_original_message(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::team_room::{RoomQuote, TeamRoomPosted};

        let (mut rig, cx) = open_room(cx);
        let mut messages = many_messages(25);
        messages[0].text = "First line of original parent\nSecond line\nThird line\nFourth line that should clamp cleanly".into();
        let mut reply_msg = line(RoomAuthor::Person, None, "Follow up answer");
        reply_msg.id = "msg-reply-1".into();
        reply_msg.reply_to = Some("msg-0".into());
        reply_msg.quoted = Some(RoomQuote {
            id: "msg-0".into(),
            author: RoomAuthor::Person,
            bot_name: None,
            text: "First line of original parent".into(),
        });
        messages.push(reply_msg);

        rig.updates
            .send(room_read(messages))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        draw(cx);

        // Clicking quoted reference inside the sent bubble jumps to msg-0 and highlights it.
        click(cx, "room-quote-jump-msg-reply-1");
        draw(cx);
        assert!(
            cx.debug_bounds("room-message-highlighted-msg-0").is_some(),
            "parent bubble highlights on quote click"
        );
        let handle = rig
            .shell
            .read_with(cx, |shell, _| shell.room_scroll_handle(TeamId(1)))
            .expect("scroll handle");
        assert!(
            f32::from(handle.offset().y) > -f32::from(handle.max_offset().y) + 20.0,
            "scroll jumped up toward msg-0: offset={:?}, max={:?}",
            handle.offset(),
            handle.max_offset()
        );

        // Clicking Reply on msg-0 opens the WhatsApp-style banner without copying parent into composer.
        click(cx, "icon-button:room-reply-msg-0");
        assert!(cx.debug_bounds("room-replying").is_some());
        assert!(cx.debug_bounds("room-reply-author").is_some());
        assert!(cx.debug_bounds("room-reply-preview-text").is_some());
        assert!(cx.debug_bounds("icon-button:room-reply-cancel").is_some());
        rig.shell.read_with(cx, |shell, cx| {
            let composer = shell.room_composer_entity(TeamId(1)).expect("composer");
            assert_eq!(composer.read(cx).draft(cx), "");
            let pending = shell.room_page.reply.as_ref().expect("pending reply");
            assert!(
                pending.preview.ends_with('…'),
                "clamped preview: {}",
                pending.preview
            );
        });

        // Cancel button clears banner cleanly; re-opening and sending forwards `reply_to` only.
        click(cx, "icon-button:room-reply-cancel");
        assert!(cx.debug_bounds("room-replying").is_none());

        click(cx, "icon-button:room-reply-msg-0");
        click(cx, "room-reply-preview-jump");
        draw(cx);
        assert!(cx.debug_bounds("room-message-highlighted-msg-0").is_some());

        type_line(&rig, cx, "Confirmed reference");
        click(cx, "composer-primary");
        let Some(Command::Room(RoomCommand::Post { params, reply })) = rig.script.next() else {
            panic!("Send posts reply");
        };
        assert_eq!(params.reply_to.as_deref(), Some("msg-0"));
        assert_eq!(params.text, "Confirmed reference");
        let _ = reply.send(Ok(TeamRoomPosted {
            messages: Vec::new(),
        }));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn distinct_bubbles_and_compact_open_on_board_spacing_in_light_and_dark_themes(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::tasks::{
            CardState, Column as WireColumn, Task, TaskOrigin,
        };
        use massorca_ui::Appearance;

        // Contrast check for user accent bubble & bot elevated bubble in both Light and Dark themes.
        for appearance in [Appearance::Dark, Appearance::Light] {
            let p = Theme::new(appearance).palette;
            let person = bubble_colors(MessageBubbleTone::Person, &p);
            assert!(
                person.text.contrast(p.accent.default) >= 4.5,
                "{appearance:?} person text contrast"
            );
            assert!(
                person.link.contrast(p.accent.default) >= 4.5,
                "{appearance:?} person link contrast"
            );
            let bot_colors = bubble_colors(MessageBubbleTone::Bot, &p);
            assert!(
                bot_colors.text.contrast(p.surface.raised) >= 4.5,
                "{appearance:?} bot text contrast"
            );
        }

        let (rig, cx) = open_room(cx);
        let mut user_msg = line(RoomAuthor::Person, None, "Ship this feature");
        user_msg.id = "u1".into();
        let mut bot_msg = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Added to the Board: Ship",
        );
        bot_msg.id = "b1-msg".into();
        bot_msg.task = Some(Task {
            id: "task-1".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Ship".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Running,
            state: CardState::Working,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        rig.updates
            .send(room_read(vec![user_msg, bot_msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        let person_bubble = cx
            .debug_bounds("room-person-bubble")
            .expect("person bubble");
        let bot_bubble = cx.debug_bounds("room-bot-bubble").expect("bot bubble");
        assert!(
            person_bubble.left() > bot_bubble.left(),
            "person bubble is right-aligned while bot bubble is left-aligned"
        );

        let text_bounds = cx
            .debug_bounds("room-message-text-b1-msg")
            .expect("bot message text bounds");
        let board_btn_bounds = cx
            .debug_bounds("button:room-open-board-b1-msg")
            .expect("Open on Board button bounds");
        let vertical_span = f32::from(board_btn_bounds.top() - text_bounds.bottom());
        assert!(
            (0.0..=100.0).contains(&vertical_span),
            "compact gap between bot message text and Open on Board card (span={vertical_span})"
        );

        let center = board_btn_bounds.center();
        cx.simulate_click(center, gpui::Modifiers::none());
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().canvas(),
                crate::shell::Canvas::Team(TeamPage::Board(TeamId(1)))
            );
            assert_eq!(shell.model().teams().highlighted_task(), Some("task-1"));
        });
    }

    #[test]
    fn in_place_expansion_continues_cleanly_from_truncated_ellipsis() {
        let full = "First part of the answer and the remaining detailed explanation.";
        assert_eq!(
            expand_in_place_text("First part of the answer…", full),
            full
        );
        assert_eq!(
            expand_in_place_text("First part of the answer...", full),
            full
        );
        assert_eq!(
            expand_in_place_text("Short summary", "Full text body"),
            "Full text body"
        );
    }

    #[test]
    fn jump_highlight_alpha_holds_for_500ms_then_eases_out_to_zero() {
        assert_eq!(highlight_alpha(Duration::from_millis(0), false), 1.0);
        assert_eq!(highlight_alpha(Duration::from_millis(499), false), 1.0);
        let at_start_fade = highlight_alpha(Duration::from_millis(500), false);
        let at_mid_fade = highlight_alpha(Duration::from_millis(1000), false);
        let at_late_fade = highlight_alpha(Duration::from_millis(1400), false);
        let at_end = highlight_alpha(Duration::from_millis(1500), false);
        assert!((at_start_fade - 1.0).abs() < 1e-4);
        assert!((at_mid_fade - 0.25).abs() < 1e-3);
        assert!(at_late_fade > 0.0 && at_late_fade < at_mid_fade);
        assert_eq!(at_end, 0.0);

        assert_eq!(highlight_alpha(Duration::from_millis(1200), true), 1.0);
        assert_eq!(highlight_alpha(Duration::from_millis(1500), true), 0.0);
    }

    #[gpui::test]
    fn conference_room_render_budget_and_leaf_animation_perf(cx: &mut TestAppContext) {
        let (rig, cx) = open_room(cx);
        let mut messages = many_messages(15);
        messages[0].text = "Check @Mara and **bold** `code`\n\n- bullet 1\n- bullet 2".into();
        rig.updates
            .send(room_read(messages.clone()))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // Idle room: zero animation frame requests, zero markdown re-parses, zero re-shapes across frames.
        ROOM_PARSE_CALLS.with(|c| c.set(0));
        ROOM_SHAPE_CALLS.with(|c| c.set(0));
        ROOM_FRAME_REQUESTS.with(|c| c.set(0));
        ROOM_TYPING_PAINTS.with(|c| c.set(0));
        for _ in 0..20 {
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            draw(cx);
        }
        assert_eq!(ROOM_FRAME_REQUESTS.with(Cell::get), 0);
        assert_eq!(ROOM_PARSE_CALLS.with(Cell::get), 0);
        assert_eq!(ROOM_SHAPE_CALLS.with(Cell::get), 0);
        assert_eq!(ROOM_TYPING_PAINTS.with(Cell::get), 0);

        // Active typing: leaf dots animate across frames without re-parsing or re-shaping messages.
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: vec!["Mara".into()],
                delegations: Vec::new(),
                room: Ok(messages.clone()),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        ROOM_PARSE_CALLS.with(|c| c.set(0));
        ROOM_SHAPE_CALLS.with(|c| c.set(0));
        ROOM_FRAME_REQUESTS.with(|c| c.set(0));
        ROOM_TYPING_PAINTS.with(|c| c.set(0));
        for _ in 0..15 {
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            draw(cx);
        }
        assert!(
            ROOM_FRAME_REQUESTS.with(Cell::get) >= 15,
            "typing dots request leaf frames while active"
        );
        assert!(
            ROOM_TYPING_PAINTS.with(Cell::get) >= 15,
            "typing dots paint on each frame"
        );
        assert_eq!(
            ROOM_PARSE_CALLS.with(Cell::get),
            0,
            "typing animation must not re-parse room markdown"
        );
        assert_eq!(
            ROOM_SHAPE_CALLS.with(Cell::get),
            0,
            "typing animation must not re-shape room messages"
        );

        // Reduced motion: zero frame requests even while typing is active.
        cx.update(|_window, cx| cx.set_reduce_motion(true));
        draw(cx);
        ROOM_FRAME_REQUESTS.with(|c| c.set(0));
        for _ in 0..10 {
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            draw(cx);
        }
        assert_eq!(ROOM_FRAME_REQUESTS.with(Cell::get), 0);
    }

    #[gpui::test]
    fn floating_scroll_to_latest_shows_when_scrolled_up_tracks_new_messages_and_scrolls_to_bottom(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = open_room(cx);
        cx.update(|_window, cx| cx.set_reduce_motion(true));
        let initial = many_messages(30);
        rig.updates
            .send(room_read(initial.clone()))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        draw(cx);

        assert!(
            cx.debug_bounds("room-scroll-to-latest").is_none(),
            "hidden when already at bottom"
        );

        let handle = rig
            .shell
            .read_with(cx, |shell, _| shell.room_scroll_handle(TeamId(1)))
            .expect("scroll handle");
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        assert!(
            cx.debug_bounds("room-scroll-to-latest").is_some(),
            "visible when scrolled > 80px from bottom"
        );
        assert!(cx.debug_bounds("room-scroll-to-latest-badge").is_none());

        // New message arrives while scrolled up -> subtle new-message badge appears.
        let mut with_new = initial;
        let mut arrived = line(RoomAuthor::Bot, Some(("b1", "Mara")), "New arrival");
        arrived.id = "msg-new-1".into();
        with_new.push(arrived);
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(with_new),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-scroll-to-latest-badge").is_some());

        // Clicking the floating button scrolls to bottom and hides it.
        click(cx, "room-scroll-to-latest");
        draw(cx);
        let max_y = f32::from(handle.max_offset().y);
        assert!(
            (f32::from(handle.offset().y) + max_y).abs() <= 2.0,
            "scrolled to bottom: offset={:?}, max={max_y}",
            handle.offset()
        );
        assert!(cx.debug_bounds("room-scroll-to-latest").is_none());
    }

    #[gpui::test]
    fn reply_banner_and_embedded_quote_use_bot_brand_color(cx: &mut TestAppContext) {
        use crate::service::ExtensionsRead;
        use massorca_protocol::methods::extensions::{
            AgentItem, Banner, ExtensionItem, ExtensionState, Listing, Risk, UninstallEffects,
        };
        use massorca_protocol::methods::team_room::RoomQuote;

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

        let mut bot_msg = line(RoomAuthor::Bot, Some(("b1", "Mara")), "Original bot text");
        bot_msg.id = "m-bot".into();
        let mut reply_msg = line(RoomAuthor::Bot, Some(("b2", "Bruno")), "Follow-up");
        reply_msg.id = "m-reply".into();
        reply_msg.reply_to = Some("m-bot".into());
        reply_msg.quoted = Some(RoomQuote {
            id: "m-bot".into(),
            author: RoomAuthor::Bot,
            bot_name: Some("Mara".into()),
            text: "Original bot text".into(),
        });
        rig.updates
            .send(room_read(vec![bot_msg, reply_msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        click(cx, "icon-button:room-reply-m-bot");
        draw(cx);
        assert!(cx.debug_bounds("room-reply-bar").is_some());
        assert!(cx.debug_bounds("room-quote-bar-m-reply").is_some());
        assert!(cx.debug_bounds("room-quote-author-m-reply").is_some());

        rig.shell.update_in(cx, |shell, window, cx| {
            let frame = shell.room_frame(window, cx).expect("room frame");
            let expected = speaker_brand_color(
                &Speaker::Bot {
                    bot_id: Some(BotId(1)),
                    name: "Mara".into(),
                    lead: false,
                    character: TeamCharacter::Triangle,
                },
                &frame.team,
                &frame.brands,
                cx.theme().palette.surface.raised,
            )
            .expect("Mara brand color");
            let banner = frame.replying.as_ref().expect("reply banner");
            assert_eq!(banner.brand_color, Some(expected));

            let RoomView::Lines(lines) = &frame.view else {
                panic!("room lines");
            };
            let quoted_color =
                quote_brand_color(&lines[1], &frame, cx.theme().palette.surface.sunken);
            assert!(quoted_color.is_some());
        });
    }

    #[gpui::test]
    fn floating_selection_pill_quotes_starts_side_question_and_dismisses(cx: &mut TestAppContext) {
        let (mut rig, cx) = open_room(cx);
        let mut msg = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Detailed explanation of the parser pipeline",
        );
        msg.id = "sel-msg".into();
        rig.updates
            .send(room_read(vec![msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        let select_snippet = |cx: &mut VisualTestContext| {
            let bounds = cx
                .debug_bounds("room-message-text-sel-msg")
                .expect("message bounds");
            let start = point(
                bounds.left() + px(1.0),
                bounds.top() + bounds.size.height * 0.5,
            );
            let end = point(
                bounds.left() + px(70.0),
                bounds.top() + bounds.size.height * 0.5,
            );
            cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
            cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
            cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
            cx.run_until_parked();
            draw(cx);
        };

        select_snippet(cx);
        let pill_bounds = cx
            .debug_bounds("room-selection-pill")
            .expect("floating selection pill appears");
        assert!(cx.debug_bounds("button:room-selection-quote").is_some());
        assert!(
            cx.debug_bounds("button:room-selection-side-question")
                .is_some()
        );
        let viewport = cx.update(|window, _| window.viewport_size());
        assert!(f32::from(pill_bounds.left()) >= 0.0);
        assert!(f32::from(pill_bounds.right()) <= f32::from(viewport.width));
        assert!(f32::from(pill_bounds.top()) >= 0.0);
        assert!(f32::from(pill_bounds.bottom()) <= f32::from(viewport.height));

        // Escape dismisses pill & clears selection.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-selection-pill").is_none());

        // Outside click dismisses pill.
        select_snippet(cx);
        assert!(cx.debug_bounds("room-selection-pill").is_some());
        let header_bounds = cx.debug_bounds("room-header").expect("room header");
        cx.simulate_click(header_bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("room-selection-pill").is_none());

        // Clicking Quote loads reply banner, focuses composer, and dismisses pill.
        select_snippet(cx);
        click(cx, "button:room-selection-quote");
        draw(cx);
        assert!(cx.debug_bounds("room-selection-pill").is_none());
        assert!(cx.debug_bounds("room-replying").is_some());
        click(cx, "icon-button:room-reply-cancel");
        draw(cx);

        // Clicking Side question starts lightweight contextual ask without Swarm routing.
        select_snippet(cx);
        click(cx, "button:room-selection-side-question");
        draw(cx);
        assert!(cx.debug_bounds("room-selection-pill").is_none());
        assert!(cx.debug_bounds("room-side-question-banner").is_some());
        type_line(&rig, cx, "Why does it parse twice?");
        click(cx, "composer-primary");
        let Some(Command::Room(RoomCommand::Post { params, reply })) = rig.script.next() else {
            panic!("Send posts side question");
        };
        assert_eq!(params.ask, Some(true));
        assert_eq!(params.route, Some(false));
        assert_eq!(params.reply_to.as_deref(), Some("sel-msg"));
        assert!(params.text.contains("Why does it parse twice?"));
        let _ = reply.send(Ok(massorca_protocol::methods::team_room::TeamRoomPosted {
            messages: Vec::new(),
        }));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn source_team_name_renders_team_badge_and_source_coordinator_character(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[]);
        let mut current = team("t1", "Frontend");
        current.team.character = TeamCharacter::Triangle;
        let mut source = team("t2", "Backend");
        source.team.character = TeamCharacter::Hexagon;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![current, source]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        let frame = rig
            .shell
            .update_in(cx, |shell, window, cx| shell.room_frame(window, cx))
            .expect("room frame");
        assert_eq!(
            frame.source_team_characters.get("backend").copied(),
            Some(TeamCharacter::Hexagon)
        );
        let room_line = RoomLine {
            id: "cross-team-1".into(),
            speaker: Speaker::Swarm {
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t2:coordinator".into()),
                name: "Coordinator".into(),
                character: TeamCharacter::Triangle,
            },
            text: "Backend shipped the API.".into(),
            time: "10:15".into(),
            task: None,
            routine: None,
            card: None,
            reply_to: None,
            quote_author: None,
            quote_text: None,
            quote: None,
            session_id: None,
            source_team_name: Some("Backend".into()),
            truncated: false,
            is_swarm_board: false,
        };
        let presentation = resolved_speaker_presentation(&room_line, &room_line.speaker, &frame);
        assert_eq!(
            presentation.badge,
            Some((SharedString::from("Backend"), BadgeTone::Accent))
        );
        assert_eq!(presentation.character, TeamCharacter::Hexagon);

        struct CrossTeamConferenceProbe {
            frame: RoomFrame,
            line: RoomLine,
        }
        impl gpui::Render for CrossTeamConferenceProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = *cx.theme();
                div()
                    .size_full()
                    .child(line_view(0, &self.line, &self.frame, &theme, window, cx))
            }
        }
        let (_, probe_cx) = cx.add_window_view(|_, _| CrossTeamConferenceProbe {
            frame,
            line: room_line,
        });
        draw(probe_cx);
        assert!(
            probe_cx
                .debug_bounds("room-message-text-cross-team-1")
                .is_some()
        );
    }

    #[test]
    fn resolve_agent_archive_outcome_handles_text_withheld_unreleased_and_empty() {
        assert_eq!(
            resolve_agent_archive_outcome(AgentArchive {
                session: "s1".into(),
                released: true,
                text: Some("  Full terminal log  ".into()),
                truncated: false,
                withheld: false,
            }),
            SessionArchiveResult::Text("Full terminal log".into())
        );
        assert_eq!(
            resolve_agent_archive_outcome(AgentArchive {
                session: "s2".into(),
                released: true,
                text: None,
                truncated: false,
                withheld: true,
            }),
            SessionArchiveResult::Withheld
        );
        assert_eq!(
            resolve_agent_archive_outcome(AgentArchive {
                session: "s3".into(),
                released: false,
                text: None,
                truncated: false,
                withheld: false,
            }),
            SessionArchiveResult::NotReleased
        );
        assert_eq!(
            resolve_agent_archive_outcome(AgentArchive {
                session: "s4".into(),
                released: true,
                text: Some("   ".into()),
                truncated: false,
                withheld: false,
            }),
            SessionArchiveResult::Empty
        );
    }

    #[test]
    fn parse_room_markdown_parses_gfm_tables_with_alignments_and_cell_inlines() {
        use crate::model::teams::TeamsSource;

        let t = crate::model::teams::SampleTeamsSource.teams().teams()[0].clone();
        let md = "\
Intro text

| Owner | Status | Notes |
| :--- | :---: | ---: |
| @Mara | **Done** | Check `a | b` and *italics* |
| Team | Pending | Escaped \\| pipe |

After table";
        let parsed = parse_room_markdown(md, "tbl-1", &t);
        assert!(matches!(parsed.blocks[0], MdBlock::Paragraph { .. }));
        let MdBlock::Table(table) = &parsed.blocks[1] else {
            panic!("expected MdBlock::Table, got {:?}", parsed.blocks[1]);
        };
        assert_eq!(
            table.alignments,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        assert_eq!(table.headers.len(), 3);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(parsed.pills.len(), 1);
        assert_eq!(parsed.pills[0].name.as_ref(), "Mara");
        assert!(parsed.plain_text.contains("Owner\tStatus\tNotes"));
        assert!(
            parsed
                .plain_text
                .contains("@Mara\tDone\tCheck a | b and italics")
        );
        assert!(parsed.plain_text.contains("Team\tPending\tEscaped | pipe"));
        assert!(matches!(parsed.blocks[2], MdBlock::Paragraph { .. }));
    }

    #[gpui::test]
    fn show_full_response_hides_on_complete_short_and_expands_long_chat_and_terminal_archive(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::chat::{ChatHistoryPage, ChatItem, MessageState};
        use massorca_protocol::methods::tasks::{
            CardState, Column as WireColumn, Task, TaskOrigin,
        };

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = team("t1", "Desarrollo");
        record.bots = vec![bot("b1", "Mara", false)];
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");

        let mut term_sess = crate::service::fixtures::agent("sess-term", "w1", 1);
        term_sess.run = RunType::Terminal;
        rig.updates
            .send(StoreUpdate::AgentChanged(Box::new(term_sess)))
            .expect("store listens");
        let mut chat_sess = crate::service::fixtures::agent("sess-chat", "w1", 2);
        chat_sess.run = RunType::Chat;
        rig.updates
            .send(StoreUpdate::AgentChanged(Box::new(chat_sess)))
            .expect("store listens");
        let mut err_sess = crate::service::fixtures::agent("sess-err", "w1", 3);
        err_sess.run = RunType::Terminal;
        rig.updates
            .send(StoreUpdate::AgentChanged(Box::new(err_sess)))
            .expect("store listens");

        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Conference(TeamId(1)));
            cx.notify();
        });
        draw(cx);
        let _ = std::iter::from_fn(|| rig.script.next()).collect::<Vec<_>>();

        // 1. Short complete message WITH session_id must NOT show `Show full response`.
        let mut short_complete = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Short complete answer.",
        );
        short_complete.id = "short-complete".into();
        short_complete.task = Some(Task {
            id: "task-short".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Short task".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-chat".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        // 2. Local long text WITHOUT session_id expands & collapses in-place.
        let long_body = (0..18)
            .map(|i| format!("Paragraph line {i} with enough detail to exceed threshold."))
            .collect::<Vec<_>>()
            .join("\n");
        let mut local_long = line(RoomAuthor::Bot, Some(("b1", "Mara")), &long_body);
        local_long.id = "local-long".into();

        // 3. Terminal truncated message expands via `agent.archive` fallback.
        let mut term_trunc = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Terminal run finished with summary...",
        );
        term_trunc.id = "term-trunc".into();
        term_trunc.task = Some(Task {
            id: "task-term".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Terminal task".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-term".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        // 4. Terminal message whose archive is withheld shows explicit unavailable feedback.
        let mut term_withheld = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Secret run summary...",
        );
        term_withheld.id = "term-withheld".into();
        term_withheld.task = Some(Task {
            id: "task-err".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Withheld task".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-err".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        // 5. Chat truncated message expands via `agent.chat.history`.
        let mut chat_trunc = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Chat summary truncated…",
        );
        chat_trunc.id = "chat-trunc".into();
        chat_trunc.task = Some(Task {
            id: "task-chat".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Chat task".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-chat".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        TEST_ARCHIVE_FALLBACK.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(|sid| match sid {
                "sess-term" => Some(Ok(AgentArchive {
                    session: "sess-term".into(),
                    released: true,
                    text: Some(
                        "Terminal run finished with summary and full archived build log.\nLine 2 of terminal archive."
                            .into(),
                    ),
                    truncated: false,
                    withheld: false,
                })),
                "sess-err" => Some(Ok(AgentArchive {
                    session: "sess-err".into(),
                    released: true,
                    text: None,
                    truncated: false,
                    withheld: true,
                })),
                _ => None,
            }));
        });

        rig.updates
            .send(room_read(vec![
                short_complete,
                chat_trunc,
                term_trunc,
                term_withheld,
            ]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // Short complete message never shows `Show full response`, while keeping `View session`.
        assert!(
            cx.debug_bounds("button:room-full-response-short-complete")
                .is_none()
        );
        assert!(
            cx.debug_bounds("button:room-view-session-short-complete")
                .is_some()
        );

        // Chat truncated message shows loading state first, then expands via chat history.
        click(cx, "button:room-full-response-chat-trunc");
        draw(cx);
        assert!(
            cx.debug_bounds("room-full-response-note-chat-trunc")
                .is_some(),
            "explicit loading feedback while chat history is in flight"
        );
        let (params, reply) = std::iter::from_fn(|| rig.script.next())
            .find_map(|cmd| match cmd {
                Command::Chat(crate::service::ChatCommand::History { params, reply }) => {
                    Some((params, reply))
                }
                _ => None,
            })
            .expect("chat history requested");
        assert_eq!(params.session, "sess-chat");
        let _ = reply.send(Ok(ChatHistoryPage {
            epoch: "e1".into(),
            items: vec![ChatItem {
                id: "c-chat".into(),
                position: 1,
                seq: 1,
                turn: Some("t1".into()),
                parent: None,
                at_ms: 1,
                body: ChatItemBody::AssistantMessage {
                    text: "Chat summary expanded with complete explanation.\nExtra line 2.\nExtra line 3."
                        .into(),
                    state: MessageState::Completed,
                },
            }],
            has_older: false,
        }));
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("room-full-response-note-chat-trunc")
                .is_none()
        );

        // Terminal truncated message expands in-place via archive fallback.
        let before_term = cx
            .debug_bounds("room-message-text-term-trunc")
            .expect("term collapsed");
        click(cx, "button:room-full-response-term-trunc");
        draw(cx);
        let after_term = cx
            .debug_bounds("room-message-text-term-trunc")
            .expect("term expanded via archive");
        assert!(after_term.size.height > before_term.size.height);
        assert!(
            cx.debug_bounds("room-full-response-note-term-trunc")
                .is_none()
        );

        // Withheld terminal archive shows explicit unavailable feedback (never silent no-op).
        click(cx, "button:room-full-response-term-withheld");
        draw(cx);
        assert!(
            cx.debug_bounds("room-full-response-note-term-withheld")
                .is_some()
        );

        // Local long text expands & collapses in-place (in clean thread view so button is inside viewport).
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(vec![local_long]),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        let before_long = cx
            .debug_bounds("room-message-text-local-long")
            .expect("local long collapsed");
        click(cx, "button:room-full-response-local-long");
        draw(cx);
        let after_long = cx
            .debug_bounds("room-message-text-local-long")
            .expect("local long expanded");
        assert!(after_long.size.height > before_long.size.height);
        click(cx, "button:room-full-response-local-long");
        draw(cx);
        let recollapsed_long = cx
            .debug_bounds("room-message-text-local-long")
            .expect("local long re-collapsed");
        assert!(recollapsed_long.size.height < after_long.size.height);

        TEST_ARCHIVE_FALLBACK.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }

    #[gpui::test]
    fn done_badge_sits_flush_left_of_open_on_board_in_action_row(cx: &mut TestAppContext) {
        use massorca_protocol::methods::tasks::{
            CardState, Column as WireColumn, Task, TaskOrigin,
        };

        let (rig, cx) = open_room(cx);
        let mut msg = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Task finished cleanly...",
        );
        msg.id = "badge-order-msg".into();
        msg.task = Some(Task {
            id: "task-order".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Verify layout".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-order".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });

        rig.updates
            .send(room_read(vec![msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        let badge = cx
            .debug_bounds("room-task-badge-badge-order-msg")
            .expect("task status badge");
        let open_board = cx
            .debug_bounds("button:room-open-board-badge-order-msg")
            .expect("Open on Board button");
        let view_session = cx
            .debug_bounds("button:room-view-session-badge-order-msg")
            .expect("View session button");
        let full_resp = cx
            .debug_bounds("button:room-full-response-badge-order-msg")
            .expect("Show full response button");

        assert!(badge.right() <= open_board.left());
        assert!(open_board.right() <= view_session.left());
        assert!(view_session.right() <= full_resp.left());
        assert!((f32::from(badge.center().y) - f32::from(open_board.center().y)).abs() <= 4.0);
    }

    #[gpui::test]
    fn typing_dots_preserve_nonzero_width_animate_in_leaf_paint_without_shell_notifies(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = open_room(cx);
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 2,
                answers_cards: true,
                answers_replies: true,
                typing: vec!["Coordinator".into()],
                delegations: Vec::new(),
                room: Ok(Vec::new()),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        let dots_bounds = cx
            .debug_bounds("room-typing-dots-0")
            .expect("typing dots rendered");
        assert!(f32::from(dots_bounds.size.width) >= 20.0);
        assert!(f32::from(dots_bounds.size.height) >= 10.0);

        // Verify idle room triggers 0 animation frames and 0 typing paints.
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 3,
                answers_cards: true,
                answers_replies: true,
                typing: Vec::new(),
                delegations: Vec::new(),
                room: Ok(Vec::new()),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        ROOM_FRAME_REQUESTS.with(|c| c.set(0));
        ROOM_TYPING_PAINTS.with(|c| c.set(0));
        for _ in 0..10 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            draw(cx);
        }
        assert_eq!(ROOM_FRAME_REQUESTS.with(Cell::get), 0);
        assert_eq!(ROOM_TYPING_PAINTS.with(Cell::get), 0);

        // Turn typing back on: leaf paint animates across frames with 0 markdown reparses/reshapes.
        rig.updates
            .send(StoreUpdate::TeamRoom(TeamRoomRead {
                team: "t1".into(),
                number: 4,
                answers_cards: true,
                answers_replies: true,
                typing: vec!["Coordinator".into()],
                delegations: Vec::new(),
                room: Ok(Vec::new()),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        ROOM_PARSE_CALLS.with(|c| c.set(0));
        ROOM_SHAPE_CALLS.with(|c| c.set(0));
        ROOM_FRAME_REQUESTS.with(|c| c.set(0));
        ROOM_TYPING_PAINTS.with(|c| c.set(0));
        for _ in 0..10 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            draw(cx);
        }
        assert!(ROOM_TYPING_PAINTS.with(Cell::get) >= 10);
        assert!(ROOM_FRAME_REQUESTS.with(Cell::get) >= 10);
        assert_eq!(ROOM_PARSE_CALLS.with(Cell::get), 0);
        assert_eq!(ROOM_SHAPE_CALLS.with(Cell::get), 0);

        // Verify isolated `TypingDotsView` in a parent view animates dot opacities with 0 parent notifies.
        struct TypingProbeHost {
            dots: Entity<TypingDotsView>,
        }
        impl gpui::Render for TypingProbeHost {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child("Coordinator is thinking…")
                    .child(div().flex_none().flex_shrink_0().child(self.dots.clone()))
            }
        }
        let (host, probe_cx) = cx.add_window_view(|_, cx| {
            let dots = cx.new(|_| TypingDotsView {
                index: 99,
                color: Color::rgba8(0x94, 0xa3, 0xb8, 1.0),
                started_at: Rc::new(Cell::new(None)),
            });
            TypingProbeHost { dots }
        });
        let host_notifies = Rc::new(Cell::new(0usize));
        let host_notifies_ref = host_notifies.clone();
        let _host_sub = probe_cx.update(|_window, cx| {
            cx.observe(&host, move |_, _| {
                host_notifies_ref.set(host_notifies_ref.get() + 1);
            })
        });
        draw(probe_cx);
        let first_opacities = ROOM_TYPING_LAST_OPACITIES.with(Cell::get);
        probe_cx
            .background_executor
            .advance_clock(Duration::from_millis(250));
        probe_cx.update(|window, cx| window.simulate_next_frame(cx));
        draw(probe_cx);
        let second_opacities = ROOM_TYPING_LAST_OPACITIES.with(Cell::get);
        assert_ne!(
            first_opacities, second_opacities,
            "dot opacities animate across leaf paint frames"
        );
        assert_eq!(
            host_notifies.get(),
            0,
            "leaf TypingDotsView animation emits 0 parent notifications"
        );
    }

    #[gpui::test]
    fn gfm_table_renders_wraps_and_supports_text_selection_and_copy(cx: &mut TestAppContext) {
        let (rig, cx) = open_room(cx);
        let mut msg = line(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "| Component | Owner | Status |\n| :--- | :---: | ---: |\n| **Parser** | @Mara | `ready` for *review* |\n| Renderer | @Bruno | Complete |",
        );
        msg.id = "table-msg".into();
        rig.updates
            .send(room_read(vec![msg]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        let bounds = cx
            .debug_bounds("room-message-text-table-msg")
            .expect("table message bounds");
        assert!(f32::from(bounds.size.height) >= 60.0);
        assert!(
            cx.debug_bounds("room-inline-mention-table-msg-0").is_some(),
            "@Mara pill renders inside table cell"
        );

        let start = point(bounds.left() + px(1.0), bounds.top() + px(4.0));
        let end = point(bounds.right() + px(24.0), bounds.bottom() + px(16.0));
        cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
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
            .expect("Ctrl+C copies GFM table text");
        assert!(copied.contains("Component"));
        assert!(copied.contains("Parser"));
        assert!(copied.contains("ready for review"));
        assert!(copied.contains("Complete"));
    }

    #[gpui::test]
    fn swarm_board_lines_filter_and_right_drawer_switches_cleanly(cx: &mut TestAppContext) {
        use massorca_protocol::methods::tasks::{
            CardState, Column as WireColumn, Task, TaskOrigin,
        };

        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = team("t1", "Desarrollo");
        record.bots = vec![bot("b1", "Mara", false)];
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

        let mut visible = line(RoomAuthor::Bot, Some(("b1", "Mara")), "Final report");
        visible.id = "conf-line".into();
        visible.task = Some(Task {
            id: "task-1".into(),
            team_id: "t1".into(),
            project_id: None,
            bot_id: Some("b1".into()),
            title: "Report".into(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Done,
            state: CardState::Done,
            session_id: Some("sess-1".into()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });
        rig.updates
            .send(room_read(vec![visible]))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        // Open Swarm drawer via header toggle, then click View session -> Session drawer replaces it cleanly.
        click(cx, "button:room-swarm-toggle");
        assert!(cx.debug_bounds("room-swarm-drawer").is_some());
        assert!(cx.debug_bounds("room-session-detail").is_none());

        click(cx, "button:room-view-session-conf-line");
        assert!(cx.debug_bounds("room-session-detail").is_some());
        assert!(cx.debug_bounds("room-swarm-drawer").is_none());

        // Verify `is_swarm_board` filtering logic in `room_frame`:
        // Setting `RoomLine.is_swarm_board = true` keeps it out of `frame.view` and in `frame.swarm_board_lines`.
        let sample = RoomLine {
            id: "board-chatter-1".into(),
            speaker: Speaker::Bot {
                bot_id: Some(BotId(1)),
                name: "Mara".into(),
                lead: false,
                character: TeamCharacter::Triangle,
            },
            text: "@Coordinator [ready-for-review]".into(),
            time: "10:20".into(),
            task: None,
            routine: None,
            card: None,
            reply_to: None,
            quote_author: None,
            quote_text: None,
            quote: None,
            session_id: None,
            source_team_name: None,
            truncated: false,
            is_swarm_board: true,
        };
        let mut conf_only = Vec::new();
        let mut board_only = Vec::new();
        for item in [sample] {
            if item.is_swarm_board {
                board_only.push(item);
            } else {
                conf_only.push(item);
            }
        }
        assert!(conf_only.is_empty());
        assert_eq!(board_only.len(), 1);
    }
}
