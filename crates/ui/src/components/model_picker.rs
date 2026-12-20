//! Model picker: the one selector for agent, model, reasoning effort and speed in every composer
//! (agreements A18, A27 and A28). The trigger chip opens a three-column popover above it: an
//! agent rail, a searchable model list and the reasoning levels, with a Standard or Fast footer.
//! Access is the composer's own chip, never part of this picker.

pub mod frame_interval;
pub mod state;

mod columns;
#[cfg(test)]
mod frame_renders_tests;
pub(crate) mod reasoning_slider;

pub use reasoning_slider::{AgentBrand, BrandColours, brand_colours, name_colour};
pub use state::{
    AgentAvailability, AgentOption, Choice, ModelList, ModelOption, PickerState, PickerView,
    RowRef, VariantOption,
};

use std::fmt;
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, App, AppContext, Bounds, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    FontWeight, InteractiveElement, IntoElement, MouseDownEvent, ParentElement, Pixels, Point,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions,
    anchored, deferred, div, point, px,
};

use crate::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind, NameTooltip};
use crate::components::field_trigger::{field_trigger, field_trigger_chevron};
use crate::components::menu::{MenuEntry, MenuEvent, MenuItem, MenuOrigin, MenuView, menu_overlay};
use crate::components::popover::{
    OVERLAY_PANEL_RADIUS, OverlayLayer, TriggerBounds, fade_in, overlay_surface,
};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::icon::{Icon, IconName, IconSize};
use crate::key_table::{self, KeyGroup};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled, Theme};
use crate::tokens::{
    LAYOUT_MODEL_PICKER_CHIP_MAX_WIDTH, LAYOUT_MODEL_PICKER_MAX_HEIGHT,
    LAYOUT_MODEL_PICKER_MODEL_COLUMN, LAYOUT_MODEL_PICKER_WIDTH, RADIUS_FULL, SIZE_CONTROL_DEFAULT,
    SPACE_1, SPACE_2, TYPE_BODY, TYPE_LABEL,
};

actions!(
    model_picker,
    [
        Close,
        MoveUp,
        MoveDown,
        ToggleFavourite,
        Shortcut1,
        Shortcut2,
        Shortcut3,
        Shortcut4,
    ]
);

pub(crate) const KEY_CONTEXT: &str = "ModelPicker";
/// Shown in the chip and the popover while no agent is installed.
const NO_AGENTS: &str = "No agents installed";
/// The gap between the trigger and the popover, the same as a popover's.
const POPOVER_GAP: f32 = SPACE_2;

/// Where the popover's top-left corner goes, and the corner of the popover that sits there. It opens below the trigger
/// when the window has more room below it than above, else above. Its left edge starts at the trigger and is pulled back
/// inside `area` when the panel would pass either of its edges.
fn popover_place(
    trigger: Bounds<Pixels>,
    area: Bounds<Pixels>,
    window_height: Pixels,
    width: Pixels,
) -> (Point<Pixels>, Anchor) {
    let below = window_height - trigger.bottom() >= trigger.top();
    let top = if below {
        trigger.bottom() + px(POPOVER_GAP)
    } else {
        trigger.top() - px(POPOVER_GAP)
    };
    let (least, most) = (
        area.left() + px(SPACE_2),
        area.right() - width - px(SPACE_2),
    );
    let left = if most < least {
        least
    } else if trigger.left() > most {
        most
    } else if trigger.left() < least {
        least
    } else {
        trigger.left()
    };
    let anchor = if below {
        Anchor::TopLeft
    } else {
        Anchor::BottomLeft
    };
    (point(left, top), anchor)
}

/// Binds the picker's keys under its key context; apps call this once at startup.
pub fn bind_keys(cx: &mut App) {
    key_table::bind_group(cx, KeyGroup::ModelPicker);
    reasoning_slider::bind_keys(cx);
}

/// What the picker reports to its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelPickerEvent {
    /// The model, reasoning level or speed changed.
    Changed(Choice),
}

/// What the picker asks its owner to do beyond the choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelPickerAction {
    /// The user pressed "Open Marketplace" while no agent is installed.
    OpenMarketplace,
    /// The user asked for the open agent's models to be read again.
    RefreshModels(AgentKind),
    /// The picker opened on an agent: its models may be asked for, when its listing runs on demand.
    ListingOpened(AgentKind),
}

/// A level change in progress: the level the slider moves from and when the move started.
#[derive(Clone, Copy, Debug)]
struct EffortMove {
    from: usize,
    started: Instant,
}

/// The sub-menu of a grouped model row: its variants, opened at the pointer beside the row (decision 0211).
struct VariantMenu {
    menu: Entity<MenuView>,
    at: Point<Pixels>,
    _events: Subscription,
}

/// The model picker: a trigger chip and its popover. The owner subscribes to its events.
pub struct ModelPicker {
    state: PickerState,
    open: bool,
    variant_menu: Option<VariantMenu>,
    trigger_focus: FocusHandle,
    marketplace_focus: FocusHandle,
    slider_focus: FocusHandle,
    slider_track: TriggerBounds,
    effort_move: Option<EffortMove>,
    /// When the top level was first shown with the popover open; the top effects fade in from it.
    top_since: Option<Instant>,
    trigger_bounds: TriggerBounds,
    /// The popover origin latched while open so picking another model never jumps the panel.
    opened_placement: Option<(Point<Pixels>, Anchor, gpui::Size<Pixels>, f32)>,
    /// The content the popover opens within, tracked by its owner; the window when none.
    area: Option<TriggerBounds>,
    search: Entity<TextField>,
    _search_events: Subscription,
    /// Whether the trigger is a form field, as a Select is (see [`ModelPicker::field_style`]).
    field_style: bool,
    /// The layer the popover paints on (see [`ModelPicker::layer`]).
    layer: OverlayLayer,
    /// The gaps between the effort animation's frames, reported only while the diagnostic is on.
    frame_intervals: frame_interval::FrameIntervals,
}

