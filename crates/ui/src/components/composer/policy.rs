//! The composer's rules without a window: what the primary button does, what Enter and
//! Escape mean, which sent messages Up and Down recall, how attachments and names fit,
//! and `@` mention parsing/serialization.

use std::cmp::Ordering;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use gpui::{Image, ImageFormat, ImageSource, SharedString};

use crate::components::agent_icon::AgentKind;
use crate::components::team_character::{CharacterState, TeamShape};

/// Character shape and live state rendered beside a bot mention in the composer menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MentionCharacter {
    pub shape: TeamShape,
    pub state: CharacterState,
}

impl MentionCharacter {
    fn sort_key(self) -> (u8, u8) {
        (self.shape as u8, self.state as u8)
    }
}

impl PartialOrd for MentionCharacter {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MentionCharacter {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

/// Kind of entity referenced by an `@` mention chip in the composer (AG-37).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MentionKind {
    Agent,
    File,
    Folder,
    Session,
    Bot(Option<MentionCharacter>),
    Team,
    Project,
    Command,
}

impl MentionKind {
    /// Human-readable label shown on the mention menu badge and chip tooltip.
    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::File => "File",
            Self::Folder => "Folder",
            Self::Session => "Session",
            Self::Bot(_) => "Bot",
            Self::Team => "Team",
            Self::Project => "Project",
            Self::Command => "Command",
        }
    }

    fn sort_key(self) -> (u8, Option<MentionCharacter>) {
        match self {
            Self::Agent => (0, None),
            Self::File => (1, None),
            Self::Folder => (1, None),
            Self::Session => (2, None),
            Self::Bot(character) => (3, character),
            Self::Team => (4, None),
            Self::Project => (5, None),
            Self::Command => (6, None),
        }
    }
}

impl PartialOrd for MentionKind {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MentionKind {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

/// One candidate listed in the composer `@` mention menu (AG-37).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionItem {
    pub id: SharedString,
    pub kind: MentionKind,
    pub agent: Option<AgentKind>,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub insert: SharedString,
}

impl MentionItem {
    /// Creates a mention candidate with no agent or detail set yet.
    pub fn new(
        id: impl Into<SharedString>,
        kind: MentionKind,
        label: impl Into<SharedString>,
        insert: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            agent: None,
            label: label.into(),
            detail: None,
            insert: insert.into(),
        }
    }

    /// Creates a Bot Teams bot/role mention candidate carrying its character mark and live state.
    pub fn bot(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        insert: impl Into<SharedString>,
        shape: TeamShape,
        state: CharacterState,
    ) -> Self {
        Self::new(
            id,
            MentionKind::Bot(Some(MentionCharacter { shape, state })),
            label,
            insert,
        )
    }

    /// Attaches an agent brand icon to this candidate.
    pub fn agent(mut self, agent: Option<AgentKind>) -> Self {
        self.agent = agent;
        self
    }

    /// Attaches secondary detail text shown below the label.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Attaches or replaces the Bot Teams character icon for this candidate.
    pub fn character(mut self, shape: TeamShape, state: CharacterState) -> Self {
        self.kind = MentionKind::Bot(Some(MentionCharacter { shape, state }));
        self
    }
}

/// One typed `@` mention chip inserted into the composer (AG-37).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionChip {
    pub id: u64,
    pub kind: MentionKind,
    pub agent: Option<AgentKind>,
    pub key: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub insert: SharedString,
}

/// Detects an active `@<query>` token ending at byte `cursor` in `text`.
///
/// The `@` must sit at index 0 or immediately after whitespace so email-like strings
/// (`user@host`) do not trigger the mention menu. Returns `(byte_range, query)`.
pub fn mention_query_at(text: &str, cursor: usize) -> Option<(Range<usize>, &str)> {
    let mut cursor = cursor.min(text.len());
    while !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let before = &text[..cursor];
    if before.ends_with(char::is_whitespace) {
        return None;
    }
    let word_start = before.rfind(char::is_whitespace).map_or(0, |at| {
        at + before[at..].chars().next().map_or(1, char::len_utf8)
    });
    let word = &before[word_start..];
    let query = word.strip_prefix('@')?;
    Some((word_start..cursor, query))
}

