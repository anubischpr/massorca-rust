//! The Keyboard shortcuts popover (A108): the shortcut table's rows, grouped, under a search
//! field, with a link to Settings. The rows come from the caller's table, so the component holds
//! no copy of the keys.

use std::fmt;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Entity, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::components::kbd::Kbd;
use crate::components::popover::{Popover, PopoverPlacement, PopoverVariant, PopoverWidth};
use crate::components::search_field::SearchField;
use crate::theme::{ActiveTheme, TextStyled, Theme};
use crate::tokens::{SPACE_2, TYPE_BODY_SM, TYPE_CAPTION};

/// The height of one row: `size.control.default`.
pub const ROW_HEIGHT: f32 = 28.0;

/// The height of a group header.
pub const HEADER_HEIGHT: f32 = 24.0;

/// The popover's height cap: the artboard's 480 px (A108). The groups scroll inside it.
pub const PANEL_MAX_HEIGHT: f32 = 480.0;

/// One row: the action, and its keys spelled as `Kbd` reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRow {
    pub label: &'static str,
    /// The keys as `Kbd` spells them, such as `Mod+Shift+M`; `Mod` is Command on macOS and Ctrl elsewhere.
    pub keys: String,
}

/// A group under one header. A note takes the place of rows in a group that has none to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutGroup {
    pub title: &'static str,
    pub rows: Vec<ShortcutRow>,
    pub note: Option<&'static str>,
}

/// The height the groups take: a header per group and a row height per row or note.
pub fn content_height(groups: &[ShortcutGroup]) -> f32 {
    groups
        .iter()
        .map(|group| {
            let lines = group.rows.len() + usize::from(group.note.is_some());
            HEADER_HEIGHT + lines as f32 * ROW_HEIGHT
        })
        .sum()
}

type ActionHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// The Keyboard shortcuts popover (A108): wraps its trigger in a shared [`Popover`] anchored above
/// the trailing end of a bar, with a pinned search field, scrolling groups, and a Settings footer.
#[derive(IntoElement)]
pub struct ShortcutList {
    id: ElementId,
    trigger: AnyElement,
    open: bool,
    search: Entity<SearchField>,
    query: SharedString,
    groups: Vec<ShortcutGroup>,
    on_dismiss: Option<ActionHandler>,
    on_open_settings: Option<ActionHandler>,
}

impl fmt::Debug for ShortcutList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShortcutList")
            .field("id", &self.id)
            .field("open", &self.open)
            .field("query", &self.query)
            .field("groups", &self.groups.len())
            .finish_non_exhaustive()
    }
}

impl ShortcutList {
    pub fn new(
        id: impl Into<ElementId>,
        trigger: impl IntoElement,
        search: Entity<SearchField>,
    ) -> Self {
        Self {
            id: id.into(),
            trigger: trigger.into_any_element(),
            open: false,
            search,
            query: SharedString::default(),
            groups: Vec::new(),
            on_dismiss: None,
            on_open_settings: None,
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn query(mut self, query: impl Into<SharedString>) -> Self {
        self.query = query.into();
        self
    }

    pub fn groups(mut self, groups: Vec<ShortcutGroup>) -> Self {
        self.groups = groups;
        self
    }

    pub fn on_dismiss(mut self, listener: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(listener));
        self
    }

    pub fn on_open_settings(mut self, listener: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open_settings = Some(Rc::new(listener));
        self
    }
}

impl RenderOnce for ShortcutList {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let mut popover = Popover::new(self.id, self.trigger)
            .open(self.open)
            .variant(PopoverVariant::Picker)
            .width(PopoverWidth::Large)
            .placement(PopoverPlacement::AboveEnd)
            .flush_to_window_edge()
            .max_height(PANEL_MAX_HEIGHT)
            .title("Keyboard shortcuts")
            .pinned(div().w_full().child(self.search))
            .child(rows(&self.groups, &self.query, &theme))
            .footer(footer(self.on_open_settings, &theme));
        if let Some(on_dismiss) = self.on_dismiss {
            popover = popover.on_dismiss(move |window, cx| on_dismiss(window, cx));
        }
        popover
    }
}

