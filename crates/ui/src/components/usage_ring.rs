//! UsageRing: one provider's usage as a ring around the provider's own mark.

use crate::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind, NameTooltip};
use crate::components::progress::{arc_points, ring_in, spin_angle_now, stroke_polyline};
use crate::theme::ActiveTheme;
use crate::tokens::{
    BORDER_WIDTH_THICK, Color, DURATION_TOOLTIP_DELAY, Palette, SIZE_ICON_SM, SIZE_INDICATOR_DOT,
    SIZE_PROGRESS_HEIGHT, SIZE_USAGE_RING,
};
use gpui::{
    App, AppContext, Bounds, Corners, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window, canvas,
    div, fill, point, px, relative, size,
};

/// Percentage left at or below which the arc turns to the warning colour (A106: 80 percent used).
pub const WARN_LEFT: f32 = 20.0;

/// Percentage left at or below which the arc turns to the limit colour (A106: 95 percent used).
pub const LIMIT_LEFT: f32 = 5.0;

/// Degrees of arc per percent of usage.
const DEGREES_PER_PERCENT: f32 = 360.0 / 100.0;

/// The inner ring's radius as a share of the outer one: the Electron rail draws 12 inside 16.
pub const INNER_RADIUS_SHARE: f32 = 12.0 / 16.0;

/// Length of the loading arc, in degrees.
const LOADING_SWEEP: f32 = 90.0;

/// The provider slot a ring's arc takes, from 1 to 6, assigned by the core in order of first use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageSlot(u8);

impl UsageSlot {
    /// The slot with this number, or `None` outside 1 to 6.
    pub fn new(index: u8) -> Option<Self> {
        (1..=6).contains(&index).then_some(Self(index))
    }

    /// The slot number, from 1 to 6.
    pub fn index(self) -> u8 {
        self.0
    }

    /// The arc colour of this slot.
    pub fn color(self, palette: &Palette) -> Color {
        let slots = [
            palette.usage.ring_1,
            palette.usage.ring_2,
            palette.usage.ring_3,
            palette.usage.ring_4,
            palette.usage.ring_5,
            palette.usage.ring_6,
        ];
        slots[usize::from(self.0 - 1)]
    }
}

impl Default for UsageSlot {
    fn default() -> Self {
        Self(1)
    }
}

/// How full the arc is, which picks its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UsageLevel {
    /// Below the warning threshold: the provider's slot colour.
    Normal,
    /// From the warning threshold: the warning colour.
    Warn,
    /// From the limit threshold, and above 100 percent: the limit colour.
    Limit,
}

/// Clamps a percentage to 0 to 100; NaN counts as empty.
pub fn clamp_percent(percent: f32) -> f32 {
    if percent.is_nan() {
        0.0
    } else {
        percent.clamp(0.0, 100.0)
    }
}

/// The whole percent a reading shows, with no decimals.
fn whole_percent(percent: f32) -> u32 {
    clamp_percent(percent).round() as u32
}

/// The level of a percentage left: limit at 5 or less, warn at 20 or less (A106).
pub fn usage_level(left: f32) -> UsageLevel {
    let left = clamp_percent(left);
    if left <= LIMIT_LEFT {
        UsageLevel::Limit
    } else if left <= WARN_LEFT {
        UsageLevel::Warn
    } else {
        UsageLevel::Normal
    }
}

/// The arc colour for a level: the slot colour, or the warning or limit colour.
pub fn arc_color(level: UsageLevel, slot: UsageSlot, palette: &Palette) -> Color {
    match level {
        UsageLevel::Normal => slot.color(palette),
        UsageLevel::Warn => palette.usage.ring_warn,
        UsageLevel::Limit => palette.usage.ring_limit,
    }
}

/// The level a reading falls into when it moves to a more severe one, which is announced politely.
pub fn crossed_threshold(previous: Option<f32>, next: f32) -> Option<UsageLevel> {
    let before = previous.map_or(UsageLevel::Normal, usage_level);
    let after = usage_level(next);
    (after > before && after != UsageLevel::Normal).then_some(after)
}

/// The announcement for a threshold the reading just entered (UsageRing.md copy), with what is left now.
pub fn announcement(agent: &str, level: UsageLevel, left: f32) -> Option<String> {
    match level {
        UsageLevel::Normal => None,
        UsageLevel::Warn => Some(format!("{agent} usage: {} percent left", WARN_LEFT as u32)),
        UsageLevel::Limit if clamp_percent(left) <= 0.0 => {
            Some(format!("{agent} usage: limit reached"))
        }
        UsageLevel::Limit => Some(format!("{agent} usage: {} percent left", LIMIT_LEFT as u32)),
    }
}

