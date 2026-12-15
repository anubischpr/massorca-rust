//! Scrollable Markdown preview view backed by [`SelectableMessage`] (`ParseMode::Markdown`)
//! inside a [`ScrollArea`].

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Context, ElementId, Entity, FocusHandle, Focusable, MouseButton, Render, ScrollHandle,
    WeakEntity, Window, div, point, px,
};

use crate::components::scroll_area::{ScrollArea, ScrollAxis};
use crate::components::transcript::{
    MessageBubbleTone, NoPills, ParseMode, SelectableMessage, SelectableMessageConfig,
};
use crate::theme::ActiveTheme;
use crate::tokens::{SPACE_4, SPACE_5, TYPE_CHAT};

/// Read-only, selectable, scrollable Markdown document preview for editor tabs and side panels.
#[derive(Debug)]
pub struct MarkdownPreview {
    id: ElementId,
    markdown: String,
    scroll_handle: ScrollHandle,
    message: Entity<SelectableMessage>,
}

impl Focusable for MarkdownPreview {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.message.read(cx).focus_handle(cx)
    }
}

impl MarkdownPreview {
    /// Creates an empty [`MarkdownPreview`] with its own [`ScrollHandle`] and [`SelectableMessage`].
    pub fn new(id: impl Into<ElementId>, cx: &mut Context<Self>) -> Self {
        let id = id.into();
        let active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>> =
            Rc::new(RefCell::new(None));
        let view_weak = cx.entity().downgrade();
        let on_selection_change: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let _ = view_weak.update(cx, |_, cx| cx.notify());
        });
        let msg_id = (id.clone(), "selectable");
        let message = cx.new(|cx| {
            SelectableMessage::new(
                SelectableMessageConfig {
                    id: msg_id.into(),
                    selector: "markdown-preview-body".to_owned(),
                    message_id: "markdown-preview".to_owned(),
                    speaker_name: String::new(),
                    content_fingerprint: fingerprint_text(""),
                    tone: MessageBubbleTone::Bot,
                    body_token: TYPE_CHAT,
                    fill_width: true,
                    link_feedback_prefix: "markdown-preview-link-feedback-".to_owned(),
                    active_selection,
                    on_selection_change,
                    on_shape: None,
                },
                "",
                ParseMode::Markdown,
                &NoPills,
                None,
                cx,
            )
        });
        Self {
            id,
            markdown: String::new(),
            scroll_handle: ScrollHandle::new(),
            message,
        }
    }

    /// Builder helper to initialize the preview with Markdown source text.
    pub fn with_text(mut self, markdown: &str, cx: &mut Context<Self>) -> Self {
        self.set_content(markdown, cx);
        self
    }

    /// Returns the raw Markdown source currently displayed by this preview.
    pub fn content(&self) -> &str {
        &self.markdown
    }

    /// Updates the rendered Markdown content when `markdown` differs from the current text.
    pub fn set_content(&mut self, markdown: &str, cx: &mut Context<Self>) {
        if self.markdown == markdown {
            return;
        }
        self.markdown = markdown.to_owned();
        let fp = fingerprint_text(markdown);
        self.message.update(cx, |msg, cx| {
            msg.set_content_if_changed(
                markdown,
                "markdown-preview",
                "",
                fp,
                MessageBubbleTone::Bot,
                ParseMode::Markdown,
                &NoPills,
                None,
                cx,
            );
        });
        cx.notify();
    }

    /// Resets the vertical and horizontal scroll position back to the top-left origin.
    pub fn reset_scroll(&mut self) {
        self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
    }

    /// Exposes the underlying [`ScrollHandle`] for callers that inspect or restore scroll state.
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll_handle
    }

    /// Exposes the underlying [`SelectableMessage`] entity.
    pub fn message(&self) -> &Entity<SelectableMessage> {
        &self.message
    }
}

impl Render for MarkdownPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let msg_focus = self.message.read(cx).focus_handle(cx);
        div()
            .id(self.id.clone())
            .debug_selector(|| "markdown-preview".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .bg(p.surface.canvas)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&msg_focus, cx);
            })
            .child(
                ScrollArea::new((self.id.clone(), "scroll"))
                    .axis(ScrollAxis::Vertical)
                    .handle(self.scroll_handle.clone())
                    .focusable(false)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_5))
                            .py(px(SPACE_4))
                            .child(self.message.clone()),
                    ),
            )
    }
}

