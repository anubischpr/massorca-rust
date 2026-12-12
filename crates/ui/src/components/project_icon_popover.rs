//! The project icon control (A41, decision 0091): a 40 px button left of a page heading that opens the
//! "Project icon" popover with the bundled Lucide grid, "Upload image…" and "Reset to folder". The colour
//! row and "Use GitHub avatar" are not drawn: the protocol carries no colour, and there is no GitHub connection.

use std::fmt;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, Styled, Window, div, prelude::*, px,
};

use crate::components::popover::{OverlayLayer, Popover, PopoverVariant, PopoverWidth};
use crate::components::project_mark::lucide_icon;
use crate::icon::{Icon, IconName, IconSize};
use crate::style::Surface;
use crate::theme::{ActiveTheme, TextStyled, Theme};
use crate::tokens::{
    Color, RADIUS_LG, RADIUS_MD, SIZE_CONTROL_COMFORTABLE, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY,
    TYPE_CAPTION,
};

const CLEAR: Color = Color::rgba8(0, 0, 0, 0.0);
/// The button's side (A41).
pub const PROJECT_ICON_BUTTON_SIZE: f32 = 40.0;
/// The folder glyph, then the Lucide icons the grid offers: short, and present in the bundled set.
pub const PROJECT_ICON_GRID: [&str; 12] = [
    "folder",
    "book",
    "code",
    "git-branch",
    "globe",
    "house",
    "layers",
    "server",
    "shield",
    "sparkles",
    "star",
    "zap",
];

/// What the popover asks its owner to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectIconChoice {
    /// A bundled Lucide icon by name.
    Lucide(&'static str),
    /// Choose a PNG to upload (PNG only, up to 256 KiB, as the protocol accepts).
    Upload,
    /// Clear the stored icon, so the folder glyph returns.
    Reset,
}

type Choose = Rc<dyn Fn(ProjectIconChoice, &mut Window, &mut App)>;

/// The project icon control: the 40 px button, and the popover while it is open. The owner sets its inputs each
/// render; `on_open_change` receives the open state a press or a dismissal asks for, and `on_choose` the choice a
/// cell, Upload or Reset asks for.
#[derive(IntoElement)]
pub struct ProjectIconControl {
    id: ElementId,
    mark: AnyElement,
    open: bool,
    layer: OverlayLayer,
    current: Option<String>,
    refusal: Option<SharedString>,
    reset: SharedString,
    on_open_change: OpenChange,
    on_choose: Choose,
}

impl fmt::Debug for ProjectIconControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectIconControl")
            .field("id", &self.id)
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl ProjectIconControl {
    pub fn new(
        id: impl Into<ElementId>,
        mark: impl IntoElement,
        open: bool,
        on_open_change: impl Fn(bool, &mut Window, &mut App) + 'static,
        on_choose: impl Fn(ProjectIconChoice, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            mark: mark.into_any_element(),
            open,
            layer: OverlayLayer::default(),
            current: None,
            refusal: None,
            reset: SharedString::from("Reset to folder"),
            on_open_change: Rc::new(on_open_change),
            on_choose: Rc::new(on_choose),
        }
    }

    /// The bundled icon the project shows, whose cell is selected.
    pub fn current(mut self, current: Option<&str>) -> Self {
        self.current = current.map(str::to_owned);
        self
    }

    /// The reason the last change was refused, drawn under the grid until the next attempt.
    pub fn refusal(mut self, refusal: Option<SharedString>) -> Self {
        self.refusal = refusal;
        self
    }

    /// The words of the reset row, which say what Reset does for this owner; "Reset to folder" by default.
    pub fn reset_label(mut self, label: impl Into<SharedString>) -> Self {
        self.reset = label.into();
        self
    }

    /// The overlay layer the popover paints on. Pass [`OverlayLayer::Dialog`] when inside a dialog.
    pub fn layer(mut self, layer: OverlayLayer) -> Self {
        self.layer = layer;
        self
    }
}