impl fmt::Debug for ModelPicker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelPicker")
            .field("state", &self.state)
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<ModelPickerEvent> for ModelPicker {}
impl EventEmitter<ModelPickerAction> for ModelPicker {}
impl ModelPicker {
    pub fn new(state: PickerState, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Search models")
                .comfortable()
                .leading_icon(IconName::Search)
        });
        let search_events =
            cx.subscribe(&search, |this, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => {
                    let query = this.search.read(cx).text().to_owned();
                    this.state.set_query(&query);
                    cx.notify();
                }
                TextFieldEvent::Submitted => {
                    if this.state.unset_highlighted()
                        && let Some(agent) = this.state.unset_row_agent()
                    {
                        this.choose_unset(agent, cx);
                    } else if let Some(row) = this.state.highlighted_row() {
                        this.choose_row(row, cx);
                    }
                    cx.notify();
                }
            });
        Self {
            state,
            open: false,
            variant_menu: None,
            trigger_focus: cx.focus_handle().tab_stop(true),
            marketplace_focus: cx.focus_handle().tab_stop(true),
            slider_focus: cx.focus_handle().tab_stop(true),
            slider_track: TriggerBounds::default(),
            effort_move: None,
            top_since: None,
            frame_intervals: frame_interval::FrameIntervals::from_env(),
            trigger_bounds: TriggerBounds::default(),
            opened_placement: None,
            area: None,
            search,
            _search_events: search_events,
            field_style: false,
            layer: OverlayLayer::default(),
        }
    }

    /// Keeps the popover inside `area`, the content its owner tracks: it starts at the trigger and stays within the area's
    /// left and right edges.
    pub fn bounded_by(mut self, area: TriggerBounds) -> Self {
        self.area = Some(area);
        self
    }

    /// Replaces the agents and their models, keeping the choice and an open popover.
    pub fn set_agents(&mut self, agents: Vec<AgentOption>, cx: &mut Context<Self>) {
        if self.state.agents() != agents.as_slice() {
            self.state.set_agents(agents);
            cx.notify();
        }
    }

    /// Replaces the agents and their models while preserving an open popover, applying the
    /// `preselect` / first-model fallback when the current choice is no longer offered.
    pub fn replace_agents(
        &mut self,
        agents: Vec<AgentOption>,
        preselect: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if self.state.replace_agents(agents, preselect.as_deref()) {
            cx.notify();
        }
    }

    /// Shows `choice` as the value, without telling the owner.
    pub fn set_choice(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if *self.state.choice() != choice {
            self.state.set_choice_syncing_view(choice, !self.open);
            cx.notify();
        }
    }

    /// Draws the trigger as a form field, as a Select is: full width, 28 px, bordered and sunken, with the chevron
    /// at its end. The owner's form lays it out; the plain chip stays the default in a composer.
    pub fn field_style(mut self) -> Self {
        self.field_style = true;
        self
    }

    /// The layer the popover paints on. A picker inside a dialog takes [`OverlayLayer::Dialog`], or the dialog covers it.
    pub fn layer(mut self, layer: OverlayLayer) -> Self {
        self.layer = layer;
        self
    }

    pub fn state(&self) -> &PickerState {
        &self.state
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The layer the popover paints on, as [`ModelPicker::layer`] set it.
    pub fn overlay_layer(&self) -> OverlayLayer {
        self.layer
    }

    /// Opens the popover and moves focus into its search field, or onto the Marketplace link while
    /// no agent is installed.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        self.opened_placement = None;
        self.state.sync_highlight_to_choice();
        if self.state.no_agents_installed() {
            window.focus(&self.marketplace_focus, cx);
        } else {
            self.search
                .update(cx, |search, cx| search.focus(window, cx));
        }
        // The owner asks for the open agent's models when its listing runs on demand (decision 0166, amendment).
        if let PickerView::Agent(agent) = self.state.view()
            && let Some(option) = self.state.agents().get(agent)
            && !self.state.no_agents_installed()
        {
            cx.emit(ModelPickerAction::ListingOpened(option.kind));
        }
        cx.notify();
    }

    /// Closes the popover and returns focus to the trigger.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.opened_placement = None;
        self.variant_menu = None;
        window.focus(&self.trigger_focus, cx);
        cx.notify();
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(window, cx);
        } else {
            self.open(window, cx);
        }
    }

    fn emit_change(&self, cx: &mut Context<Self>) {
        cx.emit(ModelPickerEvent::Changed(self.state.choice().clone()));
    }

    /// A click on a grouped row opens its sub-menu of variants; any other row is chosen.
    fn activate_row(&mut self, row: RowRef, window: &mut Window, cx: &mut Context<Self>) {
        let grouped = self
            .state
            .model(row)
            .is_some_and(|model| !model.variants.is_empty());
        if grouped {
            self.open_variant_menu(row, window, cx);
        } else {
            self.choose_row(row, cx);
        }
    }

    /// Opens the sub-menu of the grouped row `row`, with its variants and the chosen one checked.
    fn open_variant_menu(&mut self, row: RowRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.state.model(row) else {
            return;
        };
        let chosen = self.state.choice().model.clone();
        let entries: Vec<MenuEntry> = model
            .variants
            .iter()
            .map(|variant| {
                MenuItem::new(variant.name.clone())
                    .checked(variant.id == chosen)
                    .into()
            })
            .collect();
        let at = window.mouse_position();
        let menu = cx.new(|cx| MenuView::new(entries, window, cx).with_layer(self.layer));
        let events = cx.subscribe(&menu, move |this: &mut Self, _, event: &MenuEvent, cx| {
            if let MenuEvent::Chosen(choice) = event {
                this.choose_variant(row, choice.row, cx);
            }
            this.variant_menu = None;
            cx.notify();
        });
        self.variant_menu = Some(VariantMenu {
            menu,
            at,
            _events: events,
        });
        cx.notify();
    }

    /// Chooses a variant of the grouped row `row`: the row's model becomes the variant's whole id, at its planner's
    /// preselected level.
    fn choose_variant(&mut self, row: RowRef, index: usize, cx: &mut Context<Self>) {
        let before = self.state.choice().effort;
        if self.state.select_variant(row, index) {
            self.note_level_change(before);
            self.emit_change(cx);
        }
        cx.notify();
    }

    fn choose_row(&mut self, row: RowRef, cx: &mut Context<Self>) {
        let before = self.state.choice().effort;
        if self.state.select_model(row) {
            self.note_level_change(before);
            self.emit_change(cx);
        }
        cx.notify();
    }

    /// Clears model and level back to the owner's unset choice on `agent`.
    fn choose_unset(&mut self, agent: usize, cx: &mut Context<Self>) {
        if self.state.choose_unset(agent) {
            self.emit_change(cx);
        }
        cx.notify();
    }

    /// Starts the bounded move of the slider from the level it was on, when the selected level changed.
    fn note_level_change(&mut self, before: Option<usize>) {
        let now = self.state.choice().effort;
        if let Some(from) = before
            && now.is_some()
            && now != before
        {
            self.effort_move = Some(EffortMove {
                from,
                started: Instant::now(),
            });
        }
    }

    /// Shows the quiet empty state, with its Marketplace link, while no agent is installed.
    pub fn set_no_agents_installed(&mut self, none_installed: bool, cx: &mut Context<Self>) {
        if self.state.no_agents_installed() != none_installed {
            self.state.set_no_agents_installed(none_installed);
            cx.notify();
        }
    }

    /// Why Fast is off on every model, while the service does not offer it; `None` keeps each model's own reason.
    pub fn set_fast_reason(&mut self, reason: Option<gpui::SharedString>, cx: &mut Context<Self>) {
        if self.state.fast_reason() != reason.as_ref() {
            self.state.set_fast_reason(reason);
            cx.notify();
        }
    }

    /// Closes the popover and asks the owner to open the Marketplace.
    fn open_marketplace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        cx.emit(ModelPickerAction::OpenMarketplace);
    }
}

