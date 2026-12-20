//! Popover: an anchored, non-modal panel beside its trigger (docs/design/components/Popover.md).
//! Info popovers never take focus; form and picker popovers move focus into their first control.
//! Escape returns focus to the trigger; a click outside dismisses without moving focus.

use crate::a11y::framed;
use crate::components::button::ButtonSize;
use crate::components::icon_button::IconButton;
use crate::components::switch::ease;
use crate::icon::IconName;
use crate::theme::{ActiveTheme, TextStyled, Theme, box_shadows};
use crate::tokens::{
    DURATION_BASE, EASE_ENTER, LAYOUT_POPOVER_WIDTH_LG, LAYOUT_POPOVER_WIDTH_MD,
    LAYOUT_POPOVER_WIDTH_SM, RADIUS_2XL, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, TYPE_TITLE_SM,
    Z_DIALOG, Z_POPOVER,
};
use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, App, Bounds, Div, ElementId, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, RenderOnce, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, anchored, deferred, div,
    point, px,
};
use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

/// Corner radius shared by menu, submenu, and popover overlay panels (16 px).
pub(crate) const OVERLAY_PANEL_RADIUS: f32 = RADIUS_2XL;

/// Concentric corner radius for rows inset by `padding` inside a rounded overlay panel,
/// floored at `RADIUS_MD` so rows stay visibly rounded inside deeper padding.
pub(crate) fn nested_overlay_radius(panel_radius: f32, padding: f32) -> f32 {
    (panel_radius - padding).max(RADIUS_MD)
}

/// Gap between the trigger edge and the panel (Popover.md: space.2).
const ANCHOR_GAP: f32 = SPACE_2;
/// Gap above a trigger at the trailing end of a bar: the status bar's popover sits 6 px above it (the artboard).
const ABOVE_END_GAP: f32 = 6.0;
/// Height after which long content scrolls inside the panel, header fixed (Popover.md).
pub const BODY_MAX_HEIGHT: f32 = 360.0;
/// The project icon popover's width (A41, decision 0091): 296 px, between the token caps.
pub const PROJECT_ICON_POPOVER_WIDTH: f32 = 296.0;
/// How far the panel travels while it fades in (Popover.md: 4 px).
const ENTER_TRAVEL: f32 = SPACE_1;

/// Runs when the popover is dismissed (Escape, its close button or a click outside).
pub(crate) type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Runs with whether the pointer is over the panel (A102).
type PanelHoverHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// What the popover is for. The variant decides whether opening moves focus (handoff 2.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverVariant {
    /// Read-only detail (usage windows, status). Never takes focus.
    #[default]
    Info,
    /// A short form; focus moves into its first field.
    Form,
    /// Hosts the Picker panel; focus moves into its search field.
    Picker,
    /// One view of a composer or context action. Cannot take focus on its own.
    Action,
}

impl PopoverVariant {
    /// Whether opening the popover moves focus into it.
    pub fn takes_focus(self) -> bool {
        matches!(self, Self::Form | Self::Picker)
    }
}

/// Width caps of the panel (Popover.md): usage detail, composer action, everything else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverWidth {
    /// Usage detail in the Activity rail (280 px).
    Small,
    /// Composer or context action (320 px).
    Medium,
    /// Any other content (360 px).
    #[default]
    Large,
    /// The project icon popover (A41, decision 0091): 296 px.
    Project,
}

impl PopoverWidth {
    pub fn px(self) -> f32 {
        match self {
            Self::Small => LAYOUT_POPOVER_WIDTH_SM,
            Self::Medium => LAYOUT_POPOVER_WIDTH_MD,
            Self::Large => LAYOUT_POPOVER_WIDTH_LG,
            Self::Project => PROJECT_ICON_POPOVER_WIDTH,
        }
    }
}

/// The side of the trigger the panel opens on. When there is no room there, the panel
/// moves to the other side (GPUI's attach fit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverPlacement {
    #[default]
    Below,
    Above,
    /// Above the trigger, with the trailing edges aligned, for a trigger at the trailing end of a bar (A108).
    AboveEnd,
    /// Beside the trigger, to its right, with the top edges aligned (A102).
    Right,
}

