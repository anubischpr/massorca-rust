//! A chat session's transcript: the rows of its items drawn in timeline order, with the cards of X-CH-02 (approval),
//! X-CH-05 (plan) and D-AG-03 (conversation). The owner maps the session's items to [`TranscriptRow`]s.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Context, ElementId, Entity, FocusHandle, FollowMode,
    Hsla, KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, Pixels, Render,
    SharedString, Task, WeakEntity, Window, canvas, div, list, px, quad,
};

use crate::components::composer::ElementPreview;
use crate::components::diff_view::DiffModel;
use crate::components::plan_view::Plan;
use crate::components::secret_request_card::{SecretAction, SecretFocus, SecretState};
use crate::components::task_list::{TaskList, TaskListData, TaskListPresentation};
use crate::components::tooltip::TooltipTrigger;
use crate::icon::{Icon, IconName, IconSize};
use crate::theme::ActiveTheme;
use crate::tokens::{
    Color, LAYOUT_CONVERSATION_READING, Palette, RADIUS_FULL, RADIUS_LG, SPACE_1, SPACE_3, SPACE_4,
    SPACE_12, TYPE_CHAT,
};

use cards::{ProseMentionParser, ThinkingToggle, UserTokenParser};
use fold::{Entry, Fold};

pub mod approval;
pub mod cards;
mod fold;
mod markdown;
pub mod question;
pub mod secret;
pub mod selectable;
#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    static SCROLL_EDGE_NOTIFIES: Cell<u32> = const { Cell::new(0) };
}

#[cfg(test)]
pub(super) fn scroll_edge_notifies_on_this_thread() -> u32 {
    SCROLL_EDGE_NOTIFIES.with(Cell::get)
}

#[cfg(test)]
fn note_scroll_edge_notify() {
    SCROLL_EDGE_NOTIFIES.with(|count| count.set(count.get() + 1));
}

pub use question::{QuestionOption, QuestionRow, QuestionState, format_question_answer};

pub use selectable::{
    BubbleColors, DocShaped, FileClickHandler, MdBlock, MdInline, MdListItem, MdStyle, MdTable,
    MessageBubbleTone, NoPills, ParseMode, ParseMode as DocParseMode, ParsedMarkdown, PillParser,
    PlainClickHandler, QuoteBannerProps, SelectableMessage, SelectableMessageConfig,
    SelectionExcerpt, TableAlign, attach_actions_bounds_probe, bubble_colors, clamp_preview,
    decode_file_url, message_copy_reply_actions, parse_markdown, parse_plain_with_pills,
    quote_banner_view, quoted_markdown_block, selection_pill_overlay,
};

/// Compact reference to an earlier transcript row attached to a user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptReplyRef {
    pub item_id: SharedString,
    pub speaker: SharedString,
    pub preview: SharedString,
    pub is_excerpt: bool,
}

/// Structured browser element annotation attached to a sent user message for the `Comments` popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptAnnotationComment {
    pub label: SharedString,
    pub page_url: SharedString,
    pub page_title: Option<SharedString>,
    pub comment: SharedString,
    pub preview: Option<ElementPreview>,
}

/// A file or image sent with a user message, drawn as a chip in the message's bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptAttachment {
    /// The path as the prompt sent it: workspace-relative, or absolute when it was staged outside a workspace.
    pub path: SharedString,
    /// The name the chip shows and its tooltip spells out.
    pub name: SharedString,
    /// A local image file the chip draws as its thumbnail. GPUI loads it off the main thread; `None` draws the
    /// file's glyph.
    pub thumbnail: Option<Arc<Path>>,
}

/// One row of a transcript, as the view draws it.
#[derive(Clone, Debug)]
pub enum TranscriptRow {
    UserMessage {
        id: SharedString,
        text: SharedString,
        reply_to: Option<TranscriptReplyRef>,
        annotations: Vec<TranscriptAnnotationComment>,
        /// The files sent with the message, in the order they were attached.
        attachments: Vec<TranscriptAttachment>,
    },
    Prose {
        id: SharedString,
        text: SharedString,
    },
    /// The agent's reasoning, collapsed until the person opens it.
    Thinking {
        id: SharedString,
        text: SharedString,
        streaming: bool,
    },
    /// A tool call or a subagent.
    Step {
        id: SharedString,
        step: StepRow,
    },
    Plan {
        id: SharedString,
        plan: Rc<Plan>,
    },
    TaskList {
        id: SharedString,
        list: Rc<TaskListData>,
        previous: Option<Rc<TaskListData>>,
    },
    /// A file change; `truncated` when the patch was cut before it reached the view.
    Diff {
        id: SharedString,
        diff: Rc<DiffModel>,
        truncated: bool,
    },
    Approval {
        id: SharedString,
        approval: ApprovalRow,
    },
    /// A secret an agent asked for: its card, with the request's state (X-CH-07).
    Secret {
        id: SharedString,
        secret: SecretRow,
    },
    /// An interactive `massorca-question` card emitted by `/massorca:grill-me` or `/massorca:plan`.
    Question {
        id: SharedString,
        question: QuestionRow,
    },
    Notice {
        id: SharedString,
        level: NoticeLevel,
        text: SharedString,
    },
    /// The footer of a turn that has not completed cleanly, or of a completed turn whose CLI reported token counts.
    Turn {
        id: SharedString,
        state: TurnState,
        /// The token counts the CLI reported, worded by the owner; a quiet line under the state.
        usage: Option<SharedString>,
    },
}

