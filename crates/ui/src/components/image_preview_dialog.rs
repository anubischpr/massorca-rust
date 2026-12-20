//! A floating preview of one image, such as a file sent with a chat message: the image drawn as large as the window
//! allows, under its name. It is a modal like [`Dialog`](super::dialog::Dialog), without a footer: Escape, the close
//! button and a press outside the panel each dismiss it. Focus starts on the close button; the owner returns it to the
//! opener when it drops the preview.

use std::rc::Rc;

use gpui::{
    App, ElementId, ImageSource, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ObjectFit, ParentElement, RenderOnce, SharedString, Styled, StyledImage, Window, deferred, div,
    img, px,
};

use crate::components::dialog::{DialogVariant, dialog_frame};
use crate::components::icon_button::IconButton;
use crate::components::popover::{DismissHandler, OpenEdge, OpenTracker, overlay_surface};
use crate::icon::IconName;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    RADIUS_MD, RADIUS_XL, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY, TYPE_TITLE, Z_DIALOG,
};

/// Share of the window's width and height the image area may take.
const IMAGE_SHARE: f32 = 0.8;
/// Height of the title row and the panel's insets, kept out of the image's height.
const CHROME_HEIGHT: f32 = 96.0;
/// The image area never shrinks below this, so a tiny window still shows something.
const IMAGE_MIN: f32 = 160.0;

/// What the preview keeps between frames: whether it was open, and its close button's focus.
struct PreviewState {
    open: OpenTracker,
    close: gpui::FocusHandle,
}

/// A modal image preview. The owner draws it while the preview is open and handles `on_dismiss`.
#[derive(IntoElement)]
pub struct ImagePreviewDialog {
    id: ElementId,
    title: SharedString,
    source: ImageSource,
    on_dismiss: Option<DismissHandler>,
}

impl std::fmt::Debug for ImagePreviewDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImagePreviewDialog")
            .field("id", &self.id)
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

impl ImagePreviewDialog {
    /// A preview of `source` titled with the file's name.
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        source: impl Into<ImageSource>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            source: source.into(),
            on_dismiss: None,
        }
    }

    /// Runs on Escape, on the close button and on a press outside the panel.
    pub fn on_dismiss(mut self, listener: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(listener));
        self
    }
}

