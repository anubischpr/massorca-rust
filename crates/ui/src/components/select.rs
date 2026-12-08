//! Select: one value from a known list, shown in a field-shaped trigger with a Menu below it
//! (docs/design/components/Select.md). Enter, Space or Down opens the menu; the menu's keyboard
//! model takes over; Enter chooses and Escape returns focus to the trigger. Closed and focused,
//! a letter selects the next option that starts with it.

use crate::a11y;
use crate::components::field_trigger::{field_trigger, field_trigger_chevron};
use crate::components::menu::{
    MenuEntry, MenuEvent, MenuItem, MenuOrigin, MenuView, menu_overlay, type_ahead,
};
use crate::components::popover::{OverlayLayer, TriggerBounds};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    RADIUS_FULL, SIZE_TAG_HEIGHT, SPACE_1, SPACE_2, TYPE_BODY, TYPE_CAPTION, TYPE_LABEL, TYPE_MONO,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use std::fmt;

/// What a select reports to its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectEvent {
    /// The value changed to the option at this index.
    Changed(usize),
}

/// Menu rows for `options`, with the selected option checked. An option with a reason is listed disabled under it.
pub(crate) fn option_entries(
    options: &[SharedString],
    reasons: &[Option<SharedString>],
    selected: Option<usize>,
) -> Vec<MenuEntry> {
    options
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let item = MenuItem::new(label.clone()).checked(selected == Some(index));
            match reasons.get(index).cloned().flatten() {
                Some(reason) => item.disabled(reason).into(),
                None => item.into(),
            }
        })
        .collect()
}

/// The option a letter selects while the select is closed: the next enabled one that starts with it.
pub(crate) fn letter_choice(
    options: &[SharedString],
    reasons: &[Option<SharedString>],
    selected: Option<usize>,
    letter: char,
) -> Option<usize> {
    type_ahead(
        &option_entries(options, reasons, selected),
        selected,
        letter,
    )
}

/// A single-choice field. The owner subscribes to [`SelectEvent`] for changes.
pub struct SelectView {
    options: Vec<SharedString>,
    /// The reason each option is unavailable, by index; an option with one is listed disabled.
    option_reasons: Vec<Option<SharedString>>,
    selected: Option<usize>,
    placeholder: SharedString,
    label: Option<SharedString>,
    error: Option<SharedString>,
    disabled: bool,
    empty_text: SharedString,
    focus: FocusHandle,
    menu: Option<Entity<MenuView>>,
    _menu_events: Option<Subscription>,
    bounds: TriggerBounds,
    layer: OverlayLayer,
    mono: bool,
    chip_trigger: bool,
}

impl EventEmitter<SelectEvent> for SelectView {}

impl fmt::Debug for SelectView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SelectView")
            .field("options", &self.options.len())
            .field("selected", &self.selected)
            .field("disabled", &self.disabled)
            .field("open", &self.is_open())
            .finish_non_exhaustive()
    }
}

impl SelectView {
    pub fn new(
        options: impl IntoIterator<Item = impl Into<SharedString>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let options: Vec<SharedString> = options.into_iter().map(Into::into).collect();
        Self {
            option_reasons: vec![None; options.len()],
            options,
            selected: None,
            placeholder: "Choose".into(),
            label: None,
            error: None,
            disabled: false,
            empty_text: "Nothing to choose from".into(),
            focus: cx.focus_handle(),
            menu: None,
            _menu_events: None,
            bounds: TriggerBounds::default(),
            layer: OverlayLayer::default(),
            mono: false,
            chip_trigger: false,
        }
    }

    /// Lists option `index` as unavailable: it shows `reason` under its label and cannot be chosen.
    pub fn option_unavailable(mut self, index: usize, reason: impl Into<SharedString>) -> Self {
        if let Some(slot) = self.option_reasons.get_mut(index) {
            *slot = Some(reason.into());
        }
        self
    }

    /// Why option `index` cannot be chosen, when it cannot be.
    pub fn option_reason(&self, index: usize) -> Option<&SharedString> {
        self.option_reasons.get(index).and_then(Option::as_ref)
    }