impl RenderOnce for ProjectIconControl {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let (toggle, dismiss) = (self.on_open_change.clone(), self.on_open_change);
        let open = self.open;
        let trigger = project_icon_button(self.mark, &theme)
            .on_click(move |_: &ClickEvent, window, cx| toggle(!open, window, cx));
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(theme.palette.text.tertiary)
                    .child("Tell apart projects that come from the same repository."),
            )
            .child(grid(
                self.current.as_deref(),
                self.on_choose.clone(),
                &theme,
            ));
        if let Some(refusal) = self.refusal {
            body = body.child(refusal_line(refusal, &theme));
        }
        body = body
            .child(upload_row(self.on_choose.clone(), &theme))
            .child(reset_row(self.on_choose, self.reset, &theme));
        Popover::new(self.id, trigger)
            .open(open)
            .layer(self.layer)
            .variant(PopoverVariant::Form)
            .width(PopoverWidth::Project)
            .title("Project icon")
            .child(body)
            .on_dismiss(move |window, cx| dismiss(false, window, cx))
    }
}

type OpenChange = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The reason a refused change gives, in the danger colour under the grid.
fn refusal_line(refusal: SharedString, theme: &Theme) -> impl IntoElement {
    div()
        .id("project-icon-refusal")
        .debug_selector(|| "project-icon-refusal".to_owned())
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.status.danger_fg)
        .child(refusal)
}

/// The 40 px button that shows the project's current icon.
fn project_icon_button(mark: impl IntoElement, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    let p = theme.palette;
    let fills = Surface::Overlay.fills(theme);
    div()
        .id("project-icon-button")
        .debug_selector(|| "project-icon-button".to_owned())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(PROJECT_ICON_BUTTON_SIZE))
        .rounded(px(RADIUS_LG))
        .bg(fills.selected)
        .hover(move |s| s.bg(p.fill.hover_raised))
        .cursor_pointer()
        .child(mark)
}

fn grid(current: Option<&str>, choose: Choose, theme: &Theme) -> impl IntoElement {
    let mut row = div().flex().flex_wrap().gap(px(SPACE_1));
    for name in PROJECT_ICON_GRID {
        row = row.child(grid_cell(
            name,
            current == Some(name),
            choose.clone(),
            theme,
        ));
    }
    row
}

fn grid_cell(
    name: &'static str,
    selected: bool,
    choose: Choose,
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    let fills = Surface::Overlay.fills(theme);
    let id = format!("project-icon-cell-{name}");
    let icon = lucide_icon(name).unwrap_or(IconName::Folder);
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(SIZE_CONTROL_COMFORTABLE))
        .rounded(px(RADIUS_MD))
        .bg(if selected { fills.selected } else { CLEAR })
        .hover(move |s| s.bg(p.fill.hover_raised))
        .cursor_pointer()
        .child(Icon::new(icon).size(IconSize::Medium).color(p.text.primary))
        .on_click(move |_: &ClickEvent, window, cx| {
            choose(ProjectIconChoice::Lucide(name), window, cx)
        })
}

fn upload_row(choose: Choose, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    div()
        .id("project-icon-upload")
        .debug_selector(|| "project-icon-upload".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .hover(move |s| s.bg(p.fill.hover_raised))
        .cursor_pointer()
        .child(
            div()
                .text_style(TYPE_BODY)
                .text_color(p.text.primary)
                .child("Upload image…"),
        )
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("PNG, up to 256 KiB"),
        )
        .on_click(move |_: &ClickEvent, window, cx| choose(ProjectIconChoice::Upload, window, cx))
}

