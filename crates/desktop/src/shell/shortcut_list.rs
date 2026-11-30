//! The Keyboard shortcuts popover (A108): the shortcut table's rows, grouped, under a search field,
//! with a link to Settings. The rows read the table, so the list holds no copy of the keys.

use gpui::{Entity, IntoElement, ParentElement, Styled, WeakEntity, div, prelude::*, px};
use massorca_ui::TextStyled;
use massorca_ui::Theme;
use massorca_ui::components::kbd::Kbd;
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::search_field::SearchField;
use massorca_ui::tokens::{SPACE_2, TYPE_BODY_SM, TYPE_CAPTION};

use super::Shell;
use super::key_table::all_entries;
use crate::model::shortcut_list::{
    HEADER_HEIGHT, ROW_HEIGHT, ShortcutGroup, content_height, groups,
};

/// The most the rows take before they scroll: the popover's 480 px less its header, search and footer.
const LIST_MAX_HEIGHT: f32 = 360.0;

/// What the popover shows: whether it is open, its search field, and the query the field holds.
pub(super) struct ShortcutList<'a> {
    pub(super) open: bool,
    pub(super) search: &'a Entity<SearchField>,
    pub(super) query: &'a str,
}

/// The search field, pinned above the rows so it stays in view while they scroll (A108).
pub(super) fn search(list: &ShortcutList<'_>) -> impl IntoElement {
    div().w_full().child(list.search.clone())
}

/// The groups, which scroll once they pass the limit (A108). The search field and the link to Settings stay pinned
/// around them (see [`search`] and [`footer`]).
pub(super) fn rows(list: &ShortcutList<'_>, theme: &Theme) -> impl IntoElement {
    let shown = groups(&all_entries(), cfg!(target_os = "macos"), list.query);
    if shown.is_empty() {
        no_match(list.query, theme).into_any_element()
    } else {
        let height = content_height(&shown).min(LIST_MAX_HEIGHT);
        div()
            .h(px(height))
            .debug_selector(|| "shortcut-list-rows".to_owned())
            .child(
                ScrollArea::new("shortcut-list-rows").child(
                    div()
                        .flex()
                        .flex_col()
                        .children(shown.iter().map(|group| group_view(group, theme))),
                ),
            )
            .into_any_element()
    }
}

/// One group: its header, then its note or its rows (A108).
fn group_view(group: &ShortcutGroup, theme: &Theme) -> impl IntoElement {
    let tertiary = theme.palette.text.tertiary;
    let primary = theme.palette.text.primary;
    let header = div()
        .h(px(HEADER_HEIGHT))
        .flex()
        .items_center()
        .px(px(SPACE_2))
        .text_style(TYPE_CAPTION)
        .text_color(tertiary)
        .child(group.title.to_uppercase());
    let mut column = div().flex().flex_col().child(header);
    if let Some(note) = group.note {
        column = column.child(
            div()
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .px(px(SPACE_2))
                .text_style(TYPE_CAPTION)
                .text_color(tertiary)
                .child(note),
        );
    }
    column.children(group.rows.iter().map(|row| {
        div()
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .px(px(SPACE_2))
            .text_style(TYPE_BODY_SM)
            .text_color(primary)
            .child(div().min_w_0().truncate().child(row.label))
            .child(Kbd::new(row.keys.clone()))
    }))
}

/// The line that replaces the rows when nothing matches the query (A108).
fn no_match(query: &str, theme: &Theme) -> impl IntoElement {
    div()
        .px(px(SPACE_2))
        .py(px(SPACE_2))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child(format!("No shortcuts match \"{query}\""))
}

/// The footer: a link to the Keyboard shortcuts settings, which opens Settings (A108). The popover pins it below
/// the scrolling rows, so it stays in view with the full table.
pub(super) fn footer(shell: &WeakEntity<Shell>, theme: &Theme) -> impl IntoElement {
    let open = shell.clone();
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_end()
        .h(px(ROW_HEIGHT))
        .border_t_1()
        .border_color(theme.palette.border.subtle)
        .child(
            div()
                .id("shortcut-list-settings")
                .debug_selector(|| "shortcut-list-settings".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.accent.fg)
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let _ = open.update(cx, |shell, cx| shell.open_general_settings(cx));
                })
                .child("Customize in Settings"),
        )
}
