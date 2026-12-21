//! The composer: the box where the user writes to an agent (Composer.md, agreements A29,
//! A32 and A33). It is the approved session body: attachment chips, the text area, and a
//! bottom row with attach, access, the model picker, the microphone and the primary button,
//! which sends, queues or stops. The rules are in [`policy`]; the owner receives what the user
//! asked for as [`ComposerEvent`]s.

pub mod policy;

mod chrome;

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, ClipboardEntry, Context, Entity, EventEmitter, FocusHandle, Image,
    ImageSource, SharedString, Subscription, Task, Window, actions,
};

use crate::components::agent_icon::AgentKind;
use crate::components::menu::MenuView;
use crate::components::model_picker::{
    AgentOption, Choice, ModelPicker, ModelPickerAction, ModelPickerEvent, PickerState,
};
use crate::components::popover::TriggerBounds;
use crate::components::text_editing::text_area::{TextArea, TextAreaEvent, TextAreaKey};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::icon::IconName;
use crate::key_table::{self, KeyGroup};
use crate::tokens::{SIZE_COMPOSER_MAX_HEIGHT, SIZE_COMPOSER_MIN_HEIGHT};

pub use self::chrome::attachment_chip_face;
pub use self::policy::{
    ElementAnnotation, ElementBounds, ElementPreview, MentionCharacter, MentionChip, MentionItem,
    MentionKind, compose_user_display_with_annotations, serialize_element_annotations,
};
use self::policy::{
    EnterAction, EscapeAction, PrimaryAction, SentHistory, Situation, compose_inline_draft,
    compose_prompt_with_annotations, composer_query_at, enter_action, escape_action,
    primary_action,
};

actions!(composer, [OpenModelPicker]);

pub(crate) const KEY_CONTEXT: &str = "Composer";
const PLACEHOLDER: &str = "Ask anything, @ to mention agents, files, or sessions, / for commands";
/// The caption under the text while the agent runs and takes messages live (decision 0263).
pub const LIVE_INPUT_HINT: &str = "The agent gets your message now and keeps working.";
const MENTION_ARIA_LABEL: &str = "Mention agents, files, or sessions";
const MENTION_LOADING_LABEL: &str = "Searching workspace files, agents, and sessions…";
const MENTION_EMPTY_LABEL: &str = "No matching agents, files, or sessions";
const HINT_DURATION: Duration = Duration::from_secs(3);

/// Builds the control shown after the access chip in the bottom row, on each render.
pub type LeadingControl = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Binds the composer's keys and those of the parts it holds; apps call this once at startup.
pub fn bind_keys(cx: &mut App) {
    crate::components::text_editing::text_area::bind_keys(cx);
    crate::components::model_picker::bind_keys(cx);
    crate::components::text_field::bind_keys(cx);
    key_table::bind_group(cx, KeyGroup::Composer);
}

/// An access mode the agent offers, with its icon; the chip shows the selected one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessMode {
    pub name: SharedString,
    pub icon: IconName,
    /// The mode lifts the agent's permission prompts: the chip carries a warning glyph while it is selected.
    pub bypass: bool,
}

/// A file or image attached to the next message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub id: u64,
    pub name: SharedString,
}

/// Optional visual thumbnail and metadata shown on a pending attachment chip.
#[derive(Clone)]
pub struct AttachmentPreview {
    image: Option<Arc<Image>>,
    pub width: u32,
    pub height: u32,
    pub detail: Option<SharedString>,
}

impl AttachmentPreview {
    /// Creates an image attachment preview from a GPUI image and its pixel dimensions.
    pub fn image(image: Arc<Image>, width: u32, height: u32, detail: Option<SharedString>) -> Self {
        Self {
            image: Some(image),
            width,
            height,
            detail,
        }
    }

    /// Creates a non-image file attachment preview carrying optional metadata such as file size.
    pub fn file(detail: Option<SharedString>) -> Self {
        Self {
            image: None,
            width: 0,
            height: 0,
            detail,
        }
    }

    /// Returns a cloneable [`ImageSource`] when this attachment has an image thumbnail.
    pub fn image_source(&self) -> Option<ImageSource> {
        self.image
            .as_ref()
            .map(|image| ImageSource::from(Arc::clone(image)))
    }
}

impl std::fmt::Debug for AttachmentPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentPreview")
            .field("has_image", &self.image.is_some())
            .field("width", &self.width)
            .field("height", &self.height)
            .field("detail", &self.detail)
            .finish()
    }
}

impl PartialEq for AttachmentPreview {
    fn eq(&self, other: &Self) -> bool {
        let same_image = match (&self.image, &other.image) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.bytes() == b.bytes(),
            (None, None) => true,
            _ => false,
        };
        same_image
            && self.width == other.width
            && self.height == other.height
            && self.detail == other.detail
    }
}

impl Eq for AttachmentPreview {}

/// What the composer reports to its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerEvent {
    /// The user sent the text. The draft stays until the owner clears it, once it is accepted.
    Send(String),
    /// The user queued the text behind the running turn. The draft stays until the owner clears it.
    Queue(String),
    /// The user stopped the running turn.
    Stop,
    /// The draft text changed (save it per session).
    DraftChanged,
    AccessChanged(usize),
    ModelChanged(Choice),
    AttachFiles,
    PasteFromClipboard,
    Dictate,
    RemoveAttachment(u64),
    /// The user asked to send the failed message again.
    RetrySend,
    /// The user pressed the action beside the send error, set with `set_error_action`.
    ErrorAction,
    /// The user pressed "Sign in" on a signed-out composer.
    SignIn,
    /// The user pressed "Resume" on the composer of an ended session.
    Resume,
    /// The user pressed "Open Marketplace" in a picker with no agent installed.
    OpenMarketplace,
    /// The user asked for an agent's models to be read again.
    RefreshModels(AgentKind),
    /// The model picker opened on an agent, whose models its owner asks for when the listing runs on demand.
    ListingOpened(AgentKind),
    /// Files dropped on the composer.
    DroppedFiles(Vec<PathBuf>),
    /// Active `@` mention query changed (`Some(query)` while open, `None` when closed).
    MentionQuery(Option<String>),
    /// A typed mention chip (agent, file, or session) was inserted from the `@` menu.
    MentionInserted(MentionChip),
    /// A typed mention chip was removed from the composer.
    MentionRemoved(u64),
    /// An attached browser element annotation's comment was edited.
    UpdateElementAnnotation {
        id: u64,
        comment: SharedString,
    },
    /// An attached browser element annotation was removed from the composer.
    RemoveElementAnnotation(u64),
}

/// The session composer. The owner keeps the session state and tells the composer about it
/// through the setters; the composer keeps what it shows of its own: the draft, the sent
/// history and the escape hint.
pub struct Composer {
    text: Entity<TextArea>,
    picker: Entity<ModelPicker>,
    attachments: Vec<Attachment>,
    attachment_previews: HashMap<u64, AttachmentPreview>,
    annotations: Vec<ElementAnnotation>,
    next_annotation_id: u64,
    editing_annotation: Option<(u64, Entity<TextField>, Subscription)>,
    access: Vec<AccessMode>,
    access_index: usize,
    /// A caption after the access chip, such as a mode waiting for the next resume.
    access_note: Option<SharedString>,
    /// Each access mode's secondary text by index, `None` for none; see `set_access_details`.
    access_details: Vec<Option<SharedString>>,
    /// Each access mode's tag by index, `None` for none; see `set_access_tags`.
    access_tags: Vec<Option<SharedString>>,
    agent_name: SharedString,
    voice: bool,
    /// Whether the attach button, its menu and dropped files are offered.
    attach_offered: bool,
    /// Whether the model picker chip is offered.
    model_picker_offered: bool,
    /// A caption before the model chip, such as options waiting for the next resume.
    model_note: Option<SharedString>,
    /// Whether a message sent while the agent runs queues behind its turn.
    queueing_offered: bool,
    /// Whether a message sent while the agent runs reaches it at once without stopping it (decision 0263): Send keeps
    /// its look and a caption says so.
    live_input: bool,
    /// The text takes the keyboard on the next frame; see [`Self::request_focus`].
    focus_requested: bool,
    /// Whether typing `/` triggers slash command autocomplete in the mention menu.
    slash_commands_offered: bool,
    primary_focus: FocusHandle,
    access_focus: FocusHandle,
    agent_busy: bool,
    host_confirmed: bool,
    disabled_reason: Option<SharedString>,
    /// The disabled composer offers "Sign in" beside its reason.
    sign_in: bool,
    /// The disabled composer offers "Resume" beside its reason.
    resume: bool,
    error: Option<SharedString>,
    /// The action beside the send error's Retry, such as opening the setting behind it; see `set_error_action`.
    error_action: Option<SharedString>,
    enter_inserts_newline: bool,
    /// Send works with a blank draft (the start page creates a workspace with no prompt).
    sends_empty: bool,
    /// A placement card sits on the top edge: the composer spans the card's column, keeping its rounded corners.
    joined_top: bool,
    /// A control shown after the access chip (the start page's Chat / Terminal switch).
    leading: Option<LeadingControl>,
    /// Why sending is not possible yet: Send and Enter stay off and the draft stays put.
    send_unavailable: Option<SharedString>,
    /// Why voice input is not possible yet: the microphone stays disabled with this reason.
    voice_unavailable: Option<SharedString>,
    hint_shown: bool,
    /// Keeps the escape hint's timer alive; clearing the hint drops it and cancels the timer.
    _hint_timer: Option<Task<()>>,
    history: SentHistory,
    access_trigger: TriggerBounds,
    access_menu: Option<(Entity<MenuView>, Subscription)>,
    attach_trigger: TriggerBounds,
    attach_menu: Option<(Entity<MenuView>, Subscription)>,
    mention_trigger: TriggerBounds,
    mention_chips: Vec<MentionChip>,
    next_mention_id: u64,
    mention_suggestions: Vec<MentionItem>,
    mention_active: usize,
    mention_query: Option<(Range<usize>, String)>,
    mention_dismissed: Option<(Range<usize>, String)>,
    mention_loading: bool,
    mention_aria_label: SharedString,
    mention_loading_label: SharedString,
    mention_empty_label: SharedString,
    /// Counts query changes of the open mention menu so stale async searches are dropped.
    mention_query_id: u64,
    _subscriptions: Vec<Subscription>,
    /// The picker's events, kept apart because the owner can rebuild the picker.
    _picker_events: Vec<Subscription>,
}