/// What the ring knows about a provider's usage right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UsageReading {
    /// The percentage left, from 0 to 100 (A106); above 100 it clamps to a full arc. Nothing left draws no arc.
    Percent(f32),
    /// Asked for and not back yet: a short arc turns.
    Loading,
    /// The provider reports no usage: track only.
    NotReported,
    /// Windows came back with token counts and no percentage: track only, with no dot (A106).
    TokensOnly,
    /// The usage cannot be had: track only, and the mark is unavailable.
    Unavailable,
    /// No usable sign-in: track only, and the name says the agent is signed out.
    SignedOut,
    /// The reading failed: the last percentage left keeps its arc while the service keeps it (A103), with a danger dot.
    Failed { last: Option<f32> },
    /// The sign-in is refreshing (A114): the last percentage left keeps its arc in the colour it was read with, with its
    /// warning or limit dot, and no danger dot. Nothing kept draws the track only.
    Refreshing { last: Option<f32> },
    /// The agent is too old to report usage: track only, with no dot. The name says to update the agent (A118).
    UpdateRequired,
    /// The gateway refused the API key the host reads with (A116): track only, with no dot.
    KeyRefused,
}

/// The accessible name and tooltip (UsageRing.md copy), such as "Claude usage 62 percent,
/// resets in 2 days".
pub fn usage_name(
    agent: &str,
    reading: UsageReading,
    resets_in: Option<&str>,
    last_known: Option<&str>,
) -> String {
    match reading {
        UsageReading::Percent(percent) => {
            let mut name = format!("{agent} usage {} percent left", whole_percent(percent));
            if let Some(resets) = resets_in {
                name = format!("{name}, resets in {resets}");
            }
            if let Some(age) = last_known {
                name = format!("{name}, last known {age}");
            }
            name
        }
        UsageReading::Loading => format!("{agent} usage loading"),
        UsageReading::NotReported => "Usage not reported".to_owned(),
        UsageReading::TokensOnly => format!("{agent} usage: limit not reported"),
        UsageReading::Unavailable => "Usage unavailable".to_owned(),
        UsageReading::SignedOut => format!("{agent} signed out"),
        UsageReading::Failed { last: Some(last) } => format!(
            "Usage could not be read, last value {} percent left",
            whole_percent(last)
        ),
        UsageReading::Failed { last: None } => "Usage could not be read".to_owned(),
        UsageReading::Refreshing { last: Some(last) } => format!(
            "{agent} usage {} percent left, refreshing sign-in",
            whole_percent(last)
        ),
        UsageReading::Refreshing { last: None } => format!("{agent} refreshing sign-in"),
        UsageReading::UpdateRequired => format!("{agent} usage: update {agent} to read usage"),
        UsageReading::KeyRefused => format!("{agent} usage: key refused"),
    }
}

/// The name of a Gentle Shell ring, which names the headline model it reads: "Gentle Shell usage, GLM-4.6: 18 percent left,
/// resets December 1" (A116).
pub fn gateway_usage_name(agent: &str, model: &str, percent: f32, reset: Option<&str>) -> String {
    let name = format!(
        "{agent} usage, {model}: {} percent left",
        whole_percent(percent)
    );
    match reset {
        Some(reset) => format!("{name}, {reset}"),
        None => name,
    }
}

/// The name of a tokens-only ring: its counts stand in for the limit, which is not reported (A106).
pub fn tokens_only_name(agent: &str, tokens: &str) -> String {
    format!("{agent} usage: {tokens}, limit not reported")
}

/// The arc of a ring: where it starts and how far it sweeps, in degrees from 12 o'clock, and
/// its colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UsageArc {
    pub start: f32,
    pub sweep: f32,
    pub color: Color,
}

/// The arc a reading draws, if any. A dimmed ring (its host is unreachable) draws its arc in the
/// tertiary text colour. `spin_start` is where the loading arc starts.
pub fn arc_for(
    reading: UsageReading,
    dimmed: bool,
    slot: UsageSlot,
    palette: &Palette,
    spin_start: f32,
) -> Option<UsageArc> {
    match reading {
        UsageReading::Percent(left)
        | UsageReading::Failed { last: Some(left) }
        | UsageReading::Refreshing { last: Some(left) } => percent_arc(left, dimmed, slot, palette),
        UsageReading::Loading => Some(UsageArc {
            start: spin_start,
            sweep: LOADING_SWEEP,
            color: palette.text.tertiary,
        }),
        UsageReading::NotReported
        | UsageReading::TokensOnly
        | UsageReading::Unavailable
        | UsageReading::SignedOut
        | UsageReading::Failed { last: None }
        | UsageReading::Refreshing { last: None }
        | UsageReading::UpdateRequired
        | UsageReading::KeyRefused => None,
    }
}

