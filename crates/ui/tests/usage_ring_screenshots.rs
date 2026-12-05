//! Opt-in screenshots of the usage ring in each state the service can report, from fixed readings, in both themes
//! (UsageRing.md). Nothing here reads a service: every state is a `UsageReading` written out.
//!
//! Run `cargo test -p massorca-ui --test usage_ring_screenshots -- --ignored`. PNGs go to `$MASSORCA_SCREENSHOT_DIR`,
//! else `target/screenshots/`, as `usage-ring-{state}-{theme}.png`.

#[path = "support/mod.rs"]
mod support;

use gpui::{
    AnyWindowHandle, AppContext, Context, HeadlessAppContext, IntoElement, ParentElement, Render,
    Styled, Window, div, px, size,
};
use massorca_ui::components::agent_icon::AgentKind;
use massorca_ui::components::usage_ring::{UsageReading, UsageRing, UsageSlot};
use massorca_ui::{ActiveTheme, Appearance, Assets, Theme};
use std::sync::Arc;

/// The window every state is drawn in: square, with the 32 px ring centred and room around it.
const WINDOW: f32 = 96.0;

/// Each state's file name, its reading and, for a double ring, its inner reading, as a percentage left. The warning starts at 20 percent left and the limit at 5;
/// nothing left is the limit reached, and a reading above 100 clamps. A disconnected host is not drawn: the service cannot
/// report it yet (A103).
const STATES: &[(&str, UsageReading, Option<f32>)] = &[
    ("empty", UsageReading::NotReported, None),
    ("loading", UsageReading::Loading, None),
    ("low", UsageReading::Percent(35.0), None),
    ("warning", UsageReading::Percent(15.0), None),
    ("over-limit", UsageReading::Percent(0.0), None),
    ("tokens-only", UsageReading::TokensOnly, None),
    ("error", UsageReading::Failed { last: None }, None),
    (
        "error-last-kept",
        UsageReading::Failed { last: Some(38.0) },
        None,
    ),
    ("signed-out", UsageReading::SignedOut, None),
    ("unavailable", UsageReading::Unavailable, None),
    ("key-refused", UsageReading::KeyRefused, None),
    ("double", UsageReading::Percent(68.0), Some(79.0)),
    (
        "double-inner-warning",
        UsageReading::Percent(68.0),
        Some(15.0),
    ),
    ("double-inner-limit", UsageReading::Percent(68.0), Some(3.0)),
];

/// A window that shows one ring on the canvas colour, as the rail paints it.
struct RingView {
    reading: UsageReading,
    inner: Option<f32>,
}

impl Render for RingView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let canvas = cx.theme().palette.surface.canvas;
        let mut ring = UsageRing::new(AgentKind::Claude, self.reading)
            .slot(UsageSlot::new(1).expect("slots run from 1 to 6"));
        if let Some(inner) = self.inner {
            ring = ring.inner(inner);
        }
        div()
            .flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(canvas)
            .child(ring)
    }
}

#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn usage_ring_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for &(name, reading, inner) in STATES {
            let window = open(&mut cx, reading, inner)?;
            let path = dir.join(format!("usage-ring-{name}-{theme}.png"));
            support::write_png(&mut cx, window, &path)?;
            cx.update_window(window, |_, window, _| window.remove_window())?;
        }
    }
    Ok(())
}

/// Opens a window of the ring's size showing `reading`, at 1x so the ring is its design size.
fn open(
    cx: &mut HeadlessAppContext,
    reading: UsageReading,
    inner: Option<f32>,
) -> anyhow::Result<AnyWindowHandle> {
    let window = cx.open_window(size(px(WINDOW), px(WINDOW)), |_, cx| {
        cx.new(|_| RingView { reading, inner })
    })?;
    let window: AnyWindowHandle = window.into();
    cx.simulate_window_scale_factor_change(window, 1.0);
    Ok(window)
}
