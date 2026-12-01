//! The `@` mention menu (A107): the things a message can point at, in overline sections, filtered
//! by the text after the `@`, with one active row. The rows are [`PickerState`] rows, so the
//! keyboard rules (ends stop, headers are skipped, the first row is active after a keystroke)
//! are the picker's; this module adds the sections, the per-section row limit and the panel.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, ElementId, HighlightStyle, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Window, div, prelude::FluentBuilder, px,
};

use super::file_tree::matches_query;
use super::list_row::ListMove;
use super::picker::{PickerEntry, PickerItem, PickerRow, PickerState};
use crate::components::text_editing::text_area::{InlineToken, TokenIcon};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, TYPE_BODY_SM, TYPE_CAPTION, TYPE_OVERLINE,
};

/// Rows shown per section with a query, and for every section but agents without one.
pub const ROW_LIMIT: usize = 5;

/// Width of the panel, A107's `layout.picker.width`.
const PANEL_WIDTH: f32 = 320.;
/// Ten rows of 28 px and the overlines, after which the panel scrolls.
const PANEL_MAX_HEIGHT: f32 = 10. * SIZE_CONTROL_DEFAULT + 5. * OVERLINE_HEIGHT;
const OVERLINE_HEIGHT: f32 = 24.;

/// A group of rows, named by its overline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionSection {
    Agents,
    Files,
    Sessions,
    Bots,
    Teams,
}

impl MentionSection {
    /// The overline A107 gives the section.
    pub fn title(self) -> &'static str {
        match self {
            Self::Agents => "AGENTS",
            Self::Files => "FILES",
            Self::Sessions => "SESSIONS",
            Self::Bots => "BOTS",
            Self::Teams => "TEAMS",
        }
    }
}

/// One row the menu can offer: its section, name, secondary text and the token a pick inserts.
#[derive(Clone, Debug)]
pub struct MentionItem {
    pub section: MentionSection,
    pub label: SharedString,
    /// The secondary text after the name, such as the account, the folder or the last activity.
    pub detail: Option<SharedString>,
    pub token: InlineToken,
}