/// Detects an active `/<command>` token ending at byte `cursor` in `text`.
///
/// The `/` must sit at index 0 or immediately after whitespace, and the remainder may only contain
/// command characters (ASCII alphanumeric, `:`, `-`, `_`) so paths like `src/lib.rs` or `/etc/hosts`
/// do not trigger command autocomplete. Returns `(byte_range, "/<query>")` including the leading `/`.
pub fn slash_command_query_at(text: &str, cursor: usize) -> Option<(Range<usize>, &str)> {
    let mut cursor = cursor.min(text.len());
    while !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let before = &text[..cursor];
    if before.ends_with(char::is_whitespace) {
        return None;
    }
    let word_start = before.rfind(char::is_whitespace).map_or(0, |at| {
        at + before[at..].chars().next().map_or(1, char::len_utf8)
    });
    let word = &before[word_start..];
    let body = word.strip_prefix('/')?;
    if !body
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ':' | '-' | '_'))
    {
        return None;
    }
    Some((word_start..cursor, word))
}

/// Detects an active `@` mention query or (when `allow_slash` is enabled) a `/` slash command query at `cursor`.
///
/// `@` queries return the text after `@`; `/` queries keep their leading `/` so callers can distinguish them.
pub fn composer_query_at(
    text: &str,
    cursor: usize,
    allow_slash: bool,
) -> Option<(Range<usize>, &str)> {
    if let Some(found) = mention_query_at(text, cursor) {
        return Some(found);
    }
    if allow_slash {
        return slash_command_query_at(text, cursor);
    }
    None
}

/// Combines inserted typed mention chips with the composer's draft text when sending.
pub fn compose_prompt_with_mentions(text: &str, chips: &[MentionChip]) -> String {
    if chips.is_empty() {
        return text.to_owned();
    }
    let mentions: Vec<&str> = chips.iter().map(|chip| chip.insert.as_ref()).collect();
    let prefix = mentions.join(" ");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        prefix
    } else {
        format!("{prefix} {trimmed}")
    }
}

/// Bounding box of an annotated DOM element in viewport CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ElementBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Bounded visual preview thumbnail captured when the user picks a DOM element.
#[derive(Clone)]
pub struct ElementPreview {
    image: Arc<Image>,
    pub width: u32,
    pub height: u32,
}

impl ElementPreview {
    /// Builds a cached GPUI image preview from validated PNG bytes and pixel dimensions.
    pub fn from_png(bytes: Vec<u8>, width: u32, height: u32) -> Option<Self> {
        if bytes.is_empty() || width == 0 || height == 0 {
            return None;
        }
        Some(Self {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
            width,
            height,
        })
    }

    /// Returns a cheap cloneable GPUI [`ImageSource`] sharing the underlying decoded image cache key.
    pub fn image_source(&self) -> ImageSource {
        ImageSource::from(Arc::clone(&self.image))
    }

    /// Raw encoded PNG bytes for inspection or tests.
    pub fn bytes(&self) -> &[u8] {
        self.image.bytes()
    }
}

impl fmt::Debug for ElementPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElementPreview")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes_len", &self.image.bytes().len())
            .finish()
    }
}

impl PartialEq for ElementPreview {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && (Arc::ptr_eq(&self.image, &other.image) || self.image.bytes() == other.image.bytes())
    }
}

impl Eq for ElementPreview {}

/// A DOM element captured from the embedded browser with an editable user comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementAnnotation {
    pub id: u64,
    /// Embedded browser tab ID that this element was picked from (for live agent control).
    pub tab_id: Option<SharedString>,
    pub tag: SharedString,
    /// Internal CSS selector sent to the agent (never shown as raw code to the user).
    pub selector: SharedString,
    pub element_id: Option<SharedString>,
    pub classes: Vec<SharedString>,
    /// Human-readable element label inferred from visible text, `aria-label`, `alt`, or role.
    pub display_name: SharedString,
    pub text_snippet: SharedString,
    pub bounds: ElementBounds,
    pub page_url: SharedString,
    pub page_title: SharedString,
    pub comment: SharedString,
    /// Optional bounded visual preview thumbnail captured right when the element was picked.
    pub preview: Option<ElementPreview>,
}