/// The arc of a percentage left: from 12 o'clock, as long as the percentage, in the colour of its level.
fn percent_arc(left: f32, dimmed: bool, slot: UsageSlot, palette: &Palette) -> Option<UsageArc> {
    let left = clamp_percent(left);
    let sweep = left * DEGREES_PER_PERCENT;
    if sweep <= 0.0 {
        return None;
    }
    let color = if dimmed {
        palette.text.tertiary
    } else {
        arc_color(usage_level(left), slot, palette)
    };
    Some(UsageArc {
        start: 0.0,
        sweep,
        color,
    })
}

/// The dot on the mark's top-right corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerDot {
    /// The usage is past the warning threshold.
    Warn,
    /// The usage is past the limit threshold.
    Limit,
    /// The reading failed.
    Danger,
}

/// The corner dot a reading shows. A dimmed ring shows none, because its value is stale.
pub fn corner_dot(reading: UsageReading, dimmed: bool) -> Option<CornerDot> {
    if dimmed {
        return None;
    }
    match reading {
        UsageReading::Percent(left) | UsageReading::Refreshing { last: Some(left) } => {
            match usage_level(left) {
                UsageLevel::Normal => None,
                UsageLevel::Warn => Some(CornerDot::Warn),
                UsageLevel::Limit => Some(CornerDot::Limit),
            }
        }
        UsageReading::Failed { .. } => Some(CornerDot::Danger),
        UsageReading::Loading
        | UsageReading::NotReported
        | UsageReading::TokensOnly
        | UsageReading::Unavailable
        | UsageReading::SignedOut
        | UsageReading::Refreshing { last: None }
        | UsageReading::UpdateRequired
        | UsageReading::KeyRefused => None,
    }
}

/// Top-left corner of a corner dot, centred on the mark's top-right corner.
fn dot_origin() -> (f32, f32) {
    let mark_offset = (SIZE_USAGE_RING - SIZE_ICON_SM) / 2.0;
    (
        mark_offset + SIZE_ICON_SM - SIZE_INDICATOR_DOT / 2.0,
        mark_offset - SIZE_INDICATOR_DOT / 2.0,
    )
}

/// Paints each ring's track and arc, outer first; each ring's radius is its share of the outer one.
fn paint_ring(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    track: Hsla,
    rings: &[(f32, Option<UsageArc>)],
) {
    let (centre, outer) = ring_in(bounds, BORDER_WIDTH_THICK);
    for &(share, arc) in rings {
        let radius = outer * share;
        stroke_polyline(
            window,
            &arc_points(centre, radius, 0.0, 360.0),
            BORDER_WIDTH_THICK,
            track,
            true,
        );
        if let Some(arc) = arc {
            let points = arc_points(centre, radius, arc.start, arc.sweep);
            let colour = Hsla::from(arc.color);
            stroke_polyline(
                window,
                &points,
                BORDER_WIDTH_THICK,
                colour,
                arc.sweep >= 360.0,
            );
            if arc.sweep < 360.0 {
                for end in [points.first(), points.last()].into_iter().flatten() {
                    round_end(window, *end, colour);
                }
            }
        }
    }
}

/// The rings a usage ring draws, outer first, each with its radius as a share of the outer one: the outer arc, then the
/// inner arc of a double ring, which takes the same colour rule.
fn ring_layers(
    reading: UsageReading,
    dimmed: bool,
    slot: UsageSlot,
    palette: &Palette,
    spin_start: f32,
    inner_left: Option<f32>,
) -> Vec<(f32, Option<UsageArc>)> {
    let mut layers = vec![(1.0, arc_for(reading, dimmed, slot, palette, spin_start))];
    if let Some(left) = inner_left {
        layers.push((INNER_RADIUS_SHARE, percent_arc(left, dimmed, slot, palette)));
    }
    layers
}

/// A dot the width of the stroke, centred on an arc's end, so the arc ends round as the artboard draws them.
fn round_end(window: &mut Window, (x, y): (f32, f32), colour: Hsla) {
    let radius = BORDER_WIDTH_THICK / 2.0;
    let at = Bounds::new(
        point(px(x - radius), px(y - radius)),
        size(px(BORDER_WIDTH_THICK), px(BORDER_WIDTH_THICK)),
    );
    window.paint_quad(fill(at, colour).corner_radii(Corners::all(px(radius))));
}