impl MentionItem {
    pub fn new(
        section: MentionSection,
        label: impl Into<SharedString>,
        token: InlineToken,
    ) -> Self {
        Self {
            section,
            label: label.into(),
            detail: None,
            token,
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// One item line of the panel as drawn.
#[derive(Clone, Debug)]
pub struct ItemRow {
    /// The item's index in the menu's list, for a pick.
    pub index: usize,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub icon: Option<TokenIcon>,
    /// Byte ranges of the label that the query matches.
    pub matches: Vec<Range<usize>>,
    pub active: bool,
}

/// One line of the panel as drawn: an overline or an item.
#[derive(Clone, Debug)]
pub enum MentionRowView {
    Section(SharedString),
    Item(ItemRow),
}

/// The menu's rows for one query: sections in the owner's order, each row a [`MentionItem`].
#[derive(Debug)]
pub struct MentionMenu {
    sections: Vec<MentionSection>,
    items: Vec<MentionItem>,
    query: String,
    /// The item indices shown, in display order.
    visible: Vec<usize>,
    picker: PickerState,
}

impl MentionMenu {
    /// A menu over `items`, showing `sections` in the order given.
    pub fn new(sections: &[MentionSection], items: Vec<MentionItem>) -> Self {
        let mut menu = Self {
            sections: sections.to_vec(),
            items: Vec::new(),
            query: String::new(),
            visible: Vec::new(),
            picker: PickerState::new("mention", Vec::new()),
        };
        menu.set_items(items);
        menu
    }

    /// Replaces the items, keeping the query. The highlighted item stays highlighted while it is in the
    /// new list, wherever it now sits; once it has gone, the first row becomes active.
    pub fn set_items(&mut self, items: Vec<MentionItem>) {
        let highlighted = self.active_key();
        self.items = items;
        self.rebuild();
        if let Some(position) = highlighted.and_then(|key| {
            self.visible
                .iter()
                .position(|&index| item_key(&self.items[index]) == key)
        }) {
            self.select(position);
        }
    }

    /// The identity of the highlighted item, which survives a replaced list.
    fn active_key(&self) -> Option<ItemKey> {
        self.active_item()
            .and_then(|index| self.items.get(index))
            .map(item_key)
    }

    /// Moves the active row to `position` among the visible rows, counting from the first.
    fn select(&mut self, position: usize) {
        self.picker.move_active(ListMove::First);
        for _ in 0..position {
            self.picker.move_active(ListMove::Next);
        }
    }

    /// Filters by `query` (the text after the `@`); the first row becomes active.
    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.rebuild();
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }

    /// Moves the active row: by one, or to either end. Headers are skipped and the ends stop.
    pub fn move_active(&mut self, movement: ListMove) {
        self.picker.move_active(movement);
    }

    /// The index of the item under the active row, if the active row is an item.
    pub fn active_item(&self) -> Option<usize> {
        match self.picker.active_entry()? {
            PickerEntry::Item(position) => self.visible.get(position).copied(),
            PickerEntry::Parent | PickerEntry::Create(_) => None,
        }
    }

    pub fn item(&self, index: usize) -> Option<&MentionItem> {
        self.items.get(index)
    }

    /// The panel's lines in display order, with the matches and the active row.
    pub fn views(&self) -> Vec<MentionRowView> {
        self.picker
            .rows()
            .into_iter()
            .filter_map(|row| match row {
                PickerRow::Group(title) => Some(MentionRowView::Section(title)),
                PickerRow::Entry {
                    entry: PickerEntry::Item(position),
                    matches,
                    active,
                    ..
                } => {
                    let index = *self.visible.get(position)?;
                    let item = &self.items[index];
                    Some(MentionRowView::Item(ItemRow {
                        index,
                        label: item.label.clone(),
                        detail: item.detail.clone(),
                        icon: item.token.icon.clone(),
                        matches,
                        active,
                    }))
                }
                PickerRow::Entry { .. } => None,
            })
            .collect()
    }

    fn rebuild(&mut self) {
        self.visible = visible_items(&self.sections, &self.items, &self.query);
        let picker_items: Vec<PickerItem> = self
            .visible
            .iter()
            .map(|&index| {
                let item = &self.items[index];
                PickerItem::new(index.to_string(), item.label.clone()).group(item.section.title())
            })
            .collect();
        self.picker = PickerState::new("mention", picker_items);
        self.picker.set_query(&self.query);
    }
}

/// The items shown for `query`, section by section in `sections`' order. A query keeps the best
/// `ROW_LIMIT` matches per section, names that start with the query first; an empty query shows
/// every agent and `ROW_LIMIT` of each other section.
fn visible_items(sections: &[MentionSection], items: &[MentionItem], query: &str) -> Vec<usize> {
    let mut visible = Vec::new();
    for &section in sections {
        let mut matching: Vec<(bool, usize)> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.section == section)
            .filter(|(_, item)| query.is_empty() || !matches_query(&item.label, query).is_empty())
            .map(|(index, item)| (!starts_with_ignoring_case(&item.label, query), index))
            .collect();
        matching.sort_unstable();
        let limit = if query.is_empty() && section == MentionSection::Agents {
            usize::MAX
        } else {
            ROW_LIMIT
        };
        visible.extend(matching.into_iter().take(limit).map(|(_, index)| index));
    }
    visible
}

/// What identifies a menu item across a replaced list: its section and the text Copy gives it.
type ItemKey = (MentionSection, SharedString);

fn item_key(item: &MentionItem) -> ItemKey {
    (item.section, item.token.copy.clone())
}

fn starts_with_ignoring_case(label: &str, query: &str) -> bool {
    label.to_lowercase().starts_with(&query.to_lowercase())
}

/// The text after the `@` in the word before the caret. The word must start with `@`, so an `@`
/// inside a word (an address such as `me@x`) opens nothing, and a space ends the word.
pub fn mention_query(before_caret: &str) -> Option<&str> {
    before_caret
        .rsplit(char::is_whitespace)
        .next()?
        .strip_prefix('@')
}

/// What a row does when it is picked: it receives the item's index in the menu.
pub type MentionPick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The panel of the menu: its overlines and rows, or `no_match` when nothing matches. A row
/// calls `pick` with its item's index.
pub fn mention_panel(
    id: impl Into<ElementId>,
    views: Vec<MentionRowView>,
    no_match: Option<SharedString>,
    pick: MentionPick,
    cx: &App,
) -> impl IntoElement {
    let p = cx.theme().palette;
    div()
        .id(id.into())
        .w(px(PANEL_WIDTH))
        .p(px(SPACE_1))
        .flex()
        .flex_col()
        .max_h(px(PANEL_MAX_HEIGHT))
        .overflow_y_scroll()
        .children(views.into_iter().enumerate().map(move |(position, view)| {
            match view {
                MentionRowView::Section(title) => div()
                    .id(("mention-section", position))
                    .h(px(OVERLINE_HEIGHT))
                    .px(px(SPACE_2))
                    .when(position > 0, |row| row.mt(px(SPACE_1)))
                    .flex()
                    .items_center()
                    .text_style(TYPE_OVERLINE)
                    .text_color(p.text.tertiary)
                    .child(title)
                    .into_any_element(),
                MentionRowView::Item(row) => {
                    let (index, active) = (row.index, row.active);
                    let pick = pick.clone();
                    let highlights = row.matches.into_iter().map(|range| {
                        (
                            range,
                            HighlightStyle {
                                background_color: Some(p.r#match.bg.into()),
                                ..Default::default()
                            },
                        )
                    });
                    div()
                        .id(("mention-row", position))
                        .h(px(SIZE_CONTROL_DEFAULT))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_MD))
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .hover(move |style| style.bg(p.fill.hover_overlay))
                        .when(active, |style| style.bg(p.fill.selected_overlay))
                        .child(
                            div()
                                .size(px(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(row.icon.map(|icon| icon.build())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.primary)
                                .child(StyledText::new(row.label).with_highlights(highlights)),
                        )
                        .children(row.detail.map(|detail| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(detail)
                        }))
                        .on_click(move |_, window, cx| pick(index, window, cx))
                        .into_any_element()
                }
            }
        }))
        .when_some(no_match, |panel, message| {
            panel.child(
                div()
                    .h(px(SIZE_CONTROL_DEFAULT))
                    .px(px(SPACE_2))
                    .flex()
                    .items_center()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(message),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(section: MentionSection, label: &str) -> MentionItem {
        MentionItem::new(
            section,
            label,
            InlineToken::new(label, format!("@{label}"), format!("@{label}")),
        )
    }

    fn labels(menu: &MentionMenu) -> Vec<String> {
        menu.views()
            .into_iter()
            .map(|view| match view {
                MentionRowView::Section(title) => format!("[{title}]"),
                MentionRowView::Item(row) => row.label.to_string(),
            })
            .collect()
    }

    const SESSION_SECTIONS: [MentionSection; 3] = [
        MentionSection::Agents,
        MentionSection::Files,
        MentionSection::Sessions,
    ];

    #[test]
    fn agents_come_first_then_the_other_sections_in_the_owners_order() {
        let menu = MentionMenu::new(
            &SESSION_SECTIONS,
            vec![
                item(MentionSection::Sessions, "Fix the build"),
                item(MentionSection::Files, "Composer.md"),
                item(MentionSection::Agents, "Claude"),
            ],
        );
        assert_eq!(
            labels(&menu),
            [
                "[AGENTS]",
                "Claude",
                "[FILES]",
                "Composer.md",
                "[SESSIONS]",
                "Fix the build"
            ]
        );
    }

    #[test]
    fn an_empty_query_shows_every_agent_and_five_of_each_other_section() {
        let sessions: Vec<MentionItem> = (0..7)
            .map(|n| item(MentionSection::Sessions, &format!("session {n}")))
            .collect();
        let mut all = vec![item(MentionSection::Agents, "Gemini")];
        all.extend(sessions);
        let menu = MentionMenu::new(&SESSION_SECTIONS, all);
        let rows = labels(&menu);
        assert_eq!(
            rows.iter().filter(|row| row.starts_with("session")).count(),
            ROW_LIMIT
        );
        assert!(rows.contains(&"Gemini".to_owned()));
    }

    #[test]
    fn a_query_keeps_the_best_five_per_section_with_prefixes_first() {
        let mut items = vec![item(MentionSection::Sessions, "old comp notes")];
        items.push(item(MentionSection::Sessions, "comp review"));
        items.extend((0..6).map(|n| item(MentionSection::Sessions, &format!("fix comp {n}"))));
        items.push(item(MentionSection::Agents, "Composer agent"));
        let mut menu = MentionMenu::new(&SESSION_SECTIONS, items);
        menu.set_query("comp");
        let rows = labels(&menu);
        assert_eq!(rows[0], "[AGENTS]");
        assert_eq!(rows[1], "Composer agent");
        let sessions: Vec<&String> = rows
            .iter()
            .skip_while(|row| *row != "[SESSIONS]")
            .skip(1)
            .collect();
        assert_eq!(sessions.len(), ROW_LIMIT, "at most five sessions");
        assert_eq!(
            sessions[0], "comp review",
            "a prefix match comes before a substring"
        );
    }

    #[test]
    fn the_first_row_is_active_after_each_keystroke_and_the_keys_skip_headers() {
        let mut menu = MentionMenu::new(
            &SESSION_SECTIONS,
            vec![
                item(MentionSection::Agents, "Claude"),
                item(MentionSection::Files, "Composer.md"),
            ],
        );
        assert_eq!(menu.active_item(), Some(0), "Claude is the first row");
        menu.move_active(ListMove::Next);
        assert_eq!(menu.active_item(), Some(1), "Next skips the FILES overline");
        menu.move_active(ListMove::Next);
        assert_eq!(menu.active_item(), Some(1), "Next stops at the last row");
        menu.move_active(ListMove::Previous);
        assert_eq!(menu.active_item(), Some(0));
        menu.move_active(ListMove::Previous);
        assert_eq!(
            menu.active_item(),
            Some(0),
            "Previous stops at the first row"
        );
        menu.move_active(ListMove::Next);
        menu.set_query("c");
        assert_eq!(
            menu.active_item(),
            Some(0),
            "a keystroke makes the top match active again"
        );
    }

    #[test]
    fn a_query_with_no_match_leaves_nothing_to_pick() {
        let mut menu = MentionMenu::new(
            &SESSION_SECTIONS,
            vec![item(MentionSection::Agents, "Claude")],
        );
        menu.set_query("xyz");
        assert!(menu.is_empty());
        assert_eq!(menu.active_item(), None);
    }

    #[test]
    fn the_word_before_the_caret_starting_with_an_at_is_the_query() {
        assert_eq!(mention_query("ask @ma"), Some("ma"));
        assert_eq!(mention_query("@"), Some(""));
        assert_eq!(mention_query("ask @mara "), None, "a space ends the word");
        assert_eq!(
            mention_query("mail me@x"),
            None,
            "an at inside a word opens nothing"
        );
        assert_eq!(mention_query(""), None);
    }

    fn highlighted_label(menu: &MentionMenu) -> Option<String> {
        menu.active_item()
            .and_then(|index| menu.item(index))
            .map(|item| item.label.to_string())
    }

    #[test]
    fn the_highlighted_item_stays_highlighted_when_the_list_is_replaced() {
        let mut menu = MentionMenu::new(
            &SESSION_SECTIONS,
            vec![
                item(MentionSection::Agents, "Claude"),
                item(MentionSection::Sessions, "Fix"),
                item(MentionSection::Sessions, "Notes"),
            ],
        );
        menu.move_active(ListMove::Next);
        assert_eq!(highlighted_label(&menu).as_deref(), Some("Fix"));
        menu.set_items(vec![
            item(MentionSection::Agents, "Gemini"),
            item(MentionSection::Agents, "Claude"),
            item(MentionSection::Sessions, "Fix"),
            item(MentionSection::Sessions, "Notes"),
        ]);
        assert_eq!(
            highlighted_label(&menu).as_deref(),
            Some("Fix"),
            "an item that moved down the list stays highlighted"
        );
    }

    #[test]
    fn the_first_row_is_highlighted_when_the_highlighted_item_goes() {
        let mut menu = MentionMenu::new(
            &SESSION_SECTIONS,
            vec![
                item(MentionSection::Agents, "Claude"),
                item(MentionSection::Sessions, "Fix"),
                item(MentionSection::Sessions, "Notes"),
            ],
        );
        menu.move_active(ListMove::Next);
        menu.set_items(vec![
            item(MentionSection::Agents, "Claude"),
            item(MentionSection::Sessions, "Notes"),
        ]);
        assert_eq!(
            highlighted_label(&menu).as_deref(),
            Some("Claude"),
            "the highlighted item has gone, so the first row is highlighted"
        );
    }

    #[test]
    fn a_pick_returns_the_item_the_active_row_shows() {
        let menu = MentionMenu::new(
            &SESSION_SECTIONS,
            vec![
                item(MentionSection::Files, "Composer.md"),
                item(MentionSection::Agents, "Claude"),
            ],
        );
        let chosen = menu
            .active_item()
            .and_then(|index| menu.item(index))
            .map(|item| item.label.clone());
        assert_eq!(chosen.as_deref(), Some("Claude"));
    }
}