impl std::fmt::Debug for Composer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Composer")
            .field("agent_busy", &self.agent_busy)
            .field("host_confirmed", &self.host_confirmed)
            .field("disabled_reason", &self.disabled_reason)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(picker: PickerState, access: Vec<AccessMode>, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            TextArea::new(cx)
                .id("composer-text")
                .placeholder(PLACEHOLDER)
                .label("Message to Claude")
                .heights(SIZE_COMPOSER_MIN_HEIGHT, SIZE_COMPOSER_MAX_HEIGHT)
                .highlight_mentions(true)
                .markdown_formatting(true)
        });
        let picker = cx.new(|cx| ModelPicker::new(picker, cx));
        let text_events = cx.subscribe(&text, |this, _, event: &TextAreaEvent, cx| {
            this.on_text_event(*event, cx);
        });
        let picker_events = Self::subscribe_picker(&picker, cx);
        Self {
            text,
            picker,
            attachments: Vec::new(),
            attachment_previews: HashMap::new(),
            annotations: Vec::new(),
            next_annotation_id: 1,
            editing_annotation: None,
            access,
            access_index: 0,
            access_note: None,
            access_details: Vec::new(),
            access_tags: Vec::new(),
            agent_name: "Claude".into(),
            voice: true,
            attach_offered: true,
            model_picker_offered: true,
            model_note: None,
            queueing_offered: true,
            live_input: false,
            focus_requested: false,
            slash_commands_offered: true,
            primary_focus: cx.focus_handle().tab_stop(true),
            access_focus: cx.focus_handle().tab_stop(true),
            agent_busy: false,
            host_confirmed: true,
            disabled_reason: None,
            sign_in: false,
            resume: false,
            error: None,
            error_action: None,
            enter_inserts_newline: false,
            sends_empty: false,
            joined_top: false,
            leading: None,
            send_unavailable: None,
            voice_unavailable: None,
            hint_shown: false,
            _hint_timer: None,
            history: SentHistory::default(),
            access_trigger: TriggerBounds::default(),
            access_menu: None,
            attach_trigger: TriggerBounds::default(),
            attach_menu: None,
            mention_trigger: TriggerBounds::default(),
            mention_chips: Vec::new(),
            next_mention_id: 1,
            mention_suggestions: Vec::new(),
            mention_active: 0,
            mention_query: None,
            mention_dismissed: None,
            mention_loading: false,
            mention_aria_label: MENTION_ARIA_LABEL.into(),
            mention_loading_label: MENTION_LOADING_LABEL.into(),
            mention_empty_label: MENTION_EMPTY_LABEL.into(),
            mention_query_id: 0,
            _subscriptions: vec![text_events],
            _picker_events: picker_events,
        }
    }

    /// The picker's events, as the composer's own: the model choice and the Marketplace link.
    fn subscribe_picker(picker: &Entity<ModelPicker>, cx: &mut Context<Self>) -> Vec<Subscription> {
        vec![
            cx.subscribe(picker, |_, _, event: &ModelPickerEvent, cx| match event {
                ModelPickerEvent::Changed(choice) => {
                    cx.emit(ComposerEvent::ModelChanged(choice.clone()));
                }
            }),
            cx.subscribe(
                picker,
                |_, _, action: &ModelPickerAction, cx| match action {
                    ModelPickerAction::OpenMarketplace => cx.emit(ComposerEvent::OpenMarketplace),
                    ModelPickerAction::RefreshModels(agent) => {
                        cx.emit(ComposerEvent::RefreshModels(*agent));
                    }
                    ModelPickerAction::ListingOpened(agent) => {
                        cx.emit(ComposerEvent::ListingOpened(*agent));
                    }
                },
            ),
        ]
    }

    pub fn picker(&self) -> &Entity<ModelPicker> {
        &self.picker
    }

    /// Whether no agent is installed: the picker shows "No agents installed" with its Marketplace
    /// link, and Send stays off.
    pub fn set_no_agents_installed(&mut self, none_installed: bool, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            picker.set_no_agents_installed(none_installed, cx)
        });
        cx.notify();
    }

    /// Whether the picker reports that no agent is installed.
    pub fn no_agents_installed(&self, cx: &App) -> bool {
        self.picker.read(cx).state().no_agents_installed()
    }

    /// The draft text as typed.
    pub fn draft(&self, cx: &App) -> String {
        self.text.read(cx).text().to_owned()
    }

    /// The draft text combined with any inline mention tokens and browser element annotations, ready to send.
    pub fn composed_draft(&self, cx: &App) -> String {
        let inline = compose_inline_draft(&self.draft(cx), !self.mention_chips.is_empty());
        compose_prompt_with_annotations(&inline, &self.annotations)
    }

    /// Replaces the draft, for example when the user returns to a session.
    /// Clearing the draft (`""`) also clears inserted mention pills, element annotations, and closes the `@` menu.
    pub fn set_draft(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            self.mention_chips.clear();
            self.annotations.clear();
            self.editing_annotation = None;
        }
        self.close_mention_menu(false, cx);
        self.text
            .update(cx, |area, cx| area.set_text_in_place(text, cx));
        self.sync_mention_chips_from_text(cx);
    }

    /// Attaches a browser DOM element annotation chip to this composer and returns its assigned id.
    pub fn add_element_annotation(
        &mut self,
        mut annotation: ElementAnnotation,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = if annotation.id == 0 {
            let assigned = self.next_annotation_id;
            self.next_annotation_id += 1;
            assigned
        } else {
            self.next_annotation_id = self.next_annotation_id.max(annotation.id + 1);
            annotation.id
        };
        annotation.id = id;
        self.annotations.push(annotation);
        self.clear_hint();
        cx.emit(ComposerEvent::DraftChanged);
        cx.notify();
        id
    }

    /// Attached browser DOM element annotations currently pending on this composer.
    pub fn element_annotations(&self) -> &[ElementAnnotation] {
        &self.annotations
    }

    /// Replaces all attached browser DOM element annotations (for example across composer rebuilds).
    pub fn set_element_annotations(
        &mut self,
        annotations: Vec<ElementAnnotation>,
        cx: &mut Context<Self>,
    ) {
        let max_id = annotations.iter().map(|ann| ann.id).max().unwrap_or(0);
        self.next_annotation_id = self.next_annotation_id.max(max_id + 1);
        self.annotations = annotations;
        self.editing_annotation = None;
        cx.notify();
    }

    /// Updates the comment text on an attached browser element annotation.
    pub fn update_element_annotation_comment(
        &mut self,
        id: u64,
        comment: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> bool {
        let comment: SharedString = comment.into();
        let Some(existing) = self.annotations.iter_mut().find(|ann| ann.id == id) else {
            return false;
        };
        existing.comment = comment.clone();
        cx.emit(ComposerEvent::UpdateElementAnnotation { id, comment });
        cx.emit(ComposerEvent::DraftChanged);
        cx.notify();
        true
    }

    /// Removes an attached browser element annotation by id.
    pub fn remove_element_annotation(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let Some(pos) = self.annotations.iter().position(|ann| ann.id == id) else {
            return false;
        };
        self.annotations.remove(pos);
        if self
            .editing_annotation
            .as_ref()
            .is_some_and(|(edit_id, _, _)| *edit_id == id)
        {
            self.editing_annotation = None;
        }
        cx.emit(ComposerEvent::RemoveElementAnnotation(id));
        cx.emit(ComposerEvent::DraftChanged);
        cx.notify();
        true
    }

    /// Removes all attached browser element annotations from this composer.
    pub fn clear_element_annotations(&mut self, cx: &mut Context<Self>) {
        if self.annotations.is_empty() && self.editing_annotation.is_none() {
            return;
        }
        let ids: Vec<u64> = self.annotations.iter().map(|ann| ann.id).collect();
        self.annotations.clear();
        self.editing_annotation = None;
        for id in ids {
            cx.emit(ComposerEvent::RemoveElementAnnotation(id));
        }
        cx.emit(ComposerEvent::DraftChanged);
        cx.notify();
    }

    pub(super) fn start_editing_annotation(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .editing_annotation
            .as_ref()
            .is_some_and(|(edit_id, _, _)| *edit_id == id)
        {
            self.cancel_editing_annotation(window, cx);
            return;
        }
        let Some(current) = self
            .annotations
            .iter()
            .find(|ann| ann.id == id)
            .map(|ann| ann.comment.clone())
        else {
            return;
        };
        let field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Add a comment about this element…")
                .with_text(current.as_ref())
        });
        field.update(cx, |input, cx| {
            input.select_all_text(cx);
            input.focus(window, cx);
        });
        let sub = cx.subscribe_in(
            &field,
            window,
            move |this, _, event: &TextFieldEvent, window, cx| {
                if matches!(event, TextFieldEvent::Submitted) {
                    this.save_editing_annotation(window, cx);
                }
            },
        );
        self.editing_annotation = Some((id, field, sub));
        cx.notify();
    }

    pub(super) fn save_editing_annotation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, field, _)) = self.editing_annotation.take() else {
            return;
        };
        let updated = field.read(cx).text().trim().to_owned();
        self.update_element_annotation_comment(id, updated, cx);
        self.focus(window, cx);
    }

    pub(super) fn cancel_editing_annotation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_annotation.take().is_some() {
            self.focus(window, cx);
            cx.notify();
        }
    }

    /// The id of the open menu's current query. It changes with each new query and not when the
    /// menu closes, so a search started for an earlier id is stale.
    pub fn mention_query_id(&self) -> u64 {
        self.mention_query_id
    }

    /// Replaces the `@` mention suggestions offered while the mention menu is open. Keeps the
    /// highlighted row on the same item when it remains in the new list; otherwise highlights the
    /// first row.
    pub fn set_mention_suggestions(&mut self, items: Vec<MentionItem>, cx: &mut Context<Self>) {
        let highlighted = self
            .mention_suggestions
            .get(self.mention_active)
            .map(mention_item_key);
        self.mention_suggestions = items;
        self.mention_active = highlighted
            .and_then(|key| {
                self.mention_suggestions
                    .iter()
                    .position(|item| mention_item_key(item) == key)
            })
            .unwrap_or(0);
        self.sync_menu_key_intercept(cx);
        cx.notify();
    }

    /// Marks whether mention suggestions are still loading from the service.
    pub fn set_mention_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.mention_loading != loading {
            self.mention_loading = loading;
            cx.notify();
        }
    }

    /// The typed mention pills currently embedded inline in the composer.
    pub fn mention_chips(&self) -> &[MentionChip] {
        &self.mention_chips
    }

    /// Whether the `@` mention menu is open.
    pub fn mention_menu_open(&self) -> bool {
        self.mention_query.is_some() && self.disabled_reason.is_none()
    }

    /// Removes an inline mention pill by id.
    pub fn remove_mention_chip(&mut self, id: u64, cx: &mut Context<Self>) {
        self.text
            .update(cx, |area, cx| area.remove_mention_by_id(id, cx));
    }

    /// Clears all tracked inline mention pills from the composer.
    pub fn clear_mention_chips(&mut self, cx: &mut Context<Self>) {
        self.text.update(cx, |area, cx| area.clear_mentions(cx));
        if !self.mention_chips.is_empty() {
            self.mention_chips.clear();
            cx.notify();
        }
    }

    fn sync_mention_chips_from_text(&mut self, cx: &mut Context<Self>) {
        let next = self.text.read(cx).mention_chips();
        let removed: Vec<u64> = self
            .mention_chips
            .iter()
            .filter(|old| !next.iter().any(|cur| cur.id == old.id))
            .map(|old| old.id)
            .collect();
        self.mention_chips = next;
        for id in removed {
            cx.emit(ComposerEvent::MentionRemoved(id));
        }
    }

    /// Gives the text the keyboard when the composer is next drawn, for an owner that has no window at hand (an answer
    /// that arrives after a service call).
    pub fn request_focus(&mut self, cx: &mut Context<Self>) {
        self.focus_requested = true;
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.text
            .clone()
            .update(cx, |area, cx| area.focus(window, cx));
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.agent_busy == busy {
            return;
        }
        self.agent_busy = busy;
        if !busy {
            self.clear_hint();
        }
        cx.notify();
    }

    /// Whether a message sent while the agent runs reaches it at once without stopping it (decision 0263). While the
    /// agent runs, Send stays Send instead of Queue, and a caption under the text says the agent gets the message now.
    pub fn set_live_input(&mut self, live: bool, cx: &mut Context<Self>) {
        if self.live_input != live {
            self.live_input = live;
            cx.notify();
        }
    }

    /// Whether a message sent while the agent runs reaches it at once.
    pub fn live_input(&self) -> bool {
        self.live_input
    }

    /// `false` while the host is unreachable: the message stays in the composer.
    pub fn set_host_confirmed(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        self.host_confirmed = confirmed;
        cx.notify();
    }

    /// Why the composer cannot take input (archived, or sign-in needed); `None` when it can.
    pub fn set_disabled_reason(&mut self, reason: Option<SharedString>, cx: &mut Context<Self>) {
        if self.disabled_reason == reason && !self.sign_in {
            return;
        }
        let disabled = reason.is_some();
        self.disabled_reason = reason;
        self.sign_in = false;
        if !disabled {
            self.resume = false;
        }
        self.text
            .update(cx, |area, cx| area.set_disabled(disabled, cx));
        cx.notify();
    }

    /// Offers Resume beside the reason of a disabled composer; pressing it emits `Resume`.
    pub fn set_resume_offered(&mut self, offered: bool, cx: &mut Context<Self>) {
        let offered = offered && self.disabled_reason.is_some();
        if self.resume != offered {
            self.resume = offered;
            cx.notify();
        }
    }

    /// Whether Resume is offered beside the reason.
    pub fn resume_offered(&self) -> bool {
        self.resume
    }
    /// The agent account needs sign-in: the composer is disabled with "Sign in to <agent> to
    /// continue" and a "Sign in" action (Composer.md States, disabled).
    pub fn set_signed_out(&mut self, signed_out: bool, cx: &mut Context<Self>) {
        let reason =
            signed_out.then(|| format!("Sign in to {} to continue", self.agent_name).into());
        self.set_disabled_reason(reason, cx);
        self.sign_in = signed_out;
        cx.notify();
    }

    /// A placement card sits on the top edge: the composer spans the card's column so the card's inset lines up with
    /// its sides, and keeps its rounded corners, as the start artboard draws it.
    pub fn joined_top(mut self, joined: bool) -> Self {
        self.joined_top = joined;
        self
    }

    /// Lets Send and Enter go through with a blank draft.
    pub fn sends_empty(mut self) -> Self {
        self.sends_empty = true;
        self
    }

    pub fn set_enter_inserts_newline(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.enter_inserts_newline = enabled;
        cx.notify();
    }

    /// Why sending is off right now, or `None` when it is on; Enter and the primary button follow it.
    pub fn set_send_unavailable(&mut self, reason: Option<SharedString>, cx: &mut Context<Self>) {
        if self.send_unavailable != reason {
            self.send_unavailable = reason;
            cx.notify();
        }
    }

    /// The reason the last send failed, shown above the text.
    pub fn error_reason(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Why the composer cannot take input right now, or `None` when it can.
    pub fn disabled_reason(&self) -> Option<&SharedString> {
        self.disabled_reason.as_ref()
    }

    /// Replaces the agents the picker offers. The chosen model stays when the new list still offers it; otherwise
    /// `preselect` is chosen when the list offers it, and the first model offered when it does not.
    pub fn set_picker_agents(
        &mut self,
        agents: Vec<AgentOption>,
        preselect: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if self.picker.read(cx).state().agents() == agents.as_slice() {
            return;
        }
        self.picker.update(cx, |picker, cx| {
            picker.replace_agents(agents, preselect, cx)
        });
        cx.notify();
    }

    /// Shows `choice` on the picker without telling the owner, as a session's options change on the service. The
    /// choice stays while it already shows.
    pub fn set_picker_choice(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if *self.picker.read(cx).state().choice() == choice {
            return;
        }
        self.picker
            .update(cx, |picker, cx| picker.set_choice(choice, cx));
        cx.notify();
    }

    /// Whether the model chip is offered, for an owner whose offer changes after the composer is built.
    pub fn set_model_picker_offered(&mut self, offered: bool, cx: &mut Context<Self>) {
        if self.model_picker_offered != offered {
            self.model_picker_offered = offered;
            cx.notify();
        }
    }

    /// Whether the model chip is offered now.
    pub fn model_picker_offered(&self) -> bool {
        self.model_picker_offered
    }

    /// The caption before the model chip.
    pub fn model_note(&self) -> Option<&SharedString> {
        self.model_note.as_ref()
    }

    /// Sets the caption before the model chip.
    pub fn set_model_note(&mut self, note: Option<SharedString>, cx: &mut Context<Self>) {
        if self.model_note != note {
            self.model_note = note;
            cx.notify();
        }
    }

    /// Why Fast is off on every model while the service does not offer it; see `ModelPicker::set_fast_reason`.
    pub fn set_picker_fast_reason(&mut self, reason: Option<SharedString>, cx: &mut Context<Self>) {
        self.picker
            .update(cx, |picker, cx| picker.set_fast_reason(reason, cx));
    }

    fn situation(&self, cx: &App) -> Situation {
        let area = self.text.read(cx);
        Situation {
            agent_busy: self.agent_busy,
            host_confirmed: self.host_confirmed,
            disabled: self.disabled_reason.is_some()
                || self.send_unavailable.is_some()
                || self.no_agents_installed(cx),
            text_empty: area.text().is_empty()
                && self.attachments.is_empty()
                && self.mention_chips.is_empty()
                && self.annotations.is_empty()
                && !self.sends_empty,
            composing: area.is_composing(),
            queueing: self.queueing_offered,
            live_input: self.live_input,
        }
    }

    /// What the primary button does now.
    pub fn primary_action(&self, cx: &App) -> PrimaryAction {
        primary_action(self.situation(cx))
    }

    fn on_text_event(&mut self, event: TextAreaEvent, cx: &mut Context<Self>) {
        match event {
            TextAreaEvent::Changed => {
                self.clear_hint();
                self.sync_mention_chips_from_text(cx);
                self.sync_mention_query(cx);
                cx.emit(ComposerEvent::DraftChanged);
                cx.notify();
            }
            TextAreaEvent::Key(TextAreaKey::Enter) => {
                if self.mention_menu_open() && !self.mention_suggestions.is_empty() {
                    self.pick_mention(self.mention_active, cx);
                } else {
                    self.enter(false, cx);
                }
            }
            TextAreaEvent::Key(TextAreaKey::ModifiedEnter) => self.enter(true, cx),
            TextAreaEvent::Key(TextAreaKey::Escape) => {
                if self.mention_menu_open() {
                    self.dismiss_mention_menu(cx);
                } else {
                    self.escape(cx);
                }
            }
            TextAreaEvent::Key(TextAreaKey::Up) => self.step_mention(-1, cx),
            TextAreaEvent::Key(TextAreaKey::Down) => self.step_mention(1, cx),
            TextAreaEvent::Key(TextAreaKey::Tab) => {
                if self.mention_menu_open() && !self.mention_suggestions.is_empty() {
                    self.pick_mention(self.mention_active, cx);
                }
            }
            TextAreaEvent::Key(TextAreaKey::PasteImage) => {
                if self.attach_offered && self.disabled_reason.is_none() {
                    cx.emit(ComposerEvent::PasteFromClipboard);
                }
            }
            TextAreaEvent::Key(TextAreaKey::PasteExternalPaths) => {
                if self.attach_offered
                    && self.disabled_reason.is_none()
                    && let Some(item) = cx.read_from_clipboard()
                {
                    let paths: Vec<PathBuf> = item
                        .entries()
                        .iter()
                        .filter_map(|entry| match entry {
                            ClipboardEntry::ExternalPaths(paths) => Some(paths.0.iter().cloned()),
                            _ => None,
                        })
                        .flatten()
                        .collect();
                    if !paths.is_empty() {
                        cx.emit(ComposerEvent::DroppedFiles(paths));
                    }
                }
            }
            TextAreaEvent::HistoryPrevious => {
                if let Some(text) = self.history.older() {
                    self.mention_chips.clear();
                    self.set_draft(&text, cx);
                }
            }
            TextAreaEvent::HistoryNext => {
                if let Some(text) = self.history.newer() {
                    self.mention_chips.clear();
                    self.set_draft(&text, cx);
                }
            }
            TextAreaEvent::BoundaryUp | TextAreaEvent::BoundaryDown => {}
        }
    }

    fn sync_menu_key_intercept(&mut self, cx: &mut Context<Self>) {
        let intercept = self.mention_menu_open() && !self.mention_suggestions.is_empty();
        self.text
            .update(cx, |area, _| area.set_intercept_menu_keys(intercept));
    }

    fn step_mention(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.mention_menu_open() || self.mention_suggestions.is_empty() {
            return;
        }
        let len = self.mention_suggestions.len() as isize;
        self.mention_active = (self.mention_active as isize + delta).rem_euclid(len) as usize;
        cx.notify();
    }

    fn sync_mention_query(&mut self, cx: &mut Context<Self>) {
        let next = {
            let area = self.text.read(cx);
            composer_query_at(area.text(), area.cursor(), self.slash_commands_offered)
                .filter(|(range, _)| !area.has_mention_overlapping(range))
                .map(|(range, query)| (range, query.to_owned()))
        };
        if next.as_ref() == self.mention_dismissed.as_ref() && next.is_some() {
            return;
        }
        self.mention_dismissed = None;
        let query_changed =
            self.mention_query.as_ref().map(|(_, q)| q) != next.as_ref().map(|(_, q)| q);
        self.mention_query = next.clone();
        if self.mention_query.is_none() {
            self.mention_suggestions.clear();
            self.mention_active = 0;
            self.mention_loading = false;
        }
        self.sync_menu_key_intercept(cx);
        if query_changed {
            self.mention_suggestions.clear();
            self.mention_active = 0;
            if next.is_some() {
                self.mention_query_id += 1;
            }
            cx.emit(ComposerEvent::MentionQuery(next.map(|(_, q)| q)));
        }
    }

    pub(super) fn dismiss_mention_menu(&mut self, cx: &mut Context<Self>) {
        self.mention_dismissed = self.mention_query.clone();
        self.close_mention_menu(true, cx);
    }

    fn close_mention_menu(&mut self, emit_close: bool, cx: &mut Context<Self>) {
        let was_open = self.mention_query.take().is_some();
        self.mention_suggestions.clear();
        self.mention_active = 0;
        self.mention_loading = false;
        self.sync_menu_key_intercept(cx);
        if emit_close && was_open {
            cx.emit(ComposerEvent::MentionQuery(None));
        }
        cx.notify();
    }

    pub(super) fn pick_mention(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.mention_suggestions.get(index).cloned() else {
            return;
        };
        let asks_more = item.insert.ends_with([':', '/']);
        let query_range = self.mention_query.take().map(|(range, _)| range);
        self.mention_dismissed = None;

        if asks_more {
            if let Some(range) = query_range {
                self.text.update(cx, |area, cx| {
                    area.replace_range_in_place(range, item.insert.as_ref(), cx);
                });
            }
            // Narrowing prefixes (`@file:`, `@file:src/`) stay in TextArea and keep the menu open.
            self.sync_mention_query(cx);
            cx.notify();
            return;
        }

        self.close_mention_menu(true, cx);

        let id = self.next_mention_id;
        self.next_mention_id += 1;
        let chip = MentionChip {
            id,
            kind: item.kind,
            agent: item.agent,
            key: item.id,
            label: item.label,
            detail: item.detail,
            insert: item.insert,
        };
        let insert_range = query_range.unwrap_or_else(|| {
            let cursor = self.text.read(cx).cursor();
            cursor..cursor
        });
        self.text.update(cx, |area, cx| {
            area.insert_mention_at_range(insert_range, chip.clone(), cx);
        });
        self.sync_mention_chips_from_text(cx);
        cx.emit(ComposerEvent::MentionInserted(chip));
        cx.notify();
    }

    fn enter(&mut self, modified: bool, cx: &mut Context<Self>) {
        let situation = self.situation(cx);
        match enter_action(situation, modified, self.enter_inserts_newline) {
            EnterAction::Send => self.submit(false, cx),
            EnterAction::Queue => self.submit(true, cx),
            EnterAction::Newline => self.text.update(cx, |area, cx| area.insert_newline(cx)),
            EnterAction::Nothing => {}
        }
    }

    /// Sends or queues the draft, clears it and remembers it for Up.
    fn submit(&mut self, queue: bool, cx: &mut Context<Self>) {
        let raw_text = self.draft(cx);
        if raw_text.trim().is_empty()
            && self.attachments.is_empty()
            && self.mention_chips.is_empty()
            && self.annotations.is_empty()
            && !self.sends_empty
        {
            return;
        }
        let text = self.composed_draft(cx);
        self.history.push(&text);
        self.error = None;
        self.clear_hint();
        let event = if queue {
            ComposerEvent::Queue(text)
        } else {
            ComposerEvent::Send(text)
        };
        cx.emit(event);
        cx.notify();
    }

    fn escape(&mut self, cx: &mut Context<Self>) {
        let situation = self.situation(cx);
        match escape_action(self.agent_busy, situation.text_empty, self.hint_shown) {
            EscapeAction::Nothing => {}
            EscapeAction::ShowHint => {
                self.hint_shown = true;
                self._hint_timer = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HINT_DURATION).await;
                    this.update(cx, |this, cx| {
                        this.clear_hint();
                        cx.notify();
                    })
                    .ok();
                }));
                cx.notify();
            }
            EscapeAction::Stop => self.stop(cx),
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.clear_hint();
        cx.emit(ComposerEvent::Stop);
    }

    fn clear_hint(&mut self) {
        self.hint_shown = false;
        self._hint_timer = None;
    }
}