/// Maps an HTML/SVG tag name to a plain, user-facing element noun.
fn friendly_tag_label(tag: &str) -> &'static str {
    match tag.trim().to_ascii_lowercase().as_str() {
        "svg" => "Graphic",
        "img" | "picture" => "Image",
        "button" => "Button",
        "a" => "Link",
        "input" | "textarea" | "select" => "Input field",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "Heading",
        "nav" => "Navigation",
        "header" => "Header",
        "footer" => "Footer",
        "form" => "Form",
        "table" => "Table",
        "video" => "Video",
        "canvas" => "Canvas",
        "p" | "span" | "label" => "Text",
        "li" => "List item",
        "ul" | "ol" => "List",
        "section" | "article" | "main" | "aside" | "div" => "Section",
        _ => "Page element",
    }
}

/// Extracts a clean display host from `url` (e.g. `www.google.com` or `localhost:3000`).
fn url_display_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    if authority.is_empty() {
        None
    } else {
        Some(authority.to_owned())
    }
}

fn clean_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl ElementAnnotation {
    /// Compact internal DOM identity such as `button#save.primary` (for agent prompts only).
    pub fn element_badge(&self) -> String {
        let tag = if self.tag.trim().is_empty() {
            "element"
        } else {
            self.tag.trim()
        };
        let mut badge = tag.to_owned();
        if let Some(el_id) = self
            .element_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            badge.push('#');
            badge.push_str(el_id);
        }
        for class in self
            .classes
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .take(2)
        {
            badge.push('.');
            badge.push_str(class);
        }
        badge
    }

    /// Clean human-readable label for the user UI (never exposes raw CSS selectors or obfuscated classes).
    pub fn friendly_label(&self) -> String {
        let explicit = clean_single_line(self.display_name.as_ref());
        if !explicit.is_empty() {
            return truncate_name(&explicit, 36);
        }
        let text = clean_single_line(self.text_snippet.as_ref());
        if !text.is_empty() {
            return truncate_name(&text, 36);
        }
        friendly_tag_label(self.tag.as_ref()).to_owned()
    }

    /// Clean human-readable page title or host label for tooltips and the comment editor.
    pub fn page_display_label(&self) -> Option<String> {
        let title = clean_single_line(self.page_title.as_ref());
        let host = url_display_host(self.page_url.as_ref());
        match (title.is_empty(), host) {
            (false, Some(host)) if !title.eq_ignore_ascii_case(&host) => {
                Some(format!("{} · {}", truncate_name(&title, 24), host))
            }
            (false, _) => Some(truncate_name(&title, 36)),
            (true, Some(host)) => Some(host),
            (true, None) => None,
        }
    }

    /// Concise human-readable label shown on the composer chip.
    pub fn chip_label(&self) -> String {
        let label = self.friendly_label();
        let comment = self.comment.trim();
        if comment.is_empty() {
            truncate_name(&label, 32)
        } else {
            format!(
                "{}: {}",
                truncate_name(&label, 18),
                truncate_name(comment, 28)
            )
        }
    }

    /// Accessible plain-text summary for hovering the chip (never contains raw CSS selectors).
    pub fn tooltip_text(&self) -> String {
        let mut lines = vec![self.friendly_label()];
        if let Some(page) = self.page_display_label() {
            lines.push(format!("Page: {page}"));
        }
        if !self.comment.trim().is_empty() {
            lines.push(format!("Comment: {}", self.comment.trim()));
        }
        lines.push("Click to edit comment".to_owned());
        lines.join("\n")
    }
}