fn rows(groups: &[ShortcutGroup], query: &str, theme: &Theme) -> impl IntoElement {
    if groups.is_empty() {
        no_match(query, theme).into_any_element()
    } else {
        div()
            .h(px(content_height(groups)))
            .debug_selector(|| "shortcut-list-rows".to_owned())
            .flex()
            .flex_col()
            .children(groups.iter().map(|group| group_view(group, theme)))
            .into_any_element()
    }
}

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

fn no_match(query: &str, theme: &Theme) -> impl IntoElement {
    div()
        .px(px(SPACE_2))
        .py(px(SPACE_2))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child(format!("No shortcuts match \"{query}\""))
}

fn footer(on_open_settings: Option<ActionHandler>, theme: &Theme) -> impl IntoElement {
    let mut link = div()
        .id("shortcut-list-settings")
        .debug_selector(|| "shortcut-list-settings".to_owned())
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.accent.fg)
        .cursor_pointer()
        .child("Customize in Settings");
    if let Some(on_open_settings) = on_open_settings {
        link = link.on_click(move |_: &ClickEvent, window, cx| on_open_settings(window, cx));
    }
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_end()
        .h(px(ROW_HEIGHT))
        .border_t_1()
        .border_color(theme.palette.border.subtle)
        .child(link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::button::test_support::press_key;
    use gpui::{AppContext, Context, Render};
    use std::cell::Cell;

    #[test]
    fn content_height_counts_headers_rows_and_notes() {
        let sample = vec![
            ShortcutGroup {
                title: "Composer",
                rows: vec![
                    ShortcutRow {
                        label: "Send",
                        keys: "Enter".to_owned(),
                    },
                    ShortcutRow {
                        label: "New line",
                        keys: "Shift+Enter".to_owned(),
                    },
                ],
                note: None,
            },
            ShortcutGroup {
                title: "Agent commands",
                rows: Vec::new(),
                note: Some("Type / in a session's composer to see its agent's commands."),
            },
        ];
        assert_eq!(
            content_height(&sample),
            2.0 * HEADER_HEIGHT + 3.0 * ROW_HEIGHT
        );
    }

    struct Harness {
        search: Entity<SearchField>,
        open: bool,
        query: String,
        groups: Vec<ShortcutGroup>,
        dismissals: Rc<Cell<u32>>,
        settings_clicks: Rc<Cell<u32>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dismissals = self.dismissals.clone();
            let settings_clicks = self.settings_clicks.clone();
            let trigger = div().id("trigger").child("Keys");
            div().size_full().flex().items_end().justify_end().child(
                ShortcutList::new("test-shortcut-list", trigger, self.search.clone())
                    .open(self.open)
                    .query(self.query.clone())
                    .groups(self.groups.clone())
                    .on_dismiss(move |_, _| dismissals.set(dismissals.get() + 1))
                    .on_open_settings(move |_, _| settings_clicks.set(settings_clicks.get() + 1)),
            )
        }
    }

    #[gpui::test]
    fn opens_with_grouped_rows_and_dismisses_on_escape(cx: &mut gpui::TestAppContext) {
        let dismissals = Rc::new(Cell::new(0_u32));
        let settings_clicks = Rc::new(Cell::new(0_u32));
        let (view, cx) = cx.add_window_view(|_, cx| Harness {
            search: cx.new(|cx| SearchField::new("Search shortcuts", cx)),
            open: true,
            query: String::new(),
            groups: vec![ShortcutGroup {
                title: "Composer",
                rows: vec![ShortcutRow {
                    label: "Send",
                    keys: "Enter".to_owned(),
                }],
                note: None,
            }],
            dismissals: dismissals.clone(),
            settings_clicks: settings_clicks.clone(),
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("popover-panel").is_some());
        assert!(cx.debug_bounds("shortcut-list-rows").is_some());
        assert!(cx.debug_bounds("shortcut-list-settings").is_some());

        let settings_bounds = cx
            .debug_bounds("shortcut-list-settings")
            .expect("settings link bounds");
        cx.simulate_click(settings_bounds.center(), gpui::Modifiers::none());
        assert_eq!(settings_clicks.get(), 1);

        let search_focus = view.read_with(cx, |h, cx| h.search.read(cx).focus_handle(cx));
        cx.update(|window, cx| {
            window.focus(&search_focus, cx);
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        press_key(cx, "escape");
        assert_eq!(dismissals.get(), 1);
    }
}