    /// The option chosen at the start; an index past the end is ignored.
    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.selected = index.filter(|index| *index < self.options.len());
        self
    }

    /// Shown in the trigger while nothing is chosen, naming the choice.
    /// The field's name for assistive technology. Without one, the selected value names it.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    /// The layer the menu paints on; a select inside a dialog takes [`OverlayLayer::Dialog`].
    pub fn layer(mut self, layer: OverlayLayer) -> Self {
        self.layer = layer;
        self
    }

    /// The value in the monospace face, for a path or an identifier.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// Renders the trigger as a compact pill chip instead of a full-width select box (e.g. `+ Add skill`).
    pub fn chip_trigger(mut self, chip: bool) -> Self {
        self.chip_trigger = chip;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// A reason shown under the trigger in danger colour, with the error glyph.
    pub fn error(mut self, text: impl Into<SharedString>) -> Self {
        self.error = Some(text.into());
        self
    }

    /// The menu line when there are no options, saying why.
    pub fn empty_text(mut self, text: impl Into<SharedString>) -> Self {
        self.empty_text = text.into();
        self
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    /// The trigger as a combobox: named by the label, else by the selected value, and expanded
    /// while its list is open.
    fn combobox(&self, trigger: Stateful<Div>) -> a11y::Annotated<Stateful<Div>> {
        let name = self
            .label
            .clone()
            .or_else(|| self.selected_label().cloned())
            .unwrap_or_else(|| self.placeholder.clone());
        let mut trigger = trigger
            .role(Role::ComboBox)
            .aria_label(name)
            .aria_expanded(self.is_open());
        if let Some(value) = self.selected_label() {
            trigger = trigger.aria_value(value.clone());
        }
        if let Some(error) = self.error.clone() {
            trigger = trigger.aria_description(error);
        }
        a11y::disabled(trigger, self.disabled)
    }

    pub fn selected_label(&self) -> Option<&SharedString> {
        self.selected.and_then(|index| self.options.get(index))
    }

    pub fn is_open(&self) -> bool {
        self.menu.is_some()
    }

    /// Sets the value without the menu or an event.
    pub fn set_selected(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let index = index.filter(|index| *index < self.options.len());
        if self.selected != index {
            self.selected = index;
            cx.notify();
        }
    }

    /// Opens the menu under the trigger, with the selected option highlighted. Does nothing when
    /// disabled or already open.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.is_open() {
            return;
        }
        window.focus(&self.focus, cx);
        let entries = option_entries(&self.options, &self.option_reasons, self.selected);
        let selected = self.selected;
        let empty = self.empty_text.clone();
        let layer = self.layer;
        let width = self
            .bounds
            .get()
            .map_or(0.0, |trigger| f32::from(trigger.size.width));
        let menu = cx.new(|cx| {
            MenuView::new(entries, window, cx)
                .listbox()
                .with_min_width(width)
                .with_empty_text(empty)
                .with_highlight(selected)
                .with_layer(layer)
        });
        self._menu_events = Some(cx.subscribe(
            &menu,
            |this, _, event: &MenuEvent, cx| match *event {
                MenuEvent::Chosen(choice) => this.choose(choice.row, cx),
                MenuEvent::Dismissed => this.close(cx),
            },
        ));
        self.menu = Some(menu);
        cx.notify();
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open() {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self._menu_events = None;
            cx.notify();
        }
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        self.close(cx);
        if index < self.options.len()
            && self.option_reason(index).is_none()
            && self.selected != Some(index)
        {
            self.selected = Some(index);
            cx.emit(SelectEvent::Changed(index));
        }
    }

    fn on_trigger_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled || self.is_open() {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "down" {
            self.open(window, cx);
            cx.stop_propagation();
            return;
        }
        let mut chars = key.chars();
        let modifiers = event.keystroke.modifiers;
        if let (Some(letter), None) = (chars.next(), chars.next())
            && letter.is_alphanumeric()
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && let Some(index) =
                letter_choice(&self.options, &self.option_reasons, self.selected, letter)
        {
            self.choose(index, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for SelectView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let open = self.is_open();
        let value = self.selected_label().cloned();
        let shown = value.clone().unwrap_or_else(|| self.placeholder.clone());
        let text = if self.disabled {
            p.text.disabled
        } else if value.is_some() {
            p.text.primary
        } else {
            p.text.tertiary
        };

        let trigger_focus = self.focus.clone().tab_stop(!self.disabled);
        let trigger = div()
            .id("select-trigger")
            .debug_selector(|| "select-trigger".into())
            .track_focus(&trigger_focus)
            .focus_ring(&theme);
        let mut trigger = if self.chip_trigger {
            let chip_bg = if open {
                p.fill.selected_canvas
            } else {
                p.surface.sunken
            };
            let chip_border = if open {
                p.border.focus
            } else {
                p.border.subtle
            };
            let hover_bg = p.fill.hover_canvas;
            let mut chip = trigger
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .h(px(SIZE_TAG_HEIGHT.max(24.0)))
                .px(px(SPACE_2))
                .rounded(px(RADIUS_FULL))
                .border_1()
                .border_color(chip_border)
                .bg(chip_bg)
                .text_style(TYPE_LABEL)
                .text_color(if self.disabled {
                    p.text.disabled
                } else {
                    p.text.primary
                })
                .child(shown);
            if !self.disabled {
                chip = chip.hover(move |style| style.bg(hover_bg));
            }
            chip
        } else {
            field_trigger(trigger, &theme, open, self.disabled)
                .when(!self.disabled && self.error.is_some(), |el| {
                    el.border_color(p.status.danger_fg)
                })
                .text_style(if self.mono { TYPE_MONO } else { TYPE_BODY })
                .text_color(text)
                .child(div().flex_1().min_w_0().truncate().child(shown))
                .child(field_trigger_chevron(&theme, open))
        };
        if !self.disabled {
            trigger = trigger
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle(window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_trigger_key(event, window, cx);
                }));
        }

        let mut host = self
            .bounds
            .track(div().relative())
            .child(self.combobox(trigger));
        if let Some(error) = self.error.clone() {
            host = host.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .pt(px(SPACE_1))
                    .text_style(TYPE_CAPTION)
                    .text_color(p.status.danger_fg)
                    .child(
                        Icon::new(IconName::OctagonAlert)
                            .size(IconSize::XSmall)
                            .color(p.status.danger_fg),
                    )
                    .child(error),
            );
        }
        if let Some(menu) = self.menu.clone() {
            match self.bounds.get() {
                Some(bounds) => {
                    host = host.child(menu_overlay(&menu, MenuOrigin::Below(bounds), cx));
                }
                // The trigger is measured on the first paint; the menu follows on the next frame.
                None => window.request_animation_frame(),
            }
        }
        host
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branches() -> Vec<SharedString> {
        ["main", "feature/overlays", "release/2026.11"]
            .into_iter()
            .map(SharedString::from)
            .collect()
    }

    fn no_reasons(count: usize) -> Vec<Option<SharedString>> {
        vec![None; count]
    }

    #[test]
    fn only_the_selected_option_is_checked() {
        let options = branches();
        let entries = option_entries(&options, &no_reasons(3), Some(1));
        let checked: Vec<Option<bool>> = entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.is_checked(),
                _ => None,
            })
            .collect();
        assert_eq!(checked, vec![Some(false), Some(true), Some(false)]);
    }

    #[test]
    fn a_disabled_option_is_listed_disabled_and_letters_skip_it() {
        let options = branches();
        let reasons = [
            None,
            Some(SharedString::from("Not available on this host")),
            None,
        ];
        let entries = option_entries(&options, &reasons, None);
        let disabled: Vec<bool> = entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.is_disabled(),
                _ => false,
            })
            .collect();
        assert_eq!(disabled, vec![false, true, false]);
        assert_eq!(letter_choice(&options, &reasons, None, 'f'), None);
        assert_eq!(letter_choice(&options, &reasons, None, 'r'), Some(2));
    }

    #[test]
    fn a_letter_selects_the_next_option_that_starts_with_it() {
        let options = branches();
        let none = no_reasons(3);
        assert_eq!(letter_choice(&options, &none, None, 'f'), Some(1));
        assert_eq!(letter_choice(&options, &none, Some(1), 'r'), Some(2));
        assert_eq!(
            letter_choice(&options, &none, Some(2), 'm'),
            Some(0),
            "wraps to the start"
        );
        assert_eq!(letter_choice(&options, &none, None, 'z'), None);
    }

    #[test]
    fn an_empty_option_list_has_nothing_to_choose() {
        assert_eq!(letter_choice(&[], &[], None, 'a'), None);
        assert!(option_entries(&[], &[], None).is_empty());
    }
}