impl Render for ModelPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render_started = Instant::now();
        let animated = self.frame_intervals.in_animation_frame();
        let theme = *cx.theme();
        let p = theme.palette;
        let none = self.state.no_agents_installed();
        let (name, effort) = if none {
            (NO_AGENTS.into(), None)
        } else {
            self.state.chip_labels()
        };
        let kind = if none {
            AgentKind::Unknown
        } else {
            self.state.current_kind()
        };
        let label = if none {
            p.text.tertiary
        } else {
            p.text.primary
        };
        let open = self.open;
        let reduced = cx.reduce_motion();
        let top_shown = open && self.top_level_shown();
        self.top_since = match (top_shown, self.top_since) {
            (false, _) => None,
            (true, since) => since.or_else(|| Some(Instant::now())),
        };
        let moving = self.effort_move.is_some_and(|moved| {
            reasoning_slider::effects::move_running(moved.started.elapsed().as_secs_f32(), reduced)
        });
        if self.effort_move.is_some() && !moving {
            self.effort_move = None;
        }
        // The top effects' shimmer and particles are sprites the window moves, so only the fade-in and
        // the move need the picker to draw.
        let fading = self.top_since.is_some_and(|since| {
            reasoning_slider::effects::fade_running(since.elapsed().as_secs_f32(), reduced)
        });
        let effect = fading || (open && moving);
        if effect {
            reasoning_slider::effects::request_frame(window);
            self.frame_intervals.request_frame_start(window);
        } else {
            self.frame_intervals.reset();
        }
        let aria = match &effort {
            Some(effort) => format!("Model: {name}, {effort}"),
            None => format!("Model: {name}"),
        };
        let field = self.field_style;
        let unset = self.state.is_unset();
        // The job's label while unset, in tertiary text; the reasoning level otherwise.
        let note = effort.map(|effort| {
            div()
                .debug_selector(|| "model-picker-note".to_owned())
                .flex_none()
                .font_weight(FontWeight::NORMAL)
                .text_color(if unset {
                    p.text.tertiary
                } else {
                    p.text.secondary
                })
                .child(effort)
        });
        let name = div()
            .min_w_0()
            .truncate()
            .max_w(px(LAYOUT_MODEL_PICKER_CHIP_MAX_WIDTH))
            .font_weight(FontWeight::SEMIBOLD)
            .child(name);
        let chip = div()
            .id("model-picker-trigger")
            .debug_selector(|| "model-picker-trigger".to_owned())
            .role(Role::Button)
            .aria_label(aria)
            .aria_expanded(open)
            .track_focus(&self.trigger_focus)
            .focus_ring(&theme)
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_2))
            .text_color(label)
            .cursor_pointer()
            .when_some(self.state.tooltip().cloned(), |chip, tooltip| {
                chip.tooltip(move |_, cx| cx.new(|_| NameTooltip(tooltip.clone())).into())
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.toggle(window, cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "down" && !this.open {
                    this.open(window, cx);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .child(AgentIcon::new(kind).size(AgentIconSize::Small)),
            );
        let chip = if field {
            field_trigger(chip, &theme, open, false)
                .w_full()
                .text_style(TYPE_BODY)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(name)
                        .children(note),
                )
                .child(field_trigger_chevron(&theme, open))
        } else {
            chip.min_w_0()
                .max_w_full()
                .rounded(px(RADIUS_FULL))
                .text_style(TYPE_LABEL)
                .hover(move |s| s.bg(p.fill.hover_raised))
                .when(open, |chip| chip.bg(p.fill.selected_raised))
                .child(name)
                .children(note)
                .child(
                    div().flex_none().child(
                        Icon::new(if open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(IconSize::XSmall)
                        .color(p.text.tertiary),
                    ),
                )
        };

        // The tracked box hugs the chip, so the popover aligns to the chip's right edge even when
        // the host is stretched by a column parent; a form field fills its row instead.
        let slot = if field {
            div().w_full()
        } else {
            div().min_w_0().max_w_full()
        };
        let anchor = self.trigger_bounds.track(slot).child(chip);
        let host = div().relative().flex().min_w_0().child(anchor);
        let overlay = open.then(|| self.overlay(0.0, window, cx));
        let host = host.when_some(overlay, |host, overlay| host.child(overlay));
        if effect {
            self.finish_frame(render_started, animated, cx);
        }
        host
    }
}

impl ModelPicker {
    /// Hands one animation render to the diagnostic; a finished report goes to the app's sink.
    fn finish_frame(&mut self, started: Instant, animated: bool, cx: &mut Context<Self>) {
        let Some(summary) = self
            .frame_intervals
            .rendered(started, started.elapsed(), animated)
        else {
            return;
        };
        if let Some(sink) = cx.try_global::<frame_interval::FrameIntervalSink>() {
            (sink.0)(summary);
        }
    }

    /// The popover, placed by `popover_place` from the trigger and its area. It is deferred so it paints over the
    /// composer and the transcript.
    fn overlay(
        &mut self,
        elapsed: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let panel = self.panel(elapsed, cx);
        let viewport = window.viewport_size();
        let width = self.panel_width();
        let layer = match self
            .opened_placement
            .filter(|(_, _, vp, w)| *vp == viewport && (*w - width).abs() < f32::EPSILON)
        {
            Some((origin, anchor, _, _)) => anchored()
                .position(origin)
                .anchor(anchor)
                .snap_to_window_with_margin(px(SPACE_2)),
            None => match self.trigger_bounds.get() {
                Some(trigger) => {
                    let window_bounds = Bounds::new(point(px(0.), px(0.)), viewport);
                    let area_bounds = self.area.as_ref().and_then(TriggerBounds::get);
                    let area = area_bounds.unwrap_or(window_bounds);
                    let (origin, anchor) = popover_place(trigger, area, viewport.height, px(width));
                    if self.area.is_none() || area_bounds.is_some() {
                        self.opened_placement = Some((origin, anchor, viewport, width));
                    }
                    anchored()
                        .position(origin)
                        .anchor(anchor)
                        .snap_to_window_with_margin(px(SPACE_2))
                }
                None => {
                    window.request_animation_frame();
                    anchored().anchor(Anchor::BottomRight)
                }
            },
        };
        // The dialog role sits on a stateful wrapper; the animated panel is its child.
        let mut dialog = div()
            .id("model-picker-dialog")
            .debug_selector(|| "model-picker-dialog".to_owned())
            .role(Role::Dialog)
            .aria_label("Choose model")
            .child(fade_in("model-picker-enter", panel, cx));
        if let Some(samples) = self.frame_intervals.samples() {
            dialog = dialog.child(frame_interval::frame_end_marker(samples));
        }
        let popover = deferred(layer.child(dialog))
            .priority(self.layer.priority())
            .into_any_element();
        match self
            .variant_menu
            .as_ref()
            .map(|open| menu_overlay(&open.menu, MenuOrigin::At(open.at), cx))
        {
            Some(sub_menu) => div().child(popover).child(sub_menu).into_any_element(),
            None => popover,
        }
    }

    /// The width the panel draws at: the model column alone while no agent is installed.
    fn panel_width(&self) -> f32 {
        if self.state.no_agents_installed() {
            LAYOUT_MODEL_PICKER_MODEL_COLUMN
        } else {
            LAYOUT_MODEL_PICKER_WIDTH
        }
    }

    fn panel(&self, elapsed: f64, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let none = self.state.no_agents_installed();
        let body = if none {
            self.no_agents(cx)
        } else {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(self.rail(cx))
                .child(self.model_column(cx))
                .child(self.reasoning_column(elapsed, cx))
        };
        let footer = (!none && self.state.fast_offered()).then(|| self.footer(cx));
        let trigger = self.trigger_bounds.clone();
        let width = self.panel_width();
        model_picker_surface(&theme, width)
            .key_context(KEY_CONTEXT)
            .occlude()
            .text_color(p.text.primary)
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                // A click on the trigger is the trigger's own toggle; while a variant sub-menu is
                // open, keep the popover alive so clicks on the sub-menu can complete.
                let on_trigger = trigger
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position));
                if !on_trigger && this.open && this.variant_menu.is_none() {
                    this.open = false;
                    this.opened_placement = None;
                    this.variant_menu = None;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.state.move_highlight(-1);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.state.move_highlight(1);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleFavourite, _, cx| {
                if let Some(row) = this.state.highlighted_row()
                    && let Some(id) = this.state.model(row).map(|model| model.id.clone())
                {
                    this.state.toggle_favourite(&id);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Shortcut1, _, cx| this.shortcut(1, cx)))
            .on_action(cx.listener(|this, _: &Shortcut2, _, cx| this.shortcut(2, cx)))
            .on_action(cx.listener(|this, _: &Shortcut3, _, cx| this.shortcut(3, cx)))
            .on_action(cx.listener(|this, _: &Shortcut4, _, cx| this.shortcut(4, cx)))
            .child(body)
            .when_some(footer, |panel, footer| panel.child(footer))
    }
}