fn mention_item_key(item: &MentionItem) -> (MentionKind, SharedString, SharedString) {
    (item.kind, item.id.clone(), item.insert.clone())
}

#[cfg(test)]
mod tests {
    use super::chrome::error_row;
    use super::policy::{PrimaryAction, primary_action};
    use super::*;
    use crate::a11y::probe::{reported, root};
    use crate::components::agent_icon::AgentKind;
    use crate::components::model_picker::{AgentAvailability, AgentOption, ModelList, ModelOption};
    use crate::tokens::{DURATION_TOOLTIP_DELAY, TYPE_BODY_SM};
    use gpui::accesskit::Role;
    use gpui::{
        InteractiveElement, IntoElement, ParentElement, Render, Styled, TestAppContext,
        VisualTestContext, div,
    };
    use std::{cell::RefCell, rc::Rc};

    fn picker_state() -> PickerState {
        let levels: Vec<SharedString> = vec!["Low".into(), "Medium".into()];
        PickerState::new(
            vec![AgentOption {
                kind: AgentKind::Claude,
                availability: AgentAvailability::Ready,
                list: ModelList::Loaded,
                brand: None,
                listing_reason: None,
                featured_rows: None,
                models: vec![ModelOption {
                    id: "opus".into(),
                    name: "Opus 5.5".into(),
                    efforts: levels,
                    default_effort: 1,
                    variants: Vec::new(),
                    fast: false,
                    fast_reason: None,
                }],
            }],
            Choice {
                model: "opus".into(),
                effort: Some(1),
                fast: false,
            },
        )
    }

