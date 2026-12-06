//! Evidence for the effort bar's frame cost: which views re-render on each animation frame, and
//! what a cached boundary can and cannot skip while the top effects animate.

use std::cell::Cell;
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, AppContext, Context, Entity, IntoElement, ParentElement, Render, StyleRefinement,
    Styled, TestAppContext, VisualTestContext, Window, div, px,
};

use super::reasoning_slider::effects::FRAME_REQUESTS;
use super::state::fixtures::sample;
use super::{ModelPicker, bind_keys};

/// Animation frames each case drives once the thumb has settled on the top level.
const FRAMES: usize = 20;

/// Renders of each view that the cases count.
#[derive(Default)]
struct Renders {
    root: Cell<usize>,
    parent: Cell<usize>,
    sibling: Cell<usize>,
}

impl Renders {
    fn reset(&self) {
        self.root.set(0);
        self.parent.set(0);
        self.sibling.set(0);
    }
}

/// The window root: an off-path sibling, then the picker's parent.
struct FrameRoot {
    renders: Rc<Renders>,
    picker: Entity<ModelPicker>,
    sibling: Entity<FrameSibling>,
    parent: Entity<FrameParent>,
    cache_sibling: bool,
}

impl Render for FrameRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.root.set(self.renders.root.get() + 1);
        let sibling = if self.cache_sibling {
            AnyView::from(self.sibling.clone())
                .cached(StyleRefinement::default().w(px(40.)).h_full())
                .into_any_element()
        } else {
            self.sibling.clone().into_any_element()
        };
        div()
            .flex()
            .size_full()
            .child(sibling)
            .child(self.parent.clone())
    }
}

struct FrameSibling {
    renders: Rc<Renders>,
}

impl Render for FrameSibling {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.sibling.set(self.renders.sibling.get() + 1);
        div().w(px(40.)).h_full()
    }
}

/// The picker's parent, as the composer is: it holds the picker and may cache it.
struct FrameParent {
    renders: Rc<Renders>,
    picker: Entity<ModelPicker>,
    cache_picker: bool,
}

impl Render for FrameParent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.parent.set(self.renders.parent.get() + 1);
        let picker = if self.cache_picker {
            AnyView::from(self.picker.clone())
                .cached(StyleRefinement::default().flex_none())
                .into_any_element()
        } else {
            self.picker.clone().into_any_element()
        };
        div().flex().flex_none().child(picker)
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

/// Drives animation frames: run each frame's callbacks, which notify the picker. The update that
/// notified draws the dirty window once when it flushes, so every frame is one draw.
fn run_frames(cx: &mut VisualTestContext, frames: usize) {
    for _ in 0..frames {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
    }
}

/// Runs frames until the thumb's move to the top level has finished.
fn settle_move(cx: &mut VisualTestContext, picker: &Entity<ModelPicker>) {
    let started = Instant::now();
    while picker.read_with(cx, |picker, _| picker.effort_move.is_some()) {
        assert!(started.elapsed() < Duration::from_secs(5), "the move ends");
        run_frames(cx, 1);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Opens the picker in a window whose root holds an off-path sibling and the picker's parent, and
/// selects the top level.
fn framed_picker(
    cx: &mut TestAppContext,
    cache_picker: bool,
    cache_sibling: bool,
) -> (Entity<ModelPicker>, Rc<Renders>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::components::text_field::bind_keys(cx);
        bind_keys(cx);
    });
    let renders = Rc::new(Renders::default());
    let shared = renders.clone();
    let (root, cx) = cx.add_window_view(move |_, cx| {
        let picker = cx.new(|cx| ModelPicker::new(sample(), cx));
        let parent = cx.new(|_| FrameParent {
            renders: shared.clone(),
            picker: picker.clone(),
            cache_picker,
        });
        let sibling = cx.new(|_| FrameSibling {
            renders: shared.clone(),
        });
        FrameRoot {
            renders: shared,
            picker,
            sibling,
            parent,
            cache_sibling,
        }
    });
    let picker = root.read_with(cx, |root, _| root.picker.clone());
    picker.update_in(cx, |picker, window, cx| picker.open(window, cx));
    cx.run_until_parked();
    click(cx, "reasoning-level-3");
    settle_move(cx, &picker);
    (picker, renders, cx)
}

/// Renders of the root, the picker's parent, the sibling and the picker across `FRAMES` frames.
fn renders_over_frames(
    cx: &mut VisualTestContext,
    renders: &Renders,
) -> (usize, usize, usize, usize) {
    renders.reset();
    FRAME_REQUESTS.with(|count| count.set(0));
    run_frames(cx, FRAMES);
    (
        renders.root.get(),
        renders.parent.get(),
        renders.sibling.get(),
        FRAME_REQUESTS.with(|count| count.get()),
    )
}

fn report(case: &str, counts: (usize, usize, usize, usize)) {
    let (root, parent, sibling, picker) = counts;
    let _ = writeln!(
        std::io::stderr(),
        "[frame-renders] {case}: root={root} parent={parent} sibling={sibling} picker={picker} over {FRAMES} frames"
    );
}

#[gpui::test]
fn uncached_path_rerenders_root_parent_sibling_and_picker_each_frame(cx: &mut TestAppContext) {
    let (_picker, renders, cx) = framed_picker(cx, false, false);
    let counts = renders_over_frames(cx, &renders);
    report("uncached", counts);
    assert_eq!(counts, (FRAMES, FRAMES, FRAMES, FRAMES));
}

#[gpui::test]
fn cached_boundary_on_the_picker_still_rerenders_the_picker(cx: &mut TestAppContext) {
    let (_picker, renders, cx) = framed_picker(cx, true, false);
    let counts = renders_over_frames(cx, &renders);
    report("cached picker boundary", counts);
    assert_eq!(counts, (FRAMES, FRAMES, FRAMES, FRAMES));
}

#[gpui::test]
fn cached_sibling_off_the_picker_path_is_reused_across_frames(cx: &mut TestAppContext) {
    let (_picker, renders, cx) = framed_picker(cx, false, true);
    let counts = renders_over_frames(cx, &renders);
    report("cached off-path sibling", counts);
    assert!(counts.2 < FRAMES, "the cached sibling is reused");
    assert_eq!((counts.0, counts.1, counts.3), (FRAMES, FRAMES, FRAMES));
}