/// Outer overlay surface for the model picker popover: 16 px corners, `shadow.e2`, and
/// clipped overflow so columns and scroll areas stay inside the rounded corners.
fn model_picker_surface(theme: &Theme, width: f32) -> Div {
    overlay_surface(theme, OVERLAY_PANEL_RADIUS, theme.shadows.e2)
        .w(px(width))
        .max_h(px(LAYOUT_MODEL_PICKER_MAX_HEIGHT))
        .flex()
        .flex_col()
        .overflow_hidden()
}

#[cfg(test)]
mod tests {
    use super::state::fixtures::{
        sample, sample_with_listing_progress, sample_with_listing_reason,
    };
    use super::*;

    use gpui::{TestAppContext, VisualTestContext};
    use std::{cell::RefCell, rc::Rc};

    /// Subscribes to a picker and collects the choices it reports.
    fn record_choices(
        picker: &Entity<ModelPicker>,
        cx: &mut VisualTestContext,
    ) -> Rc<RefCell<Vec<Choice>>> {
        let choices = Rc::new(RefCell::new(Vec::new()));
        let sink = choices.clone();
        cx.update(|_, cx| {
            cx.subscribe(picker, move |_, event: &ModelPickerEvent, _| {
                let ModelPickerEvent::Changed(choice) = event;
                sink.borrow_mut().push(choice.clone());
            })
            .detach();
        });
        choices
    }

    fn picker_in(cx: &mut TestAppContext) -> (Entity<ModelPicker>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        cx.add_window_view(|_, cx| ModelPicker::new(sample(), cx))
    }

    /// Opens the popover, focuses its search and redraws so its key bindings are live.
    fn open_and_draw(picker: &Entity<ModelPicker>, cx: &mut VisualTestContext) {
        picker.update_in(cx, |picker, window, cx| picker.open(window, cx));
        cx.run_until_parked();
    }

    /// Holds the picker at the right edge of a content area that is tracked, so a popover that opens to the right of its
    /// trigger has to be pulled back inside it.
    struct AreaView {
        area: TriggerBounds,
        picker: Entity<ModelPicker>,
    }