/// A 32 px ring around a provider's mark, showing one provider's usage. It is a read-only meter; a double ring adds an
/// inner arc for the account's 5-hour window.
#[derive(Debug, IntoElement)]
pub struct UsageRing {
    agent: AgentKind,
    reading: UsageReading,
    slot: UsageSlot,
    inner_left: Option<f32>,
    resets_in: Option<SharedString>,
    host_age: Option<SharedString>,
    tokens: Option<SharedString>,
    headline_model: Option<SharedString>,
    headline_reset: Option<SharedString>,
}

impl UsageRing {
    pub fn new(agent: AgentKind, reading: UsageReading) -> Self {
        Self {
            agent,
            reading,
            slot: UsageSlot::default(),
            inner_left: None,
            resets_in: None,
            host_age: None,
            tokens: None,
            headline_model: None,
            headline_reset: None,
        }
    }

    /// Adds the inner arc: the percentage left of the account's 5-hour window, drawn inside the outer arc.
    pub fn inner(mut self, left: f32) -> Self {
        self.inner_left = Some(left);
        self
    }

    /// Sets the provider slot that picks the arc colour.
    pub fn slot(mut self, slot: UsageSlot) -> Self {
        self.slot = slot;
        self
    }

    /// Sets the reset time shown in the name, such as "2 days".
    pub fn resets_in(mut self, resets_in: impl Into<SharedString>) -> Self {
        self.resets_in = Some(resets_in.into());
        self
    }

    /// Marks the host as unreachable, with the age of the last known value, such as "5 min ago".
    pub fn disconnected(mut self, age: impl Into<SharedString>) -> Self {
        self.host_age = Some(age.into());
        self
    }

    /// Sets the token counts a tokens-only ring names, such as "297k tokens this week".
    pub fn tokens(mut self, tokens: impl Into<SharedString>) -> Self {
        self.tokens = Some(tokens.into());
        self
    }

    /// Sets the headline model a Gentle Shell ring reads, and when its window resets (A116).
    pub fn headline(
        mut self,
        model: impl Into<SharedString>,
        reset: Option<impl Into<SharedString>>,
    ) -> Self {
        self.headline_model = Some(model.into());
        self.headline_reset = reset.map(|reset| reset.into());
        self
    }
}

impl RenderOnce for UsageRing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = cx.theme().palette;
        let dimmed = self.host_age.is_some();
        let loading = matches!(self.reading, UsageReading::Loading);
        if loading {
            window.request_animation_frame();
        }
        let spin_start = if loading { spin_angle_now() } else { 0.0 };
        let rings = ring_layers(
            self.reading,
            dimmed,
            self.slot,
            &palette,
            spin_start,
            self.inner_left,
        );
        let track = Hsla::from(palette.usage.ring_track);
        let name = SharedString::from(
            match (
                self.reading,
                self.tokens.as_deref(),
                self.headline_model.as_deref(),
            ) {
                (UsageReading::TokensOnly, Some(tokens), _) => {
                    tokens_only_name(self.agent.label(), tokens)
                }
                (UsageReading::Percent(percent), _, Some(model)) => gateway_usage_name(
                    self.agent.label(),
                    model,
                    percent,
                    self.headline_reset.as_deref(),
                ),
                _ => usage_name(
                    self.agent.label(),
                    self.reading,
                    self.resets_in.as_deref(),
                    self.host_age.as_deref(),
                ),
            },
        );
        let value = match self.reading {
            UsageReading::Percent(percent) => Some(f64::from(clamp_percent(percent))),
            _ => None,
        };
        let mark_offset = (SIZE_USAGE_RING - SIZE_ICON_SM) / 2.0;
        let mut ring = div()
            .id(SharedString::from(format!(
                "usage-ring-{}",
                self.agent.label()
            )))
            .relative()
            .flex_none()
            .size(px(SIZE_USAGE_RING))
            .role(Role::ProgressIndicator)
            .aria_label(name.clone())
            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
            .tooltip(move |_, cx| cx.new(|_| NameTooltip(name.clone())).into())
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| paint_ring(window, bounds, track, &rings),
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(mark_offset))
                    .left(px(mark_offset))
                    .child(AgentIcon::new(self.agent).size(AgentIconSize::Small)),
            );
        if let Some(value) = value {
            ring = ring
                .aria_numeric_value(value)
                .aria_min_numeric_value(0.0)
                .aria_max_numeric_value(100.0);
        }
        if let Some(dot) = corner_dot(self.reading, dimmed) {
            ring = ring.child(corner_dot_element(dot, &palette));
        }
        ring
    }
}