#[cfg(test)]
mod element_tests {
    use super::*;
    use crate::components::button::test_support::{focus_and_draw, press_key};
    use gpui::{AppContext, Context, Render, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Events = Rc<RefCell<Vec<SelectEvent>>>;

    /// Hosts the select so that it paints and can be clicked.
    struct Harness {
        select: Option<Entity<SelectView>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .p(px(crate::tokens::SPACE_2))
                .children(self.select.clone())
        }
    }

    fn options() -> Vec<SharedString> {
        ["main", "feature/overlays", "release/2026.11"]
            .into_iter()
            .map(SharedString::from)
            .collect()
    }

    /// Attaches a select built by `build` to the harness, records its events and draws it.
    fn attach(
        view: &Entity<Harness>,
        cx: &mut VisualTestContext,
        build: impl FnOnce(&mut Context<SelectView>) -> SelectView + 'static,
    ) -> (Entity<SelectView>, Events) {
        let select = cx.update(|_, cx| cx.new(build));
        let events: Events = Rc::default();
        let log = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&select, move |_, event: &SelectEvent, _| {
                log.borrow_mut().push(*event);
            })
            .detach();
        });
        view.update(cx, |harness, cx| {
            harness.select = Some(select.clone());
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        (select, events)
    }

    fn trigger_centre(cx: &mut VisualTestContext) -> gpui::Point<gpui::Pixels> {
        cx.debug_bounds("select-trigger")
            .expect("trigger is drawn")
            .center()
    }

    #[gpui::test]
    fn the_trigger_is_a_control_tall_field(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Harness { select: None });
        cx.run_until_parked();
        let _ = attach(&view, cx, |cx| SelectView::new(options(), cx));
        let trigger = cx.debug_bounds("select-trigger").expect("trigger is drawn");
        assert_eq!(
            trigger.size.height,
            gpui::px(crate::tokens::SIZE_CONTROL_DEFAULT)
        );
    }

    #[gpui::test]
    fn a_click_opens_the_menu_and_choosing_a_row_changes_the_value(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Harness { select: None });
        cx.run_until_parked();
        let (select, events) = attach(&view, cx, |cx| {
            SelectView::new(options(), cx).placeholder("Choose a branch")
        });
        let centre = trigger_centre(cx);
        cx.simulate_click(centre, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(select.read_with(cx, |s, _| s.is_open()));

        let row = cx
            .debug_bounds("menu-item-2")
            .expect("the menu rows are drawn")
            .center();
        cx.simulate_click(row, gpui::Modifiers::none());
        assert_eq!(select.read_with(cx, |s, _| s.selected_index()), Some(2));
        assert!(!select.read_with(cx, |s, _| s.is_open()));
        assert_eq!(*events.borrow(), vec![SelectEvent::Changed(2)]);
    }

    #[gpui::test]
    fn down_opens_the_menu_and_enter_chooses_the_highlighted_row(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Harness { select: None });
        cx.run_until_parked();
        let (select, events) = attach(&view, cx, |cx| SelectView::new(options(), cx));
        let focus = select.read_with(cx, |s, _| s.focus.clone());
        focus_and_draw(cx, &focus);

        press_key(cx, "down");
        assert!(select.read_with(cx, |s, _| s.is_open()));
        press_key(cx, "down");
        press_key(cx, "enter");
        assert_eq!(select.read_with(cx, |s, _| s.selected_index()), Some(1));
        assert_eq!(*events.borrow(), vec![SelectEvent::Changed(1)]);
    }

    #[gpui::test]
    fn escape_closes_without_a_change_and_returns_focus_to_the_trigger(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Harness { select: None });
        cx.run_until_parked();
        let (select, events) = attach(&view, cx, |cx| SelectView::new(options(), cx));
        let focus = select.read_with(cx, |s, _| s.focus.clone());
        focus_and_draw(cx, &focus);
        press_key(cx, "down");
        assert!(select.read_with(cx, |s, _| s.is_open()));

        press_key(cx, "escape");
        assert!(!select.read_with(cx, |s, _| s.is_open()));
        assert_eq!(select.read_with(cx, |s, _| s.selected_index()), None);
        assert!(events.borrow().is_empty());
        cx.update(|window, _| assert!(focus.is_focused(window)));
    }

    #[gpui::test]
    fn a_disabled_select_does_not_open(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Harness { select: None });
        cx.run_until_parked();
        let (select, _events) = attach(&view, cx, |cx| {
            SelectView::new(options(), cx).disabled(true)
        });
        let centre = trigger_centre(cx);
        cx.simulate_click(centre, gpui::Modifiers::none());
        assert!(!select.read_with(cx, |s, _| s.is_open()));
    }

    #[gpui::test]
    fn a_letter_on_the_closed_trigger_selects_the_next_match(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Harness { select: None });
        cx.run_until_parked();
        let (select, events) = attach(&view, cx, |cx| SelectView::new(options(), cx));
        let focus = select.read_with(cx, |s, _| s.focus.clone());
        focus_and_draw(cx, &focus);

        press_key(cx, "r");
        assert_eq!(select.read_with(cx, |s, _| s.selected_index()), Some(2));
        assert_eq!(*events.borrow(), vec![SelectEvent::Changed(2)]);
    }
}

