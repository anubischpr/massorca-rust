//! The picker's columns: the agent rail, the model list with its search, the reasoning levels and
//! the Standard or Fast footer. Each draws the picker's state and reports the choice back.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, ClickEvent, Context, Div, ElementId, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, px, svg,
};

use super::reasoning_slider::effects::{
    effects_fade_seconds, fade_progress, halo_fade_seconds, move_progress,
};
use super::reasoning_slider::{
    ReasoningSlider, brand_colours, has_slider, is_top_level, name_colour,
};
use super::state::{AgentAvailability, ModelList, PickerState, PickerView, RowRef};
use super::{ModelPicker, ModelPickerAction};
use crate::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind, NameTooltip};
use crate::components::button::ButtonSize;
use crate::components::icon_button::IconButton;
use crate::components::kbd::Kbd;
use crate::components::popover::{OVERLAY_PANEL_RADIUS, nested_overlay_radius};
use crate::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    LAYOUT_MODEL_PICKER_MODEL_COLUMN, LAYOUT_MODEL_PICKER_PROVIDER_COLUMN,
    LAYOUT_MODEL_PICKER_REASONING_COLUMN, Palette, RADIUS_MD, SIZE_CONTROL_COMFORTABLE,
    SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BODY, TYPE_BODY_STRONG,
    TYPE_CAPTION, TYPE_LABEL, TYPE_TITLE,
};

/// The reasoning column's height: the popover does not grow for the slider (216 by 304 px).
const REASONING_COLUMN_HEIGHT: f32 = 304.0;

/// The sparkles glyph that marks the top level, in px.
const SPARKLE_SIZE: f32 = 14.0;

/// Why Fast is off for a model that offers none, when neither the service nor its agent gave a reason.
const NO_FAST_MODEL: &str = "This model does not support fast mode.";

/// The wand of the row that leaves model and effort to the job; its agent's own mark is not used there.
fn unset_mark() -> Icon {
    Icon::new(IconName::WandSparkles).size(IconSize::Small)
}

/// What one model row shows.
struct ModelRow {
    row: RowRef,
    position: usize,
    kind: AgentKind,
    id: SharedString,
    name: SharedString,
    current: bool,
    favourite: bool,
    highlighted: bool,
    shortcut: Option<String>,
}

impl ModelPicker {
    /// Chooses a reasoning level. The popover stays open: only Escape or an outside click closes it.
    pub(super) fn choose_effort(&mut self, index: usize, cx: &mut Context<Self>) {
        let before = self.state.choice().effort;
        if self.state.select_effort(index) {
            self.note_level_change(before);
            self.emit_change(cx);
        }
        cx.notify();
    }

    /// Chooses Standard or Fast speed; Fast takes effect only on a model that offers it.
    pub fn set_speed(&mut self, fast: bool, cx: &mut Context<Self>) {
        if self.state.set_fast(fast) {
            self.emit_change(cx);
        }
        cx.notify();
    }

    pub(super) fn shortcut(&mut self, number: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.state.shortcut_row(number) {
            self.choose_row(row, cx);
        }
    }