impl PartialEq for TranscriptRow {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::UserMessage {
                    id: id_a,
                    text: text_a,
                    reply_to: reply_a,
                    annotations: ann_a,
                    attachments: att_a,
                },
                Self::UserMessage {
                    id: id_b,
                    text: text_b,
                    reply_to: reply_b,
                    annotations: ann_b,
                    attachments: att_b,
                },
            ) => {
                id_a == id_b
                    && text_a == text_b
                    && reply_a == reply_b
                    && ann_a == ann_b
                    && att_a == att_b
            }
            (
                Self::Prose {
                    id: id_a,
                    text: t_a,
                },
                Self::Prose {
                    id: id_b,
                    text: t_b,
                },
            ) => id_a == id_b && t_a == t_b,
            (
                Self::Thinking {
                    id: id_a,
                    text: t_a,
                    streaming: s_a,
                },
                Self::Thinking {
                    id: id_b,
                    text: t_b,
                    streaming: s_b,
                },
            ) => id_a == id_b && t_a == t_b && s_a == s_b,
            (
                Self::Step {
                    id: id_a,
                    step: step_a,
                },
                Self::Step {
                    id: id_b,
                    step: step_b,
                },
            ) => id_a == id_b && step_a == step_b,
            (
                Self::Plan {
                    id: id_a,
                    plan: plan_a,
                },
                Self::Plan {
                    id: id_b,
                    plan: plan_b,
                },
            ) => id_a == id_b && rc_eq(plan_a, plan_b),
            (
                Self::TaskList {
                    id: id_a,
                    list: list_a,
                    previous: prev_a,
                },
                Self::TaskList {
                    id: id_b,
                    list: list_b,
                    previous: prev_b,
                },
            ) => id_a == id_b && rc_eq(list_a, list_b) && opt_rc_eq(prev_a, prev_b),
            (
                Self::Diff {
                    id: id_a,
                    diff: diff_a,
                    truncated: trunc_a,
                },
                Self::Diff {
                    id: id_b,
                    diff: diff_b,
                    truncated: trunc_b,
                },
            ) => id_a == id_b && trunc_a == trunc_b && rc_eq(diff_a, diff_b),
            (
                Self::Approval {
                    id: id_a,
                    approval: app_a,
                },
                Self::Approval {
                    id: id_b,
                    approval: app_b,
                },
            ) => id_a == id_b && app_a == app_b,
            (
                Self::Secret {
                    id: id_a,
                    secret: sec_a,
                },
                Self::Secret {
                    id: id_b,
                    secret: sec_b,
                },
            ) => id_a == id_b && sec_a == sec_b,
            (
                Self::Question {
                    id: id_a,
                    question: q_a,
                },
                Self::Question {
                    id: id_b,
                    question: q_b,
                },
            ) => id_a == id_b && q_a == q_b,
            (
                Self::Notice {
                    id: id_a,
                    level: lvl_a,
                    text: t_a,
                },
                Self::Notice {
                    id: id_b,
                    level: lvl_b,
                    text: t_b,
                },
            ) => id_a == id_b && lvl_a == lvl_b && t_a == t_b,
            (
                Self::Turn {
                    id: id_a,
                    state: st_a,
                    usage: u_a,
                },
                Self::Turn {
                    id: id_b,
                    state: st_b,
                    usage: u_b,
                },
            ) => id_a == id_b && st_a == st_b && u_a == u_b,
            _ => false,
        }
    }
}

fn rc_eq<T: PartialEq>(a: &Rc<T>, b: &Rc<T>) -> bool {
    Rc::ptr_eq(a, b) || **a == **b
}

