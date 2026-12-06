//! Opt-in screenshots of the composer's send error, a long one, in both themes (Composer.md, error). The composer is drawn
//! at a narrow pane width so the message has to wrap. Nothing here reads a service: the error is set on a composer built
//! in code.
//!
//! Run `cargo test -p massorca-ui --test composer_error_screenshots -- --ignored`. PNGs go to `$MASSORCA_SCREENSHOT_DIR`,
//! else `target/screenshots/`, as `composer-error-long-{theme}.png`.

#[path = "support/mod.rs"]
mod support;

use gpui::{
    AnyWindowHandle, AppContext, Context, Entity, HeadlessAppContext, IntoElement, ParentElement,
    Render, SharedString, Styled, Window, div, px, size,
};
use massorca_ui::components::agent_icon::AgentKind;
use massorca_ui::components::composer::{AccessMode, Composer};
use massorca_ui::components::model_picker::{
    AgentAvailability, AgentOption, Choice, ModelList, ModelOption, PickerState,
};
use massorca_ui::{ActiveTheme, Appearance, Assets, IconName, Theme};
use std::sync::Arc;

/// The pane the composer is drawn in: narrow, so the long message wraps onto several lines.
const PANE: f32 = 360.0;
/// The window's height: room for the error line above the text.
const HEIGHT: f32 = 220.0;
/// The window's margin around the pane.
const MARGIN: f32 = 16.0;

/// A send error as the service words it, long enough to wrap onto several lines (the line adds "Message not sent").
const LONG_ERROR: &str = "Permission mode yolo of agent kind gentle-shell has no launch arguments, and the kind reports no idle state to switch to it on; start without it and switch once the run is up";

/// A window that shows the composer at the pane width on the canvas colour, as the start page draws it.
struct Pane {
    composer: Entity<Composer>,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let canvas = cx.theme().palette.surface.canvas;
        div()
            .flex()
            .size_full()
            .items_start()
            .justify_center()
            .p(px(MARGIN))
            .bg(canvas)
            .child(div().w(px(PANE)).child(self.composer.clone()))
    }
}

/// The picker the composer draws: one agent with one model and two levels.
fn picker_state() -> PickerState {
    let levels: Vec<SharedString> = vec!["Low".into(), "Medium".into()];
    PickerState::new(
        vec![AgentOption {
            kind: AgentKind::Claude,
            availability: AgentAvailability::Ready,
            list: ModelList::Loaded,
            brand: None,
            listing_reason: None,
            featured_rows: None,
            models: vec![ModelOption {
                id: "opus".into(),
                name: "Opus 5.5".into(),
                efforts: levels,
                default_effort: 1,
                variants: Vec::new(),
                fast: false,
                fast_reason: None,
            }],
        }],
        Choice {
            model: "opus".into(),
            effort: Some(1),
            fast: false,
        },
    )
}

/// The two access modes the composer offers.
fn access() -> Vec<AccessMode> {
    vec![
        AccessMode {
            name: "Ask for approval".into(),
            icon: IconName::Lock,
            bypass: false,
        },
        AccessMode {
            name: "Workspace write".into(),
            icon: IconName::Shield,
            bypass: false,
        },
    ]
}

#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn composer_error_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        let window = open(&mut cx)?;
        let path = dir.join(format!("composer-error-long-{theme}.png"));
        support::write_png(&mut cx, window, &path)?;
        cx.update_window(window, |_, window, _| window.remove_window())?;
    }
    Ok(())
}

/// Opens a window showing the composer with the long send error, at 1x so the pane is its design size.
fn open(cx: &mut HeadlessAppContext) -> anyhow::Result<AnyWindowHandle> {
    let window = cx.open_window(size(px(PANE + 2.0 * MARGIN), px(HEIGHT)), |_, cx| {
        let composer = cx.new(|cx| Composer::new(picker_state(), access(), cx));
        composer.update(cx, |composer, cx| {
            composer.set_error(Some(LONG_ERROR.into()), cx)
        });
        cx.new(|_| Pane { composer })
    })?;
    let window: AnyWindowHandle = window.into();
    cx.simulate_window_scale_factor_change(window, 1.0);
    Ok(window)
}
