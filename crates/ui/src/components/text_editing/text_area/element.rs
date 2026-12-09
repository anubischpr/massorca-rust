//! The element that lays out, paints and registers the platform input handler of the multi-line
//! text area: the wrapped lines, inline mention pills, the selection and caret rectangles, and the scroll.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId, Hsla, LayoutId, MouseButton, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Size, Style, Window, fill, point, px, relative, size,
};

use super::TextArea;
use crate::components::text_editing::layout::{
    InlineLayout, InlinePaint, inline_mention_pill, scroll_for_caret,
};
use crate::theme::ActiveTheme;

/// Lays out the text, inline pills, paints them and registers the platform input handler.
pub(super) struct TextAreaElement {
    pub(super) input: Entity<TextArea>,
}

pub(super) struct RequestState {
    pills: Vec<AnyElement>,
    pill_sizes: Vec<(Range<usize>, Size<Pixels>)>,
}

pub(super) struct Prepaint {
    shaped: Rc<InlineLayout>,
    scroll: Pixels,
    selection: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
    pills: Vec<AnyElement>,
}

impl Element for TextAreaElement {
    type RequestLayoutState = RequestState;
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();

        let (selected, empty, specs) = {
            let input = self.input.read(cx);
            (
                input.buffer.selected(),
                input.buffer.is_empty(),
                input.pill_specs(),
            )
        };
        let mut pills = Vec::with_capacity(if empty { 0 } else { specs.len() });
        let mut pill_sizes = Vec::with_capacity(if empty { 0 } else { specs.len() });
        if !empty {
            for spec in &specs {
                let pill_selected =
                    selected.start < spec.range.end && selected.end > spec.range.start;
                let mut el = inline_mention_pill(spec, pill_selected, cx);
                let measured = el.layout_as_root(
                    size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                    window,
                    cx,
                );
                pills.push(el);
                pill_sizes.push((spec.range.clone(), measured));
            }
        }

        let input = self.input.clone();
        let sizes = pill_sizes.clone();
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(0.),
            });
            let height = input.read(cx).height_for_pills(width, &sizes, window, cx);
            size(width, height)
        });
        (layout, RequestState { pills, pill_sizes })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let palette = cx.theme().palette;
        let shaped = Rc::new(self.input.read(cx).shape_inline(
            bounds.size.width,
            &state.pill_sizes,
            window,
            cx,
        ));
        let input = self.input.read(cx);
        let focused = input.focus_handle.is_focused(window);
        let editable = input.editable();
        let selected = input.buffer.selected();
        let cursor = input.buffer.cursor();
        let caret_top = if input.ensure_caret {
            shaped.point_for_offset(cursor).map(|at| f32::from(at.y))
        } else {
            None
        };
        let scroll = px(scroll_for_caret(
            f32::from(input.scroll),
            caret_top,
            f32::from(shaped.line_height),
            f32::from(bounds.size.height),
            f32::from(shaped.content_height),
        ));
        let origin = point(bounds.left(), bounds.top() - scroll);
        let (selection, caret) = if !selected.is_empty() {
            let quads = shaped.selection_quads(selected, origin, Hsla::from(palette.selection.bg));
            (quads, None)
        } else if focused && editable {
            let caret = shaped.point_for_offset(cursor).map(|at| {
                fill(
                    Bounds::new(
                        point(origin.x + at.x, origin.y + at.y),
                        size(px(1.), shaped.line_height),
                    ),
                    Hsla::from(palette.text.primary),
                )
            });
            (Vec::new(), caret)
        } else {
            (Vec::new(), None)
        };
        let mut pills = std::mem::take(&mut state.pills);
        shaped.prepaint_pills(&mut pills, origin, window, cx);
        let stored = shaped.clone();
        self.input.update(cx, |input, _| {
            input.scroll = scroll;
            input.ensure_caret = false;
            input.bounds = Some(bounds);
            input.shaped = Some(stored);
        });
        Prepaint {
            shaped,
            scroll,
            selection,
            caret,
            pills,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, selecting) = {
            let input = self.input.read(cx);
            (input.focus_handle.clone(), input.selecting)
        };
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if selecting {
            let input_move = self.input.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && !bounds.contains(&event.position) {
                    input_move.update(cx, |input, cx| input.mouse_move(event, window, cx));
                }
            });
            let input_up = self.input.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    input_up.update(cx, |input, cx| input.mouse_up(event, window, cx));
                }
            });
        }
        let origin = point(bounds.left(), bounds.top() - prepaint.scroll);
        let selection = std::mem::take(&mut prepaint.selection);
        let caret = prepaint.caret.take();
        prepaint.shaped.paint(
            InlinePaint {
                bounds,
                origin,
                selection,
                pills: &mut prepaint.pills,
                caret,
            },
            window,
            cx,
        );
    }
}