fn corner_dot_element(dot: CornerDot, palette: &Palette) -> Div {
    let (color, selector) = match dot {
        CornerDot::Warn => (palette.usage.ring_warn, "usage-dot-warn"),
        CornerDot::Limit => (palette.usage.ring_limit, "usage-dot-limit"),
        CornerDot::Danger => (palette.status.danger_solid, "usage-dot-danger"),
    };
    let (left, top) = dot_origin();
    div()
        .debug_selector(move || selector.to_owned())
        .absolute()
        .left(px(left))
        .top(px(top))
        .size(px(SIZE_INDICATOR_DOT))
        .rounded_full()
        .bg(color)
}

/// A window's bar in the usage popover: `size.progress.height`, fully rounded, on the progress track with a 1 px border in
/// `border`, filled from the left to the percentage left (clamped at 100) in `fill`.
pub fn usage_bar(percent: f32, fill: Color, border: Color, palette: &Palette) -> Div {
    div()
        .relative()
        .w_full()
        .h(px(SIZE_PROGRESS_HEIGHT))
        .rounded_full()
        .overflow_hidden()
        .bg(palette.progress.track)
        .border_1()
        .border_color(border)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(relative(clamp_percent(percent) / 100.0))
                .rounded_full()
                .bg(fill),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn percentages_are_clamped_and_nan_counts_as_empty() {
        assert_eq!(clamp_percent(-1.0), 0.0);
        assert_eq!(clamp_percent(150.0), 100.0);
        assert_eq!(clamp_percent(f32::NAN), 0.0);
        assert_eq!(clamp_percent(62.0), 62.0);
    }

    #[test]
    fn the_warning_and_limit_thresholds_are_inclusive_on_what_is_left() {
        assert_eq!(usage_level(100.0), UsageLevel::Normal);
        assert_eq!(usage_level(20.1), UsageLevel::Normal);
        assert_eq!(usage_level(20.0), UsageLevel::Warn);
        assert_eq!(usage_level(5.1), UsageLevel::Warn);
        assert_eq!(usage_level(5.0), UsageLevel::Limit);
        assert_eq!(usage_level(0.0), UsageLevel::Limit);
        assert_eq!(usage_level(150.0), UsageLevel::Normal);
        assert_eq!(usage_level(f32::NAN), UsageLevel::Limit);
    }

    #[test]
    fn slots_run_from_one_to_six() {
        assert_eq!(UsageSlot::new(0), None);
        assert_eq!(UsageSlot::new(7), None);
        for index in 1..=6 {
            assert_eq!(UsageSlot::new(index).map(UsageSlot::index), Some(index));
        }
        assert_eq!(UsageSlot::default().index(), 1);
    }

    #[test]
    fn each_slot_takes_its_provider_colour_and_levels_pick_warn_and_limit() {
        for palette in [Palette::DARK, Palette::LIGHT] {
            let slots = [
                palette.usage.ring_1,
                palette.usage.ring_2,
                palette.usage.ring_3,
                palette.usage.ring_4,
                palette.usage.ring_5,
                palette.usage.ring_6,
            ];
            for (index, expected) in slots.into_iter().enumerate() {
                let slot = UsageSlot::new(index as u8 + 1).expect("slots run from 1 to 6");
                assert_eq!(slot.color(&palette), expected);
            }
            let slot = UsageSlot::new(3).expect("slot 3 exists");
            assert_eq!(
                arc_color(UsageLevel::Normal, slot, &palette),
                palette.usage.ring_3
            );
            assert_eq!(
                arc_color(UsageLevel::Warn, slot, &palette),
                palette.usage.ring_warn
            );
            assert_eq!(
                arc_color(UsageLevel::Limit, slot, &palette),
                palette.usage.ring_limit
            );
        }
    }

    #[test]
    fn a_fall_in_what_is_left_across_a_threshold_is_announced_once() {
        assert_eq!(crossed_threshold(None, 50.0), None);
        assert_eq!(crossed_threshold(Some(30.0), 18.0), Some(UsageLevel::Warn));
        assert_eq!(crossed_threshold(Some(25.0), 20.0), Some(UsageLevel::Warn));
        assert_eq!(crossed_threshold(Some(18.0), 12.0), None);
        assert_eq!(crossed_threshold(Some(12.0), 4.0), Some(UsageLevel::Limit));
        assert_eq!(crossed_threshold(Some(4.0), 12.0), None);
        assert_eq!(
            announcement("Claude", UsageLevel::Warn, 19.0).as_deref(),
            Some("Claude usage: 20 percent left")
        );
        assert_eq!(
            announcement("Claude", UsageLevel::Limit, 3.0).as_deref(),
            Some("Claude usage: 5 percent left")
        );
        assert_eq!(
            announcement("Claude", UsageLevel::Limit, 0.0).as_deref(),
            Some("Claude usage: limit reached")
        );
        assert_eq!(announcement("Claude", UsageLevel::Normal, 50.0), None);
    }

    #[test]
    fn the_name_carries_the_percent_left_and_the_copy_of_each_state() {
        assert_eq!(
            usage_name("Claude", UsageReading::Percent(38.4), Some("2 days"), None),
            "Claude usage 38 percent left, resets in 2 days"
        );
        assert_eq!(
            usage_name(
                "Claude",
                UsageReading::Percent(38.0),
                None,
                Some("5 min ago")
            ),
            "Claude usage 38 percent left, last known 5 min ago"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::Percent(0.0), None, None),
            "Claude usage 0 percent left"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::Percent(150.0), None, None),
            "Claude usage 100 percent left"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::Loading, None, None),
            "Claude usage loading"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::NotReported, None, None),
            "Usage not reported"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::TokensOnly, None, None),
            "Claude usage: limit not reported"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::Unavailable, None, None),
            "Usage unavailable"
        );
        assert_eq!(
            usage_name(
                "Claude",
                UsageReading::Failed { last: Some(38.0) },
                None,
                None
            ),
            "Usage could not be read, last value 38 percent left"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::Failed { last: None }, None, None),
            "Usage could not be read"
        );
    }

    #[test]
    fn the_arc_starts_at_twelve_and_spans_the_percentage_left() {
        let palette = Palette::DARK;
        let slot = UsageSlot::default();
        let half = arc_for(UsageReading::Percent(50.0), false, slot, &palette, 0.0)
            .expect("50 percent left draws an arc");
        assert_eq!(half.start, 0.0);
        assert_close(half.sweep, 180.0);
        let full = arc_for(UsageReading::Percent(150.0), false, slot, &palette, 0.0)
            .expect("over 100 percent clamps to a full arc");
        assert_close(full.sweep, 360.0);
        assert_eq!(full.color, slot.color(&palette));
        assert_eq!(
            arc_for(UsageReading::Percent(0.0), false, slot, &palette, 0.0),
            None
        );
        let kept = arc_for(
            UsageReading::Failed { last: Some(38.0) },
            false,
            slot,
            &palette,
            0.0,
        )
        .expect("a kept value draws its last arc");
        assert_close(kept.sweep, 136.8);
        assert_eq!(kept.color, slot.color(&palette));
    }

    #[test]
    fn a_double_ring_draws_its_inner_arc_inside_the_outer_arc() {
        let palette = Palette::DARK;
        let slot = UsageSlot::default();
        let layers = ring_layers(
            UsageReading::Percent(68.0),
            false,
            slot,
            &palette,
            0.0,
            Some(79.0),
        );
        assert_eq!(layers.len(), 2, "a double ring draws two arcs");
        assert_close(layers[0].0, 1.0);
        assert_close(layers[1].0, 0.75);
        assert_close(layers[0].1.expect("68 percent left").sweep, 244.8);
        assert_close(layers[1].1.expect("79 percent left").sweep, 284.4);
    }

    #[test]
    fn a_single_ring_draws_one_arc_when_there_is_no_inner_window() {
        let palette = Palette::DARK;
        let slot = UsageSlot::default();
        let single = ring_layers(
            UsageReading::Percent(65.0),
            false,
            slot,
            &palette,
            0.0,
            None,
        );
        assert_eq!(single.len(), 1, "one window draws one arc");
        assert_close(single[0].1.expect("65 percent left").sweep, 234.0);
    }

    #[test]
    fn the_inner_arc_takes_the_warn_limit_and_dimmed_colours_of_its_own_reading() {
        let palette = Palette::DARK;
        let slot = UsageSlot::default();
        let inner_colour = |outer: f32, inner: f32, dimmed: bool| {
            ring_layers(
                UsageReading::Percent(outer),
                dimmed,
                slot,
                &palette,
                0.0,
                Some(inner),
            )[1]
            .1
            .expect("an inner reading draws an arc")
            .color
        };
        assert_eq!(inner_colour(90.0, 15.0, false), palette.usage.ring_warn);
        assert_eq!(inner_colour(90.0, 3.0, false), palette.usage.ring_limit);
        assert_eq!(inner_colour(90.0, 50.0, false), slot.color(&palette));
        assert_eq!(inner_colour(90.0, 50.0, true), palette.text.tertiary);
        let empty = ring_layers(
            UsageReading::Percent(68.0),
            false,
            slot,
            &palette,
            0.0,
            Some(0.0),
        );
        assert_eq!(empty[1].1, None, "an empty inner track draws no arc");
    }

    #[test]
    fn a_dimmed_ring_draws_its_arc_in_tertiary_text() {
        let palette = Palette::LIGHT;
        let arc = arc_for(
            UsageReading::Percent(62.0),
            true,
            UsageSlot::default(),
            &palette,
            0.0,
        )
        .expect("dimmed rings still draw their last value");
        assert_eq!(arc.color, palette.text.tertiary);
    }

    #[test]
    fn loading_draws_a_ninety_degree_arc_from_the_spinner_clock() {
        let palette = Palette::DARK;
        let arc = arc_for(
            UsageReading::Loading,
            false,
            UsageSlot::default(),
            &palette,
            200.0,
        )
        .expect("loading draws an arc");
        assert_eq!(arc.start, 200.0);
        assert_close(arc.sweep, 90.0);
        assert_eq!(arc.color, palette.text.tertiary);
    }

    #[test]
    fn states_without_a_value_draw_only_the_track() {
        let palette = Palette::DARK;
        let slot = UsageSlot::default();
        for reading in [
            UsageReading::NotReported,
            UsageReading::Unavailable,
            UsageReading::TokensOnly,
            UsageReading::SignedOut,
            UsageReading::Failed { last: None },
            UsageReading::Refreshing { last: None },
        ] {
            assert_eq!(
                arc_for(reading, false, slot, &palette, 0.0),
                None,
                "{reading:?}"
            );
        }
    }

    #[test]
    fn corner_dots_mark_thresholds_and_failures_but_not_stale_or_token_only_values() {
        assert_eq!(corner_dot(UsageReading::Percent(62.0), false), None);
        assert_eq!(
            corner_dot(UsageReading::Percent(15.0), false),
            Some(CornerDot::Warn)
        );
        assert_eq!(
            corner_dot(UsageReading::Percent(3.0), false),
            Some(CornerDot::Limit)
        );
        assert_eq!(
            corner_dot(UsageReading::Percent(0.0), false),
            Some(CornerDot::Limit)
        );
        assert_eq!(
            corner_dot(UsageReading::Failed { last: None }, false),
            Some(CornerDot::Danger)
        );
        assert_eq!(
            corner_dot(UsageReading::Failed { last: Some(38.0) }, false),
            Some(CornerDot::Danger)
        );
        assert_eq!(corner_dot(UsageReading::TokensOnly, false), None);
        assert_eq!(corner_dot(UsageReading::Percent(3.0), true), None);
    }

    #[test]
    fn the_corner_dot_sits_on_the_mark_corner() {
        let (left, top) = dot_origin();
        assert_close(left, 21.0);
        assert_close(top, 5.0);
    }

    #[test]
    fn a_refreshing_sign_in_names_its_last_value_until_the_value_is_dropped() {
        assert_eq!(
            usage_name(
                "Claude",
                UsageReading::Refreshing { last: Some(38.0) },
                None,
                None
            ),
            "Claude usage 38 percent left, refreshing sign-in"
        );
        assert_eq!(
            usage_name(
                "Claude",
                UsageReading::Refreshing { last: None },
                None,
                None
            ),
            "Claude refreshing sign-in"
        );
    }

    #[test]
    fn a_refreshing_sign_in_keeps_its_last_arc_in_the_colour_it_was_read_with() {
        let palette = Palette::DARK;
        let slot = UsageSlot::default();
        let kept = arc_for(
            UsageReading::Refreshing { last: Some(38.0) },
            false,
            slot,
            &palette,
            0.0,
        )
        .expect("the last value keeps its arc");
        assert_close(kept.sweep, 136.8);
        assert_eq!(kept.color, slot.color(&palette));
        let warn = arc_for(
            UsageReading::Refreshing { last: Some(15.0) },
            false,
            slot,
            &palette,
            0.0,
        )
        .expect("a warning value keeps its arc");
        assert_eq!(warn.color, palette.usage.ring_warn);
        let limit = arc_for(
            UsageReading::Refreshing { last: Some(3.0) },
            false,
            slot,
            &palette,
            0.0,
        )
        .expect("a limit value keeps its arc");
        assert_eq!(limit.color, palette.usage.ring_limit);
        assert_eq!(
            arc_for(
                UsageReading::Refreshing { last: None },
                false,
                slot,
                &palette,
                0.0
            ),
            None
        );
    }

    #[test]
    fn a_refreshing_sign_in_shows_the_dot_of_its_last_value_and_never_a_danger_dot() {
        assert_eq!(
            corner_dot(UsageReading::Refreshing { last: Some(38.0) }, false),
            None
        );
        assert_eq!(
            corner_dot(UsageReading::Refreshing { last: Some(15.0) }, false),
            Some(CornerDot::Warn)
        );
        assert_eq!(
            corner_dot(UsageReading::Refreshing { last: Some(3.0) }, false),
            Some(CornerDot::Limit)
        );
        assert_eq!(
            corner_dot(UsageReading::Refreshing { last: None }, false),
            None
        );
    }

    #[test]
    fn an_agent_that_cannot_report_usage_is_named_for_its_update_and_draws_only_the_track() {
        assert_eq!(
            usage_name("Antigravity", UsageReading::UpdateRequired, None, None),
            "Antigravity usage: update Antigravity to read usage"
        );
        assert_eq!(
            arc_for(
                UsageReading::UpdateRequired,
                false,
                UsageSlot::default(),
                &Palette::DARK,
                0.0
            ),
            None
        );
        assert_eq!(corner_dot(UsageReading::UpdateRequired, false), None);
    }

    #[test]
    fn gateway_ring_name_carries_the_headline_model_and_its_reset() {
        assert_eq!(
            gateway_usage_name("Gentle Shell", "GLM-4.6", 18.0, Some("resets December 1")),
            "Gentle Shell usage, GLM-4.6: 18 percent left, resets December 1"
        );
        assert_eq!(
            gateway_usage_name("Gentle Shell", "GLM-4.6", 0.0, None),
            "Gentle Shell usage, GLM-4.6: 0 percent left"
        );
    }

    #[test]
    fn gateway_key_refused_is_track_only_and_named_for_the_key() {
        assert_eq!(
            usage_name("Gentle Shell", UsageReading::KeyRefused, None, None),
            "Gentle Shell usage: key refused"
        );
        assert_eq!(
            arc_for(
                UsageReading::KeyRefused,
                false,
                UsageSlot::default(),
                &Palette::DARK,
                0.0
            ),
            None
        );
        assert_eq!(corner_dot(UsageReading::KeyRefused, false), None);
    }

    #[test]
    fn a_tokens_only_name_carries_its_counts_and_that_the_limit_is_not_reported() {
        assert_eq!(
            tokens_only_name("Claude", "297k tokens this week"),
            "Claude usage: 297k tokens this week, limit not reported"
        );
        assert_eq!(
            usage_name("Claude", UsageReading::TokensOnly, None, None),
            "Claude usage: limit not reported"
        );
    }
}

