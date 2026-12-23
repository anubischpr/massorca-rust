//! The element that lays out, paints and registers the platform input handler of the multi-line
//! text area: the wrapped lines, inline mention pills, the selection and caret rectangles, and the scroll.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, Corners, DispatchPhase, Element,
    ElementId, ElementInputHandler, Entity, GlobalElementId, Hsla, LayoutId, MouseButton,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Size, Style, Window, fill, point, px,
    quad, relative, size,
};

use super::TextArea;
use crate::components::text_editing::layout::{
    InlineLayout, InlinePaint, LineBlockDecoration, inline_mention_pill, scroll_for_caret,
};
use crate::theme::ActiveTheme;
use crate::tokens::{Palette, RADIUS_SM};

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
    backgrounds: Vec<PaintQuad>,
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
        let shaped_inline =
            self.input
                .read(cx)
                .shape_inline(bounds.size.width, &state.pill_sizes, window, cx);
        let shaped = Rc::new(shaped_inline.layout);
        let input = self.input.read(cx);
        let focused = input.focus_handle.is_focused(window);
        let editable = input.editable();
        let selected = input.buffer.selected();
        let cursor = input.buffer.cursor();
        let caret_row_height = shaped.row_height_for_offset(cursor);
        let caret_top = if input.ensure_caret {
            shaped.point_for_offset(cursor).map(|at| f32::from(at.y))
        } else {
            None
        };
        let scroll = px(scroll_for_caret(
            f32::from(input.scroll),
            caret_top,
            f32::from(caret_row_height),
            f32::from(bounds.size.height),
            f32::from(shaped.content_height),
        ));
        let origin = point(bounds.left(), bounds.top() - scroll);
        let backgrounds = build_decoration_quads(
            &shaped,
            &shaped_inline.inline_code_ranges,
            origin,
            bounds.size.width,
            &palette,
        );
        let (selection, caret) = if !selected.is_empty() {
            let quads = shaped.selection_quads(selected, origin, Hsla::from(palette.selection.bg));
            (quads, None)
        } else if focused && editable {
            let caret = shaped.point_for_offset(cursor).map(|at| {
                fill(
                    Bounds::new(
                        point(origin.x + at.x, origin.y + at.y),
                        size(px(1.), caret_row_height),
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
            backgrounds,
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
        let backgrounds = std::mem::take(&mut prepaint.backgrounds);
        let selection = std::mem::take(&mut prepaint.selection);
        let caret = prepaint.caret.take();
        prepaint.shaped.paint(
            InlinePaint {
                bounds,
                origin,
                backgrounds,
                selection,
                pills: &mut prepaint.pills,
                caret,
            },
            window,
            cx,
        );
    }
}

/// Builds background quads for fenced code block containers, blockquote left accent bars,
/// horizontal rules, and inline code pills painted behind text, selection, and caret.
fn build_decoration_quads(
    shaped: &InlineLayout,
    inline_code_ranges: &[Range<usize>],
    origin: Point<Pixels>,
    width: Pixels,
    palette: &Palette,
) -> Vec<PaintQuad> {
    let mut quads = Vec::new();
    let sunken_bg: Hsla = palette.surface.sunken.into();
    let subtle_border: Hsla = palette.border.subtle.into();
    let quote_bar: Hsla = palette.accent.fg.into();

    let mut code_run: Option<(Pixels, Pixels)> = None;
    let mut quote_run: Option<(Pixels, Pixels)> = None;

    let flush_code = |run: &mut Option<(Pixels, Pixels)>, out: &mut Vec<PaintQuad>| {
        if let Some((top, bottom)) = run.take() {
            let height = px((f32::from(bottom) - f32::from(top)).max(1.0));
            let rect = Bounds::new(point(origin.x, origin.y + top), size(width, height));
            out.push(quad(
                rect,
                Corners::all(px(RADIUS_SM)),
                sunken_bg,
                px(1.0),
                subtle_border,
                BorderStyle::Solid,
            ));
        }
    };

    let flush_quote = |run: &mut Option<(Pixels, Pixels)>, out: &mut Vec<PaintQuad>| {
        if let Some((top, bottom)) = run.take() {
            let pad_y = px(2.0);
            let height = px((f32::from(bottom) - f32::from(top) - 4.0).max(2.0));
            let bar = Bounds::new(
                point(origin.x + px(2.0), origin.y + top + pad_y),
                size(px(2.5), height),
            );
            out.push(fill(bar, quote_bar).corner_radii(Corners::all(px(1.5))));
        }
    };

    for row in &shaped.rows {
        let row_top = row.y;
        let row_bottom = row.y + row.height;

        match row.decoration {
            Some(LineBlockDecoration::CodeFence {
                open,
                close,
                inside: _,
            }) => {
                flush_quote(&mut quote_run, &mut quads);
                if open && code_run.is_some() {
                    // A new fenced block started directly after a previous one; only flush if we
                    // are on the first visual row of this opening fence line (previous row closed).
                    // Note: wrapped opening fence lines share `open: true`, so we only flush when
                    // the previous run wasn't already this same opening line — handled by flushing
                    // immediately after `close && hard_line_end`.
                }
                match &mut code_run {
                    Some((_, bottom)) => *bottom = row_bottom,
                    None => code_run = Some((row_top, row_bottom)),
                }
                if close && row.hard_line_end {
                    flush_code(&mut code_run, &mut quads);
                }
            }
            Some(LineBlockDecoration::Blockquote) => {
                flush_code(&mut code_run, &mut quads);
                match &mut quote_run {
                    Some((_, bottom)) => *bottom = row_bottom,
                    None => quote_run = Some((row_top, row_bottom)),
                }
            }
            Some(LineBlockDecoration::HorizontalRule) => {
                flush_code(&mut code_run, &mut quads);
                flush_quote(&mut quote_run, &mut quads);
                let rule_y = origin.y + row_top + row.height * 0.5;
                let rect = Bounds::new(point(origin.x, rule_y), size(width, px(1.0)));
                quads.push(fill(rect, subtle_border));
            }
            None => {
                flush_code(&mut code_run, &mut quads);
                flush_quote(&mut quote_run, &mut quads);
            }
        }
    }
    flush_code(&mut code_run, &mut quads);
    flush_quote(&mut quote_run, &mut quads);

    if !inline_code_ranges.is_empty() {
        quads.extend(shaped.span_background_quads(
            inline_code_ranges,
            origin,
            sunken_bg,
            subtle_border,
            px(RADIUS_SM),
        ));
    }

    quads
}