impl PopoverPlacement {
    /// The trigger corner the panel attaches to, the panel corner that sits on it, and the
    /// signed gap that moves the panel away from the trigger.
    pub(crate) fn attachment(self) -> (Anchor, Anchor, f32) {
        match self {
            Self::Below => (Anchor::BottomLeft, Anchor::TopLeft, ANCHOR_GAP),
            Self::Above => (Anchor::TopLeft, Anchor::BottomLeft, -ANCHOR_GAP),
            Self::AboveEnd => (Anchor::TopRight, Anchor::BottomRight, -ABOVE_END_GAP),
            Self::Right => (Anchor::TopRight, Anchor::TopLeft, ANCHOR_GAP),
        }
    }

    /// The offset that moves the panel by `gap` away from the trigger, along the placement's axis, and down by `top_inset`.
    pub(crate) fn offset(self, gap: f32, top_inset: f32) -> (f32, f32) {
        match self {
            Self::Right => (gap, top_inset),
            Self::Below | Self::Above | Self::AboveEnd => (0., gap + top_inset),
        }
    }
}

/// Where an overlay paints. A popover or menu opened from inside a dialog takes
/// [`OverlayLayer::Dialog`], so that it paints above the dialog's scrim and panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayLayer {
    /// On the page, below dialogs. A nested overlay still wins clicks over its dialog whatever its
    /// priority (GPUI hit-tests nested overlays in prepaint order), so use `Dialog` inside one.
    #[default]
    Page,
    /// Inside a dialog: one step above the dialog's layer.
    Dialog,
}

impl OverlayLayer {
    /// The deferred-draw priority of an overlay on this layer; GPUI draws higher values on top.
    pub fn priority(self) -> usize {
        match self {
            Self::Page => Z_POPOVER as usize,
            Self::Dialog => Z_DIALOG as usize + 1,
        }
    }
}

/// An open-state change seen between two renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenEdge {
    Opened,
    Closed,
}

/// Remembers the last rendered open state, so that a change runs its effect once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OpenTracker {
    was_open: bool,
}

impl OpenTracker {
    /// Records `open` and reports the edge, if the state changed since the last call.
    pub(crate) fn observe(&mut self, open: bool) -> Option<OpenEdge> {
        let edge = match (self.was_open, open) {
            (false, true) => Some(OpenEdge::Opened),
            (true, false) => Some(OpenEdge::Closed),
            _ => None,
        };
        self.was_open = open;
        edge
    }
}

/// Where a trigger was last painted, written by its wrapper and read by the overlay that
/// attaches to it on the next frame.
#[derive(Clone, Debug, Default)]
pub struct TriggerBounds(Rc<Cell<Option<Bounds<Pixels>>>>);

impl TriggerBounds {
    /// Records the first child's bounds (the trigger) each time `host` is painted.
    pub fn track(&self, host: Div) -> Div {
        let cell = self.0.clone();
        host.on_children_prepainted(move |children, _, _| {
            if let Some(first) = children.first() {
                cell.set(Some(*first));
            }
        })
    }

    /// The trigger's bounds from the last paint, if it has been painted.
    pub fn get(&self) -> Option<Bounds<Pixels>> {
        self.0.get()
    }
}

/// Keeps what the popover needs between frames: the open edge and the trigger's bounds.
#[derive(Debug, Default)]
struct PopoverState {
    open: OpenTracker,
    trigger_bounds: TriggerBounds,
}

/// An anchored panel next to its trigger. The consumer owns the open state and passes it in;
/// the panel reports Escape and outside clicks through `on_dismiss`.
#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    trigger: AnyElement,
    open: bool,
    variant: PopoverVariant,
    width: PopoverWidth,
    placement: PopoverPlacement,
    top_inset: f32,
    layer: OverlayLayer,
    title: Option<SharedString>,
    children: Vec<AnyElement>,
    pinned: Option<AnyElement>,
    max_height: Option<f32>,
    footer: Option<AnyElement>,
    trigger_focus: Option<FocusHandle>,
    initial_focus: Option<FocusHandle>,
    on_dismiss: Option<DismissHandler>,
    on_panel_hover: Option<PanelHoverHandler>,
    flush_to_window_edge: bool,
}

impl fmt::Debug for Popover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Popover")
            .field("id", &self.id)
            .field("open", &self.open)
            .field("variant", &self.variant)
            .field("width", &self.width)
            .field("placement", &self.placement)
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