#[cfg(test)]
mod a11y_tests {
    use super::*;
    use crate::a11y::probe::{reported, root};
    use gpui::{TestAppContext, accesskit::Role};

    #[gpui::test]
    fn a_usage_ring_is_a_progress_bar_whose_value_is_the_percentage(cx: &mut TestAppContext) {
        let node = root(cx, |window, cx| {
            reported(
                UsageRing::new(AgentKind::Claude, UsageReading::Percent(62.0)).render(window, cx),
            )
        })
        .expect("reported");
        assert_eq!(node.role(), Role::ProgressIndicator);
        assert_eq!(node.numeric_value(), Some(62.0));
        assert_eq!(node.min_numeric_value(), Some(0.0));
        assert_eq!(node.max_numeric_value(), Some(100.0));
        assert!(node.label().is_some_and(|label| label.contains("62")));
    }

    #[gpui::test]
    fn a_ring_that_is_still_loading_reports_no_value(cx: &mut TestAppContext) {
        let node = root(cx, |window, cx| {
            reported(UsageRing::new(AgentKind::Claude, UsageReading::Loading).render(window, cx))
        })
        .expect("reported");
        assert_eq!(node.numeric_value(), None);
    }

    #[gpui::test]
    fn a_tokens_only_ring_is_named_with_its_counts(cx: &mut TestAppContext) {
        let node = root(cx, |window, cx| {
            reported(
                UsageRing::new(AgentKind::Claude, UsageReading::TokensOnly)
                    .tokens("297k tokens this week")
                    .render(window, cx),
            )
        })
        .expect("reported");
        let expected = "Claude usage: 297k tokens this week, limit not reported";
        assert!(node.label().is_some_and(|label| label == expected));
    }
}
