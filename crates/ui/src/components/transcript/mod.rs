//! A chat session's transcript: the rows of its items drawn in timeline order, with the cards of X-CH-02 (approval),
//! X-CH-05 (plan) and D-AG-03 (conversation). The owner maps the session's items to [`TranscriptRow`]s.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, ElementId, Entity, FollowMode, KeyDownEvent, ListAlignment,
    ListState, MouseButton, Pixels, Render, SharedString, WeakEntity, Window, div, list, px,
};

use crate::components::diff_view::DiffModel;
use crate::components::plan_view::Plan;
use crate::components::secret_request_card::{SecretAction, SecretFocus, SecretState};
use crate::theme::ActiveTheme;
use crate::tokens::{
    LAYOUT_CONVERSATION_READING, Palette, SPACE_1, SPACE_3, SPACE_4, SPACE_12, TYPE_CHAT,
};

use cards::{ThinkingToggle, UserTokenParser};
use fold::{Entry, Fold};

pub mod approval;
pub mod cards;
mod fold;
mod markdown;
pub mod secret;
pub mod selectable;
#[cfg(test)]
mod tests;

pub use selectable::{
    BubbleColors, DocShaped, MdBlock, MdInline, MdListItem, MdStyle, MdTable, MessageBubbleTone,
    NoPills, ParseMode, ParseMode as DocParseMode, ParsedMarkdown, PillParser, QuoteBannerProps,
    SelectableMessage, SelectableMessageConfig, SelectionExcerpt, TableAlign,
    attach_actions_bounds_probe, bubble_colors, clamp_preview, decode_file_url,
    message_copy_reply_actions, parse_markdown, parse_plain_with_pills, quote_banner_view,
    quoted_markdown_block, selection_pill_overlay,
};