impl RenderOnce for ImagePreviewDialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| PreviewState {
            open: OpenTracker::default(),
            close: cx.focus_handle(),
        });
        let close_focus = state.read(cx).close.clone();
        if state.update(cx, |state, _| state.open.observe(true)) == Some(OpenEdge::Opened) {
            window.focus(&close_focus, cx);
        }

        let viewport = window.viewport_size();
        let image_w = (f32::from(viewport.width) * IMAGE_SHARE).max(IMAGE_MIN);
        let image_h = (f32::from(viewport.height) * IMAGE_SHARE - CHROME_HEIGHT).max(IMAGE_MIN);

        let dismiss = self.on_dismiss.clone();
        let trap = close_focus.clone();
        let close_dismiss = self.on_dismiss.clone();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .debug_selector(|| "image-preview-title".into())
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_TITLE)
                    .text_color(p.text.primary)
                    .child(self.title.clone()),
            )
            .child(
                div().debug_selector(|| "image-preview-close".into()).child(
                    IconButton::new((self.id.clone(), "close"), IconName::X, "Close")
                        .focus_handle(close_focus)
                        .on_click(move |window, cx| {
                            if let Some(dismiss) = &close_dismiss {
                                dismiss(window, cx);
                            }
                        }),
                ),
            );
        let fallback_color = p.text.secondary;
        let image = div()
            .debug_selector(|| "image-preview-image".into())
            .w(px(image_w))
            .h(px(image_h))
            .rounded(px(RADIUS_MD))
            .overflow_hidden()
            .bg(p.surface.sunken)
            .child(
                img(self.source)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(move || {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_style(TYPE_BODY)
                            .text_color(fallback_color)
                            .child("The image could not be shown.")
                            .into_any_element()
                    }),
            );
        let panel = overlay_surface(&theme, RADIUS_XL, theme.shadows.e3)
            .debug_selector(|| "image-preview-dialog".into())
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .p(px(SPACE_4))
            .occlude()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        if let Some(dismiss) = &dismiss {
                            dismiss(window, cx);
                        }
                    }
                    // The close button is the only stop, so Tab stays on it.
                    "tab" => {
                        cx.stop_propagation();
                        window.focus(&trap, cx);
                    }
                    _ => {}
                }
            })
            .child(header)
            .child(image);
        let panel = dialog_frame(
            self.id.clone(),
            panel,
            DialogVariant::Confirm,
            self.title,
            false,
            true,
            cx,
        );
        // The scrim is a sibling below the panel: only a press on it, outside the panel, dismisses.
        let outside = self.on_dismiss;
        let scrim = div()
            .debug_selector(|| "image-preview-scrim".into())
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .bg(p.scrim)
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if let Some(dismiss) = &outside {
                    dismiss(window, cx);
                }
            });
        let layer = div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(scrim)
            .child(panel);
        deferred(layer)
            .priority(Z_DIALOG as usize)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;

    use gpui::prelude::FluentBuilder as _;
    use gpui::{
        Context, FocusHandle, Image, ImageFormat, Modifiers, Render, TestAppContext,
        VisualTestContext, point,
    };

    use super::*;
    use crate::components::button::test_support::press_key;
    use crate::theme::Theme;
    use crate::tokens::Appearance;

    /// A 1x1 PNG.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0x50, 0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9, 0x8C, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    /// Draws the preview while `open`, and closes it on dismiss as an owner does.
    struct Harness {
        open: bool,
        dismissed: Rc<Cell<u32>>,
        image: Arc<Image>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let this = cx.entity().downgrade();
            let dismissed = self.dismissed.clone();
            div().size_full().when(self.open, |root| {
                root.child(
                    ImagePreviewDialog::new("preview", "screen.png", self.image.clone())
                        .on_dismiss(move |_, cx| {
                            dismissed.set(dismissed.get() + 1);
                            let _ = this.update(cx, |this, cx| {
                                this.open = false;
                                cx.notify();
                            });
                        }),
                )
            })
        }
    }

    fn open_preview(
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Harness>, Rc<Cell<u32>>, &mut VisualTestContext) {
        cx.update(|cx| Theme::set(Appearance::Dark, cx));
        let dismissed = Rc::new(Cell::new(0));
        let sink = dismissed.clone();
        let (view, cx) = cx.add_window_view(|_, _| Harness {
            open: true,
            dismissed: sink,
            image: Arc::new(Image::from_bytes(ImageFormat::Png, TINY_PNG.to_vec())),
        });
        draw(cx);
        (view, dismissed, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn focused(cx: &mut VisualTestContext) -> Option<FocusHandle> {
        cx.update(|window, cx| window.focused(cx))
    }

    #[gpui::test]
    fn it_draws_the_image_under_its_name_with_focus_on_close(cx: &mut TestAppContext) {
        let (_view, _, cx) = open_preview(cx);
        assert!(cx.debug_bounds("image-preview-dialog").is_some());
        assert!(cx.debug_bounds("image-preview-title").is_some());
        let image = cx
            .debug_bounds("image-preview-image")
            .expect("image area drawn");
        let viewport = cx.update(|window, _| window.viewport_size());
        assert!(image.size.width <= viewport.width && image.size.height <= viewport.height);
        assert!(focused(cx).is_some(), "focus moves into the preview");
    }

    #[gpui::test]
    fn escape_dismisses(cx: &mut TestAppContext) {
        let (_view, dismissed, cx) = open_preview(cx);
        press_key(cx, "escape");
        draw(cx);
        assert_eq!(dismissed.get(), 1);
        assert!(cx.debug_bounds("image-preview-dialog").is_none());
    }

    #[gpui::test]
    fn the_close_button_dismisses(cx: &mut TestAppContext) {
        let (_view, dismissed, cx) = open_preview(cx);
        let close = cx.debug_bounds("image-preview-close").expect("close drawn");
        cx.simulate_click(close.center(), Modifiers::none());
        draw(cx);
        assert_eq!(dismissed.get(), 1);
    }

    #[gpui::test]
    fn a_press_outside_dismisses_and_one_on_the_panel_does_not(cx: &mut TestAppContext) {
        let (_view, dismissed, cx) = open_preview(cx);
        let image = cx.debug_bounds("image-preview-image").expect("image drawn");
        cx.simulate_click(image.center(), Modifiers::none());
        draw(cx);
        assert_eq!(dismissed.get(), 0, "a press on the image keeps the preview");
        cx.simulate_click(point(px(2.), px(2.)), Modifiers::none());
        draw(cx);
        assert_eq!(dismissed.get(), 1);
    }
}