#[cfg(test)]
mod a11y_tests {
    use super::*;
    use crate::a11y::probe::{reported, root};
    use gpui::{AppContext, TestAppContext, accesskit::Role};

    #[gpui::test]
    fn the_trigger_is_a_combobox_named_by_its_selected_value(cx: &mut TestAppContext) {
        let node = root(cx, |_, cx| {
            let select = cx.new(|cx| SelectView::new(["Alpha", "Beta"], cx).selected(Some(1)));
            select.update(cx, |view, _| {
                reported(view.combobox(div().id("select-trigger")))
            })
        })
        .expect("the trigger is reported");
        assert_eq!(node.role(), Role::ComboBox);
        assert_eq!(node.label(), Some("Beta"));
        assert_eq!(node.value(), Some("Beta"));
        assert_eq!(node.is_expanded(), Some(false));
    }

    #[gpui::test]
    fn a_label_names_the_combobox_before_its_value(cx: &mut TestAppContext) {
        let node = root(cx, |_, cx| {
            let select = cx.new(|cx| {
                SelectView::new(["Alpha", "Beta"], cx)
                    .label("Environment")
                    .selected(Some(1))
            });
            select.update(cx, |view, _| {
                reported(view.combobox(div().id("select-trigger")))
            })
        })
        .expect("the trigger is reported");
        assert_eq!(node.label(), Some("Environment"));
        assert_eq!(node.value(), Some("Beta"));
    }

    #[gpui::test]
    fn an_open_combobox_is_expanded(cx: &mut TestAppContext) {
        let node = root(cx, |window, cx| {
            let select = cx.new(|cx| SelectView::new(["Alpha", "Beta"], cx));
            select.update(cx, |view, cx| {
                view.open(window, cx);
                reported(view.combobox(div().id("select-trigger")))
            })
        })
        .expect("the trigger is reported");
        assert_eq!(node.is_expanded(), Some(true));
    }
}