impl Popover {
    pub fn new(id: impl Into<ElementId>, trigger: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            trigger: trigger.into_any_element(),
            open: false,
            variant: PopoverVariant::default(),
            width: PopoverWidth::default(),
            placement: PopoverPlacement::default(),
            top_inset: 0.0,
            layer: OverlayLayer::default(),
            title: None,
            children: Vec::new(),
            pinned: None,
            max_height: None,
            footer: None,
            trigger_focus: None,
            initial_focus: None,
            on_dismiss: None,
            on_panel_hover: None,
            flush_to_window_edge: false,
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn variant(mut self, variant: PopoverVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn width(mut self, width: PopoverWidth) -> Self {
        self.width = width;
        self
    }

    pub fn placement(mut self, placement: PopoverPlacement) -> Self {
        self.placement = placement;
        self
    }

    /// Moves the panel down by `inset` px. For a trigger whose visible element sits inset within it, such as the usage ring
    /// 2 px into its 36 px item, so a side panel's top edge lines up with that element. Default 0.
    pub fn top_inset(mut self, inset: f32) -> Self {
        self.top_inset = inset;
        self
    }

    /// Meets the window's trailing edge with the panel's, with no window margin, for a trigger held in from that
    /// edge by a bar's padding (A108).
    pub fn flush_to_window_edge(mut self) -> Self {
        self.flush_to_window_edge = true;
        self
    }

    /// The layer the panel paints on; a popover inside a dialog takes [`OverlayLayer::Dialog`].
    pub fn layer(mut self, layer: OverlayLayer) -> Self {
        self.layer = layer;
        self
    }

    /// Header text (`title-sm`); the header adds a compact close button.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// One body element, in order. The body scrolls past [`BODY_MAX_HEIGHT`].
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    /// Caps the whole panel at `height`. The body then takes what the pinned parts leave and scrolls, so the header,
    /// the pinned content and the footer stay in view (A108).
    pub fn max_height(mut self, height: f32) -> Self {
        self.max_height = Some(height);
        self
    }

    /// Content fixed between the header and the scrolling body, such as a search field.
    pub fn pinned(mut self, pinned: impl IntoElement) -> Self {
        self.pinned = Some(pinned.into_any_element());
        self
    }

    /// Footer actions, right-aligned; put the primary action last.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    /// The trigger's focus handle; Escape and the close button return focus to it.
    pub fn trigger_focus(mut self, focus: FocusHandle) -> Self {
        self.trigger_focus = Some(focus);
        self
    }

    /// The first control of a form or picker, focused when the popover opens.
    pub fn initial_focus(mut self, focus: FocusHandle) -> Self {
        self.initial_focus = Some(focus);
        self
    }

    pub fn on_dismiss(mut self, listener: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(listener));
        self
    }

    /// Runs when the pointer enters or leaves the panel, so a popover opened by hover stays open over itself (A102).
    pub fn on_panel_hover(
        mut self,
        listener: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_panel_hover = Some(Rc::new(listener));
        self
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| PopoverState::default());
        let bounds = state.read(cx).trigger_bounds.clone();
        let edge = state.update(cx, |state, _| state.open.observe(self.open));
        if edge == Some(OpenEdge::Opened)
            && self.variant.takes_focus()
            && let Some(focus) = &self.initial_focus
        {
            window.focus(focus, cx);
        }

        let escape = dismiss_with_focus(self.trigger_focus.clone(), self.on_dismiss.clone());
        let mut host = bounds.track(div().relative()).child(self.trigger);

        if !self.open {
            return host;
        }
        let key_escape = escape.clone();
        host = host.on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                key_escape(window, cx);
            }
        });

        let outside = bounds.clone();
        let on_outside = self.on_dismiss.clone();
        let name = self.title.clone();
        let mut panel = popover_panel(&theme, self.width)
            .debug_selector(|| "popover-panel".into())
            .id((self.id.clone(), "panel"))
            .occlude()
            .on_mouse_down_out(move |event, window, cx| {
                let on_trigger = outside.get().is_some_and(|b| b.contains(&event.position));
                if !on_trigger && let Some(on_dismiss) = &on_outside {
                    on_dismiss(window, cx);
                }
            });
        if let Some(listener) = self.on_panel_hover.clone() {
            panel =
                panel.on_hover(move |hovered: &bool, window, cx| listener(*hovered, window, cx));
        }
        if let Some(title) = self.title {
            let close = escape.clone();
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_TITLE_SM)
                            .text_color(theme.palette.text.primary)
                            .child(title),
                    )
                    .child(
                        IconButton::new((self.id.clone(), "close"), IconName::X, "Close")
                            .size(ButtonSize::Compact)
                            .on_click(move |window, cx| close(window, cx)),
                    ),
            );
        }
        if let Some(max) = self.max_height {
            panel = panel.max_h(px(max));
        }
        if let Some(pinned) = self.pinned {
            panel = panel.child(pinned);
        }
        let body = div()
            .id((self.id.clone(), "body"))
            .debug_selector(|| "popover-body".into())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .overflow_y_scroll();
        // A capped panel gives the body what the pinned parts leave; any other body caps itself.
        let body = match self.max_height {
            Some(_) => body.flex_1().min_h_0(),
            None => body.max_h(px(BODY_MAX_HEIGHT)),
        };
        panel = panel.child(body.children(self.children));
        if let Some(footer) = self.footer {
            panel = panel.child(div().flex().justify_end().gap(px(SPACE_2)).child(footer));
        }

        let (trigger_corner, panel_corner, gap) = self.placement.attachment();
        let (offset_x, offset_y) = self.placement.offset(gap, self.top_inset);
        let flush = self.flush_to_window_edge;
        let layer = match bounds.get() {
            Some(target) => {
                // Flush moves the panel so its trailing edge meets the window's, not the trigger's.
                let shift = if flush {
                    window.viewport_size().width - target.right()
                } else {
                    px(0.)
                };
                anchored()
                    .attach(target, trigger_corner)
                    .anchor(panel_corner)
                    .offset(point(px(offset_x) + shift, px(offset_y)))
                    .snap_to_window_with_margin(px(if flush { 0. } else { SPACE_2 }))
            }
            // The trigger has not been painted yet: sit in place for this one frame.
            None => {
                window.request_animation_frame();
                anchored().anchor(panel_corner)
            }
        };
        host.child(
            deferred(layer.child(popover_frame((self.id, "enter"), panel, name, cx)))
                .priority(self.layer.priority()),
        )
    }
}