    impl Render for AreaView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                self.area.track(div().flex_none()).child(
                    div()
                        .w(px(AREA_WIDTH))
                        .flex()
                        .justify_end()
                        .child(self.picker.clone()),
                ),
            )
        }
    }

    const AREA_WIDTH: f32 = 700.;

    /// A picker bounded by a tracked content area, with its first frame drawn.
    fn picker_in_area(
        cx: &mut TestAppContext,
    ) -> (Entity<ModelPicker>, TriggerBounds, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let area = TriggerBounds::default();
        let (view, cx) = cx.add_window_view({
            let area = area.clone();
            move |_, cx| {
                let picker = cx.new(|cx| ModelPicker::new(sample(), cx).bounded_by(area.clone()));
                AreaView { area, picker }
            }
        });
        let picker = view.read_with(cx, |view, _| view.picker.clone());
        let area = view.read_with(cx, |view, _| view.area.clone());
        (picker, area, cx)
    }

    #[gpui::test]
    fn the_popover_starts_at_its_trigger_and_stays_inside_its_area(cx: &mut TestAppContext) {
        let (picker, area, cx) = picker_in_area(cx);
        open_and_draw(&picker, cx);
        draw(cx);
        let trigger = cx
            .debug_bounds("model-picker-trigger")
            .expect("the chip is drawn");
        let dialog = cx
            .debug_bounds("model-picker-dialog")
            .expect("the popover is drawn");
        let area = area.get().expect("the area is tracked");
        assert_eq!(
            dialog.origin.y,
            trigger.bottom() + px(POPOVER_GAP),
            "the popover opens below its trigger"
        );
        assert!(
            dialog.left() >= area.left() && dialog.right() <= area.right(),
            "the popover {dialog:?} stays inside the area {area:?}"
        );
    }

    #[gpui::test]
    fn a_picker_without_fast_mode_draws_no_speed_switch(cx: &mut TestAppContext) {
        let (picker, cx) =
            cx.add_window_view(|_, cx| ModelPicker::new(sample().without_fast(), cx));
        open_and_draw(&picker, cx);
        draw(cx);
        assert!(cx.debug_bounds("model-picker-dialog").is_some());
        assert!(
            cx.debug_bounds("model-picker-footer").is_none(),
            "no Standard or Fast switch for a kind without fast mode"
        );
    }

    #[gpui::test]
    fn the_chip_is_as_tall_as_the_composer_row(cx: &mut TestAppContext) {
        let (_picker, cx) = picker_in(cx);
        cx.run_until_parked();
        let chip = cx
            .debug_bounds("model-picker-trigger")
            .expect("the chip is drawn");
        assert_eq!(chip.size.height, px(SIZE_CONTROL_DEFAULT));
    }

    #[gpui::test]
    fn the_trigger_opens_the_popover_and_escape_closes_it(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        assert!(picker.read_with(cx, |picker, _| picker.is_open()));
        cx.simulate_keystrokes("escape");
        assert!(!picker.read_with(cx, |picker, _| picker.is_open()));
    }

    #[gpui::test]
    fn typing_in_the_search_filters_the_rows(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        cx.simulate_input("gpt");
        let rows = picker.read_with(cx, |picker, _| picker.state().rows().len());
        assert_eq!(rows, 1);
    }

    #[gpui::test]
    fn enter_in_the_search_chooses_the_highlighted_row_and_keeps_it_open(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        cx.simulate_input("gpt");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            choices.borrow().last().map(|c| c.model.to_string()),
            Some("gpt".into())
        );
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "only Escape or an outside click closes the popover"
        );
    }

    #[gpui::test]
    fn mod_digit_chooses_the_shortcut_row_while_open(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        cx.simulate_keystrokes("secondary-2");
        assert_eq!(
            choices.borrow().last().map(|c| c.model.to_string()),
            Some("sonnet".into())
        );
        assert!(picker.read_with(cx, |picker, _| picker.is_open()));
    }

    /// Redraws the window so the popover's bounds reflect the last change.
    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    /// Clicks the centre of a drawn element and lets the change settle.
    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
            .center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn rows_of(picker: &Entity<ModelPicker>, cx: &VisualTestContext) -> usize {
        picker.read_with(cx, |picker, _| picker.state().rows().len())
    }

    #[gpui::test]
    fn the_rail_switches_the_list_to_its_agent(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        click(cx, "rail-codex");
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().view()),
            PickerView::Agent(1)
        );
        assert_eq!(rows_of(&picker, cx), 1, "Codex offers one model");
    }

    #[gpui::test]
    fn the_unset_row_clears_the_model_on_the_open_agent_and_reports_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let (picker, cx) = cx.add_window_view(|_, cx| {
            ModelPicker::new(
                sample()
                    .with_unset("Picked from the job".into())
                    .without_fast(),
                cx,
            )
        });
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        assert!(cx.debug_bounds("segment-1").is_none(), "no speed switch");
        click(cx, "rail-codex");
        draw(cx);
        click(cx, "model-picker-unset");
        let (labels, agent) = picker.read_with(cx, |picker, _| {
            (picker.state().chip_labels(), picker.state().current_agent())
        });
        assert_eq!(labels, ("Codex".into(), Some("Picked from the job".into())));
        assert_eq!(agent, Some(1));
        assert_eq!(
            choices.borrow().last().map(|choice| choice.model.clone()),
            Some(gpui::SharedString::default())
        );
    }

    #[gpui::test]
    fn up_and_enter_choose_the_unset_row_and_down_leaves_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let (picker, cx) = cx.add_window_view(|_, cx| {
            ModelPicker::new(sample().with_unset("Picked from the job".into()), cx)
        });
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        cx.simulate_keystrokes("up");
        assert!(picker.read_with(cx, |picker, _| picker.state().unset_highlighted()));
        cx.simulate_keystrokes("down");
        assert!(!picker.read_with(cx, |picker, _| picker.state().unset_highlighted()));
        cx.simulate_keystrokes("up enter");
        assert_eq!(
            choices.borrow().last().map(|choice| choice.model.clone()),
            Some(gpui::SharedString::default())
        );
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().current_agent()),
            Some(0)
        );
    }

    #[gpui::test]
    fn without_unset_the_list_has_no_unset_row(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        draw(cx);
        assert!(cx.debug_bounds("model-picker-unset").is_none());
    }

    /// A picker as a form draws it: a field trigger, its popover on the dialog layer and an unset choice.
    fn field_in(cx: &mut TestAppContext) -> (Entity<ModelPicker>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        cx.add_window_view(|_, cx| {
            ModelPicker::new(
                sample()
                    .with_unset("Picked from the job".into())
                    .without_fast(),
                cx,
            )
            .field_style()
            .layer(OverlayLayer::Dialog)
        })
    }

    #[gpui::test]
    fn the_field_trigger_is_as_tall_as_a_select_field(cx: &mut TestAppContext) {
        let (_picker, cx) = field_in(cx);
        cx.run_until_parked();
        let chip = cx
            .debug_bounds("model-picker-trigger")
            .expect("the field is drawn");
        assert_eq!(chip.size.height, px(SIZE_CONTROL_DEFAULT));
    }

    #[gpui::test]
    fn an_unset_field_names_the_agent_and_shows_the_job_in_its_note(cx: &mut TestAppContext) {
        let (picker, cx) = field_in(cx);
        picker.update(cx, |picker, _| {
            picker.state.choose_unset(0);
        });
        draw(cx);
        let shown = picker.read_with(cx, |picker, _| picker.state().chip_labels());
        assert_eq!(
            shown,
            (
                AgentKind::Claude.label().into(),
                Some("Picked from the job".into())
            )
        );
        assert!(
            cx.debug_bounds("model-picker-note").is_some(),
            "the job's label is the note"
        );
    }

    #[gpui::test]
    fn the_popover_of_a_field_draws_on_the_dialog_layer(cx: &mut TestAppContext) {
        let (picker, cx) = field_in(cx);
        assert!(picker.read_with(cx, |picker, _| matches!(picker.layer, OverlayLayer::Dialog)));
    }

    #[gpui::test]
    fn the_unset_row_draws_the_wand_mark(cx: &mut TestAppContext) {
        let (picker, cx) = field_in(cx);
        open_and_draw(&picker, cx);
        draw(cx);
        assert!(cx.debug_bounds("model-picker-unset-icon").is_some());
    }

    #[gpui::test]
    fn the_favourites_rail_lists_the_starred_models(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        picker.update(cx, |picker, _| picker.state.toggle_favourite("gpt"));
        open_and_draw(&picker, cx);
        click(cx, "rail-favourites");
        assert_eq!(rows_of(&picker, cx), 1);
    }

    #[gpui::test]
    fn show_more_reveals_the_rest_and_show_fewer_folds_them_again(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        assert_eq!(rows_of(&picker, cx), PickerState::FEATURED_ROWS);
        click(cx, "model-picker-show-more");
        draw(cx);
        assert_eq!(rows_of(&picker, cx), 6);
        click(cx, "model-picker-show-more");
        draw(cx);
        assert_eq!(rows_of(&picker, cx), PickerState::FEATURED_ROWS);
    }

    #[gpui::test]
    fn a_star_toggles_a_favourite_without_choosing_its_row(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        picker.update(cx, |picker, _| picker.state.move_highlight(1));
        draw(cx);
        click(cx, "model-star-1");
        assert!(picker.read_with(cx, |picker, _| picker.state().is_favourite("sonnet")));
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().choice().model.to_string()),
            "opus",
            "starring does not choose the row"
        );
        draw(cx);
        click(cx, "model-star-1");
        assert!(!picker.read_with(cx, |picker, _| picker.state().is_favourite("sonnet")));
    }

    /// Clicks a point of the window and lets the change settle.
    fn click_at(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn last_effort(choices: &Rc<RefCell<Vec<Choice>>>) -> Option<usize> {
        choices.borrow().last().and_then(|choice| choice.effort)
    }

    #[gpui::test]
    fn a_reasoning_level_chooses_it_and_keeps_the_popover_open(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        click(cx, "reasoning-level-2");
        assert_eq!(last_effort(&choices), Some(2));
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "only Escape or an outside click closes the popover"
        );
    }

    #[gpui::test]
    fn the_stops_are_evenly_spaced_14_px_inside_the_bar(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        let bar = cx
            .debug_bounds("reasoning-slider")
            .expect("the slider is drawn");
        assert!(cx.debug_bounds("reasoning-level-3").is_some());
        assert!(
            cx.debug_bounds("reasoning-level-4").is_none(),
            "Opus declares four levels"
        );
        let centres: Vec<f32> = [
            "reasoning-level-0",
            "reasoning-level-1",
            "reasoning-level-2",
            "reasoning-level-3",
        ]
        .into_iter()
        .map(|selector| {
            let label = cx.debug_bounds(selector).expect("each level is labelled");
            f32::from(label.center().y)
        })
        .collect();
        let step = centres[0] - centres[1];
        for pair in centres.windows(2) {
            assert!(
                (pair[0] - pair[1] - step).abs() < 0.5,
                "the stops are evenly spaced: {centres:?}"
            );
        }
        let bottom = f32::from(bar.bottom()) - centres[0];
        let top = centres[3] - f32::from(bar.top());
        assert!(
            (bottom - 14.0).abs() < 0.5,
            "the bottom stop sits 14 px in: {bottom}"
        );
        assert!(
            (top - 14.0).abs() < 0.5,
            "the top stop sits 14 px in: {top}"
        );
    }

    #[gpui::test]
    fn a_click_on_the_bar_picks_the_stop_at_that_height(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        let bar = cx
            .debug_bounds("reasoning-slider")
            .expect("the slider is drawn");
        let x = bar.center().x;
        click_at(cx, gpui::point(x, bar.bottom() - gpui::px(3.)));
        assert_eq!(
            last_effort(&choices),
            Some(0),
            "the bottom of the bar is the lowest level"
        );
        click_at(cx, gpui::point(x, bar.top() + gpui::px(3.)));
        assert_eq!(
            last_effort(&choices),
            Some(3),
            "the top of the bar is the top level"
        );
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "a click on the bar keeps the popover open"
        );
    }

    #[gpui::test]
    fn the_slider_keys_move_its_level_and_leave_the_model_list_alone(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        picker.update_in(cx, |picker, window, cx| {
            window.focus(&picker.slider_focus, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert_eq!(last_effort(&choices), Some(2), "Up raises one level");
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().highlight()),
            0,
            "the model list keeps its highlight"
        );
        cx.simulate_keystrokes("end");
        cx.run_until_parked();
        assert_eq!(last_effort(&choices), Some(3), "End goes to the top level");
        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        assert_eq!(
            last_effort(&choices),
            Some(0),
            "Home goes to the bottom level"
        );
    }

    #[gpui::test]
    fn a_model_without_levels_draws_no_slider(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        picker.update(cx, |picker, cx| {
            picker.choose_row(RowRef { agent: 0, model: 2 }, cx)
        });
        open_and_draw(&picker, cx);
        assert!(
            cx.debug_bounds("reasoning-slider").is_none(),
            "Haiku declares no levels, so it draws the note instead"
        );
    }

    #[gpui::test]
    fn enter_in_search_keeps_the_popover_open(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "Enter on a row selects it and keeps the popover open"
        );
    }

    #[gpui::test]
    fn the_speed_segments_choose_standard_or_fast(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        click(cx, "segment-1");
        assert!(choices.borrow().last().is_some_and(|choice| choice.fast));
        draw(cx);
        click(cx, "segment-0");
        assert!(choices.borrow().last().is_some_and(|choice| !choice.fast));
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "speed keeps the popover open"
        );
    }

    /// Subscribes to a picker and collects the actions it asks its owner for.
    fn record_actions(
        picker: &Entity<ModelPicker>,
        cx: &mut VisualTestContext,
    ) -> Rc<RefCell<Vec<ModelPickerAction>>> {
        let actions = Rc::new(RefCell::new(Vec::new()));
        let sink = actions.clone();
        cx.update(|_, cx| {
            cx.subscribe(picker, move |_, action: &ModelPickerAction, _| {
                sink.borrow_mut().push(*action);
            })
            .detach();
        });
        actions
    }

    #[gpui::test]
    fn without_an_installed_agent_the_popover_says_so_and_links_to_the_marketplace(
        cx: &mut TestAppContext,
    ) {
        let (picker, cx) = picker_in(cx);
        picker.update(cx, |picker, cx| picker.set_no_agents_installed(true, cx));
        let actions = record_actions(&picker, cx);
        open_and_draw(&picker, cx);
        assert!(
            cx.debug_bounds("model-picker-empty").is_some(),
            "the quiet state is drawn"
        );
        assert!(
            cx.debug_bounds("rail-claude").is_none(),
            "no agent rail without agents"
        );
        click(cx, "model-picker-marketplace");
        assert_eq!(*actions.borrow(), vec![ModelPickerAction::OpenMarketplace]);
        assert!(
            !picker.read_with(cx, |picker, _| picker.is_open()),
            "the link closes the popover"
        );
    }

    #[gpui::test]
    fn refresh_asks_for_the_open_agents_listing_again(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        // Opening asks for the agent's listing too, so the record starts once the picker is open.
        open_and_draw(&picker, cx);
        let actions = record_actions(&picker, cx);
        click(cx, "model-picker-refresh");
        assert_eq!(
            *actions.borrow(),
            vec![ModelPickerAction::RefreshModels(AgentKind::Claude)],
            "the refresh names the agent whose list is open"
        );
    }

    #[gpui::test]
    fn opening_the_picker_asks_for_the_open_agents_listing(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        let actions = record_actions(&picker, cx);
        open_and_draw(&picker, cx);
        assert_eq!(
            *actions.borrow(),
            vec![ModelPickerAction::ListingOpened(AgentKind::Claude)],
            "the picker asks for the models of the agent it opens on"
        );
    }

    #[gpui::test]
    fn a_failed_listing_says_why_under_its_agent(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let (picker, cx) =
            cx.add_window_view(|_, cx| ModelPicker::new(sample_with_listing_reason(), cx));
        open_and_draw(&picker, cx);
        assert!(
            cx.debug_bounds("model-picker-listing-reason").is_some(),
            "the reason is drawn under the agent whose listing failed"
        );
        assert!(
            cx.debug_bounds("model-star-0").is_some(),
            "cached or declared models stay visible under the warning line"
        );
    }

    #[gpui::test]
    fn a_listing_in_progress_is_said_under_its_agent(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let (picker, cx) =
            cx.add_window_view(|_, cx| ModelPicker::new(sample_with_listing_progress(), cx));
        open_and_draw(&picker, cx);
        assert!(
            cx.debug_bounds("model-picker-listing-progress").is_some(),
            "the progress is drawn under the agent whose on-demand listing runs"
        );
        assert!(
            cx.debug_bounds("model-star-0").is_some(),
            "the agent's rows are listed while its listing runs"
        );
    }

    #[gpui::test]
    fn a_finished_listing_drops_its_progress_row(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let (picker, cx) = cx.add_window_view(|_, cx| ModelPicker::new(sample(), cx));
        open_and_draw(&picker, cx);
        assert!(
            cx.debug_bounds("model-picker-listing-progress").is_none(),
            "a listing that is not in progress shows no progress row"
        );
        assert!(
            cx.debug_bounds("model-star-0").is_some(),
            "the agent's rows are listed once its listing answered"
        );
    }

    #[gpui::test]
    fn only_the_top_level_draws_the_glow(cx: &mut TestAppContext) {
        use super::reasoning_slider::effects::HALO_RINGS;
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        assert_eq!(
            super::reasoning_slider::painted_halo_rings(),
            0,
            "Medium is not the top level"
        );
        click(cx, "reasoning-level-3");
        assert_eq!(
            super::reasoning_slider::painted_halo_rings(),
            HALO_RINGS,
            "Max is the top level"
        );
        click(cx, "reasoning-level-0");
        assert_eq!(super::reasoning_slider::painted_halo_rings(), 0);
    }

    #[gpui::test]
    fn only_the_top_level_draws_the_shimmer_and_particles(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        assert!(
            cx.debug_bounds("reasoning-effects").is_none(),
            "Medium is not the top level, so nothing shimmers"
        );
        click(cx, "reasoning-level-3");
        assert!(
            cx.debug_bounds("reasoning-effects").is_some(),
            "Max draws its band and particles"
        );
        click(cx, "reasoning-level-0");
        assert!(cx.debug_bounds("reasoning-effects").is_none());
    }

    #[gpui::test]
    fn the_top_effects_start_their_fade_when_the_top_level_is_shown(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        assert!(
            picker.read_with(cx, |picker, _| picker.top_since.is_none()),
            "Medium is not the top level"
        );
        click(cx, "reasoning-level-3");
        assert!(
            picker.read_with(cx, |picker, _| picker.top_since.is_some()),
            "Max starts the fade"
        );
        click(cx, "reasoning-level-0");
        assert!(
            picker.read_with(cx, |picker, _| picker.top_since.is_none()),
            "leaving the top level ends the fade"
        );
    }

    #[gpui::test]
    fn frames_are_requested_only_for_an_open_top_level_and_not_under_reduced_motion(
        cx: &mut TestAppContext,
    ) {
        use super::reasoning_slider::effects::FRAME_REQUESTS;
        let frames = || FRAME_REQUESTS.with(|count| count.get());
        let reset = || FRAME_REQUESTS.with(|count| count.set(0));
        let (picker, cx) = picker_in(cx);
        reset();
        cx.run_until_parked();
        assert_eq!(frames(), 0, "a closed picker requests no frames");
        open_and_draw(&picker, cx);
        assert_eq!(frames(), 0, "below the top level nothing loops");
        reset();
        click(cx, "reasoning-level-3");
        assert!(frames() > 0, "the open top level asks for frames");
        cx.update(|_, cx| cx.set_reduce_motion(true));
        reset();
        picker.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(frames(), 0, "reduced motion holds the frame still");
    }

    #[gpui::test]
    fn the_top_level_at_rest_requests_no_animation_frames(cx: &mut TestAppContext) {
        use super::reasoning_slider::effects::FRAME_REQUESTS;
        let frames = || FRAME_REQUESTS.with(|count| count.get());
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        click(cx, "reasoning-level-3");
        // The move and the fade-in are over: the top level is at rest.
        picker.update(cx, |picker, _| {
            picker.effort_move = None;
            picker.top_since = Some(Instant::now() - std::time::Duration::from_secs(1));
        });
        FRAME_REQUESTS.with(|count| count.set(0));
        picker.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            frames(),
            0,
            "a settled top level asks for no frames: its shimmer and particles advance in the scene"
        );
        picker.update(cx, |picker, _| picker.top_since = Some(Instant::now()));
        FRAME_REQUESTS.with(|count| count.set(0));
        picker.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(
            frames() > 0,
            "the fade-in still asks for frames until it ends"
        );
    }

    #[gpui::test]
    fn a_level_change_starts_a_bounded_move_and_reduced_motion_has_none(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        click(cx, "reasoning-level-0");
        assert!(
            picker.read_with(cx, |picker, _| picker.effort_move.is_some()),
            "the thumb moves from Medium to Low"
        );
        cx.update(|_, cx| cx.set_reduce_motion(true));
        click(cx, "reasoning-level-2");
        assert!(
            picker.read_with(cx, |picker, _| picker.effort_move.is_none()),
            "reduced motion jumps to the new stop"
        );
    }

    #[gpui::test]
    fn the_track_paints_no_border_so_its_drawing_covers_the_whole_track(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        let track = cx
            .debug_bounds("reasoning-slider")
            .expect("the track is drawn");
        let paint = cx
            .debug_bounds("reasoning-paint")
            .expect("the track paints");
        assert_eq!(
            paint.origin.x, track.origin.x,
            "no border insets the painted track on the left"
        );
        assert_eq!(
            paint.size.width, track.size.width,
            "no border insets the painted track on the right"
        );
        assert_eq!(
            paint.size.height, track.size.height,
            "no border insets the painted track at the top or bottom"
        );
    }

    #[gpui::test]
    fn the_thumb_centre_sits_on_the_track_axis_at_100_125_and_150_percent(cx: &mut TestAppContext) {
        let (picker, cx) = picker_in(cx);
        open_and_draw(&picker, cx);
        click(cx, "reasoning-level-3");
        for scale in [1.0, 1.25, 1.5] {
            cx.simulate_scale_factor_change(scale);
            draw(cx);
            let track = cx
                .debug_bounds("reasoning-slider")
                .expect("the track is drawn");
            let thumb = super::reasoning_slider::painted_thumb().expect("the thumb is painted");
            let offset = (f32::from(thumb.center().x) - f32::from(track.center().x)).abs();
            assert!(
                offset <= 0.01,
                "at {scale}x the thumb centre is {offset} px off the track axis"
            );
        }
    }

    #[gpui::test]
    fn variant_menu_inherits_dialog_layer_and_accepts_clicks_and_keyboard(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::text_field::bind_keys(cx);
            bind_keys(cx);
        });
        let variant = |id: &str, name: &str, efforts: &[&str], default: usize| VariantOption {
            id: id.into(),
            name: name.into(),
            efforts: efforts.iter().map(|level| (*level).into()).collect(),
            default_effort: default,
        };
        let mut state = PickerState::new(
            vec![AgentOption {
                kind: AgentKind::Antigravity,
                availability: AgentAvailability::Ready,
                list: ModelList::Loaded,
                models: vec![ModelOption {
                    id: "gemini-pro-orchestrator-neon".into(),
                    name: "Orchestrator".into(),
                    efforts: Vec::new(),
                    default_effort: 0,
                    variants: vec![
                        variant(
                            "gemini-pro-orchestrator-neon",
                            "Gemini 4 Neon",
                            &["Low", "High"],
                            1,
                        ),
                        variant(
                            "gemini-pro-orchestrator",
                            "Gemini 4 Carbon",
                            &["Low", "Medium", "High"],
                            2,
                        ),
                    ],
                    fast: false,
                    fast_reason: None,
                }],
                brand: None,
                listing_reason: None,
                featured_rows: None,
            }],
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        )
        .with_unset("Picked from the job".into())
        .without_fast();
        state.set_agent(0);
        let (picker, cx) = cx.add_window_view(|_, cx| {
            ModelPicker::new(state, cx)
                .field_style()
                .layer(OverlayLayer::Dialog)
        });
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);
        draw(cx);

        // Clicking the grouped Orchestrator row opens VariantMenu on OverlayLayer::Dialog.
        click(cx, "model-row-0");
        draw(cx);
        let layer = picker.read_with(cx, |picker, cx| {
            picker
                .variant_menu
                .as_ref()
                .map(|open| open.menu.read(cx).layer())
        });
        assert_eq!(layer, Some(OverlayLayer::Dialog));

        // Clicking a variant item chooses it and keeps the ModelPicker open.
        click(cx, "menu-item-1");
        draw(cx);
        assert!(
            picker.read_with(cx, |picker, _| picker.variant_menu.is_none()),
            "choosing a variant closes the variant menu"
        );
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "ModelPicker remains open so effort can also be adjusted"
        );
        assert_eq!(
            choices.borrow().last().map(|c| c.model.as_ref()),
            Some("gemini-pro-orchestrator")
        );

        // Re-opening VariantMenu supports keyboard navigation (Up/Down/Enter) and Escape dismissal.
        click(cx, "model-row-0");
        draw(cx);
        assert!(picker.read_with(cx, |picker, _| picker.variant_menu.is_some()));
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(picker.read_with(cx, |picker, _| picker.variant_menu.is_none()));

        click(cx, "model-row-0");
        draw(cx);
        cx.simulate_keystrokes("down up enter");
        draw(cx);
        assert_eq!(
            choices.borrow().last().map(|c| c.model.as_ref()),
            Some("gemini-pro-orchestrator-neon")
        );
    }

    #[gpui::test]
    fn picking_a_model_from_unset_syncs_default_effort_and_updates_trigger_immediately(
        cx: &mut TestAppContext,
    ) {
        let (picker, cx) = field_in(cx);
        picker.update(cx, |picker, _| {
            picker.state.choose_unset(0);
        });
        let choices = record_choices(&picker, cx);
        open_and_draw(&picker, cx);

        // Pick Opus 4.1 (row 3 in sample, default_effort = 2 = "High").
        click(cx, "model-row-3");
        draw(cx);
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().chip_labels()),
            ("Opus 4.1".into(), Some("High".into()))
        );
        assert_eq!(
            choices.borrow().last().and_then(|c| c.effort),
            Some(2),
            "default_effort is emitted immediately without clicking the effort slider"
        );
        assert!(
            cx.debug_bounds("model-picker-note").is_some(),
            "effective effort note is immediately shown on the trigger"
        );

        // Raise to Max (index 3), then switch to Sonnet 5 (levels: Low/Medium/High, default 0).
        // Max is not offered by Sonnet 5, so Sonnet 5's default_effort (0 = Low) applies.
        click(cx, "reasoning-level-3");
        draw(cx);
        click(cx, "model-row-1");
        draw(cx);
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().chip_labels()),
            ("Sonnet 5".into(), Some("Low".into()))
        );
        assert_eq!(choices.borrow().last().and_then(|c| c.effort), Some(0));
    }

    #[test]
    fn model_picker_reexports_brand_colours_and_name_colour() {
        let light = crate::tokens::Color::rgba8(244, 244, 247, 1.0);
        let deep = crate::tokens::Color::rgba8(181, 83, 47, 1.0);
        let brand = AgentBrand {
            first: deep,
            second: Some(light),
        };
        let colours = brand_colours(Some(&brand), (deep, light));
        assert_eq!(
            name_colour(colours, crate::tokens::Color::rgba8(37, 37, 40, 1.0)),
            light
        );
    }

    #[gpui::test]
    fn picking_another_model_moves_highlight_without_moving_the_open_popover(
        cx: &mut TestAppContext,
    ) {
        let (picker, _area, cx) = picker_in_area(cx);
        open_and_draw(&picker, cx);
        draw(cx);
        let before = cx
            .debug_bounds("model-picker-dialog")
            .expect("the popover is drawn");
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().highlight()),
            0
        );

        click(cx, "model-row-2");
        draw(cx);
        let after = cx
            .debug_bounds("model-picker-dialog")
            .expect("the popover stays open");
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().highlight()),
            2,
            "the highlight moves to the newly clicked model"
        );
        assert_eq!(
            after.origin, before.origin,
            "changing the trigger chip width must not move the open popover"
        );
    }

    #[test]
    fn model_picker_panel_uses_16px_corners_and_clips_overflow() {
        use crate::tokens::{Appearance, RADIUS_2XL};
        use gpui::{AbsoluteLength, Overflow};

        let expected = Some(AbsoluteLength::Pixels(px(RADIUS_2XL)));
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::new(appearance);
            let mut panel = model_picker_surface(&theme, LAYOUT_MODEL_PICKER_WIDTH);
            let style = panel.style();
            assert_eq!(style.corner_radii.top_left, expected);
            assert_eq!(style.corner_radii.top_right, expected);
            assert_eq!(style.corner_radii.bottom_right, expected);
            assert_eq!(style.corner_radii.bottom_left, expected);
            assert_eq!(style.overflow.x, Some(Overflow::Hidden));
            assert_eq!(style.overflow.y, Some(Overflow::Hidden));
        }
    }
}