fn reset_row(choose: Choose, label: SharedString, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    div()
        .id("project-icon-reset")
        .debug_selector(|| "project-icon-reset".to_owned())
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .text_style(TYPE_BODY)
        .text_color(p.text.primary)
        .hover(move |s| s.bg(p.fill.hover_raised))
        .cursor_pointer()
        .child(label)
        .on_click(move |_: &ClickEvent, window, cx| choose(ProjectIconChoice::Reset, window, cx))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::{
        Context, Entity, Modifiers, Render, TestAppContext, VisualTestContext, Window, div,
    };

    use super::*;

    /// What the harness's callbacks saw: each choice, and how often the open state was asked to change.
    #[derive(Clone, Default)]
    struct Recorded {
        choices: Rc<RefCell<Vec<ProjectIconChoice>>>,
        requests: Rc<Cell<u32>>,
    }

    /// Draws the control with its open state and refusal held by the view, as the desktop holds them.
    struct Harness {
        open: bool,
        refusal: Option<SharedString>,
        recorded: Recorded,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let requests = self.recorded.requests.clone();
            let choices = self.recorded.choices.clone();
            ProjectIconControl::new(
                "project-icon",
                div().size(px(20.0)),
                self.open,
                move |open, _, cx| {
                    requests.set(requests.get() + 1);
                    view.update(cx, |harness, cx| {
                        harness.open = open;
                        cx.notify();
                    });
                },
                move |choice, _, _| choices.borrow_mut().push(choice),
            )
            .current(Some("folder"))
            .refusal(self.refusal.clone())
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
            .center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    }

    fn control(
        cx: &mut TestAppContext,
        open: bool,
    ) -> (Recorded, Entity<Harness>, &mut VisualTestContext) {
        let recorded = Recorded::default();
        let for_view = recorded.clone();
        let (view, cx) = cx.add_window_view(move |_, _| Harness {
            open,
            refusal: None,
            recorded: for_view,
        });
        draw(cx);
        (recorded, view, cx)
    }

    #[test]
    fn reset_says_what_it_does_for_its_owner() {
        let folder =
            ProjectIconControl::new("project-icon", div(), false, |_, _, _| {}, |_, _, _| {});
        assert_eq!(folder.reset.as_ref(), "Reset to folder");
        let detect =
            ProjectIconControl::new("add-project-icon", div(), false, |_, _, _| {}, |_, _, _| {})
                .reset_label("Detect from files");
        assert_eq!(detect.reset.as_ref(), "Detect from files");
    }

    #[test]
    fn every_grid_icon_is_in_the_bundled_set() {
        assert_eq!(PROJECT_ICON_GRID.len(), 12);
        assert_eq!(PROJECT_ICON_GRID[0], "folder");
        for name in PROJECT_ICON_GRID {
            assert!(lucide_icon(name).is_some(), "{name}");
        }
    }

    #[gpui::test]
    fn a_closed_control_draws_only_its_button(cx: &mut TestAppContext) {
        let (recorded, _view, cx) = control(cx, false);
        assert!(cx.debug_bounds("project-icon-button").is_some());
        assert!(cx.debug_bounds("project-icon-cell-star").is_none());
        assert_eq!(recorded.requests.get(), 0);
    }

    #[gpui::test]
    fn the_button_opens_the_grid_and_a_cell_chooses_its_icon(cx: &mut TestAppContext) {
        let (recorded, _view, cx) = control(cx, false);
        click(cx, "project-icon-button");
        assert_eq!(recorded.requests.get(), 1);
        assert!(cx.debug_bounds("project-icon-cell-star").is_some());
        click(cx, "project-icon-cell-star");
        assert_eq!(
            *recorded.choices.borrow(),
            vec![ProjectIconChoice::Lucide("star")]
        );
    }

    #[gpui::test]
    fn reset_and_upload_ask_for_their_choices(cx: &mut TestAppContext) {
        let (recorded, _view, cx) = control(cx, true);
        click(cx, "project-icon-reset");
        click(cx, "project-icon-upload");
        assert_eq!(
            *recorded.choices.borrow(),
            vec![ProjectIconChoice::Reset, ProjectIconChoice::Upload]
        );
    }

    #[gpui::test]
    fn a_refusal_shows_its_reason_under_the_grid_and_keeps_the_popover_open(
        cx: &mut TestAppContext,
    ) {
        let (_recorded, view, cx) = control(cx, true);
        assert!(cx.debug_bounds("project-icon-refusal").is_none());
        view.update(cx, |harness, cx| {
            harness.refusal =
                Some("The icon was not set: the image is larger than 256 KiB.".into());
            cx.notify();
        });
        draw(cx);
        assert!(cx.debug_bounds("project-icon-refusal").is_some());
        assert!(cx.debug_bounds("project-icon-cell-star").is_some());
    }

    #[test]
    fn layer_defaults_to_page_and_accepts_dialog() {
        let default_ctrl =
            ProjectIconControl::new("project-icon", div(), false, |_, _, _| {}, |_, _, _| {});
        assert_eq!(default_ctrl.layer, OverlayLayer::Page);
        let dialog_ctrl =
            ProjectIconControl::new("project-icon", div(), false, |_, _, _| {}, |_, _, _| {})
                .layer(OverlayLayer::Dialog);
        assert_eq!(dialog_ctrl.layer, OverlayLayer::Dialog);
    }
}