/// Dismisses by returning focus to the trigger first, then telling the owner.
fn dismiss_with_focus(
    trigger_focus: Option<FocusHandle>,
    on_dismiss: Option<DismissHandler>,
) -> DismissHandler {
    Rc::new(move |window, cx| {
        if let Some(focus) = &trigger_focus {
            window.focus(focus, cx);
        }
        if let Some(on_dismiss) = &on_dismiss {
            on_dismiss(window, cx);
        }
    })
}

/// The popover panel's outer container: 16 px corners, `shadow.e2`, standard padding, and
/// clipped overflow so scroll bodies and pinned headers stay inside the rounded corners.
fn popover_panel(theme: &Theme, width: PopoverWidth) -> Div {
    overlay_surface(theme, OVERLAY_PANEL_RADIUS, theme.shadows.e2)
        .w(px(width.px()))
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_3))
        .overflow_hidden()
}

/// The fill, border, radius and shadow every overlay panel shares (Popover, Menu, Select,
/// Dialog, Tooltip), with the caller's radius and shadow tier.
pub(crate) fn overlay_surface(
    theme: &Theme,
    radius: f32,
    shadow: &[crate::tokens::ShadowToken],
) -> Div {
    div()
        .bg(theme.palette.surface.overlay)
        .border_1()
        .border_color(theme.palette.border.default)
        .rounded(px(radius))
        .shadow(box_shadows(shadow))
}

/// The popover panel's frame: it carries the dialog role and the title around the fading panel.
fn popover_frame(
    id: impl Into<ElementId>,
    panel: Stateful<Div>,
    name: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let id = id.into();
    framed(id.clone(), Role::Dialog, name, fade_in(id, panel, cx))
}

