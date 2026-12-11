//! Proof for the effort animation's render, paint and cache rules: which views re-render on each frame, that a
//! cached view still re-renders when its data changes, that the bar keeps painting, and that reduced motion holds.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyView, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    StyleRefinement, Styled, TestAppContext, VisualTestContext, Window, div, px,
};

use super::frame_interval::{FrameIntervalSink, FrameIntervalSummary, FrameIntervals};
use super::reasoning_slider::effects::FRAME_REQUESTS;
use super::reasoning_slider::paint_count;
use super::state::fixtures::sample;
use super::{ModelPicker, bind_keys};

/// Animation frames each case drives once the thumb has settled on the top level.
const FRAMES: usize = 20;

/// Renders of each view that the cases count, and the text the sibling last drew.
#[derive(Default)]
struct Renders {
    root: Cell<usize>,
    parent: Cell<usize>,
    sibling: Cell<usize>,
    sibling_text: RefCell<String>,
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

/// An off-path sibling that reads its label from its own entity, so changing the label notifies it.
struct FrameSibling {
    renders: Rc<Renders>,
    label: SharedString,
}

impl Render for FrameSibling {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.sibling.set(self.renders.sibling.get() + 1);
        *self.renders.sibling_text.borrow_mut() = self.label.to_string();
        div().w(px(40.)).h_full().child(self.label.clone())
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
    let started = std::time::Instant::now();
    while picker.read_with(cx, |picker, _| picker.effort_move.is_some()) {
        assert!(started.elapsed() < Duration::from_secs(5), "the move ends");
        run_frames(cx, 1);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Opens the picker in a window whose root holds an off-path sibling and the picker's parent, then selects the top
/// level.
fn framed_picker(
    cx: &mut TestAppContext,
    cache_picker: bool,
    cache_sibling: bool,
) -> (
    Entity<FrameRoot>,
    Entity<ModelPicker>,
    Rc<Renders>,
    &mut VisualTestContext,
) {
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
            label: "Sibling".into(),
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
    (root, picker, renders, cx)
}

/// Renders of the root, the picker's parent, the sibling and the picker across `FRAMES` frames while fading.
fn renders_over_frames(
    cx: &mut VisualTestContext,
    picker: &Entity<ModelPicker>,
    renders: &Renders,
) -> (usize, usize, usize, usize) {
    picker.update(cx, |picker, _| {
        picker.top_since = Some(std::time::Instant::now());
    });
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
    let (_root, picker, renders, cx) = framed_picker(cx, false, false);
    let counts = renders_over_frames(cx, &picker, &renders);
    report("uncached", counts);
    assert_eq!(counts, (FRAMES, FRAMES, FRAMES, FRAMES));
}

#[gpui::test]
fn cached_boundary_on_the_picker_still_rerenders_the_picker(cx: &mut TestAppContext) {
    let (_root, picker, renders, cx) = framed_picker(cx, true, false);
    let counts = renders_over_frames(cx, &picker, &renders);
    report("cached picker boundary", counts);
    assert_eq!(counts, (FRAMES, FRAMES, FRAMES, FRAMES));
}

#[gpui::test]
fn a_cached_sibling_off_the_picker_path_renders_none_of_the_frames(cx: &mut TestAppContext) {
    let (_root, picker, renders, cx) = framed_picker(cx, false, true);
    let counts = renders_over_frames(cx, &picker, &renders);
    report("cached off-path sibling", counts);
    assert_eq!(counts, (FRAMES, FRAMES, 0, FRAMES));
}

#[gpui::test]
fn changing_a_cached_views_data_rerenders_it_with_the_new_text(cx: &mut TestAppContext) {
    let (root, _picker, renders, cx) = framed_picker(cx, false, true);
    let sibling = root.read_with(cx, |root, _| root.sibling.clone());
    renders.reset();
    sibling.update(cx, |sibling, cx| {
        sibling.label = "Changed".into();
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        renders.sibling.get() >= 1,
        "the cached view re-rendered after its data changed"
    );
    assert_eq!(renders.sibling_text.borrow().as_str(), "Changed");
}

#[gpui::test]
fn the_bar_paints_during_fade_and_requests_zero_frames_when_settled(cx: &mut TestAppContext) {
    let (_root, picker, renders, cx) = framed_picker(cx, false, false);
    picker.update(cx, |picker, _| {
        picker.top_since = Some(std::time::Instant::now());
    });
    let before = paint_count();
    run_frames(cx, FRAMES);
    assert_eq!(
        paint_count() - before,
        FRAMES,
        "the bar paints on each fade frame"
    );

    cx.executor().advance_clock(Duration::from_secs(1));
    picker.update(cx, |picker, cx| {
        picker.top_since = Some(std::time::Instant::now() - Duration::from_secs(1));
        cx.notify();
    });
    cx.run_until_parked();
    // Drain the one callback queued by the last fade frame above.
    run_frames(cx, 1);
    renders.reset();
    FRAME_REQUESTS.with(|count| count.set(0));
    let settled_before = paint_count();
    run_frames(cx, FRAMES);
    assert_eq!(
        FRAME_REQUESTS.with(|count| count.get()),
        0,
        "a settled top level requests zero animation frames"
    );
    assert_eq!(renders.root.get(), 0, "root does not render at rest");
    assert_eq!(renders.parent.get(), 0, "parent does not render at rest");
    assert_eq!(
        paint_count(),
        settled_before,
        "nothing repaints at rest because sprites animate in the scene"
    );
}

#[gpui::test]
fn reduced_motion_holds_one_frame(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (_root, _picker, _renders, cx) = framed_picker(cx, false, false);
    let before = paint_count();
    FRAME_REQUESTS.with(|count| count.set(0));
    run_frames(cx, FRAMES);
    assert_eq!(
        FRAME_REQUESTS.with(|count| count.get()),
        0,
        "no frame is requested"
    );
    assert_eq!(
        paint_count(),
        before,
        "nothing repaints while the frame is held"
    );
}

impl ModelPicker {
    /// Switches the frame diagnostic on or off, as the environment does when a picker is created.
    fn set_frame_diagnostics(&mut self, enabled: bool) {
        self.frame_intervals = FrameIntervals::new(enabled);
    }
}

#[gpui::test]
fn the_diagnostic_reports_each_sixty_animation_frames_through_the_sink(cx: &mut TestAppContext) {
    let reports: Rc<RefCell<Vec<FrameIntervalSummary>>> = Rc::default();
    let sink = reports.clone();
    cx.update(|cx| {
        cx.set_global(FrameIntervalSink(Rc::new(
            move |summary: FrameIntervalSummary| sink.borrow_mut().push(summary),
        )));
    });
    let (_root, picker, _renders, cx) = framed_picker(cx, false, false);
    picker.update(cx, |picker, _| picker.set_frame_diagnostics(true));
    for _ in 0..70 {
        picker.update(cx, |picker, _| {
            picker.top_since = Some(std::time::Instant::now());
        });
        run_frames(cx, 1);
    }
    let reports = reports.borrow();
    let report = reports
        .first()
        .expect("sixty animation frames complete a report");
    assert_eq!(report.gaps.count, 60, "the cadence has sixty gaps");
    assert!(report.animation_frames >= 60, "{report}");
    assert!(
        report.produce.count + 1 >= report.animation_frames,
        "every animation frame but the one being built reached the picker's paint: {report}"
    );
    assert!(report.produce.min_ms > 0.0, "{report}");
    assert!(report.active_frames <= report.animation_frames, "{report}");
    assert!(
        report.other_renders < report.animation_frames,
        "most renders are animation renders: {report}"
    );
}
