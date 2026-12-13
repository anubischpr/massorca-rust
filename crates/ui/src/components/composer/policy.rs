//! The composer's rules without a window: what the primary button does, what Enter and
//! Escape mean, which sent messages Up and Down recall, how attachments and names fit,
//! and `@` mention parsing/serialization.

use std::cmp::Ordering;
use std::ops::Range;

use gpui::SharedString;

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

/// A DOM element captured from the embedded browser with an editable user comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementAnnotation {
    pub id: u64,
    pub tag: SharedString,
    pub selector: SharedString,
    pub element_id: Option<SharedString>,
    pub classes: Vec<SharedString>,
    pub text_snippet: SharedString,
    pub bounds: ElementBounds,
    pub page_url: SharedString,
    pub page_title: SharedString,
    pub comment: SharedString,
}

impl ElementAnnotation {
    /// Compact DOM identity such as `button#save.primary`.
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

    /// Concise label shown on the composer chip.
    pub fn chip_label(&self) -> String {
        let badge = self.element_badge();
        let comment = self.comment.trim();
        if comment.is_empty() {
            truncate_name(&badge, 32)
        } else {
            format!(
                "{}: {}",
                truncate_name(&badge, 20),
                truncate_name(comment, 28)
            )
        }
    }

    /// Detailed tooltip text for hovering the chip.
    pub fn tooltip_text(&self) -> String {
        let mut lines = vec![format!("Element: {}", self.selector)];
        if !self.page_url.trim().is_empty() {
            lines.push(format!("Page: {}", self.page_url.trim()));
        }
        if !self.text_snippet.trim().is_empty() {
            lines.push(format!("Text: \"{}\"", self.text_snippet.trim()));
        }
        if !self.comment.trim().is_empty() {
            lines.push(format!("Comment: {}", self.comment.trim()));
        }
        lines.push("Click to edit comment".to_owned());
        lines.join("\n")
    }
}

/// Serializes attached browser element annotations into a structured context block for the agent.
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
    out.trim_end().to_owned()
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
/// when the composer cannot queue; otherwise Send, or Queue while the agent runs. Send is disabled
/// while the host is unreachable (the message stays in the composer and is not queued).
pub fn primary_action(situation: Situation) -> PrimaryAction {
    if situation.agent_busy && (situation.text_empty || !situation.queueing) {
        return PrimaryAction::Stop;
    }
    if situation.text_empty {
        return PrimaryAction::Disabled;
    }
    if situation.disabled || !situation.host_confirmed {
        return PrimaryAction::Disabled;
    }
    if situation.agent_busy {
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

/// How many attachment chips are drawn: up to four, then three and a "+N" chip.
pub fn visible_attachments(count: usize) -> (usize, usize) {
    if count <= 4 {
        (count, 0)
    } else {
        (3, count - 3)
    }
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
    fn a_big_attachment_list_collapses_to_three_and_a_count() {
        assert_eq!(visible_attachments(4), (4, 0));
        assert_eq!(visible_attachments(6), (3, 3));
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
    fn element_annotation_formats_badge_chip_and_serialized_prompt() {
        let ann = ElementAnnotation {
            id: 1,
            tag: "button".into(),
            selector: "main > button#save-btn.primary".into(),
            element_id: Some("save-btn".into()),
            classes: vec!["primary".into(), "cta".into(), "extra".into()],
            text_snippet: "Save changes".into(),
            bounds: ElementBounds {
                x: 120,
                y: 480,
                width: 140,
                height: 36,
            },
            page_url: "http://localhost:3000/settings".into(),
            page_title: "Settings".into(),
            comment: "Make this button larger".into(),
        };
        assert_eq!(ann.element_badge(), "button#save-btn.primary.cta");
        assert!(ann.chip_label().contains("Make this button larger"));

        let prompt = compose_prompt_with_annotations("Please update the button style.", &[ann]);
        assert!(prompt.contains("[Browser Element Annotations]"));
        assert!(prompt.contains("`<button#save-btn.primary.cta>`"));
        assert!(prompt.contains("`main > button#save-btn.primary`"));
        assert!(prompt.contains("Page: Settings (http://localhost:3000/settings)"));
        assert!(prompt.contains("Text: \"Save changes\""));
        assert!(prompt.contains("Bounds: x=120, y=480, 140x36"));
        assert!(prompt.contains("Comment: Make this button larger"));
        assert!(prompt.ends_with("Please update the button style."));

        assert_eq!(compose_prompt_with_annotations("plain", &[]), "plain");
    }
}