    /// Favourites, then one mark per agent; the active view has a 2 px bar on the rail edge.
    pub(super) fn rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = cx.theme().palette;
        let view = self.state.view();
        let favourites_active = view == PickerView::Favourites;
        let mut rail = div()
            .id("model-picker-rail")
            .role(Role::TabList)
            .aria_label("Agents")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(LAYOUT_MODEL_PICKER_PROVIDER_COLUMN))
            .p(px(SPACE_1))
            .gap(px(SPACE_1))
            .border_r_1()
            .border_color(p.border.subtle)
            .child(
                self.rail_button(
                    p,
                    "rail-favourites",
                    favourites_active,
                    Icon::new(IconName::Star)
                        .size(IconSize::Medium)
                        .color(p.text.secondary),
                    "Favourites",
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.state.select_view(PickerView::Favourites);
                        cx.notify();
                    }),
                ),
            )
            .child(div().h(px(1.)).mx(px(SPACE_1)).bg(p.border.subtle));
        for (index, agent) in self.state.agents().iter().enumerate() {
            let label = agent.kind.label();
            let tip = match agent.availability {
                AgentAvailability::Ready => label.to_owned(),
                AgentAvailability::SignedOut => format!("{label}: sign in to use its models"),
                AgentAvailability::Missing => format!("{label} is not installed"),
            };
            rail = rail.child(self.rail_button(
                p,
                ("rail-agent", index),
                view == PickerView::Agent(index),
                AgentIcon::new(agent.kind).size(AgentIconSize::Medium),
                tip,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.state.select_view(PickerView::Agent(index));
                    if let Some(option) = this.state.agents().get(index)
                        && !this.state.no_agents_installed()
                    {
                        cx.emit(ModelPickerAction::ListingOpened(option.kind));
                    }
                    cx.notify();
                }),
            ));
        }
        rail
    }

    /// A 36 px rail button with its name as tooltip and accessible label.
    fn rail_button(
        &self,
        p: Palette,
        id: impl Into<ElementId>,
        active: bool,
        mark: impl IntoElement,
        name: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let name: SharedString = name.into();
        let tooltip = name.clone();
        let selector = format!("rail-{}", name.to_lowercase());
        div()
            .id(id)
            .debug_selector(move || selector.clone())
            .role(Role::Tab)
            .aria_label(name)
            .aria_selected(active)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(SIZE_CONTROL_COMFORTABLE + 4.))
            .rounded(px(rail_button_radius()))
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_overlay))
            .when(active, |button| button.bg(p.fill.selected_overlay))
            .when(active, move |button| {
                button.child(
                    div()
                        .absolute()
                        .right(px(-SPACE_1))
                        .top(px(8.))
                        .w(px(2.))
                        .h(px(20.))
                        .bg(p.accent.fg),
                )
            })
            .tooltip(move |_, cx| cx.new(|_| NameTooltip(tooltip.clone())).into())
            .on_click(on_click)
            .child(mark)
    }

    /// The reason the open agent's model listing failed, under the search: the declared rows are still listed below it.
    /// A listing that runs again shows its progress instead, not the reason of its last failure.
    fn listing_reason_line(&self, p: &Palette) -> Option<Stateful<Div>> {
        let PickerView::Agent(agent) = self.state.view() else {
            return None;
        };
        let option = self.state.agents().get(agent)?;
        if option.list == ModelList::Loading {
            return None;
        }
        let reason = option.listing_reason.clone()?;
        Some(
            div()
                .id("model-picker-listing-reason")
                .debug_selector(|| "model-picker-listing-reason".to_owned())
                .mx(px(SPACE_2))
                .mb(px(SPACE_1))
                .px(px(SPACE_2))
                .text_style(TYPE_BODY)
                .text_color(p.text.secondary)
                .child(reason),
        )
    }

    /// Progress under the search while the open agent's listing runs (on-demand load or retry after failure);
    /// the declared or cached rows stay below.
    fn listing_progress_line(&self, p: &Palette) -> Option<Stateful<Div>> {
        let PickerView::Agent(agent) = self.state.view() else {
            return None;
        };
        let option = self.state.agents().get(agent)?;
        if option.list != ModelList::Loading {
            return None;
        }
        let label = if option.listing_reason.is_some() {
            "Retrying model listing..."
        } else {
            "Listing models..."
        };
        Some(
            div()
                .id("model-picker-listing-progress")
                .debug_selector(|| "model-picker-listing-progress".to_owned())
                .mx(px(SPACE_2))
                .mb(px(SPACE_1))
                .px(px(SPACE_2))
                .text_style(TYPE_BODY)
                .text_color(p.text.secondary)
                .child(label),
        )
    }

    /// Search on top, then the model rows; "More models" under the featured four.
    pub(super) fn model_column(&self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let rows = self.state.rows();
        let highlight = self.state.highlight();
        let choice = self.state.choice().model.clone();
        let mut list = div()
            .id("model-picker-models")
            .role(Role::ListBox)
            .aria_label("Models")
            .flex()
            .flex_col()
            .p(px(SPACE_1))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if let (Some(label), PickerView::Agent(agent), true) = (
            self.state.unset_label(),
            self.state.view(),
            self.state.query().is_empty(),
        ) {
            // Set apart from the models: shortcuts and favourites count only those.
            list = list.child(
                div()
                    .pb(px(SPACE_1))
                    .mb(px(SPACE_1))
                    .border_b_1()
                    .border_color(p.border.subtle)
                    .child(self.unset_row(label.clone(), agent, cx)),
            );
        }
        let is_loading = matches!(
            self.state.view(),
            PickerView::Agent(agent)
                if self
                    .state
                    .agents()
                    .get(agent)
                    .is_some_and(|option| option.list == ModelList::Loading)
        );
        if rows.is_empty() && !is_loading {
            list = list.child(self.empty_line(&p, self.empty_copy()));
        }
        for (position, row) in rows.iter().copied().enumerate() {
            let Some(model) = self.state.model(row) else {
                continue;
            };
            // A grouped row shows the variant chosen on it beside its name.
            let name = match model.variant(choice.as_ref()) {
                Some(variant) => format!("{} {}", model.name, variant.name).into(),
                None => model.name.clone(),
            };
            let item = ModelRow {
                row,
                position,
                kind: self.state.agents()[row.agent].kind,
                id: model.id.clone(),
                name,
                current: model.holds(choice.as_ref()),
                favourite: self.state.is_favourite(&model.id),
                highlighted: !self.state.unset_highlighted() && position == highlight,
                shortcut: (position < PickerState::FEATURED_ROWS)
                    .then(|| format!("Mod+{}", position + 1)),
            };
            list = list.child(self.model_row(item, cx));
        }
        // A search reads every agent, so "More models" waits until the search is cleared.
        let more_available = self.state.query().is_empty()
            && matches!(self.state.view(), PickerView::Agent(agent)
                if self.state.agents().get(agent).is_some_and(|option| option.models.len() > self.state.featured_count(agent)));
        let mut column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .w(px(LAYOUT_MODEL_PICKER_MODEL_COLUMN))
            .border_r_1()
            .border_color(p.border.subtle)
            .child(self.search_row(&p))
            .children(self.listing_reason_line(&p))
            .children(self.listing_progress_line(&p))
            .child(list);
        if more_available {
            let expanded = self.state.expanded();
            column = column.child(
                div()
                    .id("model-picker-show-more")
                    .debug_selector(|| "model-picker-show-more".to_owned())
                    .mx(px(SPACE_2))
                    .mb(px(SPACE_1))
                    .px(px(SPACE_2))
                    .h(px(SIZE_CONTROL_COMFORTABLE))
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS_MD))
                    .text_style(TYPE_BODY)
                    .text_color(p.text.secondary)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_overlay))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if expanded {
                            this.state.collapse();
                        } else {
                            this.state.expand();
                        }
                        cx.notify();
                    }))
                    .child(PickerState::fold_label(expanded)),
            );
        }
        if let PickerView::Agent(agent) = self.state.view() {
            let kind = self.state.agents()[agent].kind;
            column = column.child(
                div()
                    .id("model-picker-refresh")
                    .debug_selector(|| "model-picker-refresh".to_owned())
                    .mx(px(SPACE_2))
                    .mb(px(SPACE_1))
                    .px(px(SPACE_2))
                    .h(px(SIZE_CONTROL_COMFORTABLE))
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS_MD))
                    .text_style(TYPE_BODY)
                    .text_color(p.text.secondary)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.fill.hover_overlay))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(ModelPickerAction::RefreshModels(kind));
                    }))
                    .child("Refresh models"),
            );
        }
        column
    }

    fn empty_copy(&self) -> SharedString {
        if !self.state.query().is_empty() {
            SharedString::from(format!("No models match \"{}\"", self.state.query()))
        } else {
            match self.state.view() {
                PickerView::Favourites => {
                    SharedString::from("No favourites yet. Star a model to keep it here.")
                }
                PickerView::Agent(_) => SharedString::from("No models loaded."),
            }
        }
    }

    fn empty_line(&self, p: &crate::tokens::Palette, copy: SharedString) -> gpui::AnyElement {
        div()
            .p(px(SPACE_2))
            .text_style(TYPE_BODY)
            .text_color(p.text.secondary)
            .child(copy)
            .into_any_element()
    }

    /// The search field under the accent underline the artboard draws beneath it.
    fn search_row(&self, p: &crate::tokens::Palette) -> Div {
        div()
            .flex()
            .items_center()
            .px(px(SPACE_2))
            .border_b_2()
            .border_color(p.border.focus)
            .child(self.search.clone())
    }

    /// The quiet empty state: no agent is installed, so the popover says so and links to the
    /// Marketplace.
    pub(super) fn no_agents(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.theme().palette;
        div()
            .debug_selector(|| "model-picker-empty".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .p(px(SPACE_3))
            .text_style(TYPE_BODY)
            .child(div().text_color(p.text.secondary).child(super::NO_AGENTS))
            .child(self.marketplace_link(cx))
    }

    /// "Open Marketplace" as a link-style action; Enter and Space press it as a click does.
    fn marketplace_link(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = *cx.theme();
        let p = theme.palette;
        div()
            .id("model-picker-marketplace")
            .debug_selector(|| "model-picker-marketplace".to_owned())
            .role(Role::Link)
            .aria_label("Open Marketplace")
            .track_focus(&self.marketplace_focus)
            .focus_ring(&theme)
            .flex()
            .items_center()
            .h(px(SIZE_CONTROL_COMFORTABLE))
            .rounded(px(RADIUS_MD))
            .text_color(p.accent.fg)
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_overlay))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_marketplace(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.open_marketplace(window, cx);
                }
            }))
            .child("Open Marketplace")
    }

    /// The row that clears model and level back to the owner's unset choice, on `agent`.
    fn unset_row(
        &self,
        label: SharedString,
        agent: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = cx.theme().palette;
        let current =
            self.state.choice().model.is_empty() && self.state.current_agent() == Some(agent);
        div()
            .id("model-picker-unset")
            .debug_selector(|| "model-picker-unset".to_owned())
            .role(Role::ListBoxOption)
            .aria_label(label.clone())
            .aria_selected(current)
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .h(px(SIZE_CONTROL_COMFORTABLE))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_MD))
            .cursor_pointer()
            .text_style(if current { TYPE_BODY_STRONG } else { TYPE_BODY })
            .text_color(p.text.secondary)
            .hover(move |s| s.bg(p.fill.hover_overlay))
            .when(self.state.unset_highlighted(), |row| {
                row.bg(p.fill.selected_overlay)
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.choose_unset(agent, cx)))
            .child(
                div()
                    .debug_selector(|| "model-picker-unset-icon".to_owned())
                    .flex_none()
                    .child(unset_mark().color(p.text.secondary)),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
    }

    /// One model row: provider mark, name, a star on hover and the `Mod+n` badge.
    fn model_row(&self, item: ModelRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let ModelRow {
            row,
            position,
            kind,
            id,
            name,
            current,
            favourite,
            highlighted,
            shortcut,
        } = item;
        let p = cx.theme().palette;
        let star_group = SharedString::from(format!("model-row-{position}"));
        let star_id = SharedString::from(format!("model-star-{position}"));
        let star_name = if favourite {
            "Remove from favourites"
        } else {
            "Add to favourites"
        };
        let toggle = id.clone();
        let picker = cx.entity();
        let star = div()
            .id(star_id)
            .debug_selector(move || format!("model-star-{position}"))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                IconButton::new(("model-star-button", position), IconName::Star, star_name)
                    .size(ButtonSize::Compact)
                    .toggle(favourite)
                    .on_click(move |_, cx| {
                        picker.update(cx, |this, cx| {
                            this.state.toggle_favourite(&toggle);
                            cx.notify();
                        });
                    }),
            );
        // The star shows on the highlighted row and on hover; a favourite keeps it visible.
        let star = div()
            .when(!favourite && !highlighted, |star_wrap| {
                star_wrap
                    .invisible()
                    .group_hover(star_group.clone(), |s| s.visible())
            })
            .child(star);
        div()
            .id(("model-row", position))
            .debug_selector(move || format!("model-row-{position}"))
            .group(star_group)
            .role(Role::ListBoxOption)
            .aria_label(name.clone())
            .aria_selected(current)
            .relative()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .h(px(SIZE_CONTROL_COMFORTABLE))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_MD))
            .cursor_pointer()
            .text_style(if current { TYPE_BODY_STRONG } else { TYPE_BODY })
            .text_color(p.text.primary)
            .hover(move |s| s.bg(p.fill.hover_overlay))
            .when(highlighted, |row| row.bg(p.fill.selected_overlay))
            .when(current, |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(6.))
                        .w(px(2.))
                        .h(px(20.))
                        .bg(p.accent.fg),
                )
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.activate_row(row, window, cx)
            }))
            .child(AgentIcon::new(kind).size(AgentIconSize::Small))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(star)
            .when_some(shortcut, |row, shortcut| row.child(Kbd::new(shortcut)))
    }

    /// Whether the chosen model's selected level is its top level, which shows the top effects.
    pub(super) fn top_level_shown(&self) -> bool {
        let Some(model) = self.state.current_model() else {
            return false;
        };
        let (levels, default_effort) = model.levels_for(&self.state.choice().model);
        let count = levels.len();
        let selected = self
            .state
            .choice()
            .effort
            .unwrap_or(default_effort)
            .min(count.saturating_sub(1));
        is_top_level(selected, count)
    }

    /// The reasoning column: the level's name, the agent and model, and a vertical slider with one stop per
    /// level the model declares. A model with fewer than two levels says it has none.
    pub(super) fn reasoning_column(&self, elapsed: f64, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let model = self.state.current_model().cloned();
        let (levels, default_effort) = match &model {
            Some(model) => {
                let (levels, default) = model.levels_for(&self.state.choice().model);
                (levels.to_vec(), default)
            }
            None => (Vec::new(), 0),
        };
        let model_name = model
            .as_ref()
            .map(|model| model.name.clone())
            .unwrap_or_default();
        let column = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(LAYOUT_MODEL_PICKER_REASONING_COLUMN))
            .h(px(REASONING_COLUMN_HEIGHT))
            .px(px(SPACE_3))
            .pt(px(SPACE_2))
            .pb(px(SPACE_2 + SPACE_HALF))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .h(px(SIZE_CONTROL_DEFAULT))
                    .border_b_1()
                    .border_color(p.border.subtle)
                    .child(
                        div()
                            .text_style(TYPE_LABEL)
                            .text_color(p.text.secondary)
                            .child("Reasoning"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(model_name.clone()),
                    ),
            );
        if model.is_none() {
            return column;
        }
        if !has_slider(levels.len()) {
            return column.child(
                div()
                    .pt(px(SPACE_2))
                    .text_style(TYPE_BODY)
                    .text_color(p.text.tertiary)
                    .child("This model has no reasoning levels"),
            );
        }
        let count = levels.len();
        let selected = self
            .state
            .choice()
            .effort
            .unwrap_or(default_effort)
            .min(count - 1);
        // The agent's listing colours fill the bar; an agent that lists none fills with the accent.
        let brand = brand_colours(self.state.current_brand(), (p.accent.default, p.accent.fg));
        let name = name_colour(brand, p.surface.overlay);
        let agent = self.state.current_kind().label();
        let reduced = cx.reduce_motion();
        // The top effects fade in from when the top level was first shown with the popover open.
        let shown_for = self
            .top_since
            .map_or(0.0, |since| since.elapsed().as_secs_f32());
        let effects_fade = fade_progress(shown_for, effects_fade_seconds(), reduced);
        let picker = cx.entity();
        let slider = ReasoningSlider {
            id: "model-picker-reasoning-slider".into(),
            levels: levels.clone(),
            selected,
            brand,
            label: format!("Reasoning for {model_name}").into(),
            focus: self.slider_focus.clone(),
            track: self.slider_track.clone(),
            on_change: Rc::new(move |index, _, cx| {
                picker.update(cx, |picker, cx| picker.choose_effort(index, cx));
            }),
            elapsed,
            reduced,
            moving_from: self.effort_move.map(|moved| moved.from),
            progress: self.effort_move.map_or(1.0, |moved| {
                move_progress(moved.started.elapsed().as_secs_f32(), reduced)
            }),
            effects_fade,
            halo_fade: fade_progress(shown_for, halo_fade_seconds(), reduced),
        };
        let level = div()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .mt(px(SPACE_2))
            .child(
                div()
                    .text_style(TYPE_TITLE)
                    .text_color(name)
                    .child(levels[selected].clone()),
            )
            .when(is_top_level(selected, count), |row| {
                row.child(
                    svg()
                        .path(IconName::Sparkles.path())
                        .size(px(SPARKLE_SIZE))
                        .opacity(effects_fade)
                        .flex_none()
                        .text_color(name),
                )
            });
        column
            .child(level)
            .child(
                div()
                    .mt(px(SPACE_1))
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(format!("{agent} · {model_name}")),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .mt(px(SPACE_2 + SPACE_HALF))
                    .child(slider),
            )
    }

    /// Standard or Fast, as a pill switch; Fast is off for models without it.
    pub(super) fn footer(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.theme().palette;
        let fast = self.state.choice().fast;
        let supports_fast = self.state.current_model().is_some_and(|model| model.fast);
        let mut fast_segment = Segment::icon_text(IconName::Zap, "Fast").disabled(!supports_fast);
        if !supports_fast {
            // The service's reason for every model wins, then the model's own (its agent's), then the default.
            let reason = self
                .state
                .fast_reason()
                .cloned()
                .or_else(|| {
                    self.state
                        .current_model()
                        .and_then(|model| model.fast_reason.clone())
                })
                .map_or_else(|| NO_FAST_MODEL.to_owned(), |reason| reason.to_string());
            fast_segment = fast_segment.tooltip(reason);
        }
        let picker = cx.entity();
        div()
            .debug_selector(|| "model-picker-footer".to_owned())
            .flex()
            .items_center()
            .flex_none()
            .h(px(SIZE_CONTROL_DEFAULT + SPACE_2 * 2.))
            .px(px(SPACE_2))
            .border_t_1()
            .border_color(p.border.subtle)
            .child(
                SegmentedControl::new(
                    "model-picker-speed",
                    "Speed",
                    vec![Segment::text("Standard"), fast_segment],
                )
                .style(SPEED_TOGGLE_STYLE)
                .size(SegmentedSize::Default)
                .selected(usize::from(fast))
                .on_change(move |index, _, cx| {
                    picker.update(cx, |picker, cx| picker.set_speed(index == 1, cx));
                }),
            )
    }
}

/// Visual style of the Standard / Fast toggle in the picker footer.
const SPEED_TOGGLE_STYLE: SegmentedStyle = SegmentedStyle::Pill;

/// Concentric radius for rail buttons inside the 16 px model picker panel (`space.1` padding).
fn rail_button_radius() -> f32 {
    nested_overlay_radius(OVERLAY_PANEL_RADIUS, SPACE_1)
}

#[cfg(test)]
mod tests {
    use super::{SPEED_TOGGLE_STYLE, rail_button_radius, unset_mark};
    use crate::components::segmented_control::SegmentedStyle;
    use crate::tokens::{RADIUS_MD, RADIUS_XL};

    #[test]
    fn the_unset_row_is_marked_with_the_wand_sparkles_icon() {
        assert!(format!("{:?}", unset_mark()).contains("WandSparkles"));
    }

    #[test]
    fn the_speed_toggle_uses_the_pill_style() {
        assert_eq!(SPEED_TOGGLE_STYLE, SegmentedStyle::Pill);
    }

    #[test]
    fn rail_buttons_nest_concentrically_inside_the_16px_panel() {
        assert_eq!(rail_button_radius(), RADIUS_XL);
        assert!(rail_button_radius() >= RADIUS_MD);
    }
}