fn opt_rc_eq<T: PartialEq>(a: &Option<Rc<T>>, b: &Option<Rc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => rc_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl TranscriptRow {
    pub fn id(&self) -> &SharedString {
        match self {
            Self::UserMessage { id, .. }
            | Self::Prose { id, .. }
            | Self::Thinking { id, .. }
            | Self::Step { id, .. }
            | Self::Plan { id, .. }
            | Self::TaskList { id, .. }
            | Self::Diff { id, .. }
            | Self::Approval { id, .. }
            | Self::Secret { id, .. }
            | Self::Question { id, .. }
            | Self::Notice { id, .. }
            | Self::Turn { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepRow {
    /// The tool's name, as the vendor names it, or the subagent's agent type or "Subagent".
    pub title: SharedString,
    /// The tool input or the subagent's task, drawn in mono and cut to one line.
    pub detail: SharedString,
    pub state: StepState,
    pub output: Option<SharedString>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Running,
    Done,
    Failed,
    Interrupted,
}

/// A permission request. The owner words `title` ("Run command?" for a shell command, otherwise "Allow <tool>?").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRow {
    pub request_id: SharedString,
    pub title: SharedString,
    pub input: SharedString,
    pub truncated: bool,
    pub state: ApprovalState,
    /// The CLI offered rules for the `always` scope, so the card offers it.
    pub can_always: bool,
    /// What an `always` answer writes, one line each, shown above the Always button so the person sees it first.
    pub suggestions: Vec<SharedString>,
}

/// A secret request as its card draws it. The card holds a name and a state, never a value.
#[derive(Clone, Debug, PartialEq)]
pub struct SecretRow {
    pub request_id: SharedString,
    /// The variable name, as the agent asked for it.
    pub name: SharedString,
    /// "Claude needs a secret", naming the agent that asked.
    pub title: SharedString,
    /// Why the agent needs it, as plain text.
    pub reason: Option<SharedString>,
    /// Where the secret belongs, such as "for project oppm".
    pub scope: SharedString,
    pub state: SecretState,
    /// Whether this app can store a value for the request's scope; a team's cannot be answered here.
    pub storable: bool,
    /// The host the card names as storing the value: the paired host that runs the session, else "this PC".
    pub host: SharedString,
    /// The card's focus handles, so the view can return focus to it when the Add dialog closes.
    pub focus: Option<SecretFocus>,
}

/// Only `Allowed` authorizes the tool. `Cancelled` covers every end without an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalState {
    Pending,
    Allowed,
    Denied,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalAnswer {
    Allow,
    /// Allows this call and the rules the CLI offered with it; only drawn when `can_always`.
    Always,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnState {
    /// Drawn only to carry its token counts: no status word.
    Completed,
    Running,
    Interrupted,
    /// The run ended with the turn open and nothing says how; it is not a success.
    Unverifiable,
}

/// What the person asked the transcript to do. The owner decides whether the request is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptAction {
    Answer {
        request_id: SharedString,
        answer: ApprovalAnswer,
    },
    /// A press on a secret card: Add and Retry open the Add dialog, Decline declines, Open vault opens the vault.
    Secret {
        request_id: SharedString,
        action: SecretAction,
    },
    /// Reply/Quote on a transcript message or selected fragment.
    Reply {
        message_id: SharedString,
        speaker: SharedString,
        text: SharedString,
        is_excerpt: bool,
    },
    /// Contextual side question on a selected fragment of a transcript message.
    SideQuestion {
        message_id: SharedString,
        speaker: SharedString,
        text: SharedString,
    },
    /// Answer submitted from an interactive `massorca-question` card.
    AnswerQuestion {
        question_id: SharedString,
        answer: SharedString,
    },
    /// Open a workspace-relative or absolute file path (optionally at a 1-based line number).
    OpenFile {
        path: SharedString,
        line: Option<u32>,
    },
    /// Open a file sent with a user message, from its chip; `path` is the path as the prompt sent it.
    OpenAttachment {
        message_id: SharedString,
        path: SharedString,
    },
}

pub type TranscriptActionHandler = Rc<dyn Fn(TranscriptAction, &mut Window, &mut App)>;

/// Called when the list is scrolled to its first row, so the owner can load the older ones.
pub type ReachTopHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Rows drawn beyond the viewport, so a short scroll does not wait for them.
const OVERDRAW: f32 = SPACE_12;

/// Distance in pixels from the bottom beyond which the floating scroll-to-latest pill appears.
const SCROLL_TO_LATEST_THRESHOLD_PX: f32 = 80.0;

/// Duration the jumped-to target row stays at full highlight before fading out.
const JUMP_HIGHLIGHT_HOLD: Duration = Duration::from_millis(500);
/// Ease-out fade duration for the jumped-to target row highlight.
const JUMP_HIGHLIGHT_FADE: Duration = Duration::from_millis(1000);
/// Total duration of the jump highlight (hold + fade).
const JUMP_HIGHLIGHT_DURATION: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug)]
struct HighlightedRow {
    item_id: SharedString,
    started_at: Instant,
    generation: u64,
}

/// Computes highlight opacity: 1.0 during hold (`0..500ms`), smooth quadratic ease-out from
/// `1.0` to `0.0` during fade (`500..1500ms`), and `0.0` thereafter.
pub(crate) fn highlight_alpha(elapsed: Duration, reduced: bool) -> f32 {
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

struct JumpHighlightOverlay {
    item_id: SharedString,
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
            window.request_animation_frame();
        }
        let started_at = self.started_at;
        let base = self.color;
        let item_id = self.item_id.clone();
        let mut container = div().absolute().inset_0().rounded(px(RADIUS_LG));
        if alpha > 0.0 {
            container =
                container.debug_selector(move || format!("transcript-row-highlighted-{item_id}"));
        }
        container.child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let live_alpha = highlight_alpha(started_at.elapsed(), reduced);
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
    view_key: &SharedString,
    item_id: &SharedString,
    highlight: &HighlightedRow,
    color: Color,
    window: &mut Window,
    cx: &mut App,
) -> Entity<JumpHighlightOverlay> {
    let key = ElementId::Name(SharedString::from(format!("{view_key}-jump-hl:{item_id}")));
    let started_at = highlight.started_at;
    let gen_id = highlight.generation;
    let id_owned = item_id.clone();
    let entity = window.use_keyed_state(key, cx, |_, _| JumpHighlightOverlay {
        item_id: id_owned,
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

struct OpenCommentsState {
    message_id: SharedString,
    annotations: Rc<Vec<TranscriptAnnotationComment>>,
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    collapsed_groups: HashSet<String>,
    focus_handle: FocusHandle,
}

/// The view's own state, kept by its element id: the list that places the rows, the thinking rows
/// opened so far, and the active message selection state.
struct TranscriptUi {
    view_key: SharedString,
    list: ListState,
    expanded: HashSet<SharedString>,
    /// The id of the first row the list last placed, to tell rows added above it from rows added below.
    first: Option<SharedString>,
    entries: Rc<Vec<Entry>>,
    host_unreachable: Option<SharedString>,
    assistant_name: SharedString,
    agent_descriptions: Rc<BTreeMap<String, SharedString>>,
    on_action: Option<TranscriptActionHandler>,
    on_reach_top: Option<ReachTopHandler>,
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    active_selection_actions_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    open_comments: Option<OpenCommentsState>,
    highlighted: Option<HighlightedRow>,
    highlight_gen: u64,
    highlight_clear_task: Option<Task<()>>,
    last_external_jump_gen: u64,
    scrolled_up: bool,
    last_auto_reach_top_key: Option<(Option<SharedString>, usize)>,
}

impl TranscriptUi {
    fn is_scrolled_up(&self) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let viewport_h = f32::from(self.list.viewport_bounds().size.height);
        if viewport_h <= 0.0 || self.list.is_scrolled_to_end() == Some(true) {
            return false;
        }
        let max_y = f32::from(self.list.max_offset_for_scrollbar().y);
        let cur_y = f32::from(self.list.scroll_px_offset_for_scrollbar().y);
        (max_y + cur_y) > SCROLL_TO_LATEST_THRESHOLD_PX
    }

    fn scroll_to_latest(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.scrolled_up = false;
        cx.notify();
    }

    fn find_entry_index(&self, item_id: &str) -> Option<usize> {
        self.entries.iter().position(|entry| match entry {
            Entry::Row(row) => row.id().as_ref() == item_id,
            Entry::Fold(fold) => {
                fold.id.as_ref() == item_id
                    || fold.steps.iter().any(|step| step.id().as_ref() == item_id)
            }
        })
    }

    fn scroll_to_row(&mut self, item_id: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.find_entry_index(item_id) else {
            return;
        };
        if ix < self.list.logical_scroll_top().item_ix {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.0),
            });
        } else {
            self.list.scroll_to_reveal_item(ix);
        }
        self.highlight_gen = self.highlight_gen.wrapping_add(1);
        let gen_id = self.highlight_gen;
        self.highlighted = Some(HighlightedRow {
            item_id: item_id.to_owned().into(),
            started_at: Instant::now(),
            generation: gen_id,
        });
        self.highlight_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(JUMP_HIGHLIGHT_DURATION)
                .await;
            let _ = this.update(cx, |ui, cx| {
                if ui.highlight_gen == gen_id {
                    ui.highlighted = None;
                    ui.highlight_clear_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

impl Render for TranscriptUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p: Palette = cx.theme().palette;
        let ui = cx.entity();
        let ui_for_pill = ui.clone();
        let entries = self.entries.clone();
        let host = self.host_unreachable.clone();
        let assistant_name = self.assistant_name.clone();
        let agent_descriptions = self.agent_descriptions.clone();
        let on_action = self.on_action.clone();
        let highlighted = self.highlighted.clone();
        let view_key = self.view_key.clone();
        let list_state = self.list.clone();
        let show_scroll_to_latest = self.is_scrolled_up();
        self.scrolled_up = show_scroll_to_latest;

        let quote_action = self.on_action.clone();
        let sq_action = self.on_action.clone();
        let pill = selection_pill_overlay(
            &self.active_selection,
            &self.active_selection_actions_bounds,
            "transcript-selection",
            move |excerpt: SelectionExcerpt, window, cx| {
                if let Some(handler) = &quote_action {
                    handler(
                        TranscriptAction::Reply {
                            message_id: excerpt.message_id.into(),
                            speaker: excerpt.speaker.into(),
                            text: excerpt.text.into(),
                            is_excerpt: true,
                        },
                        window,
                        cx,
                    );
                }
            },
            move |excerpt: SelectionExcerpt, window, cx| {
                if let Some(handler) = &sq_action {
                    handler(
                        TranscriptAction::SideQuestion {
                            message_id: excerpt.message_id.into(),
                            speaker: excerpt.speaker.into(),
                            text: excerpt.text.into(),
                        },
                        window,
                        cx,
                    );
                }
            },
            window,
            cx,
        );
        let active_for_outside = self.active_selection.clone();
        let active_for_escape = self.active_selection.clone();
        let comments_ui_escape = ui.downgrade();
        let comments_overlay = self.open_comments.as_ref().map(|open| {
            let close_ui = ui.downgrade();
            let toggle_ui = ui.downgrade();
            cards::comments_popover(
                &open.annotations,
                &open.trigger_bounds,
                &open.collapsed_groups,
                &open.focus_handle,
                move |_, cx| {
                    let _ = close_ui.update(cx, |ui, cx| {
                        ui.open_comments = None;
                        cx.notify();
                    });
                },
                move |host, _, cx| {
                    let _ = toggle_ui.update(cx, |ui, cx| {
                        if let Some(open) = ui.open_comments.as_mut() {
                            if !open.collapsed_groups.remove(&host) {
                                open.collapsed_groups.insert(host);
                            }
                            cx.notify();
                        }
                    });
                },
                window,
                cx,
            )
        });

        let scroll_pill_view_key = view_key.clone();
        let backfill_ui = ui.clone();
        div()
            .relative()
            .size_full()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                if let Some(msg) = active_for_outside
                    .borrow()
                    .as_ref()
                    .and_then(|weak| weak.upgrade())
                {
                    msg.update(cx, |msg, cx| msg.clear_selection(cx));
                }
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                let mods = event.keystroke.modifiers;
                if event.keystroke.key == "escape" && !mods.control && !mods.alt && !mods.platform {
                    let closed_comments = comments_ui_escape
                        .update(cx, |ui, cx| {
                            if ui.open_comments.take().is_some() {
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if closed_comments {
                        cx.stop_propagation();
                        return;
                    }
                    if let Some(msg) = active_for_escape
                        .borrow()
                        .as_ref()
                        .and_then(|weak| weak.upgrade())
                        && msg.read(cx).selected_text().is_some()
                    {
                        msg.update(cx, |msg, cx| msg.clear_selection(cx));
                        cx.stop_propagation();
                    }
                }
            })
            .child(
                list(list_state, move |ix, window, cx| {
                    let entry = &entries[ix];
                    let key = entry.id().clone();
                    let row_highlight = highlighted.as_ref().and_then(|hl| {
                        let matches = match entry {
                            Entry::Row(row) => row.id() == &hl.item_id,
                            Entry::Fold(fold) => {
                                fold.id == hl.item_id
                                    || fold.steps.iter().any(|step| step.id() == &hl.item_id)
                            }
                        };
                        matches.then(|| {
                            jump_highlight_overlay(
                                &view_key,
                                &hl.item_id,
                                hl,
                                p.accent.default,
                                window,
                                cx,
                            )
                            .into_any_element()
                        })
                    });
                    let body = match entry {
                        Entry::Row(row) => render_row(
                            row,
                            ix,
                            window,
                            cx,
                            &ui,
                            host.as_ref(),
                            &assistant_name,
                            &agent_descriptions,
                            on_action.clone(),
                            row_highlight,
                            p,
                        ),
                        Entry::Fold(fold) => {
                            let fold_el =
                                render_fold(fold, ix, window, &ui, &assistant_name, p, cx);
                            match row_highlight {
                                Some(overlay) => div()
                                    .relative()
                                    .rounded(px(RADIUS_LG))
                                    .child(fold_el)
                                    .child(overlay)
                                    .into_any_element(),
                                None => fold_el,
                            }
                        }
                    };
                    div()
                        .debug_selector(move || format!("transcript-row-{key}"))
                        .w_full()
                        .flex()
                        .justify_center()
                        .px(px(SPACE_4))
                        .pb(px(SPACE_3))
                        .child(
                            div()
                                .w_full()
                                .max_w(px(LAYOUT_CONVERSATION_READING))
                                .child(body),
                        )
                        .into_any_element()
                })
                .size_full(),
            )
            .child(
                canvas(
                    move |_, window, cx| {
                        schedule_underfilled_reach_top(&backfill_ui, window, cx);
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .w(px(0.0))
                .h(px(0.0)),
            )
            .when(show_scroll_to_latest, |root| {
                root.child(scroll_to_latest_pill(
                    &scroll_pill_view_key,
                    &ui_for_pill,
                    p,
                ))
            })
            .when_some(pill, |root, pill| root.child(pill))
            .when_some(comments_overlay, |root, overlay| root.child(overlay))
    }
}

fn scroll_to_latest_pill(
    view_key: &SharedString,
    ui: &Entity<TranscriptUi>,
    p: Palette,
) -> AnyElement {
    let scroll_ui = ui.downgrade();
    let inner = div()
        .id(SharedString::from(format!("{view_key}-scroll-to-latest")))
        .debug_selector(|| "transcript-scroll-to-latest".to_owned())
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
        .on_click(move |_, _, cx| {
            let _ = scroll_ui.update(cx, |ui, cx| ui.scroll_to_latest(cx));
        })
        .child(
            Icon::new(IconName::ArrowDown)
                .size(IconSize::Small)
                .color(p.text.primary),
        );
    div()
        .absolute()
        .bottom(px(SPACE_3))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(TooltipTrigger::new(
            SharedString::from(format!("{view_key}-scroll-latest-tip")),
            "Scroll to latest",
            inner,
        ))
        .into_any_element()
}

/// Draws a chat session's transcript. Rows are bottom-aligned and the list follows the newest one while the agent
/// writes; scrolling up releases it, and scrolling back to the end resumes it (ConversationMessageList.md).
#[derive(IntoElement)]
pub struct TranscriptView {
    id: ElementId,
    rows: Rc<Vec<TranscriptRow>>,
    host_unreachable: Option<SharedString>,
    assistant_name: SharedString,
    agent_descriptions: Rc<BTreeMap<String, SharedString>>,
    jump_to: Option<(u64, SharedString)>,
    on_action: Option<TranscriptActionHandler>,
    on_reach_top: Option<ReachTopHandler>,
}

impl std::fmt::Debug for TranscriptView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptView")
            .field("id", &self.id)
            .field("rows", &self.rows.len())
            .finish()
    }
}

impl TranscriptView {
    pub fn new(id: impl Into<ElementId>, rows: impl Into<Rc<Vec<TranscriptRow>>>) -> Self {
        Self {
            id: id.into(),
            rows: rows.into(),
            host_unreachable: None,
            assistant_name: "Assistant".into(),
            agent_descriptions: Rc::new(BTreeMap::new()),
            jump_to: None,
            on_action: None,
            on_reach_top: None,
        }
    }

    /// Supplies per-agent descriptions (keyed by agent id, case-insensitive) for inline pill tooltips.
    pub fn agent_descriptions<I, K, V>(mut self, descriptions: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: Into<SharedString>,
    {
        let map: BTreeMap<String, SharedString> = descriptions
            .into_iter()
            .map(|(k, v)| (k.as_ref().to_ascii_lowercase(), v.into()))
            .collect();
        self.agent_descriptions = Rc::new(map);
        self
    }

    /// The host the session runs on cannot be reached: the answers are disabled, since they would not reach the agent.
    pub fn host_unreachable(mut self, host: Option<SharedString>) -> Self {
        self.host_unreachable = host;
        self
    }

    /// Display name shown in reply/quote and side-question banners for assistant messages.
    pub fn assistant_name(mut self, name: impl Into<SharedString>) -> Self {
        self.assistant_name = name.into();
        self
    }

    /// Requests scrolling to and briefly highlighting the row with `item_id` whenever `generation` advances.
    pub fn jump_to(mut self, request: Option<(u64, SharedString)>) -> Self {
        self.jump_to = request;
        self
    }

    /// Called when the first row is in view, as often as the list is scrolled there; the owner loads what is older.
    pub fn on_reach_top(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_reach_top = Some(Rc::new(handler));
        self
    }

    /// Receives what the person asks for, such as an answer to an approval request.
    pub fn on_action(
        mut self,
        handler: impl Fn(TranscriptAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_action = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for TranscriptView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let view_key: SharedString = format!("{:?}", self.id).into();
        let ui = window.use_keyed_state(self.id.clone(), cx, |_, cx| {
            let list = ListState::new(0, ListAlignment::Bottom, px(OVERDRAW));
            list.set_follow_mode(FollowMode::Tail);
            let ui_weak = cx.weak_entity();
            list.set_scroll_handler(move |event, window, cx| {
                let reach_top = ui_weak
                    .update(cx, |ui: &mut TranscriptUi, cx| {
                        // Never borrow `ui.list` inside GPUI's scroll_handler callback because
                        // `ListState` holds a mutable RefCell borrow while invoking it.
                        let next_scrolled_up = !event.is_following_tail;
                        if next_scrolled_up != ui.scrolled_up {
                            ui.scrolled_up = next_scrolled_up;
                            #[cfg(test)]
                            note_scroll_edge_notify();
                            cx.notify();
                        }
                        if event.visible_range.start <= 2 {
                            ui.on_reach_top.clone()
                        } else {
                            None
                        }
                    })
                    .ok()
                    .flatten();
                if let Some(reach_top) = reach_top {
                    reach_top(window, cx);
                }
            });
            TranscriptUi {
                view_key: view_key.clone(),
                list,
                expanded: HashSet::new(),
                first: None,
                entries: Rc::new(Vec::new()),
                host_unreachable: None,
                assistant_name: "Assistant".into(),
                agent_descriptions: Rc::new(BTreeMap::new()),
                on_action: None,
                on_reach_top: None,
                active_selection: Rc::new(RefCell::new(None)),
                active_selection_actions_bounds: Rc::new(RefCell::new(None)),
                open_comments: None,
                highlighted: None,
                highlight_gen: 0,
                highlight_clear_task: None,
                last_external_jump_gen: 0,
                scrolled_up: false,
                last_auto_reach_top_key: None,
            }
        });
        let list_state = ui.read(cx).list.clone();
        let entries = Rc::new(fold::entries(&self.rows));
        let first = entries.first().map(|entry| entry.id().clone());
        let previous_entries = ui.read(cx).entries.clone();
        let sync = plan_list_sync(&previous_entries, &entries);
        let mut boundary_rename: Option<(SharedString, SharedString)> = None;
        match sync {
            ListSync::Unchanged => {}
            ListSync::RemeasureRange(range) => {
                list_state.remeasure_items(range);
            }
            ListSync::PrependAbove {
                above,
                boundary_merged,
            } => {
                // Insert prepended rows at `0..0` so GPUI shifts `scroll_anchor.item_ix` by
                // `above` instead of resetting it to 0, then remeasure only the boundary entry.
                list_state.splice(0..0, above);
                list_state.remeasure_items(above..above + 1);
                if boundary_merged
                    && let (Some(prev), Some(next)) = (previous_entries.first(), entries.get(above))
                {
                    boundary_rename = Some((prev.id().clone(), next.id().clone()));
                }
            }
            ListSync::AppendTail { held, delta } => {
                // Splice new tail entries at `held..held` so a scrolled-up `scroll_anchor` stays
                // untouched, while remeasuring `held - 1..held` for settled or streaming tail rows.
                list_state.splice(held..held, delta);
                if held > 0 {
                    list_state.remeasure_items(held - 1..held);
                }
            }
            ListSync::Reset => {
                list_state.reset(entries.len());
            }
        }
        let host = self.host_unreachable;
        let assistant_name = self.assistant_name;
        let agent_descriptions = self.agent_descriptions;
        let on_action = self.on_action;
        let on_reach_top = self.on_reach_top;
        let jump_to = self.jump_to;
        ui.update(cx, |ui, cx| {
            ui.view_key = view_key;
            ui.first = first;
            ui.entries = entries;
            if let Some((old_id, new_id)) = boundary_rename
                && ui.expanded.remove(&old_id)
            {
                ui.expanded.insert(new_id);
            }
            ui.host_unreachable = host;
            ui.assistant_name = assistant_name;
            ui.agent_descriptions = agent_descriptions;
            ui.on_action = on_action;
            ui.on_reach_top = on_reach_top;
            if let Some((gen_id, target_id)) = jump_to
                && gen_id != ui.last_external_jump_gen
            {
                ui.last_external_jump_gen = gen_id;
                ui.scroll_to_row(target_id.as_ref(), cx);
            }
        });
        div()
            .debug_selector(|| "transcript-list".to_owned())
            .size_full()
            .child(ui)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ListSync {
    Unchanged,
    Reset,
    RemeasureRange(std::ops::Range<usize>),
    PrependAbove { above: usize, boundary_merged: bool },
    AppendTail { held: usize, delta: usize },
}

fn schedule_underfilled_reach_top(ui: &Entity<TranscriptUi>, window: &mut Window, cx: &mut App) {
    let should_trigger = ui.update(cx, |ui, _| {
        if ui.entries.is_empty() {
            ui.last_auto_reach_top_key = None;
            return false;
        }
        if ui.on_reach_top.is_none() {
            return false;
        }
        let viewport_h = f32::from(ui.list.viewport_bounds().size.height);
        let max_scroll = f32::from(ui.list.max_offset_for_scrollbar().y);
        if viewport_h <= 0.0 || max_scroll > 0.0 {
            return false;
        }
        let key = (ui.first.clone(), ui.entries.len());
        if ui.last_auto_reach_top_key.as_ref() == Some(&key) {
            return false;
        }
        ui.last_auto_reach_top_key = Some(key);
        true
    });
    if !should_trigger {
        return;
    }
    let ui_weak = ui.downgrade();
    window.on_next_frame(move |window, cx| {
        let reach_top = ui_weak
            .update(cx, |ui, _| {
                if ui.entries.is_empty() {
                    return None;
                }
                let viewport_h = f32::from(ui.list.viewport_bounds().size.height);
                let max_scroll = f32::from(ui.list.max_offset_for_scrollbar().y);
                if viewport_h > 0.0 && max_scroll <= 0.0 {
                    ui.on_reach_top.clone()
                } else {
                    None
                }
            })
            .ok()
            .flatten();
        if let Some(reach_top) = reach_top {
            reach_top(window, cx);
        }
    });
}

fn entry_continues_first(entry: &Entry, prev_first: &Entry) -> bool {
    if entry.id() == prev_first.id() {
        return true;
    }
    let (Entry::Fold(next_fold), Entry::Fold(prev_fold)) = (entry, prev_first) else {
        return false;
    };
    let Some(first_prev_step) = prev_fold.steps.first() else {
        return false;
    };
    next_fold.steps.len() > prev_fold.steps.len()
        && next_fold
            .steps
            .iter()
            .any(|step| step.id() == first_prev_step.id())
}

fn plan_list_sync(previous: &[Entry], next: &[Entry]) -> ListSync {
    if previous == next {
        return ListSync::Unchanged;
    }
    let held = previous.len();
    if held == 0 || next.is_empty() {
        return ListSync::Reset;
    }
    if held == next.len() {
        let mut first = None;
        let mut last = 0;
        for (ix, (prev, curr)) in previous.iter().zip(next.iter()).enumerate() {
            if prev != curr {
                if first.is_none() {
                    first = Some(ix);
                }
                last = ix;
            }
        }
        return match first {
            Some(first) => ListSync::RemeasureRange(first..last + 1),
            None => ListSync::Unchanged,
        };
    }
    if next.len() > held
        && let Some(prev_first) = previous.first()
    {
        if let Some(above) = next
            .iter()
            .position(|entry| entry_continues_first(entry, prev_first))
            .filter(|above| {
                *above > 0
                    && above + held == next.len()
                    && (held == 1 || next[above + 1].id() == previous[1].id())
            })
        {
            let boundary_merged = next[above].id() != prev_first.id();
            return ListSync::PrependAbove {
                above,
                boundary_merged,
            };
        }
        if next[0].id() == prev_first.id() {
            return ListSync::AppendTail {
                held,
                delta: next.len() - held,
            };
        }
    }
    ListSync::Reset
}

/// A fold's header, and under it its steps once it is open.
fn render_fold(
    fold: &Fold,
    ix: usize,
    window: &mut Window,
    ui: &Entity<TranscriptUi>,
    assistant_name: &SharedString,
    p: Palette,
    cx: &mut App,
) -> AnyElement {
    let open = ui.read(cx).expanded.contains(&fold.id);
    let header = cards::fold_header(&fold.id, fold, open, toggle_at(ui, fold.id.clone(), ix), p);
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(header)
        .when(open, |column| {
            column.children(
                fold.steps
                    .iter()
                    .map(|row| render_fold_step(row, ix, window, ui, assistant_name, p, cx)),
            )
        })
        .into_any_element()
}

/// One step of an open fold, opened by its own header: thinking text, a tool step, or a file change.
fn render_fold_step(
    row: &TranscriptRow,
    ix: usize,
    window: &mut Window,
    ui: &Entity<TranscriptUi>,
    assistant_name: &SharedString,
    p: Palette,
    cx: &mut App,
) -> AnyElement {
    let open = ui.read(cx).expanded.contains(row.id());
    let toggle = toggle_at(ui, row.id().clone(), ix);
    match row {
        TranscriptRow::Thinking {
            id,
            text,
            streaming,
        } => cards::thinking(id, text, *streaming, open, toggle, p),
        TranscriptRow::Step { id, step } => with_body(
            cards::step_header(id, step, open, toggle, p),
            open.then(|| cards::step_body(id, step, p)),
        ),
        TranscriptRow::Diff {
            id,
            diff,
            truncated,
        } => {
            let header = StepRow {
                title: "Changed".into(),
                detail: diff.file().path.clone(),
                state: StepState::Done,
                output: None,
                truncated: false,
            };
            with_body(
                cards::step_header(id, &header, open, toggle, p),
                open.then(|| cards::diff(id, diff, *truncated, p)),
            )
        }
        other => {
            let empty_descriptions = Rc::new(BTreeMap::new());
            render_row(
                other,
                ix,
                window,
                cx,
                ui,
                None,
                assistant_name,
                &empty_descriptions,
                None,
                None,
                p,
            )
        }
    }
}

/// A header, with its body under it when it is open.
fn with_body(header: AnyElement, body: Option<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(header)
        .when_some(body, |column, body| column.child(body))
        .into_any_element()
}

/// Opens or closes the row or fold `id`, and measures the entry at `ix` again.
fn toggle_at(ui: &Entity<TranscriptUi>, id: SharedString, ix: usize) -> ThinkingToggle {
    let ui = ui.clone();
    let toggle: ThinkingToggle = Rc::new(move |window, cx| {
        ui.update(cx, |ui, _| {
            if !ui.expanded.remove(&id) {
                ui.expanded.insert(id.clone());
            }
            ui.list.remeasure_items(ix..ix + 1);
        });
        window.refresh();
    });
    toggle
}

fn descriptions_fingerprint(descriptions: &BTreeMap<String, SharedString>) -> u64 {
    if descriptions.is_empty() {
        return 0;
    }
    let mut hasher = DefaultHasher::new();
    descriptions.len().hash(&mut hasher);
    for (k, v) in descriptions {
        k.hash(&mut hasher);
        v.as_ref().hash(&mut hasher);
    }
    hasher.finish()
}

#[expect(
    clippy::too_many_arguments,
    reason = "maps one TranscriptRow to its rendered element using TranscriptUi state"
)]
fn render_row(
    row: &TranscriptRow,
    ix: usize,
    window: &mut Window,
    cx: &mut App,
    ui: &Entity<TranscriptUi>,
    host: Option<&SharedString>,
    assistant_name: &SharedString,
    agent_descriptions: &Rc<BTreeMap<String, SharedString>>,
    on_action: Option<TranscriptActionHandler>,
    highlight: Option<AnyElement>,
    p: Palette,
) -> AnyElement {
    let expanded = ui.read(cx).expanded.contains(row.id());
    match row {
        TranscriptRow::UserMessage {
            id,
            text,
            reply_to,
            annotations,
            attachments,
        } => {
            let (view_key, active_selection, actions_bounds, active_comment_bounds) = {
                let ui_ref = ui.read(cx);
                let bounds = ui_ref
                    .open_comments
                    .as_ref()
                    .filter(|open| open.message_id == *id)
                    .map(|open| open.trigger_bounds.clone())
                    .unwrap_or_else(|| Rc::new(Cell::new(None)));
                (
                    ui_ref.view_key.clone(),
                    ui_ref.active_selection.clone(),
                    ui_ref.active_selection_actions_bounds.clone(),
                    bounds,
                )
            };
            let file_click: Option<FileClickHandler> = on_action.clone().map(|handler| {
                Rc::new(
                    move |path: String, line: Option<u32>, window: &mut Window, cx: &mut App| {
                        handler(
                            TranscriptAction::OpenFile {
                                path: path.into(),
                                line,
                            },
                            window,
                            cx,
                        );
                    },
                ) as FileClickHandler
            });
            let selectable = (!text.is_empty()).then(|| {
                let desc_fp = descriptions_fingerprint(agent_descriptions);
                let parser = UserTokenParser {
                    msg_id: id.as_ref(),
                    descriptions: Some(agent_descriptions.as_ref()),
                };
                let state_id =
                    ElementId::Name(SharedString::from(format!("{view_key}-user-msg:{id}")));
                let selector = format!("transcript-message-text-{id}");
                let ui_weak = ui.downgrade();
                let on_selection_change: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                    let _ = ui_weak.update(cx, |_, cx| cx.notify());
                });
                let entity = window.use_keyed_state(state_id.clone(), cx, |_, cx| {
                    SelectableMessage::new(
                        SelectableMessageConfig {
                            id: state_id,
                            selector,
                            message_id: id.to_string(),
                            speaker_name: "You".to_owned(),
                            content_fingerprint: desc_fp,
                            tone: MessageBubbleTone::Bot,
                            body_token: TYPE_CHAT,
                            fill_width: false,
                            link_feedback_prefix: "transcript-link-feedback-".to_owned(),
                            active_selection: active_selection.clone(),
                            on_selection_change,
                            on_shape: None,
                        },
                        text.as_ref(),
                        ParseMode::PlainWithPills,
                        &parser,
                        None,
                        cx,
                    )
                });
                entity.update(cx, |msg, cx| {
                    msg.set_content_if_changed(
                        text.as_ref(),
                        id.as_ref(),
                        "You",
                        desc_fp,
                        MessageBubbleTone::Bot,
                        ParseMode::PlainWithPills,
                        &parser,
                        None,
                        cx,
                    );
                    msg.set_on_file_click(file_click);
                });
                entity
            });
            let attachment_chips = (!attachments.is_empty()).then(|| {
                cards::attachment_chips(&view_key, id, attachments, on_action.clone(), window, cx)
            });
            let reply_handler = on_action.clone();
            let jump_ui = ui.downgrade();
            let comments_ui = ui.downgrade();
            let comments_msg_id = id.clone();
            let comments_data = Rc::new(annotations.clone());
            cards::user_message_bubble(
                id,
                text,
                reply_to.as_ref(),
                annotations,
                attachment_chips,
                active_comment_bounds,
                move |trigger_bounds, window, cx| {
                    let _ = comments_ui.update(cx, |ui, cx| {
                        let same_open = ui
                            .open_comments
                            .as_ref()
                            .is_some_and(|open| open.message_id == comments_msg_id);
                        if same_open {
                            ui.open_comments = None;
                        } else {
                            let focus_handle = cx.focus_handle();
                            window.focus(&focus_handle, cx);
                            ui.open_comments = Some(OpenCommentsState {
                                message_id: comments_msg_id.clone(),
                                annotations: comments_data.clone(),
                                trigger_bounds,
                                collapsed_groups: HashSet::new(),
                                focus_handle,
                            });
                        }
                        cx.notify();
                    });
                },
                highlight,
                selectable,
                &active_selection,
                &actions_bounds,
                move |excerpt, is_excerpt, window, cx| {
                    if let Some(handler) = &reply_handler {
                        handler(
                            TranscriptAction::Reply {
                                message_id: excerpt.message_id.into(),
                                speaker: excerpt.speaker.into(),
                                text: excerpt.text.into(),
                                is_excerpt,
                            },
                            window,
                            cx,
                        );
                    }
                },
                move |target_id, _window, cx| {
                    let _ = jump_ui.update(cx, |ui, cx| ui.scroll_to_row(target_id.as_ref(), cx));
                },
                p,
                cx,
            )
        }
        TranscriptRow::Prose { id, text } => {
            let (view_key, active_selection, actions_bounds) = {
                let ui_ref = ui.read(cx);
                (
                    ui_ref.view_key.clone(),
                    ui_ref.active_selection.clone(),
                    ui_ref.active_selection_actions_bounds.clone(),
                )
            };
            let file_click: Option<FileClickHandler> = on_action.clone().map(|handler| {
                Rc::new(
                    move |path: String, line: Option<u32>, window: &mut Window, cx: &mut App| {
                        handler(
                            TranscriptAction::OpenFile {
                                path: path.into(),
                                line,
                            },
                            window,
                            cx,
                        );
                    },
                ) as FileClickHandler
            });
            let selectable = (!text.is_empty()).then(|| {
                let desc_fp = descriptions_fingerprint(agent_descriptions);
                let parser = ProseMentionParser {
                    msg_id: id.as_ref(),
                    descriptions: Some(agent_descriptions.as_ref()),
                };
                let state_id =
                    ElementId::Name(SharedString::from(format!("{view_key}-prose-msg:{id}")));
                let selector = format!("transcript-message-text-{id}");
                let ui_weak = ui.downgrade();
                let on_selection_change: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                    let _ = ui_weak.update(cx, |_, cx| cx.notify());
                });
                #[cfg(test)]
                let on_parse: Option<fn()> = Some(markdown::note_parse);
                #[cfg(not(test))]
                let on_parse: Option<fn()> = None;
                let entity = window.use_keyed_state(state_id.clone(), cx, |_, cx| {
                    SelectableMessage::new(
                        SelectableMessageConfig {
                            id: state_id,
                            selector,
                            message_id: id.to_string(),
                            speaker_name: assistant_name.to_string(),
                            content_fingerprint: desc_fp,
                            tone: MessageBubbleTone::Bot,
                            body_token: TYPE_CHAT,
                            fill_width: true,
                            link_feedback_prefix: "transcript-link-feedback-".to_owned(),
                            active_selection: active_selection.clone(),
                            on_selection_change,
                            on_shape: None,
                        },
                        text.as_ref(),
                        ParseMode::Markdown,
                        &parser,
                        on_parse,
                        cx,
                    )
                });
                entity.update(cx, |msg, cx| {
                    msg.set_content_if_changed(
                        text.as_ref(),
                        id.as_ref(),
                        assistant_name.as_ref(),
                        desc_fp,
                        MessageBubbleTone::Bot,
                        ParseMode::Markdown,
                        &parser,
                        on_parse,
                        cx,
                    );
                    msg.set_on_file_click(file_click);
                });
                entity
            });
            let reply_handler = on_action.clone();
            cards::prose_bubble(
                id,
                text,
                assistant_name,
                highlight,
                selectable,
                &active_selection,
                &actions_bounds,
                move |excerpt, is_excerpt, window, cx| {
                    if let Some(handler) = &reply_handler {
                        handler(
                            TranscriptAction::Reply {
                                message_id: excerpt.message_id.into(),
                                speaker: excerpt.speaker.into(),
                                text: excerpt.text.into(),
                                is_excerpt,
                            },
                            window,
                            cx,
                        );
                    }
                },
                cx,
            )
        }
        other => {
            let body = match other {
                TranscriptRow::Thinking {
                    id,
                    text,
                    streaming,
                } => {
                    let toggle: ThinkingToggle = {
                        let (ui, id) = (ui.clone(), id.clone());
                        Rc::new(move |window, cx| {
                            ui.update(cx, |ui, _| {
                                if !ui.expanded.remove(&id) {
                                    ui.expanded.insert(id.clone());
                                }
                                ui.list.remeasure_items(ix..ix + 1);
                            });
                            window.refresh();
                        })
                    };
                    cards::thinking(id, text, *streaming, expanded, toggle, p)
                }
                TranscriptRow::Step { step, .. } => cards::step(step, p),
                TranscriptRow::Plan { id, plan } => cards::plan(id, plan),
                TranscriptRow::TaskList { id, list, previous } => {
                    TaskList::new(format!("{id}-task-list"), list.clone())
                        .with_previous(previous.clone())
                        .presentation(TaskListPresentation::Inline)
                        .into_any_element()
                }
                TranscriptRow::Diff {
                    id,
                    diff,
                    truncated,
                } => cards::diff(id, diff, *truncated, p),
                TranscriptRow::Approval { id, approval } => {
                    approval::approval_card(id, approval, host, on_action, p)
                }
                TranscriptRow::Secret { id, secret } => {
                    secret::secret_card(id, secret, host.is_some(), on_action)
                }
                TranscriptRow::Question { id, question } => {
                    let view_key = ui.read(cx).view_key.clone();
                    question::question_card(&view_key, id, question, host, on_action, window, cx)
                }
                TranscriptRow::Notice { level, text, .. } => cards::notice(*level, text, p),
                TranscriptRow::Turn { state, usage, .. } => {
                    cards::turn_footer(*state, usage.as_ref(), p)
                }
                TranscriptRow::UserMessage { .. } | TranscriptRow::Prose { .. } => unreachable!(),
            };
            match highlight {
                Some(overlay) => div()
                    .relative()
                    .rounded(px(RADIUS_LG))
                    .child(body)
                    .child(overlay)
                    .into_any_element(),
                None => body,
            }
        }
    }
}