/// Serializes attached browser element annotations into a structured internal context block for the agent.
pub fn serialize_element_annotations(annotations: &[ElementAnnotation]) -> String {
    if annotations.is_empty() {
        return String::new();
    }
    let mut out = String::from("[Browser Element Annotations]\n");
    for (index, ann) in annotations.iter().enumerate() {
        let badge = ann.element_badge();
        let selector = ann.selector.trim();
        if selector.is_empty() || selector == badge {
            out.push_str(&format!("{}. `<{badge}>`\n", index + 1));
        } else {
            out.push_str(&format!("{}. `<{badge}>` (`{selector}`)\n", index + 1));
        }
        if let Some(tab_id) = ann
            .tab_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!("   - Tab: {tab_id}\n"));
        }
        let title = ann.page_title.trim();
        let url = ann.page_url.trim();
        match (title.is_empty(), url.is_empty()) {
            (false, false) => out.push_str(&format!("   - Page: {title} ({url})\n")),
            (true, false) => out.push_str(&format!("   - Page: {url}\n")),
            (false, true) => out.push_str(&format!("   - Page: {title}\n")),
            (true, true) => {}
        }
        if !ann.text_snippet.trim().is_empty() {
            out.push_str(&format!("   - Text: \"{}\"\n", ann.text_snippet.trim()));
        }
        if ann.bounds.width > 0 || ann.bounds.height > 0 {
            out.push_str(&format!(
                "   - Bounds: x={}, y={}, {}x{}\n",
                ann.bounds.x, ann.bounds.y, ann.bounds.width, ann.bounds.height
            ));
        }
        if !ann.comment.trim().is_empty() {
            out.push_str(&format!("   - Comment: {}\n", ann.comment.trim()));
        }
    }
    out.push_str(
        "Live embedded browser control: you can inspect and apply live visual/DOM changes directly in MassOrca's embedded browser using `massorca browser tabs`, `massorca browser inspect [--tab <id>] [--selector <css>]`, `massorca browser eval <js> [--tab <id>]`, or `massorca browser navigate <url> [--tab <id>]` (or edit source files if this is a local workspace app).",
    );
    out.trim_end().to_owned()
}

/// Builds clean, human-readable user message text (no raw CSS selectors) for the chat bubble
/// when sending browser element annotations alongside an optional typed message.
pub fn compose_user_display_with_annotations(
    text: &str,
    annotations: &[ElementAnnotation],
) -> String {
    let trimmed = text.trim();
    if annotations.is_empty() {
        return text.to_owned();
    }
    let summary: Vec<String> = annotations
        .iter()
        .map(|ann| {
            let label = ann.friendly_label();
            let comment = ann.comment.trim();
            if comment.is_empty() {
                format!("[{label}]")
            } else {
                format!("[{label}] {comment}")
            }
        })
        .collect();
    if trimmed.is_empty() {
        summary.join("\n")
    } else {
        format!("{}\n\n{trimmed}", summary.join("\n"))
    }
}

/// Combines attached browser element annotations with the composer's draft text when sending.
pub fn compose_prompt_with_annotations(text: &str, annotations: &[ElementAnnotation]) -> String {
    if annotations.is_empty() {
        return text.to_owned();
    }
    let block = serialize_element_annotations(annotations);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        block
    } else {
        format!("{block}\n\n{trimmed}")
    }
}

/// Finalizes a draft containing inline mention tokens for sending, trimming surrounding
/// whitespace added for cursor comfort while preserving plain drafts verbatim.
pub fn compose_inline_draft(text: &str, has_inline_mentions: bool) -> String {
    if has_inline_mentions {
        text.trim().to_owned()
    } else {
        text.to_owned()
    }
}

/// What the composer's state allows right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Situation {
    /// The agent is running a turn.
    pub agent_busy: bool,
    /// The host has confirmed the session state; false while it is unreachable.
    pub host_confirmed: bool,
    /// The session is archived or cannot take input, or sending waits (sign-in, no agent yet).
    pub disabled: bool,
    pub text_empty: bool,
    /// An IME composition is active; Enter confirms the composition instead.
    pub composing: bool,
    /// A message sent while the agent runs queues behind its turn; otherwise the button stops the run.
    pub queueing: bool,
    /// A message sent while the agent runs reaches it at once without stopping its turn (decision 0263): it is sent,
    /// not queued.
    pub live_input: bool,
}

/// What the primary button in the bottom row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimaryAction {
    Send,
    /// Queue the message behind the running turn.
    Queue,
    /// Stop the running turn (text empty, agent busy).
    Stop,
    Disabled,
}

/// The primary button: Stop when there is nothing to send and the agent runs, or while it runs
/// when the composer can neither queue nor send live; otherwise Send, or Queue while the agent runs
/// unless the message reaches it live. Send is disabled while the host is unreachable (the message
/// stays in the composer and is not queued).
pub fn primary_action(situation: Situation) -> PrimaryAction {
    let takes_input = situation.queueing || situation.live_input;
    if situation.agent_busy && (situation.text_empty || !takes_input) {
        return PrimaryAction::Stop;
    }
    if situation.text_empty {
        return PrimaryAction::Disabled;
    }
    if situation.disabled || !situation.host_confirmed {
        return PrimaryAction::Disabled;
    }
    if situation.agent_busy && !situation.live_input {
        PrimaryAction::Queue
    } else {
        PrimaryAction::Send
    }
}