fn fingerprint_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, point, px};

    use super::*;

    #[gpui::test]
    fn markdown_preview_renders_and_updates_markdown_content(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreview::new("test-md-preview", cx).with_text(
                "# Heading\n\n- **Bold** item with [link](https://example.com)",
                cx,
            )
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let preview_bounds = cx
            .debug_bounds("markdown-preview")
            .expect("markdown-preview container renders");
        let body_bounds = cx
            .debug_bounds("markdown-preview-body")
            .expect("markdown-preview-body SelectableMessage renders");
        assert!(preview_bounds.size.width > px(0.0));
        assert!(body_bounds.size.height > px(0.0));

        // Focus SelectableMessage via preview focus_handle and select all to inspect parsed plain text.
        let focus = view.read_with(cx, |preview, cx| preview.focus_handle(cx));
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.simulate_keystrokes("ctrl-a");
        cx.run_until_parked();

        view.read_with(cx, |preview, cx| {
            assert_eq!(
                preview.content(),
                "# Heading\n\n- **Bold** item with [link](https://example.com)"
            );
            let msg = preview.message().read(cx);
            assert!(msg.first_link_point().is_some(), "link should be shaped");
            let selected = msg.selected_text().unwrap_or_default();
            assert!(selected.contains("Heading"));
            assert!(selected.contains("Bold item with link"));
            assert!(!selected.contains("**"));
        });

        view.update(cx, |preview, cx| {
            preview.set_content("## Updated\n\n`inline_code()`", cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("ctrl-a");
        cx.run_until_parked();

        view.read_with(cx, |preview, cx| {
            assert_eq!(preview.content(), "## Updated\n\n`inline_code()`");
            let selected = preview
                .message()
                .read(cx)
                .selected_text()
                .unwrap_or_default();
            assert!(selected.contains("Updated"));
            assert!(selected.contains("inline_code()"));
            assert!(!selected.contains("## "));
        });
    }

    #[gpui::test]
    fn markdown_preview_scrolls_and_resets_scroll(cx: &mut TestAppContext) {
        let long_doc = (0..60)
            .map(|i| format!("Paragraph line {i} with enough text to overflow vertically."))
            .collect::<Vec<_>>()
            .join("\n\n");

        let (view, cx) = cx.add_window_view(|_, cx| {
            let preview =
                cx.new(|cx| MarkdownPreview::new("scroll-md-preview", cx).with_text(&long_doc, cx));
            struct Host {
                preview: Entity<MarkdownPreview>,
            }
            impl Render for Host {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    div()
                        .w(px(360.0))
                        .h(px(220.0))
                        .flex()
                        .flex_col()
                        .child(self.preview.clone())
                }
            }
            Host { preview }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let bounds = cx
            .debug_bounds("markdown-preview")
            .expect("markdown-preview renders");
        cx.simulate_event(ScrollEvent {
            position: bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-180.0))),
            modifiers: Modifiers::none(),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let scrolled_y = view.read_with(cx, |host, cx| {
            -f32::from(host.preview.read(cx).scroll_handle().offset().y)
        });
        assert!(
            scrolled_y > 0.0,
            "expected positive vertical scroll offset, got {scrolled_y}"
        );

        view.update(cx, |host, cx| {
            host.preview.update(cx, |preview, cx| {
                preview.reset_scroll();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let reset_offset = view.read_with(cx, |host, cx| {
            host.preview.read(cx).scroll_handle().offset()
        });
        assert_eq!(reset_offset, point(px(0.0), px(0.0)));
    }

    #[gpui::test]
    fn markdown_preview_supports_full_keyboard_selection_and_copy(cx: &mut TestAppContext) {
        let doc = "alpha beta gamma\nsecond line\nthird line";
        let (view, cx) = cx
            .add_window_view(|_, cx| MarkdownPreview::new("kb-md-preview", cx).with_text(doc, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let focus = view.read_with(cx, |preview, cx| preview.focus_handle(cx));
        cx.update(|window, cx| window.focus(&focus, cx));

        // Jump to start then extend word/line/document selections.
        cx.simulate_keystrokes("ctrl-home shift-right ctrl-shift-right");
        cx.run_until_parked();
        view.read_with(cx, |preview, cx| {
            let sel = preview
                .message()
                .read(cx)
                .selected_text()
                .unwrap_or_default();
            assert_eq!(sel, "alpha");
        });

        cx.simulate_keystrokes("shift-down ctrl-shift-end ctrl-c");
        cx.run_until_parked();
        view.read_with(cx, |preview, cx| {
            let sel = preview
                .message()
                .read(cx)
                .selected_text()
                .unwrap_or_default();
            assert_eq!(sel, doc);
        });
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(doc.to_owned())
        );

        cx.simulate_keystrokes("ctrl-home shift-pagedown");
        cx.run_until_parked();
        view.read_with(cx, |preview, cx| {
            let sel = preview
                .message()
                .read(cx)
                .selected_text()
                .unwrap_or_default();
            assert_eq!(sel, doc);
        });
    }
}
