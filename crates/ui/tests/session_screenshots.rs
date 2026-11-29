//! Opt-in screenshots of the HIST-02 surfaces in both themes (A101, A13): the sidebar session row tooltip, the Sessions
//! tab's two-line rows at 40 px and the command palette's Sessions row. Each is drawn from the ui parts and tokens the
//! desktop uses, from fixed sample sessions; nothing here reads a service.
//!
//! Run `cargo test -p massorca-ui --test session_screenshots -- --ignored`. PNGs go to `$MASSORCA_SCREENSHOT_DIR`,
//! else `target/screenshots/`, as `session-{shot}-{theme}.png`.

#[path = "support/mod.rs"]
mod support;

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyWindowHandle, AppContext, Context, Entity, HeadlessAppContext, Render, Window,
    div, px, size,
};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind};
use massorca_ui::components::agent_status::{AgentState, AgentStatus, AgentStatusSize};
use massorca_ui::components::row_tooltip::{RowTooltip, RowTooltipLine, RowTooltipTone};
use massorca_ui::tokens::{
    RADIUS_MD, SIZE_CONTROL_DEFAULT, SIZE_ICON_SM, SPACE_1, SPACE_2, SPACE_4, TYPE_BODY,
    TYPE_BODY_SM, TYPE_CAPTION, TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, Appearance, Assets, TextStyled, Theme};
use std::sync::Arc;

/// A session row's height: its two lines (D-AG-22).
const ROW_HEIGHT: f32 = 40.0;
/// A child's indent: one step of `size.icon.sm` and `space.2` (A85).
const CHILD_STEP: f32 = SIZE_ICON_SM + SPACE_2;

/// The surfaces the screenshots draw.
#[derive(Clone, Copy)]
enum Shot {
    /// The hover card a sidebar session row shows (A101).
    Tooltip,
    /// The Sessions tab: a "Needs you" group, then a "Running" group with a child session (D-AG-22).
    Rows,
    /// The command palette's Sessions row, with its project and workspace and last activity (A13).
    PaletteRow,
}

/// Each shot's file name, surface and window size in logical pixels.
const SHOTS: &[(&str, Shot, f32, f32)] = &[
    ("tooltip", Shot::Tooltip, 360.0, 120.0),
    ("rows", Shot::Rows, 360.0, 216.0),
    ("palette-row", Shot::PaletteRow, 560.0, 72.0),
];

/// One shot's surface, drawn on the canvas colour (the overlay colour for the palette row).
struct SurfaceView {
    shot: Shot,
    tooltip: Entity<RowTooltip>,
}

impl Render for SurfaceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (backdrop, body) = match self.shot {
            Shot::Tooltip => (
                theme.palette.surface.canvas,
                self.tooltip.clone().into_any_element(),
            ),
            Shot::Rows => (theme.palette.surface.canvas, sessions_panel(theme)),
            Shot::PaletteRow => (theme.palette.surface.overlay, palette_row(theme)),
        };
        div().size_full().bg(backdrop).p(px(SPACE_4)).child(body)
    }
}

/// The sample session the tooltip describes (A101): title, agent and model, branch, last activity.
fn tooltip_lines() -> Vec<RowTooltipLine> {
    vec![
        line("Feed endpoints", RowTooltipTone::Primary, false),
        line("Claude · Opus 5.5", RowTooltipTone::Secondary, false),
        line("feat/feed", RowTooltipTone::Secondary, true),
        line("Active 12 min ago", RowTooltipTone::Tertiary, false),
    ]
}

fn line(text: &'static str, tone: RowTooltipTone, mono: bool) -> RowTooltipLine {
    RowTooltipLine {
        text: text.into(),
        tone,
        mono,
    }
}

/// The Sessions tab's body for the sample sessions.
fn sessions_panel(theme: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .child(heading(theme, "Needs you"))
        .child(session_row(
            theme,
            AgentState::Waiting,
            AgentKind::Codex,
            0.0,
            "Sign-in copy",
            "3 min",
            None,
        ))
        .child(heading(theme, "Running"))
        .child(session_row(
            theme,
            AgentState::Running,
            AgentKind::Claude,
            0.0,
            "Feed endpoints",
            "12 min",
            Some("Add pagination to the list route"),
        ))
        .child(session_row(
            theme,
            AgentState::Done,
            AgentKind::Claude,
            1.0,
            "Check the feed tests",
            "1 h",
            Some("All green"),
        ))
        .into_any_element()
}

/// A group heading: the overline in `text.secondary`.
fn heading(theme: &Theme, text: &'static str) -> AnyElement {
    div()
        .px(px(SPACE_2))
        .pt(px(SPACE_2))
        .pb(px(SPACE_1))
        .text_style(TYPE_OVERLINE)
        .text_color(theme.palette.text.secondary)
        .child(text)
        .into_any_element()
}

/// One session row at 40 px (D-AG-22): the glyph, agent, title and last activity, then the preview aligned with the
/// title, empty without one.
fn session_row(
    theme: &Theme,
    state: AgentState,
    kind: AgentKind,
    depth: f32,
    title: &'static str,
    ago: &'static str,
    preview: Option<&'static str>,
) -> AnyElement {
    let p = theme.palette;
    let first_line = div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .min_w_0()
        .child(AgentStatus::new(state).size(AgentStatusSize::Small))
        .child(AgentIcon::new(kind).size(AgentIconSize::Small))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY)
                .text_color(p.text.primary)
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .tabular_figures()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(ago),
        );
    let second_line = div()
        .min_w_0()
        .truncate()
        .pl(px(SIZE_ICON_SM * 2.0 + SPACE_2 * 2.0))
        .text_style(TYPE_BODY_SM)
        .text_color(p.text.tertiary)
        .child(preview.unwrap_or_default());
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .flex_col()
        .justify_center()
        .pl(px(SPACE_2 + CHILD_STEP * depth))
        .pr(px(SPACE_2))
        .child(first_line)
        .child(second_line)
        .into_any_element()
}

/// The command palette's Sessions row (A13): the agent mark, the title, "project / workspace" in caption, and how long
/// ago the session last reported at the trailing edge.
fn palette_row(theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .h(px(SIZE_CONTROL_DEFAULT))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .text_style(TYPE_BODY)
        .text_color(p.text.primary)
        .child(AgentIcon::new(AgentKind::Claude).size(AgentIconSize::Small))
        .child(div().min_w_0().truncate().child("Feed endpoints"))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("massorca / feat-feed"),
        )
        .child(
            div()
                .flex_none()
                .ml_auto()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.secondary)
                .child("12 min ago"),
        )
        .into_any_element()
}

#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn session_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for &(name, shot, width, height) in SHOTS {
            let window = open(&mut cx, shot, width, height)?;
            support::draw(&mut cx, window)?;
            let path = dir.join(format!("session-{name}-{theme}.png"));
            support::write_png(&mut cx, window, &path)?;
            cx.update_window(window, |_, window, _| window.remove_window())?;
        }
    }
    Ok(())
}

/// Opens one shot's window at 1x, the design's pixel size.
fn open(
    cx: &mut HeadlessAppContext,
    shot: Shot,
    width: f32,
    height: f32,
) -> anyhow::Result<AnyWindowHandle> {
    let window = cx.open_window(size(px(width), px(height)), move |_, cx| {
        cx.new(move |cx| SurfaceView {
            shot,
            tooltip: cx.new(|_| RowTooltip(tooltip_lines())),
        })
    })?;
    let window: AnyWindowHandle = window.into();
    cx.simulate_window_scale_factor_change(window, 1.0);
    Ok(window)
}