/// What an Enter key press does. `modified` is Mod+Enter; Shift+Enter is a line break in the
/// text area itself and never reaches this rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterAction {
    Send,
    Queue,
    /// Insert a line break (the "Enter inserts a new line" setting).
    Newline,
    Nothing,
}

pub fn enter_action(
    situation: Situation,
    modified: bool,
    enter_inserts_newline: bool,
) -> EnterAction {
    if situation.composing {
        return EnterAction::Nothing;
    }
    if !modified && enter_inserts_newline {
        return EnterAction::Newline;
    }
    match primary_action(situation) {
        PrimaryAction::Send => EnterAction::Send,
        PrimaryAction::Queue => EnterAction::Queue,
        PrimaryAction::Stop | PrimaryAction::Disabled => EnterAction::Nothing,
    }
}

/// What an Escape key press does: while the agent runs with nothing typed, the first press
/// shows "Press Escape again to stop" and the second stops the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeAction {
    Nothing,
    ShowHint,
    Stop,
}

pub fn escape_action(agent_busy: bool, text_empty: bool, hint_shown: bool) -> EscapeAction {
    match (agent_busy && text_empty, hint_shown) {
        (false, _) => EscapeAction::Nothing,
        (true, false) => EscapeAction::ShowHint,
        (true, true) => EscapeAction::Stop,
    }
}

/// The messages sent in this composer, for Up (earlier) and Down (later).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentHistory {
    entries: Vec<String>,
    cursor: Option<usize>,
}

impl SentHistory {
    /// Records a sent message; blank text is not history.
    pub fn push(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.entries.push(text.to_owned());
        self.cursor = None;
    }

    /// Up: the message before the one shown, or the newest one first.
    pub fn older(&mut self) -> Option<String> {
        let next = match self.cursor {
            None => self.entries.len().checked_sub(1)?,
            Some(index) => index.checked_sub(1)?,
        };
        self.cursor = Some(next);
        self.entries.get(next).cloned()
    }

    /// Down: the message after the one shown; past the newest, an empty draft.
    pub fn newer(&mut self) -> Option<String> {
        let index = self.cursor?;
        if index + 1 < self.entries.len() {
            self.cursor = Some(index + 1);
            self.entries.get(index + 1).cloned()
        } else {
            self.cursor = None;
            Some(String::new())
        }
    }
}

/// Every attachment chip is drawn; the scrollable chip row bounds their height.
pub fn visible_attachments(count: usize) -> (usize, usize) {
    (count, 0)
}