/// One row of a transcript, as the view draws it.
#[derive(Clone, Debug)]
pub enum TranscriptRow {
    UserMessage {
        id: SharedString,
        text: SharedString,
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

impl TranscriptRow {
    pub fn id(&self) -> &SharedString {
        match self {
            Self::UserMessage { id, .. }
            | Self::Prose { id, .. }
            | Self::Thinking { id, .. }
            | Self::Step { id, .. }
            | Self::Plan { id, .. }
            | Self::Diff { id, .. }
            | Self::Approval { id, .. }
            | Self::Secret { id, .. }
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
}

pub type TranscriptActionHandler = Rc<dyn Fn(TranscriptAction, &mut Window, &mut App)>;

/// Called when the list is scrolled to its first row, so the owner can load the older ones.
pub type ReachTopHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Rows drawn beyond the viewport, so a short scroll does not wait for them.
const OVERDRAW: f32 = SPACE_12;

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
    on_action: Option<TranscriptActionHandler>,
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    active_selection_actions_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl Render for TranscriptUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p: Palette = cx.theme().palette;
        let ui = cx.entity();
        let entries = self.entries.clone();
        let host = self.host_unreachable.clone();
        let assistant_name = self.assistant_name.clone();
        let on_action = self.on_action.clone();
        let list_state = self.list.clone();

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

        div()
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
                if event.keystroke.key == "escape"
                    && !mods.control
                    && !mods.alt
                    && !mods.platform
                    && let Some(msg) = active_for_escape
                        .borrow()
                        .as_ref()
                        .and_then(|weak| weak.upgrade())
                    && msg.read(cx).selected_text().is_some()
                {
                    msg.update(cx, |msg, cx| msg.clear_selection(cx));
                    cx.stop_propagation();
                }
            })
            .child(
                list(list_state, move |ix, window, cx| {
                    let entry = &entries[ix];
                    let key = entry.id().clone();
                    let body = match entry {
                        Entry::Row(row) => render_row(
                            row,
                            ix,
                            window,
                            cx,
                            &ui,
                            host.as_ref(),
                            &assistant_name,
                            on_action.clone(),
                            p,
                        ),
                        Entry::Fold(fold) => {
                            render_fold(fold, ix, window, &ui, &assistant_name, p, cx)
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
            .when_some(pill, |root, pill| root.child(pill))
    }
}

/// Draws a chat session's transcript. Rows are bottom-aligned and the list follows the newest one while the agent
/// writes; scrolling up releases it, and scrolling back to the end resumes it (ConversationMessageList.md).
#[derive(IntoElement)]
pub struct TranscriptView {
    id: ElementId,
    rows: Rc<Vec<TranscriptRow>>,
    host_unreachable: Option<SharedString>,
    assistant_name: SharedString,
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
            on_action: None,
            on_reach_top: None,
        }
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
        let ui = window.use_keyed_state(self.id.clone(), cx, |_, _| {
            let list = ListState::new(0, ListAlignment::Bottom, px(OVERDRAW));
            list.set_follow_mode(FollowMode::Tail);
            TranscriptUi {
                view_key: view_key.clone(),
                list,
                expanded: HashSet::new(),
                first: None,
                entries: Rc::new(Vec::new()),
                host_unreachable: None,
                assistant_name: "Assistant".into(),
                on_action: None,
                active_selection: Rc::new(RefCell::new(None)),
                active_selection_actions_bounds: Rc::new(RefCell::new(None)),
            }
        });
        let list_state = ui.read(cx).list.clone();
        let entries = Rc::new(fold::entries(&self.rows));
        let first = entries.first().map(|entry| entry.id().clone());
        let previous_first = ui.read(cx).first.clone();
        let held = list_state.item_count();
        // Rows that arrived are measured by the list; rows that changed in place are measured again, and the scroll holds.
        // Rows added above the first one (an older page) are spliced in so the rows in view stay where they are.
        let added_above = previous_first
            .as_ref()
            .filter(|_| held > 0 && entries.len() > held)
            .and_then(|previous| entries.iter().position(|entry| entry.id() == previous))
            .filter(|above| *above > 0 && above + held == entries.len());
        if held == entries.len() {
            list_state.remeasure();
        } else if let Some(above) = added_above {
            list_state.splice(0..0, above);
            list_state.remeasure();
        } else {
            list_state.reset(entries.len());
        }
        let host = self.host_unreachable;
        let assistant_name = self.assistant_name;
        let on_action = self.on_action;
        ui.update(cx, |ui, _| {
            ui.view_key = view_key;
            ui.first = first;
            ui.entries = entries;
            ui.host_unreachable = host;
            ui.assistant_name = assistant_name;
            ui.on_action = on_action;
        });
        if let Some(reach_top) = self.on_reach_top.clone() {
            list_state.set_scroll_handler(move |event, window, cx| {
                if event.visible_range.start == 0 {
                    reach_top(window, cx);
                }
            });
        }
        div()
            .debug_selector(|| "transcript-list".to_owned())
            .size_full()
            .child(ui)
    }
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
        other => render_row(other, ix, window, cx, ui, None, assistant_name, None, p),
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
    on_action: Option<TranscriptActionHandler>,
    p: Palette,
) -> AnyElement {
    let expanded = ui.read(cx).expanded.contains(row.id());
    match row {
        TranscriptRow::UserMessage { id, text } => {
            let (view_key, active_selection, actions_bounds) = {
                let ui_ref = ui.read(cx);
                (
                    ui_ref.view_key.clone(),
                    ui_ref.active_selection.clone(),
                    ui_ref.active_selection_actions_bounds.clone(),
                )
            };
            let selectable = (!text.is_empty()).then(|| {
                let parser = UserTokenParser {
                    msg_id: id.as_ref(),
                };
                let state_id =
                    ElementId::Name(SharedString::from(format!("{view_key}-user-msg:{ix}:{id}")));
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
                            content_fingerprint: 0,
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
                        0,
                        MessageBubbleTone::Bot,
                        ParseMode::PlainWithPills,
                        &parser,
                        None,
                        cx,
                    );
                });
                entity
            });
            let reply_handler = on_action.clone();
            cards::user_message_bubble(
                id,
                text,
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
            let selectable = (!text.is_empty()).then(|| {
                let state_id = ElementId::Name(SharedString::from(format!(
                    "{view_key}-prose-msg:{ix}:{id}"
                )));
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
                            content_fingerprint: 0,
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
                        &NoPills,
                        on_parse,
                        cx,
                    )
                });
                entity.update(cx, |msg, cx| {
                    msg.set_content_if_changed(
                        text.as_ref(),
                        id.as_ref(),
                        assistant_name.as_ref(),
                        0,
                        MessageBubbleTone::Bot,
                        ParseMode::Markdown,
                        &NoPills,
                        on_parse,
                        cx,
                    );
                });
                entity
            });
            let reply_handler = on_action.clone();
            cards::prose_bubble(
                id,
                text,
                assistant_name,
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
        TranscriptRow::Notice { level, text, .. } => cards::notice(*level, text, p),
        TranscriptRow::Turn { state, usage, .. } => cards::turn_footer(*state, usage.as_ref(), p),
    }
}