    fn access() -> Vec<AccessMode> {
        vec![
            AccessMode {
                name: "Ask for approval".into(),
                icon: IconName::Lock,
                bypass: false,
            },
            AccessMode {
                name: "Workspace write".into(),
                icon: IconName::Shield,
                bypass: false,
            },
        ]
    }

    fn composer_in(cx: &mut TestAppContext) -> (Entity<Composer>, &mut VisualTestContext) {
        cx.update(bind_keys);
        cx.add_window_view(|_, cx| Composer::new(picker_state(), access(), cx))
    }

    /// Subscribes to a composer and collects its events, except the per-keystroke draft changes.
    fn record(
        composer: &Entity<Composer>,
        cx: &mut VisualTestContext,
    ) -> Rc<RefCell<Vec<ComposerEvent>>> {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(composer, move |_, event: &ComposerEvent, _| {
                if !matches!(event, ComposerEvent::DraftChanged) {
                    sink.borrow_mut().push(event.clone());
                }
            })
            .detach();
        });
        events
    }

    fn focus_and_draw(composer: &Entity<Composer>, cx: &mut VisualTestContext) {
        composer.update_in(cx, |composer, window, cx| composer.focus(window, cx));
        cx.run_until_parked();
    }

    fn draft_of(composer: &Entity<Composer>, cx: &VisualTestContext) -> String {
        composer.read_with(cx, |composer, cx| composer.draft(cx))
    }

    #[gpui::test]
    fn the_model_note_draws_beside_the_chip_only_while_the_chip_is_offered(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_model_note(Some("Effort applies when the session resumes".into()), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-model-note").is_some(), "drawn");

        composer.update(cx, |composer, cx| {
            composer.set_model_picker_offered(false, cx)
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("composer-model-note").is_none(),
            "no chip, no note"
        );
    }

    #[gpui::test]
    fn an_owner_set_choice_shows_without_a_model_changed_event(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        let shown = Choice {
            model: "opus".into(),
            effort: Some(0),
            fast: false,
        };
        composer.update(cx, |composer, cx| {
            composer.set_picker_choice(shown.clone(), cx)
        });
        cx.run_until_parked();

        let choice = composer.read_with(cx, |composer, cx| {
            composer.picker().read(cx).state().choice().clone()
        });
        assert_eq!(choice, shown);
        assert!(events.borrow().is_empty(), "{:?}", events.borrow());
    }

    #[gpui::test]
    fn a_signed_out_composer_offers_sign_in(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        composer.update(cx, |composer, cx| composer.set_signed_out(true, cx));
        cx.run_until_parked();
        let reason = composer.read_with(cx, |composer, _| composer.disabled_reason.clone());
        assert_eq!(reason.as_deref(), Some("Sign in to Claude to continue"));
        let button = cx
            .debug_bounds("composer-sign-in")
            .expect("Sign in is drawn")
            .center();
        cx.simulate_click(button, gpui::Modifiers::none());
        assert_eq!(*events.borrow(), vec![ComposerEvent::SignIn]);
    }

    #[gpui::test]
    fn an_ended_session_offers_resume_beside_its_reason(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        composer.update(cx, |composer, cx| {
            composer.set_disabled_reason(Some("This session has ended.".into()), cx);
            composer.set_resume_offered(true, cx);
        });
        cx.run_until_parked();
        let button = cx
            .debug_bounds("composer-resume")
            .expect("Resume is drawn")
            .center();
        cx.simulate_click(button, gpui::Modifiers::none());
        assert_eq!(*events.borrow(), vec![ComposerEvent::Resume]);
    }

    #[gpui::test]
    fn resume_is_offered_only_while_the_composer_is_disabled_for_a_reason(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let offered = |cx: &mut VisualTestContext| {
            composer.read_with(cx, |composer, _| composer.resume_offered())
        };
        composer.update(cx, |composer, cx| composer.set_resume_offered(true, cx));
        assert!(!offered(cx), "no reason, nothing to resume beside");
        composer.update(cx, |composer, cx| {
            composer.set_disabled_reason(Some("This session has ended.".into()), cx);
            composer.set_resume_offered(true, cx);
        });
        assert!(offered(cx));
        composer.update(cx, |composer, cx| composer.set_disabled_reason(None, cx));
        assert!(!offered(cx), "the offer ends with its reason");
    }

    #[gpui::test]
    fn a_composer_that_cannot_queue_stops_the_run_even_with_text_typed(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (composer, cx) =
            cx.add_window_view(|_, cx| Composer::new(picker_state(), access(), cx).queueing(false));
        composer.update(cx, |composer, cx| composer.set_busy(true, cx));
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("later");
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty(), "Enter neither sends nor queues");
        assert_eq!(
            composer.read_with(cx, |composer, cx| composer.primary_action(cx)),
            PrimaryAction::Stop
        );
    }

    #[gpui::test]
    fn a_composer_that_sends_empty_sends_a_blank_draft_on_enter(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (composer, cx) =
            cx.add_window_view(|_, cx| Composer::new(picker_state(), access(), cx).sends_empty());
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(*events.borrow(), vec![ComposerEvent::Send(String::new())]);
    }

    /// The composer at a fixed width, as a narrow pane draws it.
    struct AtWidth {
        composer: Entity<Composer>,
        width: gpui::Pixels,
    }

    impl Render for AtWidth {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width).child(self.composer.clone())
        }
    }

    /// A send error as the service words it: long enough to need more than one line at every width tested.
    const LONG_ERROR: &str = "Permission mode yolo of agent kind gentle-shell has no launch arguments, and the kind reports no idle state to switch to it on; start without it and switch once the run is up";

    #[gpui::test]
    fn a_very_long_send_error_clamps_to_three_lines_and_keeps_its_full_text(
        cx: &mut TestAppContext,
    ) {
        cx.update(bind_keys);
        let reason: SharedString = format!("{LONG_ERROR} {LONG_ERROR} {LONG_ERROR}").into();
        let full = format!("Message not sent: {reason}");
        let line = TYPE_BODY_SM.line_height;
        // The row is named by its full text, and it is an alert.
        let node = root(cx, {
            let reason = reason.clone();
            move |_, cx| {
                let composer = cx.new(|cx| Composer::new(picker_state(), access(), cx));
                reported(error_row(&composer, &reason, None, cx))
            }
        })
        .expect("the row reports a node");
        assert_eq!(node.role(), Role::Alert);
        assert_eq!(node.label(), Some(full.as_str()));

        let (view, cx) = cx.add_window_view(|_, cx| AtWidth {
            composer: cx.new(|cx| Composer::new(picker_state(), access(), cx)),
            width: gpui::px(260.0),
        });
        let composer = view.read_with(cx, |view, _| view.composer.clone());
        composer.update(cx, |composer, cx| {
            composer.set_error(Some(reason.clone()), cx)
        });
        cx.run_until_parked();
        let column = cx
            .debug_bounds("composer-column")
            .expect("the composer is drawn");
        let error = cx
            .debug_bounds("composer-error")
            .expect("the line is drawn");
        let text = cx
            .debug_bounds("composer-error-text")
            .expect("the message is drawn");
        assert!(
            text.size.height <= gpui::px(3.0 * line + 0.5),
            "the message clamps to three lines"
        );
        assert!(
            text.size.height > gpui::px(2.0 * line),
            "a message this long fills the three lines"
        );
        assert!(
            text.left() >= column.left()
                && text.right() <= column.right()
                && error.right() <= column.right()
                && text.bottom() <= column.bottom(),
            "the clamped message stays inside the composer"
        );
        // Hovering the message shows its full text, which runs past one line.
        cx.simulate_mouse_move(text.center(), None, gpui::Modifiers::none());
        cx.executor().advance_clock(DURATION_TOOLTIP_DELAY);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let tip = cx
            .debug_bounds("tooltip-panel")
            .expect("the full text shows on hover");
        assert!(
            tip.size.height > gpui::px(2.0 * line),
            "the tooltip holds the whole message, not one line of it"
        );
    }

    #[gpui::test]
    fn a_long_send_error_wraps_inside_the_composer_at_every_width(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        for width in [220.0_f32, 320.0, 640.0] {
            let (view, cx) = cx.add_window_view(|_, cx| AtWidth {
                composer: cx.new(|cx| Composer::new(picker_state(), access(), cx)),
                width: gpui::px(width),
            });
            let composer = view.read_with(cx, |view, _| view.composer.clone());
            composer.update(cx, |composer, cx| {
                composer.set_error(Some(LONG_ERROR.into()), cx)
            });
            cx.run_until_parked();
            let column = cx
                .debug_bounds("composer-column")
                .expect("the composer is drawn");
            let error = cx
                .debug_bounds("composer-error")
                .expect("the line is drawn");
            let text = cx
                .debug_bounds("composer-error-text")
                .expect("the message is drawn");
            assert!(
                text.left() >= column.left() && text.right() <= column.right(),
                "the message stays inside the composer at {width} px"
            );
            assert!(
                error.right() <= column.right() && text.bottom() <= column.bottom(),
                "the line stays inside the composer at {width} px"
            );
            assert!(
                text.size.height > gpui::px(18.),
                "the message wraps onto more than one line at {width} px"
            );
        }
    }

    #[gpui::test]
    fn the_send_failed_line_sits_above_the_text(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_error(Some("offline".into()), cx)
        });
        cx.run_until_parked();
        let error = cx
            .debug_bounds("composer-error")
            .expect("the line is drawn");
        // Above the text, the line starts within the text area's own minimum height.
        assert!(error.top() < gpui::px(SIZE_COMPOSER_MIN_HEIGHT));
    }

    #[gpui::test]
    fn an_error_offers_its_action_beside_retry_and_pressing_it_emits_the_action(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        composer.update(cx, |composer, cx| {
            composer.set_error(Some("This path is too long.".into()), cx);
            composer.set_error_action(Some("Change workspaces folder".into()), cx);
        });
        cx.run_until_parked();
        let button = cx
            .debug_bounds("composer-error-action")
            .expect("the action is drawn")
            .center();
        cx.simulate_click(button, gpui::Modifiers::none());
        assert_eq!(*events.borrow(), vec![ComposerEvent::ErrorAction]);
    }

    #[gpui::test]
    fn a_new_error_drops_the_action_of_the_one_before(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_error(Some("This path is too long.".into()), cx);
            composer.set_error_action(Some("Change workspaces folder".into()), cx);
            composer.set_error(Some("offline".into()), cx);
        });
        let action = composer.read_with(cx, |composer, _| composer.error_action.clone());
        assert_eq!(action, None, "the action belonged to the error it followed");
    }

    #[gpui::test]
    fn typing_then_enter_sends_the_text_and_keeps_the_draft_until_the_owner_clears_it(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");
        assert_eq!(*events.borrow(), vec![ComposerEvent::Send("hello".into())]);
        assert_eq!(draft_of(&composer, cx), "hello", "not accepted yet");
        composer.update(cx, |composer, cx| composer.set_draft("", cx));
        assert_eq!(draft_of(&composer, cx), "");
    }

    #[gpui::test]
    fn enter_while_a_live_input_agent_runs_sends_and_the_caption_says_it_keeps_working(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_busy(true, cx);
            composer.set_live_input(true, cx);
        });
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        assert!(
            cx.debug_bounds("composer-hint").is_some(),
            "the caption shows while the agent runs"
        );
        cx.simulate_input("also the docs");
        assert_eq!(
            composer.read_with(cx, |composer, cx| composer.primary_action(cx)),
            PrimaryAction::Send,
            "Send keeps its look"
        );
        cx.simulate_keystrokes("enter");
        assert_eq!(
            *events.borrow(),
            vec![ComposerEvent::Send("also the docs".into())]
        );
        composer.update(cx, |composer, cx| composer.set_live_input(false, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-hint").is_none(), "gone with it");
        assert_eq!(
            composer.read_with(cx, |composer, cx| composer.primary_action(cx)),
            PrimaryAction::Queue
        );
    }

    #[gpui::test]
    fn a_requested_focus_takes_hold_when_the_composer_is_drawn(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        cx.run_until_parked();
        composer.update(cx, |composer, cx| composer.request_focus(cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.simulate_input("typed");
        assert_eq!(draft_of(&composer, cx), "typed");
    }

    #[gpui::test]
    fn enter_while_the_agent_runs_queues_instead(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| composer.set_busy(true, cx));
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("later");
        cx.simulate_keystrokes("enter");
        assert_eq!(*events.borrow(), vec![ComposerEvent::Queue("later".into())]);
    }

    #[gpui::test]
    fn enter_keeps_the_draft_when_sending_is_unavailable(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (composer, cx) = cx.add_window_view(|_, cx| {
            Composer::new(picker_state(), access(), cx)
                .send_unavailable("Agent sessions come later.")
        });
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("hi");
        cx.simulate_keystrokes("enter");
        assert_eq!(draft_of(&composer, cx), "hi");
        assert!(events.borrow().is_empty());
    }

    #[gpui::test]
    fn shift_enter_adds_a_line_and_mod_enter_sends(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("a");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("b");
        assert_eq!(draft_of(&composer, cx), "a\nb");
        assert!(
            events
                .borrow()
                .iter()
                .all(|e| !matches!(e, ComposerEvent::Send(_)))
        );
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!(*events.borrow(), vec![ComposerEvent::Send("a\nb".into())]);
    }

    #[gpui::test]
    fn an_unreachable_host_keeps_the_message_in_the_composer(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| composer.set_host_confirmed(false, cx));
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("keep me");
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty());
        assert_eq!(draft_of(&composer, cx), "keep me");
    }

    #[gpui::test]
    fn escape_hints_first_and_stops_the_run_on_the_second_press(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| composer.set_busy(true, cx));
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_keystrokes("escape");
        assert!(composer.read_with(cx, |composer, _| composer.hint_shown));
        assert!(events.borrow().is_empty());
        cx.simulate_keystrokes("escape");
        assert_eq!(*events.borrow(), vec![ComposerEvent::Stop]);
    }

    #[gpui::test]
    fn up_in_an_empty_composer_recalls_the_last_sent_message(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("first");
        cx.simulate_keystrokes("enter");
        composer.update(cx, |composer, cx| composer.set_draft("", cx));
        cx.simulate_keystrokes("up");
        assert_eq!(draft_of(&composer, cx), "first");
    }

    #[gpui::test]
    fn the_newline_setting_makes_enter_a_line_break(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_enter_inserts_newline(true, cx)
        });
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("x");
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty());
        assert_eq!(draft_of(&composer, cx), "x\n");
    }

    #[gpui::test]
    fn the_primary_action_reads_send_queue_stop_and_disabled(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let action = |cx: &mut VisualTestContext| {
            composer.read_with(cx, |composer, cx| primary_action(composer.situation(cx)))
        };
        assert_eq!(action(cx), PrimaryAction::Disabled);
        composer.update(cx, |composer, cx| composer.set_busy(true, cx));
        assert_eq!(action(cx), PrimaryAction::Stop);
        focus_and_draw(&composer, cx);
        cx.simulate_input("q");
        assert_eq!(action(cx), PrimaryAction::Queue);
    }

    fn offered(kind: AgentKind, model: &str) -> AgentOption {
        AgentOption {
            kind,
            availability: AgentAvailability::Ready,
            list: ModelList::Loaded,
            brand: None,
            listing_reason: None,
            featured_rows: None,
            models: vec![ModelOption {
                id: model.into(),
                name: model.into(),
                efforts: Vec::new(),
                default_effort: 0,
                variants: Vec::new(),
                fast: false,
                fast_reason: None,
            }],
        }
    }

    fn chosen_model(composer: &Entity<Composer>, cx: &VisualTestContext) -> String {
        composer.read_with(cx, |composer, cx| {
            composer
                .picker()
                .read(cx)
                .state()
                .choice()
                .model
                .to_string()
        })
    }

    #[gpui::test]
    fn a_new_agent_list_keeps_a_choice_it_still_offers_and_takes_the_first_otherwise(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_picker_agents(
                vec![
                    offered(AgentKind::Codex, "codex"),
                    offered(AgentKind::Claude, "opus"),
                ],
                None,
                cx,
            )
        });
        assert_eq!(chosen_model(&composer, cx), "opus");
        composer.update(cx, |composer, cx| {
            composer.set_picker_agents(vec![offered(AgentKind::Codex, "codex")], None, cx)
        });
        assert_eq!(chosen_model(&composer, cx), "codex");
    }

    #[gpui::test]
    fn a_new_agent_list_without_the_choice_takes_the_preselected_model_over_the_first(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_picker_agents(
                vec![
                    offered(AgentKind::Codex, "codex"),
                    offered(AgentKind::Claude, "haiku"),
                ],
                Some("haiku".into()),
                cx,
            )
        });
        assert_eq!(chosen_model(&composer, cx), "haiku");
    }

    #[gpui::test]
    fn sending_stays_off_while_a_reason_is_set_and_follows_the_reason(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_send_unavailable(Some("Choose an agent.".into()), cx)
        });
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("hi");
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty());
        assert_eq!(draft_of(&composer, cx), "hi");
        composer.update(cx, |composer, cx| composer.set_send_unavailable(None, cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(*events.borrow(), vec![ComposerEvent::Send("hi".into())]);
    }

    #[gpui::test]
    fn the_bottom_row_reads_attach_access_leading_then_the_model_chip_and_send(
        cx: &mut TestAppContext,
    ) {
        cx.update(bind_keys);
        let (_composer, cx) = cx.add_window_view(|_, cx| {
            Composer::new(picker_state(), access(), cx).leading_control(|_, _| {
                div()
                    .debug_selector(|| "composer-leading".to_owned())
                    .child("Chat")
                    .into_any_element()
            })
        });
        cx.run_until_parked();
        let order = [
            "composer-attach",
            "composer-access",
            "composer-leading",
            "model-picker-trigger",
            "composer-primary",
        ];
        let lefts: Vec<_> = order
            .iter()
            .map(|name| {
                cx.debug_bounds(name)
                    .unwrap_or_else(|| panic!("{name} is drawn"))
                    .left()
            })
            .collect();
        assert!(
            lefts.windows(2).all(|pair| pair[0] < pair[1]),
            "left to right: {order:?}, drawn at {lefts:?}"
        );
    }

    #[gpui::test]
    fn without_an_installed_agent_send_stays_off_and_the_marketplace_link_reaches_the_owner(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        composer.update(cx, |composer, cx| {
            composer.set_no_agents_installed(true, cx)
        });
        assert!(composer.read_with(cx, |composer, cx| composer.no_agents_installed(cx)));
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("hi");
        cx.simulate_keystrokes("enter");
        assert!(
            events
                .borrow()
                .iter()
                .all(|event| !matches!(event, ComposerEvent::Send(_))),
            "Send stays off"
        );
        assert_eq!(
            draft_of(&composer, cx),
            "hi",
            "the draft stays in the composer"
        );
        assert_eq!(
            composer.read_with(cx, |composer, cx| composer.primary_action(cx)),
            PrimaryAction::Disabled
        );
        let picker = composer.read_with(cx, |composer, _| composer.picker().clone());
        picker.update_in(cx, |picker, window, cx| picker.open(window, cx));
        cx.run_until_parked();
        let link = cx
            .debug_bounds("model-picker-marketplace")
            .expect("the link is drawn")
            .center();
        cx.simulate_click(link, gpui::Modifiers::none());
        assert_eq!(*events.borrow(), vec![ComposerEvent::OpenMarketplace]);
        composer.update(cx, |composer, cx| {
            composer.set_no_agents_installed(false, cx)
        });
        assert_eq!(
            composer.read_with(cx, |composer, cx| composer.primary_action(cx)),
            PrimaryAction::Send,
            "Send returns once an agent is installed"
        );
    }

    fn same_named_modes() -> Vec<AccessMode> {
        let auto = || AccessMode {
            name: "Auto".into(),
            icon: IconName::Shield,
            bypass: false,
        };
        vec![auto(), auto()]
    }

    #[gpui::test]
    fn the_access_detail_tells_two_same_named_modes_apart_in_the_menu_and_the_tooltip(
        cx: &mut TestAppContext,
    ) {
        use crate::components::button::test_support::{focus_and_draw as focus_element, press_key};
        cx.update(bind_keys);
        let (composer, cx) =
            cx.add_window_view(|_, cx| Composer::new(picker_state(), same_named_modes(), cx));
        composer.update(cx, |composer, cx| {
            composer.set_access_details(vec![Some("The CLI's default".into()), None], cx)
        });
        cx.run_until_parked();
        assert_eq!(
            composer.read_with(cx, |composer, _| composer
                .access_detail(0)
                .map(|text| text.to_string())),
            Some("The CLI's default".to_owned())
        );
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.access_detail(1).cloned()),
            None
        );
        // Keyboard focus on the selected chip shows its detail as the tooltip.
        let access_focus = composer.read_with(cx, |composer, _| composer.access_focus.clone());
        cx.update(|window, _| window.activate_window());
        press_key(cx, "f1");
        focus_element(cx, &access_focus);
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("tooltip-panel").is_some(),
            "the chip's tooltip shows on keyboard focus"
        );
        // Opening the chip lists both modes; only the first row carries the detail line.
        let chip = cx
            .debug_bounds("composer-access")
            .expect("the chip is drawn")
            .center();
        cx.simulate_click(chip, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let with_detail = cx
            .debug_bounds("menu-item-0")
            .expect("the default row is drawn")
            .size
            .height;
        let plain = cx
            .debug_bounds("menu-item-1")
            .expect("the declared row is drawn")
            .size
            .height;
        assert!(
            f32::from(with_detail) > f32::from(plain),
            "the detail adds a second line to its row"
        );
    }

    #[gpui::test]
    fn access_details_stay_with_their_modes_until_the_modes_change(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (composer, cx) =
            cx.add_window_view(|_, cx| Composer::new(picker_state(), access(), cx));
        composer.update(cx, |composer, cx| {
            composer.set_access_details(vec![Some("The CLI's default".into())], cx)
        });
        composer.update(cx, |composer, cx| {
            composer.set_access_modes(access(), 0, cx)
        });
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.access_detail(0).cloned()),
            Some("The CLI's default".into()),
            "unchanged modes keep their details"
        );
        composer.update(cx, |composer, cx| {
            composer.set_access_modes(same_named_modes(), 0, cx)
        });
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.access_detail(0).cloned()),
            None,
            "changed modes drop the details that named the old list"
        );
    }

    #[gpui::test]
    fn clicking_the_access_chip_again_closes_its_menu(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        cx.run_until_parked();
        let chip = cx
            .debug_bounds("composer-access")
            .expect("the access chip is drawn")
            .center();
        cx.simulate_click(chip, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, _| composer.access_menu.is_some()),
            "first click opens the access menu"
        );
        assert!(cx.debug_bounds("menu-item-0").is_some());

        cx.simulate_click(chip, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, _| composer.access_menu.is_none()),
            "second click on the access chip closes its menu"
        );
        assert!(cx.debug_bounds("menu-item-0").is_none());
    }

    #[gpui::test]
    fn clicking_the_attach_button_again_closes_its_menu(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        cx.run_until_parked();
        let attach = cx
            .debug_bounds("composer-attach")
            .expect("the attach button is drawn")
            .center();
        cx.simulate_click(attach, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, _| composer.attach_menu.is_some()),
            "first click opens the attach menu"
        );
        assert!(cx.debug_bounds("menu-item-0").is_some());

        cx.simulate_click(attach, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, _| composer.attach_menu.is_none()),
            "second click on the attach button closes its menu"
        );
        assert!(cx.debug_bounds("menu-item-0").is_none());
    }

    #[gpui::test]
    fn clicking_the_model_chip_while_the_access_menu_is_open_dismisses_the_menu_and_opens_the_picker(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        cx.run_until_parked();
        let chip = cx
            .debug_bounds("composer-access")
            .expect("the access chip is drawn")
            .center();
        cx.simulate_click(chip, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(composer.read_with(cx, |composer, _| composer.access_menu.is_some()));

        let model_chip = cx
            .debug_bounds("model-picker-trigger")
            .expect("the model chip is drawn")
            .center();
        cx.simulate_click(model_chip, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, _| composer.access_menu.is_none()),
            "clicking the model chip dismisses the access menu"
        );
        assert!(
            composer.read_with(cx, |composer, cx| composer.picker().read(cx).is_open()),
            "clicking the model chip opens the model picker in the same click"
        );
        assert!(cx.debug_bounds("model-picker-dialog").is_some());
    }

    #[gpui::test]
    fn updating_agents_or_choice_keeps_an_open_model_picker_open(cx: &mut TestAppContext) {
        use crate::components::model_picker::ModelList;

        let (composer, cx) = composer_in(cx);
        cx.run_until_parked();
        let model_chip = cx
            .debug_bounds("model-picker-trigger")
            .expect("the model chip is drawn")
            .center();
        cx.simulate_click(model_chip, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(composer.read_with(cx, |composer, cx| composer.picker().read(cx).is_open()));

        let mut loading = offered(AgentKind::Claude, "opus");
        loading.list = ModelList::Loading;
        composer.update(cx, |composer, cx| {
            composer.set_picker_agents(vec![loading], None, cx)
        });
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, cx| composer.picker().read(cx).is_open()),
            "an on-demand Loading update must not close the open picker"
        );
        assert!(cx.debug_bounds("model-picker-listing-progress").is_some());

        composer.update(cx, |composer, cx| {
            composer.set_picker_agents(
                vec![
                    offered(AgentKind::Claude, "opus"),
                    offered(AgentKind::Codex, "codex"),
                ],
                None,
                cx,
            )
        });
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, cx| composer.picker().read(cx).is_open()),
            "a finished Loaded update must keep the open picker open"
        );
        assert!(cx.debug_bounds("model-picker-listing-progress").is_none());

        composer.update(cx, |composer, cx| {
            composer.set_picker_choice(
                Choice {
                    model: "codex".into(),
                    effort: None,
                    fast: false,
                },
                cx,
            )
        });
        cx.run_until_parked();
        assert!(
            composer.read_with(cx, |composer, cx| composer.picker().read(cx).is_open()),
            "updating the choice while open must keep the picker open"
        );
    }

    fn sample_mentions() -> Vec<MentionItem> {
        vec![
            MentionItem {
                id: "claude".into(),
                kind: MentionKind::Agent,
                agent: Some(AgentKind::Claude),
                label: "Claude".into(),
                detail: Some("Ready".into()),
                insert: "@agent:claude".into(),
            },
            MentionItem {
                id: "src/main.rs".into(),
                kind: MentionKind::File,
                agent: None,
                label: "src/main.rs".into(),
                detail: Some("Workspace file".into()),
                insert: "@file:src/main.rs".into(),
            },
            MentionItem {
                id: "s-1".into(),
                kind: MentionKind::Session,
                agent: None,
                label: "Fix auth".into(),
                detail: Some("Session · Claude".into()),
                insert: "@session:s-1".into(),
            },
        ]
    }

    #[gpui::test]
    fn typing_at_opens_mention_menu_inserts_inline_pills_with_icons_and_deletes_atomically_on_backspace(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("review @");
        cx.run_until_parked();
        assert!(composer.read_with(cx, |composer, _| composer.mention_menu_open()));
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| *event == ComposerEvent::MentionQuery(Some(String::new())))
        );

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(sample_mentions(), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-mention-menu").is_some());
        assert!(
            cx.debug_bounds("composer-mention-agent-icon-0").is_some(),
            "agent suggestions render their agent brand icon"
        );
        assert!(
            cx.debug_bounds("composer-mention-file-icon-1").is_some(),
            "file suggestions render their file-type icon"
        );
        assert!(cx.debug_bounds("composer-mention-file-icon-2").is_none());
        assert!(cx.debug_bounds("composer-mention-agent-icon-2").is_none());

        // Move down to File (`src/main.rs`) and pick with Enter -> inserts inline pill at cursor inside TextArea.
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert!(!composer.read_with(cx, |composer, _| composer.mention_menu_open()));
        assert_eq!(draft_of(&composer, cx), "review @file:src/main.rs ");
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.mention_chips().len()),
            1
        );
        assert!(
            cx.debug_bounds("composer-mention-chip-1").is_none(),
            "no top chip row"
        );
        assert!(cx.debug_bounds("composer-inline-mention-1").is_some());
        assert!(
            cx.debug_bounds("composer-inline-mention-file-icon-1")
                .is_some()
        );
        assert!(cx.debug_bounds("composer-inline-mention-kind-1").is_some());

        // Insert a Session mention pill inline via click as well.
        cx.simulate_input("this @fix");
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(vec![sample_mentions()[2].clone()], cx);
        });
        cx.run_until_parked();
        let row = cx
            .debug_bounds("composer-mention-row-0")
            .expect("session row drawn")
            .center();
        cx.simulate_click(row, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.mention_chips().len()),
            2
        );
        assert_eq!(
            draft_of(&composer, cx),
            "review @file:src/main.rs this @session:s-1 "
        );
        assert!(cx.debug_bounds("composer-inline-mention-2").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-icon-2").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-kind-2").is_some());

        // Backspace deletes trailing space, then next Backspace deletes `@session:s-1` atomically.
        cx.simulate_keystrokes("backspace backspace");
        cx.run_until_parked();
        assert_eq!(draft_of(&composer, cx), "review @file:src/main.rs this ");
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.mention_chips().len()),
            1
        );
        assert!(cx.debug_bounds("composer-inline-mention-2").is_none());
        assert!(events.borrow().contains(&ComposerEvent::MentionRemoved(2)));

        // Sending preserves the remaining inline token at its exact position in the draft.
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().contains(&ComposerEvent::Send(
            "review @file:src/main.rs this".to_owned()
        )));
    }

    #[gpui::test]
    fn escape_dismisses_open_mention_menu_without_clearing_text(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("ask @cl");
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(sample_mentions(), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-mention-menu").is_some());

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!composer.read_with(cx, |composer, _| composer.mention_menu_open()));
        assert!(cx.debug_bounds("composer-mention-menu").is_none());
        assert_eq!(draft_of(&composer, cx), "ask @cl");
    }

    #[gpui::test]
    fn bot_mention_rows_render_team_character_marks_and_prefix_insert_keeps_menu_open(
        cx: &mut TestAppContext,
    ) {
        use crate::components::team_character::{CharacterState, TeamShape};

        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("@");
        cx.run_until_parked();

        let suggestions = vec![
            MentionItem::bot(
                "coordinator",
                "Coordinator",
                "@Coordinator",
                TeamShape::Triangle,
                CharacterState::Working,
            )
            .detail("Coordinator"),
            MentionItem::bot(
                "b1",
                "Mara",
                "@Mara",
                TeamShape::Circle,
                CharacterState::Idle,
            )
            .detail("Lead bot"),
            MentionItem::new("t2", MentionKind::Team, "Design", "@team:Design").detail("Team"),
            MentionItem::new("p1", MentionKind::Project, "API", "@project:API").detail("Project"),
            MentionItem::new("file:", MentionKind::File, "@file:", "@file:").detail("Team files"),
        ];

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(suggestions, cx);
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("composer-mention-menu").is_some());
        assert!(
            cx.debug_bounds("composer-mention-bot-char-0").is_some(),
            "Coordinator row renders TeamCharacterMark"
        );
        assert!(
            cx.debug_bounds("composer-mention-bot-char-1").is_some(),
            "User bot row renders TeamCharacterMark"
        );
        assert!(cx.debug_bounds("composer-mention-bot-char-2").is_none());
        assert!(cx.debug_bounds("composer-mention-bot-char-3").is_none());
        assert!(cx.debug_bounds("composer-mention-file-icon-4").is_some());

        // Picking `@file:` inserts without trailing space so the user can keep narrowing files.
        let file_prefix_row = cx
            .debug_bounds("composer-mention-row-4")
            .expect("@file: row drawn")
            .center();
        cx.simulate_click(file_prefix_row, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(draft_of(&composer, cx), "@file:");
        assert!(
            composer.read_with(cx, |composer, _| composer.mention_menu_open()),
            "prefix mention ending in ':' keeps the menu open"
        );

        // Picking a bot mention inserts an inline pill with TeamCharacterMark and closes the menu.
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(
                vec![
                    MentionItem::bot(
                        "b1",
                        "Mara",
                        "@Mara",
                        TeamShape::Circle,
                        CharacterState::Idle,
                    )
                    .detail("Lead bot"),
                ],
                cx,
            );
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(draft_of(&composer, cx), "@Mara ");
        assert!(!composer.read_with(cx, |composer, _| composer.mention_menu_open()));
        assert_eq!(
            composer.read_with(cx, |composer, _| composer.mention_chips().len()),
            1
        );
        assert!(cx.debug_bounds("composer-mention-chip-1").is_none());
        assert!(cx.debug_bounds("composer-inline-mention-1").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-char-1").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-kind-1").is_some());
    }

    #[gpui::test]
    fn file_mention_rows_render_file_type_icons_for_paths_and_leave_sessions_alone(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("@");
        cx.run_until_parked();

        let suggestions = vec![
            MentionItem {
                id: "docs/guide.html".into(),
                kind: MentionKind::File,
                agent: None,
                label: "docs/guide.html".into(),
                detail: Some("Workspace file".into()),
                insert: "@file:docs/guide.html".into(),
            },
            MentionItem {
                id: "reports\\annual.pdf".into(),
                kind: MentionKind::File,
                agent: None,
                label: "reports\\annual.pdf".into(),
                detail: Some("Workspace file".into()),
                insert: "@file:reports\\annual.pdf".into(),
            },
            MentionItem {
                id: "CLAUDE.md".into(),
                kind: MentionKind::File,
                agent: None,
                label: "CLAUDE.md".into(),
                detail: Some("Workspace file".into()),
                insert: "@file:CLAUDE.md".into(),
            },
            MentionItem {
                id: ".env".into(),
                kind: MentionKind::File,
                agent: None,
                label: ".env".into(),
                detail: Some("Workspace file".into()),
                insert: "@file:.env".into(),
            },
            MentionItem {
                id: ".atl".into(),
                kind: MentionKind::File,
                agent: None,
                label: ".atl".into(),
                detail: Some("Workspace file".into()),
                insert: "@file:.atl".into(),
            },
            MentionItem {
                id: "s-1".into(),
                kind: MentionKind::Session,
                agent: None,
                label: "Fix auth".into(),
                detail: Some("Session · Claude".into()),
                insert: "@session:s-1".into(),
            },
        ];

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(suggestions, cx);
        });
        cx.run_until_parked();

        for selector in [
            "composer-mention-file-icon-0",
            "composer-mention-file-icon-1",
            "composer-mention-file-icon-2",
            "composer-mention-file-icon-3",
            "composer-mention-file-icon-4",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "file mention row must render {selector}"
            );
        }
        assert!(cx.debug_bounds("composer-mention-file-icon-5").is_none());
        assert!(cx.debug_bounds("composer-mention-agent-icon-5").is_none());
    }

    #[gpui::test]
    fn folder_mention_renders_folder_icon_in_menu_and_inline_pill(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("@identia");
        cx.run_until_parked();

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(
                vec![
                    MentionItem::new(
                        "docs/identia",
                        MentionKind::Folder,
                        "docs/identia",
                        "@folder:docs/identia",
                    )
                    .detail("Project folder"),
                ],
                cx,
            );
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("composer-mention-folder-icon-0").is_some());
        assert!(cx.debug_bounds("composer-mention-file-icon-0").is_none());

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("composer-inline-mention-folder-icon-1")
                .is_some()
        );
        assert!(
            cx.debug_bounds("composer-inline-mention-file-icon-1")
                .is_none()
        );
        composer.read_with(cx, |c, cx| {
            let chips = c.mention_chips();
            assert_eq!(chips.len(), 1);
            assert_eq!(chips[0].kind, MentionKind::Folder);
            assert_eq!(c.composed_draft(cx), "@folder:docs/identia");
        });
        cx.simulate_keystrokes("enter");
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::Send("@folder:docs/identia".to_owned()))
        );
    }

    #[gpui::test]
    fn room_configured_composer_has_no_receiver_dropdown_and_routes_via_at_mentions(
        cx: &mut TestAppContext,
    ) {
        use crate::components::team_character::{CharacterState, TeamShape};

        cx.update(bind_keys);
        let (composer, cx) = cx.add_window_view(|_, cx| {
            Composer::new(picker_state(), access(), cx)
                .placeholder("Ask the team, or name a bot with @", cx)
                .attach(false)
                .model_picker(false)
                .voice(false)
                .queueing(false)
        });
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        assert!(cx.debug_bounds("composer-access").is_some());
        assert!(cx.debug_bounds("button:room-receiver").is_none());

        cx.simulate_input("@ma");
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(
                vec![
                    MentionItem::bot(
                        "b1",
                        "Mara",
                        "@Mara",
                        TeamShape::Hexagon,
                        CharacterState::Idle,
                    )
                    .detail("Reviewer"),
                ],
                cx,
            );
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(composer.read_with(cx, |c, _| c.mention_chips().len()), 1);

        // Continuing to type after picking an inline mention preserves the pill and sends inline tokens.
        cx.simulate_input("check the logs");
        cx.run_until_parked();
        assert_eq!(composer.read_with(cx, |c, _| c.mention_chips().len()), 1);

        cx.simulate_keystrokes("enter");
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::Send("@Mara check the logs".to_owned()))
        );
    }

    #[gpui::test]
    fn each_new_query_gets_a_new_id_so_an_older_search_can_be_dropped(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("@");
        let opened = composer.read_with(cx, |composer, _| composer.mention_query_id());
        cx.simulate_input("c");
        let typed = composer.read_with(cx, |composer, _| composer.mention_query_id());
        assert!(typed > opened, "a new query gets a new id");
        cx.simulate_input(" ");
        let closed = composer.read_with(cx, |composer, _| composer.mention_query_id());
        assert_eq!(closed, typed, "closing the menu starts no new query");
    }

    #[gpui::test]
    fn highlighted_mention_item_stays_highlighted_when_suggestions_are_replaced(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);
        cx.simulate_input("@");
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(sample_mentions(), cx);
        });
        cx.simulate_keystrokes("down");
        assert_eq!(composer.read_with(cx, |c, _| c.mention_active), 1);

        let mut reordered = sample_mentions();
        let file = reordered.remove(1);
        reordered.push(file);
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(reordered, cx);
        });
        assert_eq!(
            composer.read_with(cx, |c, _| c.mention_active),
            2,
            "the highlighted item stays highlighted wherever it moves in the replaced list"
        );

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(vec![sample_mentions()[0].clone()], cx);
        });
        assert_eq!(
            composer.read_with(cx, |c, _| c.mention_active),
            0,
            "the first row is highlighted when the highlighted item disappears"
        );
    }

    #[gpui::test]
    fn narrow_bottom_row_with_long_access_and_model_stays_inside_composer(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let long_access = vec![AccessMode {
            name: "The CLI's default (Auto)".into(),
            icon: IconName::Shield,
            bypass: false,
        }];
        for (width, attach) in [(320.0_f32, false), (360.0, true), (480.0, true)] {
            let modes = long_access.clone();
            let (view, cx) = cx.add_window_view(move |_, cx| AtWidth {
                composer: cx.new(|cx| {
                    Composer::new(picker_state(), modes, cx)
                        .attach(attach)
                        .voice(true)
                }),
                width: gpui::px(width),
            });
            let composer = view.read_with(cx, |view, _| view.composer.clone());
            composer.update(cx, |composer, cx| {
                composer.set_access_details(vec![Some("Uses the agent default".into())], cx);
            });
            cx.run_until_parked();
            let column = cx
                .debug_bounds("composer-column")
                .expect("the composer is drawn");
            let primary = cx
                .debug_bounds("composer-primary")
                .expect("the primary button is drawn");
            let model = cx
                .debug_bounds("model-picker-trigger")
                .expect("the model chip is drawn");
            assert!(
                primary.right() <= column.right() + gpui::px(0.5),
                "primary button stays inside composer at {width} px: {primary:?} vs {column:?}"
            );
            assert!(
                model.right() <= column.right() + gpui::px(0.5),
                "model chip stays inside composer at {width} px: {model:?} vs {column:?}"
            );
        }
    }

    #[gpui::test]
    fn slash_command_trigger_discovers_filters_inserts_inline_pill_and_keeps_at_mentions(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("/");
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::MentionQuery(Some("/".to_owned()))),
            "{:?}",
            events.borrow()
        );

        let slash_items = vec![
            MentionItem::new(
                "massorca:swarm",
                MentionKind::Command,
                "/massorca:swarm",
                "/massorca:swarm",
            )
            .detail("Promote this session to Swarm Coordinator"),
            MentionItem::new(
                "massorca:boost",
                MentionKind::Command,
                "/massorca:boost",
                "/massorca:boost",
            )
            .detail("Deep research and synthesis"),
            MentionItem::new(
                "massorca:plan",
                MentionKind::Command,
                "/massorca:plan",
                "/massorca:plan",
            )
            .detail("Strictly read-only plan"),
        ];
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(slash_items, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-mention-menu").is_some());

        // Narrow with `sw` and confirm with Enter -> inserts inline Command pill with trailing space.
        cx.simulate_input("sw");
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::MentionQuery(Some("/sw".to_owned())))
        );
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(
                vec![
                    MentionItem::new(
                        "massorca:swarm",
                        MentionKind::Command,
                        "/massorca:swarm",
                        "/massorca:swarm",
                    )
                    .detail("Promote this session to Swarm Coordinator"),
                ],
                cx,
            );
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert!(!composer.read_with(cx, |c, _| c.mention_menu_open()));
        assert_eq!(draft_of(&composer, cx), "/massorca:swarm ");
        assert!(cx.debug_bounds("composer-inline-mention-1").is_some());

        // Typing objective text plus an `@` mention still triggers `@` autocomplete without regression.
        cx.simulate_input("ship feature with @cl");
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::MentionQuery(Some("cl".to_owned()))),
            "{:?}",
            events.borrow()
        );
        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(vec![sample_mentions()[0].clone()], cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        composer.read_with(cx, |c, cx| {
            let chips = c.mention_chips();
            assert_eq!(chips.len(), 2);
            assert_eq!(chips[0].kind, MentionKind::Command);
            assert_eq!(chips[0].insert, "/massorca:swarm");
            assert_eq!(chips[1].kind, MentionKind::Agent);
            assert_eq!(
                c.composed_draft(cx),
                "/massorca:swarm ship feature with @agent:claude"
            );
        });
    }

    #[gpui::test]
    fn grill_me_slash_command_filters_and_inserts_inline_command_pill(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        cx.simulate_input("/gr");
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::MentionQuery(Some("/gr".to_owned()))),
            "{:?}",
            events.borrow()
        );

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(
                vec![
                    MentionItem::new(
                        "massorca:grill-me",
                        MentionKind::Command,
                        "/massorca:grill-me",
                        "/massorca:grill-me",
                    )
                    .detail("Strictly read-only design interview"),
                ],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-mention-menu").is_some());

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert!(!composer.read_with(cx, |c, _| c.mention_menu_open()));
        assert_eq!(draft_of(&composer, cx), "/massorca:grill-me ");
        assert!(cx.debug_bounds("composer-inline-mention-1").is_some());

        cx.simulate_input("review auth architecture");
        cx.run_until_parked();
        composer.read_with(cx, |c, cx| {
            let chips = c.mention_chips();
            assert_eq!(chips.len(), 1);
            assert_eq!(chips[0].kind, MentionKind::Command);
            assert_eq!(chips[0].insert, "/massorca:grill-me");
            assert_eq!(
                c.composed_draft(cx),
                "/massorca:grill-me review auth architecture"
            );
        });
    }

    #[gpui::test]
    fn element_annotation_chips_render_edit_remove_and_serialize_into_send(
        cx: &mut TestAppContext,
    ) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        let id = composer.update(cx, |c, cx| {
            c.add_element_annotation(
                ElementAnnotation {
                    id: 0,
                    tab_id: Some("browser-1".into()),
                    tag: "button".into(),
                    selector: "main > button#submit-btn".into(),
                    element_id: Some("submit-btn".into()),
                    classes: vec!["primary".into()],
                    display_name: "Save".into(),
                    text_snippet: "Save".into(),
                    bounds: ElementBounds {
                        x: 20,
                        y: 40,
                        width: 120,
                        height: 36,
                    },
                    page_url: "http://localhost:3000/form".into(),
                    page_title: "Form".into(),
                    comment: "Increase padding".into(),
                    preview: None,
                },
                cx,
            )
        });
        assert_eq!(id, 1);
        cx.run_until_parked();

        // Chip is drawn and Send is enabled even without extra typed text.
        assert!(cx.debug_bounds("composer-annotation-chip-1").is_some());
        assert_eq!(
            composer.read_with(cx, |c, cx| c.primary_action(cx)),
            PrimaryAction::Send
        );

        // Clicking the chip opens the inline comment editor with visual preview; typing & clicking Save updates it.
        let chip = cx
            .debug_bounds("composer-annotation-chip-1")
            .expect("annotation chip is drawn")
            .center();
        cx.simulate_click(chip, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-annotation-editor").is_some());
        assert!(
            cx.debug_bounds("composer-annotation-editor-preview")
                .is_some()
        );

        cx.simulate_input("Make button pill-shaped");
        let save = cx
            .debug_bounds("composer-annotation-edit-save")
            .expect("save button drawn")
            .center();
        cx.simulate_click(save, gpui::Modifiers::none());
        cx.run_until_parked();

        assert!(cx.debug_bounds("composer-annotation-editor").is_none());
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::UpdateElementAnnotation {
                    id: 1,
                    comment: "Make button pill-shaped".into(),
                })
        );
        let composed = composer.read_with(cx, |c, cx| c.composed_draft(cx));
        assert!(composed.contains("[Browser Element Annotations]"));
        assert!(composed.contains("main > button#submit-btn"));
        assert!(composed.contains("Comment: Make button pill-shaped"));

        // Sending emits the serialized prompt containing the annotation and comment.
        let primary = cx
            .debug_bounds("composer-primary")
            .expect("send button drawn")
            .center();
        cx.simulate_click(primary, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            events.borrow().iter().any(|ev| matches!(
                ev,
                ComposerEvent::Send(text)
                    if text.contains("[Browser Element Annotations]")
                        && text.contains("Make button pill-shaped")
            )),
            "expected Send with serialized annotation: {:?}",
            events.borrow()
        );

        // Removing the chip via its X button drops it cleanly and disables Send on empty draft.
        let remove = cx
            .debug_bounds("annotation-remove-1")
            .expect("remove button drawn")
            .center();
        cx.simulate_click(remove, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-annotation-chip-1").is_none());
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::RemoveElementAnnotation(1))
        );
        assert_eq!(
            composer.read_with(cx, |c, cx| c.primary_action(cx)),
            PrimaryAction::Disabled
        );
    }

    #[gpui::test]
    fn element_annotation_with_png_preview_renders_visual_preview_in_editor(
        cx: &mut TestAppContext,
    ) {
        // Minimal valid 1x1 transparent PNG.
        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let (composer, cx) = composer_in(cx);
        focus_and_draw(&composer, cx);

        let preview = ElementPreview::from_png(TINY_PNG.to_vec(), 272, 92).expect("valid png");
        composer.update(cx, |c, cx| {
            c.add_element_annotation(
                ElementAnnotation {
                    id: 0,
                    tab_id: Some("browser-1".into()),
                    tag: "svg".into(),
                    selector: "div#sI1XGe > div.naW5gc:nth-of-type(1) > svg.ESTs9d".into(),
                    element_id: None,
                    classes: vec!["ESTs9d".into()],
                    display_name: "Google".into(),
                    text_snippet: "Google".into(),
                    bounds: ElementBounds {
                        x: 100,
                        y: 60,
                        width: 272,
                        height: 92,
                    },
                    page_url: "https://www.google.com/".into(),
                    page_title: "Google".into(),
                    comment: "Change to Guugle".into(),
                    preview: Some(preview),
                },
                cx,
            );
        });
        cx.run_until_parked();

        let chip_bounds = cx
            .debug_bounds("composer-annotation-chip-1")
            .expect("annotation chip is drawn");
        cx.simulate_click(chip_bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();

        assert!(cx.debug_bounds("composer-annotation-editor").is_some());
        assert!(
            cx.debug_bounds("composer-annotation-editor-preview")
                .is_some()
        );
    }

    #[gpui::test]
    fn eight_attachment_chips_are_all_reachable_and_removable(cx: &mut TestAppContext) {
        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        composer.update(cx, |composer, cx| {
            composer.set_attachments(
                (0..8)
                    .map(|id| Attachment {
                        id,
                        name: format!("attachment-{id}.png").into(),
                    })
                    .collect(),
                cx,
            );
        });
        cx.run_until_parked();

        for (id, chip_selector, remove_selector) in [
            (0, "composer-attachment-chip-0", "chip-remove-0"),
            (1, "composer-attachment-chip-1", "chip-remove-1"),
            (2, "composer-attachment-chip-2", "chip-remove-2"),
            (3, "composer-attachment-chip-3", "chip-remove-3"),
            (4, "composer-attachment-chip-4", "chip-remove-4"),
            (5, "composer-attachment-chip-5", "chip-remove-5"),
            (6, "composer-attachment-chip-6", "chip-remove-6"),
            (7, "composer-attachment-chip-7", "chip-remove-7"),
        ] {
            assert!(
                cx.debug_bounds(chip_selector).is_some(),
                "attachment chip {id} is drawn"
            );
            let remove = cx
                .debug_bounds(remove_selector)
                .unwrap_or_else(|| panic!("remove button {id} is reachable"))
                .center();
            cx.simulate_click(remove, gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(
                events
                    .borrow()
                    .contains(&ComposerEvent::RemoveAttachment(id)),
                "remove button {id} emits its attachment id"
            );
        }
    }

    #[gpui::test]
    fn paste_image_and_external_paths_forward_to_composer_events_and_render_preview_chips(
        cx: &mut TestAppContext,
    ) {
        use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};
        use std::sync::Arc;

        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];

        let (composer, cx) = composer_in(cx);
        let events = record(&composer, cx);
        focus_and_draw(&composer, cx);

        let img = Image::from_bytes(ImageFormat::Png, TINY_PNG.to_vec());
        cx.write_to_clipboard(ClipboardItem::new_image(&img));
        cx.simulate_keystrokes("secondary-v");
        cx.run_until_parked();
        assert_eq!(*events.borrow(), vec![ComposerEvent::PasteFromClipboard]);

        events.borrow_mut().clear();
        let pasted_path = PathBuf::from("/tmp/diagram.png");
        cx.write_to_clipboard(ClipboardItem::from(ClipboardEntry::ExternalPaths(
            ExternalPaths(vec![pasted_path.clone()].into()),
        )));
        cx.simulate_keystrokes("secondary-v");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            vec![ComposerEvent::DroppedFiles(vec![pasted_path])]
        );
        assert_eq!(draft_of(&composer, cx), "");

        // Setting an attachment with an image preview enables Send even with an empty draft
        // and renders a thumbnail chip with a removable button.
        let mut previews = HashMap::new();
        previews.insert(
            7,
            AttachmentPreview::image(Arc::new(img), 1, 1, Some(SharedString::from("67 B"))),
        );
        composer.update(cx, |c, cx| {
            c.set_attachments(
                vec![Attachment {
                    id: 7,
                    name: "pasted-image-1.png".into(),
                }],
                cx,
            );
            c.set_attachment_previews(previews, cx);
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("composer-attachment-chip-7").is_some());
        assert!(cx.debug_bounds("composer-attachment-thumb-7").is_some());
        assert_eq!(
            composer.read_with(cx, |c, cx| c.primary_action(cx)),
            PrimaryAction::Send
        );

        let remove = cx
            .debug_bounds("chip-remove-7")
            .expect("remove button drawn")
            .center();
        cx.simulate_click(remove, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .contains(&ComposerEvent::RemoveAttachment(7))
        );
    }

    #[test]
    fn mention_menu_uses_16px_panel_corners_clips_overflow_and_nests_row_radius() {
        use super::chrome::{mention_menu_row_radius, mention_menu_surface};
        use crate::theme::Theme;
        use crate::tokens::{Appearance, RADIUS_2XL, RADIUS_MD, RADIUS_XL};
        use gpui::{AbsoluteLength, Overflow, Styled};

        let expected = Some(AbsoluteLength::Pixels(gpui::px(RADIUS_2XL)));
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::new(appearance);
            let mut panel = mention_menu_surface(&theme);
            let style = panel.style();
            assert_eq!(style.corner_radii.top_left, expected);
            assert_eq!(style.corner_radii.top_right, expected);
            assert_eq!(style.corner_radii.bottom_right, expected);
            assert_eq!(style.corner_radii.bottom_left, expected);
            assert_eq!(style.overflow.x, Some(Overflow::Hidden));
            assert_eq!(style.overflow.y, Some(Overflow::Hidden));
        }
        assert_eq!(mention_menu_row_radius(), RADIUS_XL);
        assert!(mention_menu_row_radius() >= RADIUS_MD);
    }

    #[test]
    fn composer_surface_has_no_resting_border_and_reserves_width_for_state_borders() {
        use super::chrome::composer_surface;
        use crate::theme::Theme;
        use crate::tokens::{Appearance, RADIUS_2XL};
        use gpui::{AbsoluteLength, Styled};

        let expected_radius = Some(AbsoluteLength::Pixels(gpui::px(RADIUS_2XL)));
        let one_px = Some(AbsoluteLength::Pixels(gpui::px(1.0)));
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::new(appearance);
            let mut surface = composer_surface(&theme);
            let style = surface.style();
            assert_eq!(style.corner_radii.top_left, expected_radius);
            assert_eq!(style.corner_radii.top_right, expected_radius);
            assert_eq!(style.corner_radii.bottom_right, expected_radius);
            assert_eq!(style.corner_radii.bottom_left, expected_radius);
            assert_eq!(style.border_widths.top, one_px);
            assert_eq!(style.border_widths.right, one_px);
            assert_eq!(style.border_widths.bottom, one_px);
            assert_eq!(style.border_widths.left, one_px);
            assert!(
                style
                    .border_color
                    .is_some_and(|color| color.is_transparent()),
                "resting composer draws no border ({appearance:?})"
            );
        }
    }
}