/// A chip name cut to `max` characters with an ellipsis; the full name is the tooltip.
pub fn truncate_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    let kept: String = name.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(agent_busy: bool, host_confirmed: bool, text_empty: bool) -> Situation {
        Situation {
            agent_busy,
            host_confirmed,
            disabled: false,
            text_empty,
            composing: false,
            queueing: true,
            live_input: false,
        }
    }

    #[test]
    fn the_primary_button_follows_busy_host_and_text() {
        assert_eq!(primary_action(at(false, true, false)), PrimaryAction::Send);
        assert_eq!(primary_action(at(true, true, false)), PrimaryAction::Queue);
        assert_eq!(primary_action(at(true, true, true)), PrimaryAction::Stop);
        assert_eq!(
            primary_action(at(false, true, true)),
            PrimaryAction::Disabled
        );
        assert_eq!(
            primary_action(at(false, false, false)),
            PrimaryAction::Disabled,
            "an unreachable host keeps the message in the composer"
        );
        let archived = Situation {
            disabled: true,
            ..at(false, true, false)
        };
        assert_eq!(primary_action(archived), PrimaryAction::Disabled);
    }

    #[test]
    fn a_composer_that_cannot_queue_stops_a_running_agent_whatever_the_draft_holds() {
        let running = |text_empty| Situation {
            queueing: false,
            ..at(true, true, text_empty)
        };
        assert_eq!(primary_action(running(true)), PrimaryAction::Stop);
        assert_eq!(primary_action(running(false)), PrimaryAction::Stop);
        assert_eq!(
            enter_action(running(false), false, false),
            EnterAction::Nothing,
            "Enter neither sends nor queues into a running agent"
        );
    }

    #[test]
    fn plain_enter_sends_or_queues_and_mod_enter_does_the_same() {
        assert_eq!(
            enter_action(at(false, true, false), false, false),
            EnterAction::Send
        );
        assert_eq!(
            enter_action(at(true, true, false), false, false),
            EnterAction::Queue
        );
        assert_eq!(
            enter_action(at(false, true, false), true, false),
            EnterAction::Send
        );
        assert_eq!(
            enter_action(at(false, true, true), false, false),
            EnterAction::Nothing
        );
    }

    #[test]
    fn the_newline_setting_swaps_plain_enter_and_mod_enter() {
        assert_eq!(
            enter_action(at(false, true, false), false, true),
            EnterAction::Newline
        );
        assert_eq!(
            enter_action(at(false, true, false), true, true),
            EnterAction::Send
        );
    }

    #[test]
    fn a_message_for_a_live_input_agent_is_sent_while_it_runs_not_queued() {
        let live = |text_empty| Situation {
            live_input: true,
            ..at(true, true, text_empty)
        };
        assert_eq!(primary_action(live(false)), PrimaryAction::Send);
        assert_eq!(enter_action(live(false), false, false), EnterAction::Send);
        assert_eq!(
            primary_action(live(true)),
            PrimaryAction::Stop,
            "nothing typed still offers Stop"
        );
        let without_queue = Situation {
            queueing: false,
            ..live(false)
        };
        assert_eq!(primary_action(without_queue), PrimaryAction::Send);
        let unreachable = Situation {
            host_confirmed: false,
            ..live(false)
        };
        assert_eq!(primary_action(unreachable), PrimaryAction::Disabled);
    }

    #[test]
    fn enter_during_composition_never_sends() {
        let composing = Situation {
            composing: true,
            ..at(false, true, false)
        };
        assert_eq!(enter_action(composing, false, false), EnterAction::Nothing);
        assert_eq!(enter_action(composing, true, false), EnterAction::Nothing);
    }

    #[test]
    fn escape_hints_first_and_stops_on_the_second_press_only_while_busy_and_empty() {
        assert_eq!(escape_action(true, true, false), EscapeAction::ShowHint);
        assert_eq!(escape_action(true, true, true), EscapeAction::Stop);
        assert_eq!(escape_action(true, false, false), EscapeAction::Nothing);
        assert_eq!(escape_action(false, true, false), EscapeAction::Nothing);
    }

    #[test]
    fn up_recalls_the_newest_message_then_earlier_ones_and_down_moves_back() {
        let mut history = SentHistory::default();
        history.push("first");
        history.push("   ");
        history.push("second");
        assert_eq!(history.older().as_deref(), Some("second"));
        assert_eq!(history.older().as_deref(), Some("first"));
        assert_eq!(history.older(), None, "the oldest stays");
        assert_eq!(history.newer().as_deref(), Some("second"));
        assert_eq!(
            history.newer().as_deref(),
            Some(""),
            "past the newest, an empty draft"
        );
        assert_eq!(history.newer(), None);
    }

    #[test]
    fn every_attachment_remains_visible_without_an_overflow_count() {
        assert_eq!(visible_attachments(4), (4, 0));
        assert_eq!(visible_attachments(8), (8, 0));
    }

    #[test]
    fn long_names_cut_at_the_limit_with_an_ellipsis() {
        assert_eq!(truncate_name("notes.md", 24), "notes.md");
        let cut = truncate_name("a-very-long-attachment-name-indeed.pdf", 24);
        assert_eq!(cut.chars().count(), 24);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn mention_query_detects_at_tokens_at_cursor_and_ignores_emails() {
        assert_eq!(mention_query_at("@", 1), Some((0..1, "")));
        assert_eq!(mention_query_at("ask @cl", 7), Some((4..7, "cl")));
        assert_eq!(
            mention_query_at("check @src/lib.rs later", 17),
            Some((6..17, "src/lib.rs"))
        );
        assert_eq!(mention_query_at("ask @cl ", 8), None);
        assert_eq!(mention_query_at("mail me@x", 9), None);
        assert_eq!(mention_query_at("", 0), None);
    }

    #[test]
    fn slash_command_query_detects_commands_and_ignores_paths_without_regressing_at() {
        assert_eq!(slash_command_query_at("/", 1), Some((0..1, "/")));
        assert_eq!(
            slash_command_query_at("/massorca:sw", 12),
            Some((0..12, "/massorca:sw"))
        );
        assert_eq!(
            slash_command_query_at("run /plan", 9),
            Some((4..9, "/plan"))
        );
        assert_eq!(slash_command_query_at("/massorca:plan ", 15), None);
        assert_eq!(slash_command_query_at("src/lib.rs", 10), None);
        assert_eq!(slash_command_query_at("/etc/hosts", 10), None);
        assert_eq!(slash_command_query_at("", 0), None);

        assert_eq!(composer_query_at("/sw", 3, true), Some((0..3, "/sw")));
        assert_eq!(composer_query_at("/sw", 3, false), None);
        assert_eq!(
            composer_query_at("/massorca:swarm @cl", 19, true),
            Some((16..19, "cl"))
        );
    }

    #[test]
    fn compose_prompt_with_mentions_prefixes_inserted_chips() {
        let chips = vec![
            MentionChip {
                id: 1,
                kind: MentionKind::Agent,
                agent: Some(AgentKind::Claude),
                key: "agent:claude".into(),
                label: "Claude".into(),
                detail: Some("Ready".into()),
                insert: "@agent:claude".into(),
            },
            MentionChip {
                id: 2,
                kind: MentionKind::File,
                agent: None,
                key: "file:src/main.rs".into(),
                label: "src/main.rs".into(),
                detail: Some("Core".into()),
                insert: "@file:src/main.rs".into(),
            },
        ];
        assert_eq!(
            compose_prompt_with_mentions("review this", &chips),
            "@agent:claude @file:src/main.rs review this"
        );
        assert_eq!(
            compose_prompt_with_mentions("   ", &chips),
            "@agent:claude @file:src/main.rs"
        );
        assert_eq!(compose_prompt_with_mentions("plain", &[]), "plain");
    }

    #[test]
    fn element_annotation_formats_friendly_ui_and_keeps_selector_internal_for_agent() {
        let ann = ElementAnnotation {
            id: 1,
            tab_id: Some("browser-1".into()),
            tag: "svg".into(),
            selector: "div#sI1XGe > div.naW5gc.uZekje:nth-of-type(1) > svg.ESTs9d".into(),
            element_id: None,
            classes: vec!["ESTs9d".into()],
            display_name: "Google".into(),
            text_snippet: "Google".into(),
            bounds: ElementBounds {
                x: 120,
                y: 80,
                width: 272,
                height: 92,
            },
            page_url: "https://www.google.com/".into(),
            page_title: "Google".into(),
            comment: "Change to Guugle".into(),
            preview: None,
        };
        assert_eq!(ann.friendly_label(), "Google");
        assert_eq!(ann.chip_label(), "Google: Change to Guugle");
        assert!(!ann.chip_label().contains("svg.ESTs9d"));
        assert!(!ann.chip_label().contains("sI1XGe"));

        let tooltip = ann.tooltip_text();
        assert!(tooltip.contains("Google"));
        assert!(tooltip.contains("Change to Guugle"));
        assert!(tooltip.contains("Click to edit comment"));
        assert!(!tooltip.contains("svg.ESTs9d"));
        assert!(!tooltip.contains("div#sI1XGe"));

        let display = compose_user_display_with_annotations("", std::slice::from_ref(&ann));
        assert_eq!(display, "[Google] Change to Guugle");
        assert!(!display.contains("div#sI1XGe"));

        let prompt = compose_prompt_with_annotations("Please update the logo.", &[ann]);
        assert!(prompt.contains("[Browser Element Annotations]"));
        assert!(prompt.contains("Tab: browser-1"));
        assert!(prompt.contains("`<svg.ESTs9d>`"));
        assert!(prompt.contains("`div#sI1XGe > div.naW5gc.uZekje:nth-of-type(1) > svg.ESTs9d`"));
        assert!(prompt.contains("Page: Google (https://www.google.com/)"));
        assert!(prompt.contains("Text: \"Google\""));
        assert!(prompt.contains("Bounds: x=120, y=80, 272x92"));
        assert!(prompt.contains("Comment: Change to Guugle"));
        assert!(prompt.contains("massorca browser eval"));
        assert!(prompt.ends_with("Please update the logo."));

        assert_eq!(compose_prompt_with_annotations("plain", &[]), "plain");
    }
}