/// Fades a panel in and moves it up by 4 px over `duration.base` (`ease.enter`). Reduced
/// motion shows it at once.
pub(crate) fn fade_in(
    id: impl Into<ElementId>,
    panel: impl IntoElement + Styled + 'static,
    cx: &App,
) -> AnyElement {
    if cx.reduce_motion() {
        return panel.into_any_element();
    }
    panel
        .with_animation(id, Animation::new(DURATION_BASE), |el, delta| {
            let t = ease(EASE_ENTER, delta);
            el.opacity(t).top(px(ENTER_TRAVEL * (1.0 - t)))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::button::Button;
    use crate::components::button::test_support::{focus_and_draw, press_key};
    use gpui::{Context, Render};

    #[test]
    fn only_forms_and_pickers_move_focus_into_the_panel() {
        assert!(!PopoverVariant::Info.takes_focus());
        assert!(PopoverVariant::Form.takes_focus());
        assert!(PopoverVariant::Picker.takes_focus());
        assert!(!PopoverVariant::Action.takes_focus());
    }

    #[test]
    fn a_dialog_layer_paints_one_step_above_the_dialog() {
        assert_eq!(OverlayLayer::default(), OverlayLayer::Page);
        assert_eq!(OverlayLayer::Page.priority(), Z_POPOVER as usize);
        assert_eq!(OverlayLayer::Dialog.priority(), Z_DIALOG as usize + 1);
        assert!(
            OverlayLayer::Dialog.priority() > Z_DIALOG as usize,
            "above the dialog's scrim and panel"
        );
    }

    #[test]
    fn popover_panel_uses_16px_radius_and_clips_overflow() {
        use crate::tokens::Appearance;
        use gpui::{AbsoluteLength, Overflow};

        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::new(appearance);
            let mut panel = popover_panel(&theme, PopoverWidth::Medium);
            let style = panel.style();
            let expected = Some(AbsoluteLength::Pixels(px(RADIUS_2XL)));
            assert_eq!(style.corner_radii.top_left, expected);
            assert_eq!(style.corner_radii.top_right, expected);
            assert_eq!(style.corner_radii.bottom_right, expected);
            assert_eq!(style.corner_radii.bottom_left, expected);
            assert_eq!(style.overflow.x, Some(Overflow::Hidden));
            assert_eq!(style.overflow.y, Some(Overflow::Hidden));
        }
    }

    #[test]
    fn nested_overlay_radius_subtracts_padding_with_md_floor() {
        assert_eq!(
            nested_overlay_radius(OVERLAY_PANEL_RADIUS, SPACE_1),
            crate::tokens::RADIUS_XL
        );
        assert_eq!(
            nested_overlay_radius(OVERLAY_PANEL_RADIUS, SPACE_3),
            RADIUS_MD
        );
        assert_eq!(nested_overlay_radius(OVERLAY_PANEL_RADIUS, 20.0), RADIUS_MD);
    }

    #[test]
    fn widths_are_the_three_popover_caps() {
        assert_eq!(PopoverWidth::Small.px(), 280.0);
        assert_eq!(PopoverWidth::Medium.px(), 320.0);
        assert_eq!(PopoverWidth::Large.px(), 360.0);
        assert_eq!(PopoverWidth::default().px(), 360.0);
    }

    #[test]
    fn below_attaches_the_panel_top_under_the_trigger_bottom() {
        assert_eq!(
            PopoverPlacement::Below.attachment(),
            (Anchor::BottomLeft, Anchor::TopLeft, ANCHOR_GAP)
        );
        assert_eq!(
            PopoverPlacement::Above.attachment(),
            (Anchor::TopLeft, Anchor::BottomLeft, -ANCHOR_GAP)
        );
    }

    #[test]
    fn a_top_inset_moves_the_panel_down_and_none_leaves_the_offset_alone() {
        assert_eq!(
            PopoverPlacement::Right.offset(ANCHOR_GAP, 0.0),
            (ANCHOR_GAP, 0.0)
        );
        assert_eq!(
            PopoverPlacement::Right.offset(ANCHOR_GAP, 2.0),
            (ANCHOR_GAP, 2.0)
        );
        assert_eq!(
            PopoverPlacement::Below.offset(ANCHOR_GAP, 2.0),
            (0.0, ANCHOR_GAP + 2.0)
        );
    }

    #[test]
    fn above_end_attaches_the_trailing_edges_above_the_trigger() {
        assert_eq!(
            PopoverPlacement::AboveEnd.attachment(),
            (Anchor::TopRight, Anchor::BottomRight, -ABOVE_END_GAP)
        );
    }

    #[test]
    fn open_tracker_reports_each_change_once() {
        let mut tracker = OpenTracker::default();
        assert_eq!(tracker.observe(false), None);
        assert_eq!(tracker.observe(true), Some(OpenEdge::Opened));
        assert_eq!(tracker.observe(true), None);
        assert_eq!(tracker.observe(false), Some(OpenEdge::Closed));
        assert_eq!(tracker.observe(false), None);
    }

    /// Hosts one trigger and one popover whose state the test drives.
    struct Harness {
        trigger: FocusHandle,
        field: FocusHandle,
        open: bool,
        variant: PopoverVariant,
        dismissals: Rc<Cell<u32>>,
    }

    impl Harness {
        fn new(
            cx: &mut Context<Self>,
            variant: PopoverVariant,
            open: bool,
            dismissals: Rc<Cell<u32>>,
        ) -> Self {
            Self {
                trigger: cx.focus_handle(),
                field: cx.focus_handle(),
                open,
                variant,
                dismissals,
            }
        }
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dismissals = self.dismissals.clone();
            let field = self.field.clone();
            div().p(px(SPACE_3)).child(
                Popover::new(
                    "popover-under-test",
                    Button::new("trigger", "Usage").focus_handle(self.trigger.clone()),
                )
                .open(self.open)
                .variant(self.variant)
                .title("Claude usage")
                .trigger_focus(self.trigger.clone())
                .initial_focus(self.field.clone())
                .child(div().track_focus(&field).child("Resets in 2 days"))
                .on_dismiss(move |_, _| dismissals.set(dismissals.get() + 1)),
            )
        }
    }

    #[gpui::test]
    fn escape_dismisses_and_returns_focus_to_the_trigger(cx: &mut gpui::TestAppContext) {
        let dismissals = Rc::new(Cell::new(0_u32));
        let (view, cx) = cx.add_window_view(|_, cx| {
            Harness::new(cx, PopoverVariant::Info, true, dismissals.clone())
        });
        cx.run_until_parked();
        let trigger = view.read_with(cx, |h, _| h.trigger.clone());
        focus_and_draw(cx, &trigger);
        press_key(cx, "escape");
        assert_eq!(dismissals.get(), 1);
        cx.update(|window, _| assert!(trigger.is_focused(window)));
    }

    #[gpui::test]
    fn info_popover_never_takes_focus_when_it_opens(cx: &mut gpui::TestAppContext) {
        let dismissals = Rc::new(Cell::new(0_u32));
        let (view, cx) = cx.add_window_view(|_, cx| {
            Harness::new(cx, PopoverVariant::Info, false, dismissals.clone())
        });
        cx.run_until_parked();
        view.update(cx, |h, cx| {
            h.open = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let field = view.read_with(cx, |h, _| h.field.clone());
        cx.update(|window, _| assert!(!field.is_focused(window)));
    }

    #[gpui::test]
    fn form_popover_moves_focus_into_its_first_field_on_open(cx: &mut gpui::TestAppContext) {
        let dismissals = Rc::new(Cell::new(0_u32));
        let (view, cx) = cx.add_window_view(|_, cx| {
            Harness::new(cx, PopoverVariant::Form, false, dismissals.clone())
        });
        cx.run_until_parked();
        view.update(cx, |h, cx| {
            h.open = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let field = view.read_with(cx, |h, _| h.field.clone());
        cx.update(|window, _| assert!(field.is_focused(window)));
    }
}

#[cfg(test)]
mod a11y_tests {
    use super::*;
    use crate::a11y::probe::{reported, root};
    use gpui::{TestAppContext, accesskit::Role};

    #[gpui::test]
    fn a_popover_panel_is_a_dialog_named_by_its_title(cx: &mut TestAppContext) {
        let node = root(cx, |_, cx| {
            reported(popover_frame(
                "filters",
                div().id("panel"),
                Some("Filters".into()),
                cx,
            ))
        })
        .expect("the panel is reported");
        assert_eq!(node.role(), Role::Dialog);
        assert_eq!(node.label(), Some("Filters"));
    }
}
