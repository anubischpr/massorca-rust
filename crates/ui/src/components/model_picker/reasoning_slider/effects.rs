//! The reasoning slider's effects: the particles and the shimmer band that rise inside the track at the
//! top level, the rule that decides when a frame is requested, and the bounded move of the thumb and
//! the fill to a new stop. Nothing loops below the top level, and nothing loops while the popover is
//! closed.

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::f32::consts::TAU;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
use std::time::Instant;

use gpui::{Bounds, Pixels, Point, Window, fill, hsla, point, px, size};

use crate::tokens::{
    DURATION_MODERATE, DURATION_SLIDER_MOVE, DURATION_SLIDER_SHIMMER, DURATION_SLOW,
};

/// The shimmer band's peak opacity: 55 percent white at its middle.
const SHIMMER_ALPHA: f32 = 0.55;

thread_local! {
    /// Frames the picker has asked for, counted in tests so they can check that a closed picker asks for none.
    #[cfg(test)]
    pub static FRAME_REQUESTS: Cell<usize> = const { Cell::new(0) };
    /// Whether the frame diagnostic is on, so a top-level paint keeps a record of what it put on the scene.
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    /// The record of the last top-level paint, which the diagnostic takes at the end of its frame.
    static LAST_RECORD: Cell<Option<FrameRecord>> = const { Cell::new(None) };
}

/// How many particles rise inside the fill at the top level.
pub const PARTICLE_COUNT: usize = 46;

/// The height of the shimmer band that climbs the fill, in px.
pub const SHIMMER_BAND: f32 = 46.0;

/// The particles' horizontal span inside the 28 px track, in px.
const PARTICLE_LANE: (f32, f32) = (3.0, 25.0);

/// How far past each end of the track a particle travels, which is more than its largest radius, so a
/// particle is wholly out of view when it wraps.
const PARTICLE_PAD: f32 = 2.5;

/// One particle inside the fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// Its place in the generator, which seeds its column on each later lap.
    pub index: u32,
    /// Its place across the fill, in px from the fill's left edge.
    pub x: f32,
    /// Its starting height as a fraction of the fill's height.
    pub start: f32,
    /// Its radius, in px.
    pub radius: f32,
    /// How fast it rises, in px per second.
    pub rise: f32,
    /// How fast it twinkles, in radians per second.
    pub twinkle: f32,
    /// Where its twinkle starts, in radians.
    pub phase: f32,
}

/// The particles, the same on every build: a fixed-seed generator spreads them over the ranges the
/// spec gives (radius 0.7 to 2 px, rise 4 to 14 px a second, a twinkle cycle of 2.6 to 7.9 s).
pub fn particles() -> Vec<Particle> {
    let mut seed: u32 = 0x9E37_79B9;
    let mut unit = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let (left, right) = PARTICLE_LANE;
    (0..PARTICLE_COUNT)
        .map(|index| Particle {
            index: index as u32,
            x: left + (right - left) * unit(),
            start: unit(),
            radius: 0.7 + 1.3 * unit(),
            rise: 4.0 + 10.0 * unit(),
            twinkle: 0.8 + 1.6 * unit(),
            phase: TAU * unit(),
        })
        .collect()
}

/// Cached particle table so `paint_top` does not re-run the generator on every frame.
static PARTICLES: OnceLock<Vec<Particle>> = OnceLock::new();

fn cached_particles() -> &'static [Particle] {
    PARTICLES.get_or_init(particles).as_slice()
}

/// The lane a particle travels: the track plus `PARTICLE_PAD` past each end, so it wraps only once it is
/// wholly out of view.
fn lane_length(height: f32) -> f64 {
    f64::from(height) + 2.0 * f64::from(PARTICLE_PAD)
}

/// A particle's place on its lane at `elapsed` seconds: how many laps it has run, and how far up the lane
/// it is, in px.
pub fn particle_lap(particle: &Particle, height: f32, elapsed: f64) -> (u64, f64) {
    let lane = lane_length(height);
    let travelled = f64::from(particle.start) * lane + f64::from(particle.rise) * elapsed.max(0.0);
    let laps = (travelled / lane).floor();
    (laps as u64, travelled - laps * lane)
}

/// The column a particle rises in on lap `lap`: its own on the first lap, and a new one on each later lap.
pub fn particle_column(particle: &Particle, lap: u64) -> f32 {
    if lap == 0 {
        return particle.x;
    }
    let (left, right) = PARTICLE_LANE;
    left + (right - left) * lap_unit(particle.index, lap)
}

/// A deterministic value in 0 to 1 for a particle's column on a lap: a 64-bit mix of its index and the lap.
fn lap_unit(index: u32, lap: u64) -> f32 {
    let mut mixed = (u64::from(index) << 32) ^ lap.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mixed ^= mixed >> 31;
    (mixed >> 40) as f32 / (1u64 << 24) as f32
}

/// The particle's opacity: it twinkles between 35 and 100 percent. Reduces `elapsed` modulo one
/// twinkle cycle in `f64` so phase precision never degrades over long process uptimes.
pub fn particle_alpha(particle: &Particle, elapsed: f64) -> f32 {
    let twinkle = f64::from(particle.twinkle);
    let angle = if twinkle > 0.0 {
        let cycle = std::f64::consts::TAU / twinkle;
        (elapsed.rem_euclid(cycle) * twinkle + f64::from(particle.phase))
            .rem_euclid(std::f64::consts::TAU)
    } else {
        f64::from(particle.phase)
    };
    (0.35 + 0.65 * (0.5 + 0.5 * angle.sin())) as f32
}

/// The shimmer's period, `duration.slider-shimmer`, in seconds.
pub fn shimmer_period() -> f64 {
    DURATION_SLIDER_SHIMMER.as_secs_f64()
}

/// The band's bottom edge, in px from the bottom of a fill `fill` px tall. The band starts below the
/// fill and leaves above it once per period. The phase is reduced in f64 before it is scaled, so it stays
/// exact at any process age.
pub fn shimmer_offset(elapsed: f64, fill: f32) -> f32 {
    let progress = (elapsed / shimmer_period()).rem_euclid(1.0);
    let progress = if progress >= 1.0 { 0.0 } else { progress };
    (progress * (f64::from(fill) + f64::from(SHIMMER_BAND)) - f64::from(SHIMMER_BAND)) as f32
}

/// The band under reduced motion: resting at the top of the fill.
pub fn held_shimmer_offset(fill: f32) -> f32 {
    fill - SHIMMER_BAND
}

/// Whether the top effects request frames: only while the popover is open, the top level is selected
/// and motion is not reduced.
pub fn effect_frames(open: bool, top: bool, reduced: bool) -> bool {
    open && top && !reduced
}

/// The bounded move of the thumb and the fill, `duration.slider-move`, in seconds.
pub fn move_seconds() -> f32 {
    DURATION_SLIDER_MOVE.as_secs_f32()
}

/// Whether the move to a new stop is still running `since` seconds after the change. Reduced motion
/// has no move.
pub fn move_running(since: f32, reduced: bool) -> bool {
    !reduced && since < move_seconds()
}

/// How far the move to a new stop has got, from 0 at the old stop to 1 at the new one, eased with
/// `ease.standard`. Reduced motion jumps straight to the new stop.
pub fn move_progress(since: f32, reduced: bool) -> f32 {
    if reduced {
        return 1.0;
    }
    ease_move((since / move_seconds()).clamp(0.0, 1.0))
}

/// The artboard's move curve, `cubic-bezier(.2,.8,.2,1)` on the fill and the thumb, at progress `t` in 0 to 1.
pub fn ease_move(t: f32) -> f32 {
    cubic_bezier(0.2, 0.8, 0.2, 1.0, t)
}

/// CSS `ease`, `cubic-bezier(.25,.1,.25,1)`, which the artboard's halo and sparkle fades use, at progress `t`.
pub fn ease_fade(t: f32) -> f32 {
    cubic_bezier(0.25, 0.1, 0.25, 1.0, t)
}

/// The output of a cubic bezier with control points (`x1`, `y1`) and (`x2`, `y2`) at input `x`.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let curve = |a: f32, b: f32, s: f32| {
        3.0 * (1.0 - s) * (1.0 - s) * s * a + 3.0 * (1.0 - s) * s * s * b + s * s * s
    };
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..24 {
        let mid = (low + high) / 2.0;
        if curve(x1, x2, mid) < x {
            low = mid;
        } else {
            high = mid;
        }
    }
    curve(y1, y2, (low + high) / 2.0)
}

static EPOCH: OnceLock<Instant> = OnceLock::new();

/// A diagnostic that scales the effects clock, so the effect can be watched fast. Unset, or unreadable, it is 1.
pub const SPEED_ENV: &str = "MASSORCA_DEBUG_EFFECT_SPEED";

/// The clock factor a `MASSORCA_DEBUG_EFFECT_SPEED` value sets: 1 when it is unset, unreadable or not
/// finite, and clamped to 0.25 to 8 otherwise.
pub fn speed_from(value: Option<&str>) -> f64 {
    value
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|speed| speed.is_finite())
        .map_or(1.0, |speed| speed.clamp(0.25, 8.0))
}

fn effect_speed() -> f64 {
    static SPEED: OnceLock<f64> = OnceLock::new();
    *SPEED.get_or_init(|| speed_from(std::env::var(SPEED_ENV).ok().as_deref()))
}

/// The effects clock at `seconds` of wall time, under a speed factor.
pub fn scale_clock(seconds: f64, speed: f64) -> f64 {
    seconds * speed
}

/// Unscaled wall-clock seconds in `f64` since the effects first read the clock.
fn wall_clock_seconds() -> f64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// A gap longer than this is a pause (e.g. popover closed or system suspend), so the animation clock
/// re-anchors instead of stepping in vsync ticks.
const CLOCK_PAUSE_SECS: f64 = 0.25;

/// Minimum lag behind wall-clock time (as a fraction of one display refresh interval) before snapping
/// an animation frame to whole vsync ticks. Stays below real `WM_PAINT` wake jitter (~0.63x..1.30x)
/// while letting faster sources (e.g. 120 Hz `DwmFlush` on a 60 Hz secondary display or rapid test
/// frames) track wall time without overshooting into full-tick jumps.
const CLOCK_SNAP_MIN_FRACTION: f64 = 0.60;

/// Proportional gain pulling the vsync-paced clock back toward wall-clock time without amplifying
/// single-frame `WM_PAINT` wake jitter.
const CLOCK_PHASE_GAIN: f64 = 0.08;

/// Maximum per-frame phase correction as a fraction of one display refresh interval.
const CLOCK_PHASE_CLAMP: f64 = 0.04;

/// Vsync-paced animation clock in `f64` seconds. Filters `WM_PAINT` wake jitter around the display
/// refresh interval so frames presented at uniform vblanks advance by uniform steps, ignores
/// mid-vblank non-animation renders so hover/input never speeds up the loop, and applies
/// `MASSORCA_DEBUG_EFFECT_SPEED` only after pacing.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnimationClock {
    last_real: Option<f64>,
    paced: f64,
}

impl AnimationClock {
    /// Forgets the previous sample, e.g. when the popover closes or leaves the top level.
    pub fn reset(&mut self) {
        self.last_real = None;
    }

    /// Advances the unscaled clock using wall-clock timestamp `now_secs` (`f64` seconds), display
    /// refresh interval `refresh_secs` (when known), and whether this render was triggered by an
    /// animation frame callback. Under `reduced` motion, returns `0.0` and resets.
    pub fn advance_at(
        &mut self,
        now_secs: f64,
        refresh_secs: Option<f64>,
        reduced: bool,
        animation_frame: bool,
    ) -> f64 {
        if reduced {
            self.last_real = None;
            self.paced = 0.0;
            return 0.0;
        }
        let Some(prev_real) = self.last_real else {
            self.last_real = Some(now_secs);
            self.paced = now_secs;
            return self.paced;
        };
        let raw_dt = (now_secs - prev_real).max(0.0);
        if raw_dt > CLOCK_PAUSE_SECS {
            self.last_real = Some(now_secs);
            self.paced = self.paced.max(now_secs);
            return self.paced;
        }
        if !animation_frame {
            return self.paced;
        }
        self.last_real = Some(now_secs);

        let Some(period) = refresh_secs.filter(|p| *p > 0.0 && p.is_finite()) else {
            self.paced = self.paced.max(now_secs);
            return self.paced;
        };

        let behind = now_secs - self.paced;
        if behind < CLOCK_SNAP_MIN_FRACTION * period {
            if behind > 0.0 {
                self.paced += behind;
            }
        } else {
            let ticks = (behind / period).round().max(1.0);
            let nominal = ticks * period;
            let residual = behind - nominal;
            let limit = CLOCK_PHASE_CLAMP * period;
            let correction = (residual * CLOCK_PHASE_GAIN).clamp(-limit, limit);
            self.paced += (nominal + correction).max(0.0);
        }
        self.paced
    }

    /// Reads the process clock, paces it against the window's refresh interval, and applies the
    /// diagnostic speed factor.
    pub fn advance(
        &mut self,
        refresh: Option<std::time::Duration>,
        reduced: bool,
        animation_frame: bool,
    ) -> f64 {
        if reduced {
            self.last_real = None;
            self.paced = 0.0;
            return 0.0;
        }
        let paced = self.advance_at(
            wall_clock_seconds(),
            refresh.map(|d| d.as_secs_f64()),
            false,
            animation_frame,
        );
        scale_clock(paced, effect_speed())
    }
}

/// Asks the window for the next frame. The picker re-renders then, and the top effects advance.
pub fn request_frame(window: &mut Window) {
    #[cfg(test)]
    FRAME_REQUESTS.with(|count| count.set(count.get() + 1));
    window.request_animation_frame();
}

/// The halo's peak alpha at the bar's edge: the artboard's radial gradient is 30 percent strong there, and
/// the halo sits at 55 percent opacity.
pub const HALO_PEAK: f32 = 0.165;

/// The halo's rings: one per px it reaches past the bar.
pub const HALO_RINGS: usize = 6;

/// The halo's rings as (px past the bar, alpha). Stacked, they fall from `peak` at the bar's edge to
/// nothing `HALO_RINGS` px out, as the artboard's radial gradient does.
pub fn halo_rings(peak: f32) -> [(f32, f32); HALO_RINGS] {
    let target = |distance: f32| peak * (1.0 - distance / HALO_RINGS as f32).max(0.0);
    let mut rings = [(0.0, 0.0); HALO_RINGS];
    let mut clear_outside = 1.0;
    for index in (0..HALO_RINGS).rev() {
        let clear_inside = 1.0 - target(index as f32 + 0.5);
        rings[index] = (index as f32 + 1.0, 1.0 - clear_inside / clear_outside);
        clear_outside = clear_inside;
    }
    rings
}

/// How far an effect that began `since` seconds ago has faded in over `seconds`. Reduced motion shows
/// it at once.
pub fn fade_progress(since: f32, seconds: f32, reduced: bool) -> f32 {
    if reduced {
        return 1.0;
    }
    ease_fade((since / seconds).clamp(0.0, 1.0))
}

/// The top effects' fade-in, `duration.moderate`, in seconds.
pub fn effects_fade_seconds() -> f32 {
    DURATION_MODERATE.as_secs_f32()
}

/// The halo's fade-in, `duration.slow`, in seconds.
pub fn halo_fade_seconds() -> f32 {
    DURATION_SLOW.as_secs_f32()
}

/// A track's outline: a rectangle whose two ends are half circles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pill {
    pub width: f32,
    pub height: f32,
}

impl Pill {
    /// The radius of the two ends, half the width.
    pub fn radius(&self) -> f32 {
        self.width.min(self.height) / 2.0
    }

    /// The outline's left and right edges in the row `y` px down from its top.
    pub fn span_at(&self, y: f32) -> (f32, f32) {
        let radius = self.radius();
        let depth = if y < radius {
            radius - y
        } else if y > self.height - radius {
            y - (self.height - radius)
        } else {
            return (0.0, self.width);
        };
        let half = (radius * radius - depth * depth).max(0.0).sqrt();
        (self.width / 2.0 - half, self.width / 2.0 + half)
    }

    /// The signed distance in px from (`x`, `y`) to the outline: positive inside, negative outside.
    pub fn inside_distance(&self, x: f32, y: f32) -> f32 {
        let radius = self.radius();
        if y < radius {
            radius - (x - self.width / 2.0).hypot(y - radius)
        } else if y > self.height - radius {
            radius - (x - self.width / 2.0).hypot(y - (self.height - radius))
        } else {
            x.min(self.width - x)
        }
    }
}

/// The band's top edge in px from the top of the track at `elapsed` seconds, or where it rests under reduced
/// motion.
pub fn band_top(pill: Pill, elapsed: f64, reduced: bool) -> f32 {
    let bottom = if reduced {
        held_shimmer_offset(pill.height)
    } else {
        shimmer_offset(elapsed, pill.height)
    };
    pill.height - bottom - SHIMMER_BAND
}

/// The band's marks at `scale` device px per px, one device-pixel row at a time. Its alpha follows the band's
/// continuous place, so the band glides in alpha rather than hopping by rows. A row's edge pixels carry the
/// share of the pixel the rounded outline covers, so the ends are antialiased along the curve.
pub fn shimmer_marks(pill: Pill, elapsed: f64, reduced: bool, scale: f32) -> Vec<Mark> {
    let top = band_top(pill, elapsed, reduced);
    let first = (top.max(0.0) * scale).floor() as i32;
    let last = ((top + SHIMMER_BAND).min(pill.height) * scale).ceil() as i32;
    let mut marks = Vec::new();
    for row in first..last {
        let centre = (row as f32 + 0.5) / scale;
        let alpha = band_alpha(centre, top);
        if alpha <= 0.0 {
            continue;
        }
        let (left, right) = pill.span_at(centre);
        push_row_marks(&mut marks, row, left * scale, right * scale, alpha);
    }
    marks
}

/// One device-pixel row's marks between `left` and `right` device px: the edge pixels carry their coverage,
/// and the pixels between them are one full run.
fn push_row_marks(marks: &mut Vec<Mark>, row: i32, left: f32, right: f32, alpha: f32) {
    let start = left.floor() as i32;
    let end = right.ceil() as i32;
    if end <= start {
        return;
    }
    let cover = |pixel: i32| ((pixel + 1) as f32).min(right) - (pixel as f32).max(left);
    let mut push = |x: i32, width: i32, share: f32| {
        if width > 0 && share > 0.0 {
            marks.push(Mark {
                x,
                y: row,
                width,
                alpha: alpha * share.min(1.0),
            });
        }
    };
    push(start, 1, cover(start));
    if end - start > 1 {
        push(start + 1, end - start - 2, 1.0);
        push(end - 1, 1, cover(end - 1));
    }
}

/// The band's alpha at `y`: nothing at its top and bottom edges, `SHIMMER_ALPHA` at its middle.
fn band_alpha(y: f32, band_top: f32) -> f32 {
    let t = (y - band_top) / (SHIMMER_BAND / 2.0);
    if (0.0..=2.0).contains(&t) {
        SHIMMER_ALPHA * (1.0 - (t - 1.0).abs())
    } else {
        0.0
    }
}

/// A particle's centre in px from the track's top-left corner at `elapsed`. The centre is not pulled inside
/// the rounded ends: the disc is clipped there, as the artboard clips it, so its motion never stops at an end.
pub fn particle_centre(pill: Pill, particle: &Particle, elapsed: f64) -> (f32, f32) {
    let (lap, up) = particle_lap(particle, pill.height, elapsed);
    let y = f64::from(pill.height) + f64::from(PARTICLE_PAD) - up;
    (particle_column(particle, lap), y as f32)
}

/// One device pixel of paint: its whole-pixel place in the track, its width in device pixels and the alpha
/// that reaches the scene. Moving elements are painted as these marks, so the rounding of quads to whole
/// device pixels has nothing left to move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub alpha: f32,
}

/// Appends the device-pixel marks of a disc of radius `radius` centred at `(x, y)` px, with `alpha`,
/// clipped to the rounded outline.
fn push_disc_marks(
    marks: &mut Vec<Mark>,
    pill: Pill,
    (x, y): (f32, f32),
    radius: f32,
    alpha: f32,
    scale: f32,
) {
    let (cx, cy, r) = (x * scale, y * scale, radius * scale);
    let x0 = (cx - r - 1.0).floor() as i32;
    let x1 = (cx + r + 1.0).ceil() as i32;
    let y0 = (cy - r - 1.0).floor() as i32;
    let y1 = (cy + r + 1.0).ceil() as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let (sx, sy) = (px as f32 + 0.5, py as f32 + 0.5);
            let disc = (r + 0.5 - (sx - cx).hypot(sy - cy)).clamp(0.0, 1.0);
            let outline =
                (pill.inside_distance(sx / scale, sy / scale) * scale + 0.5).clamp(0.0, 1.0);
            let coverage = alpha * disc * outline;
            if coverage > 0.0 {
                marks.push(Mark {
                    x: px,
                    y: py,
                    width: 1,
                    alpha: coverage,
                });
            }
        }
    }
}

/// The device-pixel marks of a disc of radius `radius` centred at `centre` px, with `alpha`, clipped to the
/// rounded outline. Each device pixel carries its coverage of the disc and of the outline, so the disc's
/// sub-pixel place survives the rounding.
#[cfg(test)]
pub fn disc_marks(
    pill: Pill,
    (x, y): (f32, f32),
    radius: f32,
    alpha: f32,
    scale: f32,
) -> Vec<Mark> {
    let mut marks = Vec::new();
    push_disc_marks(&mut marks, pill, (x, y), radius, alpha, scale);
    marks
}

/// Appends one particle's marks at `elapsed`, or nothing while it is wholly out of view.
fn push_particle_marks(
    marks: &mut Vec<Mark>,
    pill: Pill,
    particle: &Particle,
    elapsed: f64,
    scale: f32,
) {
    let (x, y) = particle_centre(pill, particle, elapsed);
    if y + particle.radius <= 0.0 || y - particle.radius >= pill.height {
        return;
    }
    let alpha = particle_alpha(particle, elapsed);
    push_disc_marks(marks, pill, (x, y), particle.radius, alpha, scale);
}

/// One particle's marks at `elapsed`, or none while it is wholly out of view.
#[cfg(test)]
pub fn particle_marks(pill: Pill, particle: &Particle, elapsed: f64, scale: f32) -> Vec<Mark> {
    let mut marks = Vec::new();
    push_particle_marks(&mut marks, pill, particle, elapsed, scale);
    marks
}

/// A mark's bounds in px from the track's origin.
pub fn mark_bounds(origin: Point<Pixels>, mark: Mark, scale: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(
            origin.x + px(mark.x as f32 / scale),
            origin.y + px(mark.y as f32 / scale),
        ),
        size(px(mark.width as f32 / scale), px(1.0 / scale)),
    )
}

/// Turns the frame diagnostic's record of the top effect on or off. A picker sets it when it is created.
pub fn set_frame_recording(on: bool) {
    RECORDING.with(|cell| cell.set(on));
}

/// Whether the frame diagnostic is recording the top effect's paints.
pub fn recording() -> bool {
    RECORDING.with(Cell::get)
}

/// What a top-level paint put on the scene, for the frame diagnostic: a hash of its quads at device-pixel precision
/// and 8-bit alpha, and where the band's top edge was, in device px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRecord {
    pub key: u64,
    pub band_top_px: f32,
}

/// The record the last top-level paint left, which the frame diagnostic takes once per frame.
pub fn take_frame_record() -> Option<FrameRecord> {
    LAST_RECORD.with(Cell::take)
}

/// Hashes the quads a top-level paint emits. It hashes only while the diagnostic records, so an ordinary frame
/// does no work for it.
#[derive(Debug)]
pub struct PaintKey(Option<DefaultHasher>);

impl PaintKey {
    /// A key that hashes when `hashing` is set.
    pub fn new(hashing: bool) -> Self {
        Self(hashing.then(DefaultHasher::new))
    }

    /// Notes a quad by its device-pixel edges (left, top, right, bottom) and its alpha.
    pub fn quad(&mut self, edges: [i32; 4], alpha: f32) {
        if let Some(hasher) = &mut self.0 {
            edges.hash(hasher);
            alpha_bits(alpha).hash(hasher);
        }
    }

    /// Notes a quad by its bounds, rounded to whole device pixels as the scene rounds them.
    pub fn bounds(&mut self, at: Bounds<Pixels>, alpha: f32, scale: f32) {
        let edge = |value: Pixels| (f32::from(value) * scale).round() as i32;
        let edges = [
            edge(at.left()),
            edge(at.top()),
            edge(at.right()),
            edge(at.bottom()),
        ];
        self.quad(edges, alpha);
    }

    /// Notes a band or particle mark, with the top effect's fade.
    fn mark(&mut self, mark: Mark, fade: f32) {
        let edges = [mark.x, mark.y, mark.x + mark.width, mark.y + 1];
        self.quad(edges, mark.alpha * fade);
    }

    /// Leaves the paint's record for the frame diagnostic, when it is recording. `band_top_px` is the band's top
    /// edge in device px.
    pub fn finish(self, band_top_px: f32) {
        if let Some(hasher) = self.0 {
            let key = hasher.finish();
            LAST_RECORD.with(|cell| cell.set(Some(FrameRecord { key, band_top_px })));
        }
    }
}

/// An alpha at the 8-bit precision a colour channel carries.
fn alpha_bits(alpha: f32) -> u8 {
    (alpha.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Paints the top level's shimmer band and particles inside the rounded track `track`. Every row and
/// particle stays inside the outline, so no square corner shows at any frame. Under reduced motion the
/// clock is frozen at 0 and the band rests at the top of the track, so the frame holds still. `key` already
/// holds the halo's quads, and leaves the frame's record behind.
pub fn paint_top(
    track: Bounds<Pixels>,
    elapsed: f64,
    reduced: bool,
    fade: f32,
    mut key: PaintKey,
    window: &mut Window,
) {
    let pill = Pill {
        width: f32::from(track.size.width),
        height: f32::from(track.size.height),
    };
    let origin = track.origin;
    let scale = window.scale_factor();
    let marks = top_marks(pill, elapsed, reduced, scale);
    for mark in &marks {
        key.mark(*mark, fade);
    }
    key.finish(band_top(pill, elapsed, reduced) * scale);
    for mark in marks {
        let at = mark_bounds(origin, mark, scale);
        window.paint_quad(fill(at, hsla(0.0, 0.0, 1.0, mark.alpha * fade)));
    }
}

/// The band's marks followed by the particles', in the order they paint.
fn top_marks(pill: Pill, elapsed: f64, reduced: bool, scale: f32) -> Vec<Mark> {
    let mut marks = shimmer_marks(pill, elapsed, reduced, scale);
    marks.reserve(PARTICLE_COUNT * 16);
    for particle in cached_particles() {
        push_particle_marks(&mut marks, pill, particle, elapsed, scale);
    }
    marks
}

/// Records the top level's paint at `elapsed` without a window, for the diagnostic's tests.
#[cfg(test)]
pub fn record_top(pill: Pill, elapsed: f64, reduced: bool, fade: f32, scale: f32) {
    let mut key = PaintKey::new(true);
    for mark in top_marks(pill, elapsed, reduced, scale) {
        key.mark(mark, fade);
    }
    key.finish(band_top(pill, elapsed, reduced) * scale);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The track's outline as the picker lays it out in its tests: 28 px wide and 196 px tall.
    fn outline() -> Pill {
        Pill {
            width: 28.0,
            height: 196.0,
        }
    }

    #[test]
    fn the_track_ends_are_half_circles_as_wide_as_the_track() {
        let pill = outline();
        assert_eq!(pill.radius(), 14.0);
        assert_eq!(pill.span_at(110.0), (0.0, 28.0), "the sides run full width");
        let (left, right) = pill.span_at(0.5);
        assert!(
            left > 0.0 && right < 28.0,
            "the top row sits inside the rounded end"
        );
    }

    /// Whether a mark's two end pixels lie inside the outline, to half a device pixel.
    fn mark_inside(pill: Pill, mark: Mark, scale: f32) -> bool {
        let y = (mark.y as f32 + 0.5) / scale;
        [mark.x as f32 + 0.5, (mark.x + mark.width) as f32 - 0.5]
            .into_iter()
            .all(|x| pill.inside_distance(x / scale, y) >= -0.5 / scale)
    }

    #[test]
    fn no_band_mark_in_a_rounded_end_paints_outside_the_track() {
        let pill = outline();
        for scale in [1.0, 1.25, 1.5] {
            for elapsed in [0.0, 0.4, 0.8, 1.2, 1.4316, 1.5999] {
                for mark in shimmer_marks(pill, elapsed, false, scale) {
                    assert!(
                        mark_inside(pill, mark, scale),
                        "{mark:?} paints past the rounded end at {scale}x"
                    );
                }
            }
        }
    }

    #[test]
    fn the_held_frame_paints_no_square_corner() {
        let marks = shimmer_marks(outline(), 0.0, true, 1.0);
        assert!(!marks.is_empty(), "the band rests at the top of the track");
        for mark in marks {
            assert!(mark_inside(outline(), mark, 1.0), "{mark:?} is square");
        }
    }

    #[test]
    fn the_band_crossing_the_top_end_is_antialiased_along_the_curve() {
        let marks = shimmer_marks(outline(), 1.4316, false, 1.0);
        assert!(
            marks.iter().any(|mark| mark.y < 14),
            "the band reaches the rounded top"
        );
        let partial = marks.iter().any(|mark| {
            marks
                .iter()
                .any(|other| other.y == mark.y && other.alpha > mark.alpha + 1e-3)
        });
        assert!(partial, "a row's edge pixels carry partial coverage");
        for mark in marks.iter().filter(|mark| mark.y < 14) {
            assert!(mark_inside(outline(), *mark, 1.0), "{mark:?}");
        }
    }

    #[test]
    fn the_band_moves_the_same_distance_every_frame_at_60_fps() {
        let pill = outline();
        let per_frame = (pill.height + SHIMMER_BAND) / shimmer_period() as f32 / 60.0;
        for scale in [1.0, 1.25, 1.5] {
            for frame in 0..240 {
                let before = band_top(pill, frame as f64 / 60.0, false);
                let after = band_top(pill, (frame + 1) as f64 / 60.0, false);
                let step = before - after;
                if step >= 0.0 {
                    assert!(
                        (step - per_frame).abs() < 1e-3,
                        "frame {frame} moves {} device px at {scale}x, expected {}",
                        step * scale,
                        per_frame * scale
                    );
                }
            }
        }
    }

    #[test]
    fn a_particle_rises_at_its_speed_without_stopping_at_the_ends() {
        let pill = outline();
        for particle in particles() {
            let lap_seconds = lane_length(pill.height) / f64::from(particle.rise);
            let mut previous: Option<(u64, f32)> = None;
            for frame in 0..(lap_seconds * 60.0) as usize {
                let elapsed = frame as f64 / 60.0;
                let (lap, _) = particle_lap(&particle, pill.height, elapsed);
                let (_, y) = particle_centre(pill, &particle, elapsed);
                if let Some((previous_lap, before)) = previous
                    && previous_lap == lap
                {
                    let step = before - y;
                    let expected = particle.rise / 60.0;
                    assert!(
                        (step - expected).abs() < 1e-3,
                        "a frame moves {step} px, expected {expected} px"
                    );
                }
                previous = Some((lap, y));
            }
        }
    }

    #[test]
    fn a_particle_is_out_of_view_when_it_wraps() {
        let pill = outline();
        for particle in particles() {
            let wrap = lane_length(pill.height) * (1.0 - f64::from(particle.start))
                / f64::from(particle.rise);
            let (_, above) = particle_centre(pill, &particle, wrap - 1e-6);
            let (_, below) = particle_centre(pill, &particle, wrap + 1e-6);
            assert!(
                above + particle.radius <= 0.0,
                "it leaves the top wholly out of view"
            );
            assert!(
                below - particle.radius >= pill.height,
                "it re-enters from below wholly out of view"
            );
        }
    }

    #[test]
    fn a_particle_moves_at_sub_pixel_precision_after_device_rounding() {
        let pill = outline();
        for scale in [1.0, 1.25, 1.5] {
            for particle in particles() {
                let mut previous: Option<(u64, f32)> = None;
                let expected = particle.rise * scale / 60.0;
                let mut run = Vec::new();
                let mut samples: Vec<(u64, f32)> = Vec::new();
                for frame in 0..600 {
                    let elapsed = 86_400.0 + frame as f64 / 60.0;
                    let (lap, _) = particle_lap(&particle, pill.height, elapsed);
                    let (_, y) = particle_centre(pill, &particle, elapsed);
                    let marks = particle_marks(pill, &particle, elapsed, scale);
                    let total: f32 = marks.iter().map(|mark| mark.alpha).sum();
                    if total <= 0.0 || !(30.0..190.0).contains(&y) {
                        previous = None;
                        samples.clear();
                        continue;
                    }
                    let centroid = marks
                        .iter()
                        .map(|mark| (mark.y as f32 + 0.5) * mark.alpha)
                        .sum::<f32>()
                        / total;
                    if let Some((previous_lap, before)) = previous
                        && previous_lap == lap
                    {
                        let step = (centroid - before).abs();
                        assert!(
                            (step - expected).abs() <= 0.25,
                            "at {scale}x a frame moves {step} device px, expected {expected}: no whole-pixel hop"
                        );
                        run.push(step);
                    }
                    previous = Some((lap, centroid));
                    samples.push((lap, centroid));
                    if samples.len() > 6 {
                        let (old_lap, old) = samples[samples.len() - 7];
                        let (new_lap, new) = samples[samples.len() - 1];
                        if old_lap == new_lap {
                            assert!(
                                (new - old).abs() >= 3.0 * expected,
                                "at {scale}x six frames move {} device px, expected {}",
                                (new - old).abs(),
                                6.0 * expected
                            );
                        }
                    }
                }
                if run.len() >= 30 {
                    let mean = run.iter().sum::<f32>() / run.len() as f32;
                    assert!(
                        (mean - expected).abs() <= 0.03,
                        "at {scale}x the mean step is {mean} device px, expected {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_rounded_ends_fade_a_disc_instead_of_stopping_it() {
        let pill = outline();
        let mut last = f32::MAX;
        for step in 0..60 {
            let y = 12.0 - step as f32 * 0.25;
            let marks = disc_marks(pill, (14.0, y), 1.0, 1.0, 1.0);
            let total: f32 = marks.iter().map(|mark| mark.alpha).sum();
            assert!(
                total <= last + 0.3,
                "the disc only fades as it leaves: {total} after {last} at {y} px"
            );
            last = total;
        }
        assert!(last <= 1e-3, "it is gone above the track");
    }

    #[test]
    fn the_outline_distance_is_positive_inside_and_negative_outside() {
        let pill = outline();
        assert_eq!(pill.inside_distance(14.0, 14.0), 14.0, "the cap's centre");
        assert!(pill.inside_distance(-1.0, 110.0) < 0.0, "left of the track");
        assert!(pill.inside_distance(14.0, -1.0) < 0.0, "above the track");
        assert_eq!(pill.inside_distance(0.0, 110.0), 0.0, "on the side edge");
    }

    #[test]
    fn the_top_level_has_46_particles_in_the_spec_ranges() {
        let particles = particles();
        assert_eq!(particles.len(), PARTICLE_COUNT);
        for particle in &particles {
            assert!(
                (0.7..=2.0).contains(&particle.radius),
                "radius {}",
                particle.radius
            );
            assert!(
                (4.0..=14.0).contains(&particle.rise),
                "rise {}",
                particle.rise
            );
            let cycle = TAU / particle.twinkle;
            assert!((2.6..=7.9).contains(&cycle), "cycle {cycle}");
            assert!((3.0..=25.0).contains(&particle.x), "x {}", particle.x);
        }
    }

    #[test]
    fn the_particles_are_the_same_on_every_build() {
        assert_eq!(particles(), particles());
    }

    #[test]
    fn a_particle_twinkles_between_35_and_100_percent() {
        let particle = Particle {
            index: 0,
            x: 10.0,
            start: 0.0,
            radius: 1.0,
            rise: 4.0,
            twinkle: 1.0,
            phase: 0.0,
        };
        let alphas: Vec<f32> = (0..200)
            .map(|step| particle_alpha(&particle, step as f64 * 0.05))
            .collect();
        let low = alphas.iter().copied().fold(f32::MAX, f32::min);
        let high = alphas.iter().copied().fold(f32::MIN, f32::max);
        assert!((low - 0.35).abs() < 0.01, "low {low}");
        assert!((high - 1.0).abs() < 0.01, "high {high}");
    }

    #[test]
    fn the_shimmer_band_climbs_the_fill_once_per_period() {
        assert_eq!(shimmer_period(), 1.6);
        assert_eq!(
            shimmer_offset(0.0, 200.0),
            -SHIMMER_BAND,
            "it starts below the fill"
        );
        assert_eq!(
            shimmer_offset(1.6, 200.0),
            -SHIMMER_BAND,
            "one period later it starts again"
        );
        assert!(
            (shimmer_offset(0.8, 200.0) - 77.0).abs() < 0.01,
            "halfway up the fill"
        );
        assert!(
            shimmer_offset(1.5, 200.0) > 200.0 - SHIMMER_BAND,
            "it nearly leaves the top"
        );
    }

    #[test]
    fn a_held_shimmer_rests_at_the_top_of_the_fill() {
        assert_eq!(
            held_shimmer_offset(200.0),
            154.0,
            "its top edge is the fill's top edge"
        );
    }

    #[test]
    fn frames_are_requested_only_while_open_on_the_top_level_and_not_reduced() {
        assert!(effect_frames(true, true, false));
        assert!(!effect_frames(false, true, false), "closed: no frames");
        assert!(
            !effect_frames(true, false, false),
            "below the top: no frames"
        );
        assert!(
            !effect_frames(true, true, true),
            "reduced motion holds still"
        );
    }

    #[test]
    fn the_move_is_bounded_to_its_220_ms_token() {
        assert!((move_seconds() - 0.22).abs() < 1e-6);
        assert!(move_running(0.1, false));
        assert!(!move_running(0.22, false), "the move ends with its token");
        assert!(!move_running(0.0, true), "reduced motion has no move");
    }

    #[test]
    fn the_move_eases_out_from_the_old_stop_to_the_new_one() {
        assert_eq!(move_progress(0.0, false), 0.0);
        assert!((move_progress(move_seconds(), false) - 1.0).abs() < 1e-3);
        assert!(
            move_progress(move_seconds() / 2.0, false) > 0.5,
            "ease.standard starts fast"
        );
        assert_eq!(
            move_progress(0.0, true),
            1.0,
            "reduced motion jumps to the new stop"
        );
    }

    #[test]
    fn the_effects_fade_in_over_200_ms_and_the_halo_over_300_ms() {
        assert!((effects_fade_seconds() - 0.2).abs() < 1e-6);
        assert!((halo_fade_seconds() - 0.3).abs() < 1e-6);
        assert_eq!(fade_progress(0.0, effects_fade_seconds(), false), 0.0);
        assert!(
            fade_progress(0.1, effects_fade_seconds(), false) > 0.5,
            "the CSS ease starts fast"
        );
        assert!(
            fade_progress(0.15, halo_fade_seconds(), false) > 0.5,
            "the CSS ease starts fast"
        );
        assert_eq!(
            fade_progress(1.0, halo_fade_seconds(), false),
            1.0,
            "it stays shown once faded in"
        );
    }

    #[test]
    fn reduced_motion_shows_the_top_effects_at_once() {
        assert_eq!(fade_progress(0.0, effects_fade_seconds(), true), 1.0);
        assert_eq!(fade_progress(0.0, halo_fade_seconds(), true), 1.0);
    }

    #[test]
    fn the_clock_factor_is_one_unless_the_diagnostic_sets_it() {
        assert_eq!(speed_from(None), 1.0, "unset");
        assert_eq!(speed_from(Some("2")), 2.0);
        assert_eq!(speed_from(Some(" 0.5 ")), 0.5, "spaces are trimmed");
        assert_eq!(speed_from(Some("0.1")), 0.25, "clamped below");
        assert_eq!(speed_from(Some("100")), 8.0, "clamped above");
        assert_eq!(speed_from(Some("fast")), 1.0, "unreadable");
        assert_eq!(speed_from(Some("NaN")), 1.0, "not finite");
        assert_eq!(scale_clock(12.5, 1.0), 12.5, "unset changes nothing");
        assert_eq!(scale_clock(12.5, 2.0), 25.0, "the effect's clock scales");
    }

    #[test]
    fn the_phase_stays_exact_at_one_hour_and_one_day() {
        for offset in [0.0, 0.1, 0.5, 1.2] {
            let base = shimmer_offset(offset, 220.0);
            for age in [3600.0, 86400.0] {
                assert!(
                    (shimmer_offset(age + offset, 220.0) - base).abs() < 1e-4,
                    "the band at {age} s + {offset} s is where it is at {offset} s"
                );
            }
        }
        for particle in &particles() {
            for age in [0.0, 3600.0, 86400.0] {
                let (lap, _) = particle_lap(particle, 220.0, age);
                let (later_lap, _) = particle_lap(particle, 220.0, age + 1.0 / 60.0);
                if lap == later_lap {
                    let (_, before) = particle_centre(outline(), particle, age);
                    let (_, after) = particle_centre(outline(), particle, age + 1.0 / 60.0);
                    let step = before - after;
                    let expected = particle.rise / 60.0;
                    assert!(
                        (step - expected).abs() < 1e-3,
                        "a frame moves {step} px at {age} s, expected {expected} px"
                    );
                }
            }
        }
    }

    #[test]
    fn the_halo_rings_stack_into_the_radial_falloff_from_the_bar_to_nothing() {
        let rings = halo_rings(HALO_PEAK);
        for band in 0..HALO_RINGS {
            let stacked = 1.0
                - rings[band..]
                    .iter()
                    .map(|(_, alpha)| 1.0 - alpha)
                    .product::<f32>();
            let falloff = HALO_PEAK * (1.0 - (band as f32 + 0.5) / HALO_RINGS as f32);
            assert!(
                (stacked - falloff).abs() < 1e-5,
                "{band} px out: stacked {stacked} against the falloff {falloff}"
            );
        }
        assert_eq!(
            rings[HALO_RINGS - 1].0,
            HALO_RINGS as f32,
            "the outermost ring reaches 6 px out"
        );
        assert!(rings.iter().all(|(_, alpha)| (0.0..=1.0).contains(alpha)));
    }

    #[test]
    fn the_record_is_the_same_for_the_same_frame_and_new_for_the_next() {
        let pill = outline();
        record_top(pill, 5.0, false, 1.0, 1.0);
        let first = take_frame_record();
        assert!(first.is_some(), "a top-level paint records itself");
        record_top(pill, 5.0, false, 1.0, 1.0);
        assert_eq!(
            take_frame_record(),
            first,
            "the same frame records the same key"
        );
        record_top(pill, 5.0 + 1.0 / 60.0, false, 1.0, 1.0);
        assert_ne!(
            take_frame_record(),
            first,
            "the next frame records a new key"
        );
    }

    #[test]
    fn a_paint_keeps_no_record_unless_the_diagnostic_records() {
        PaintKey::new(false).finish(1.0);
        assert_eq!(take_frame_record(), None);
    }

    #[test]
    fn animation_clock_bounds_frame_steps_under_60_fps_wake_jitter() {
        let period = 1.0_f64 / 60.0;
        let fill = 196.0_f32;
        let travel = fill + SHIMMER_BAND;
        let nominal_shimmer_step = (f64::from(travel) / shimmer_period() * period) as f32;
        let mut clock = AnimationClock::default();

        // Measured active-window WM_PAINT wake jitter (10.5..21.6 ms around 16.67 ms),
        // including starting on a late wake (6.0 ms) followed by an early wake (0.0 ms).
        let jitter_ms = [6.0, 0.0, 4.8, 0.2, 5.1, 0.4, 3.6, 0.1, 4.9, 1.2, 0.3];
        let mut times = Vec::with_capacity(240);
        for frame in 0..240usize {
            let wall = frame as f64 * period + jitter_ms[frame % jitter_ms.len()] / 1000.0;
            times.push(clock.advance_at(wall, Some(period), false, true));
        }

        let mut min_dt = f64::INFINITY;
        let mut max_dt = 0.0_f64;
        for pair in times.windows(2) {
            let dt = pair[1] - pair[0];
            assert!(dt > 0.0, "clock must advance strictly monotonically: {dt}");
            min_dt = min_dt.min(dt);
            max_dt = max_dt.max(dt);
        }
        assert!(
            min_dt >= period * (1.0 - CLOCK_PHASE_CLAMP - 1e-6)
                && max_dt <= period * (1.0 + CLOCK_PHASE_CLAMP + 1e-6),
            "paced step [{:.3}, {:.3}] ms escaped the +/-4% band around {:.3} ms",
            min_dt * 1000.0,
            max_dt * 1000.0,
            period * 1000.0
        );

        // Shimmer step per frame stays tightly bounded around the nominal 60 fps step.
        for pair in times.windows(2) {
            let mut step = shimmer_offset(pair[1], fill) - shimmer_offset(pair[0], fill);
            if step < -travel / 2.0 {
                step += travel;
            }
            assert!(
                step > 0.0
                    && step >= nominal_shimmer_step * 0.95
                    && step <= nominal_shimmer_step * 1.05,
                "shimmer step {step:.4} px drifted from nominal {nominal_shimmer_step:.4} px"
            );
        }

        // Every particle's displacement per frame stays tightly bounded and positive.
        let lane = lane_length(fill) as f32;
        for particle in particles() {
            let nominal = particle.rise * period as f32;
            for pair in times.windows(2) {
                let (_, up0) = particle_lap(&particle, fill, pair[0]);
                let (_, up1) = particle_lap(&particle, fill, pair[1]);
                let mut step = (up1 - up0) as f32;
                if step < -lane / 2.0 {
                    step += lane;
                }
                assert!(
                    step > 0.0 && step >= nominal * 0.95 && step <= nominal * 1.05,
                    "particle step {step:.5} px drifted from nominal {nominal:.5} px"
                );
            }
        }
    }

    #[test]
    fn shimmer_and_particles_are_strictly_monotonic_within_each_cycle_at_60_fps() {
        let period = 1.0_f64 / 60.0;
        let fill = 196.0_f32;
        let shimmer_secs = shimmer_period();

        // One full shimmer cycle (96 frames at 60 fps = 1.6 s), strictly increasing within [0, 1.6).
        let mut prev = shimmer_offset(0.0, fill);
        for frame in 1..96usize {
            let t = frame as f64 * period;
            assert!(t < shimmer_secs);
            let cur = shimmer_offset(t, fill);
            assert!(
                cur > prev,
                "shimmer did not advance monotonically at frame {frame}: {prev} -> {cur}"
            );
            prev = cur;
        }

        // Every particle advances strictly monotonically within its own wrap lap at 60 fps.
        let lane = lane_length(fill);
        for particle in particles() {
            let wrap_secs = lane / f64::from(particle.rise);
            let first_wrap = f64::from(1.0 - particle.start) * wrap_secs;
            let t0 = first_wrap + 1e-3;
            let frames_in_cycle = ((wrap_secs - 2e-3) / period).floor() as usize;
            let (lap0, mut prev_up) = particle_lap(&particle, fill, t0);
            for frame in 1..frames_in_cycle {
                let (lap, up) = particle_lap(&particle, fill, t0 + frame as f64 * period);
                assert_eq!(lap, lap0, "unexpected wrap mid-cycle at frame {frame}");
                assert!(
                    up > prev_up,
                    "particle (rise={}) stalled or reversed at frame {frame}: {prev_up} -> {up}",
                    particle.rise
                );
                prev_up = up;
            }
        }
    }

    #[test]
    fn paced_phase_precision_is_independent_of_process_age_at_1_hour_and_24_hours() {
        let period = 1.0_f64 / 60.0;
        let fill = 196.0_f32;
        let travel = fill + SHIMMER_BAND;
        let lane = lane_length(fill) as f32;
        let ps = particles();

        // 3600 s = 2250 * 1.6 s and 86400 s = 54000 * 1.6 s (exact multiples of shimmer period).
        for (label, age) in [("1h", 3_600.0_f64), ("24h", 86_400.0_f64)] {
            let mut clock_fresh = AnimationClock::default();
            let mut clock_aged = AnimationClock::default();

            let mut prev_aged = 0.0_f64;
            for frame in 0..120usize {
                let dt = frame as f64 * period;
                let t_fresh = clock_fresh.advance_at(dt, Some(period), false, true);
                let t_aged = clock_aged.advance_at(age + dt, Some(period), false, true);

                let sh_fresh = shimmer_offset(t_fresh, fill);
                let sh_aged = shimmer_offset(t_aged, fill);
                let raw_diff = (sh_aged - sh_fresh).abs();
                let cyclic_diff = raw_diff.min((travel - raw_diff).abs());
                assert!(
                    cyclic_diff < 1e-4,
                    "{label} frame {frame}: shimmer phase drifted ({sh_aged} vs {sh_fresh}, cyclic diff {cyclic_diff})"
                );

                if frame > 0 {
                    let mut sh_step = sh_aged - shimmer_offset(prev_aged, fill);
                    if sh_step < -travel / 2.0 {
                        sh_step += travel;
                    }
                    let expected_sh = (f64::from(travel) / shimmer_period() * period) as f32;
                    assert!(
                        (sh_step - expected_sh).abs() < 1e-3,
                        "{label} frame {frame}: shimmer step {sh_step} != {expected_sh}"
                    );
                }
                prev_aged = t_aged;
            }

            for particle in &ps {
                let expected = particle.rise * period as f32;
                let (_, mut prev_up) = particle_lap(particle, fill, age);
                let mut prev_alpha = particle_alpha(particle, age);
                let max_alpha_step = 0.65 * 0.5 * particle.twinkle * period as f32 + 1e-4;
                for frame in 1..=60usize {
                    let t = age + frame as f64 * period;
                    let (_, up) = particle_lap(particle, fill, t);
                    let mut step = (up - prev_up) as f32;
                    if step < -lane / 2.0 {
                        step += lane;
                    }
                    assert!(
                        (step - expected).abs() < 1e-4,
                        "{label} particle rise={} frame {frame}: step {step} != {expected}",
                        particle.rise
                    );
                    let alpha = particle_alpha(particle, t);
                    assert!(
                        (0.35 - 1e-5..=1.0 + 1e-5).contains(&alpha),
                        "{label} twinkle alpha out of range: {alpha}"
                    );
                    assert!(
                        (alpha - prev_alpha).abs() <= max_alpha_step,
                        "{label} twinkle jumped by {} > {max_alpha_step}",
                        (alpha - prev_alpha).abs()
                    );
                    prev_up = up;
                    prev_alpha = alpha;
                }
            }
        }
    }

    #[test]
    fn animation_clock_ignores_extra_non_animation_renders_without_speedup() {
        let period = 1.0_f64 / 60.0;
        let mut clock = AnimationClock::default();

        // Anchor on initial render at t = 0.
        let t0 = clock.advance_at(0.0, Some(period), false, false);
        assert_eq!(t0, 0.0);

        // Interleave extra non-animation renders (e.g. hover/typing every ~9 ms) with 60 Hz vblanks
        // for 1 full second. The clock must neither jump mid-vblank nor run ahead of wall time.
        let mut last_t = t0;
        for frame in 1..=60usize {
            let vblank = frame as f64 * period;
            let mid_hover = vblank - 0.0075;
            let hover_t = clock.advance_at(mid_hover, Some(period), false, false);
            assert_eq!(
                hover_t, last_t,
                "mid-vblank non-animation render at frame {frame} must not advance or jump the clock"
            );
            let frame_t = clock.advance_at(vblank, Some(period), false, true);
            let dt = frame_t - last_t;
            assert!(
                (dt - period).abs() < 1e-4,
                "vblank {frame} advanced by {:.3} ms instead of {:.3} ms",
                dt * 1000.0,
                period * 1000.0
            );
            last_t = frame_t;
        }
        assert!(
            (last_t - 1.0).abs() < 1e-3,
            "1 s of wall time with interleaved hover renders drifted to {last_t:.4} s"
        );
    }

    #[test]
    fn animation_clock_does_not_run_away_under_dual_monitor_rate_mismatch_or_refresh_switch() {
        let period_60 = 1.0_f64 / 60.0;
        let period_120 = 1.0_f64 / 120.0;
        let mut clock = AnimationClock::default();

        // 120 Hz primary DwmFlush (~8.33 ms with jitter) driving a window whose display reports 60 Hz.
        let jitter_ms = [0.0, 1.1, -0.7, 0.9, -0.5, 0.4];
        let mut t = clock.advance_at(0.0, Some(period_60), false, true);
        for frame in 1..=120usize {
            let wall = frame as f64 * period_120 + jitter_ms[frame % jitter_ms.len()] / 1000.0;
            let next = clock.advance_at(wall, Some(period_60), false, true);
            assert!(next >= t, "clock must stay monotonic under rate mismatch");
            t = next;
        }
        assert!(
            (t - 1.0).abs() < 0.02,
            "120 Hz DwmFlush on 60 Hz display drifted to {t:.4} s after 1.0 s of wall time"
        );

        // Hot-switch refresh interval from 60 Hz -> 120 Hz -> 60 Hz while open.
        let mut switch_clock = AnimationClock::default();
        let mut prev = switch_clock.advance_at(0.0, Some(period_60), false, true);
        let mut wall = 0.0_f64;
        for _ in 0..30 {
            wall += period_60;
            let cur = switch_clock.advance_at(wall, Some(period_60), false, true);
            assert!((cur - prev - period_60).abs() < 1e-3);
            prev = cur;
        }
        for _ in 0..60 {
            wall += period_120;
            let cur = switch_clock.advance_at(wall, Some(period_120), false, true);
            assert!(
                (cur - prev - period_120).abs() < 1e-3,
                "60->120 Hz switch jumped: {:.3} ms",
                (cur - prev) * 1000.0
            );
            prev = cur;
        }
        for _ in 0..30 {
            wall += period_60;
            let cur = switch_clock.advance_at(wall, Some(period_60), false, true);
            assert!(
                (cur - prev - period_60).abs() < 1e-3,
                "120->60 Hz switch jumped: {:.3} ms",
                (cur - prev) * 1000.0
            );
            prev = cur;
        }
    }

    #[test]
    fn animation_clock_handles_reduced_motion_inactive_drops_pauses_and_speed_scaling() {
        let period = 1.0_f64 / 60.0;
        let mut clock = AnimationClock::default();

        assert_eq!(clock.advance_at(10.0, Some(period), true, true), 0.0);
        assert_eq!(clock.advance_at(10.5, Some(period), false, true), 10.5);

        // Inactive window / single dropped frame (2 * period = 33.33 ms): advances by ~2 ticks.
        let after_inactive = clock.advance_at(10.5 + 2.0 * period, Some(period), false, true);
        assert!((after_inactive - (10.5 + 2.0 * period)).abs() < 1e-6);

        // Pause longer than 250 ms: re-anchors cleanly to wall time.
        let after_pause = clock.advance_at(12.0, Some(period), false, true);
        assert_eq!(after_pause, 12.0);

        // Applying diagnostic speed scaling after pacing keeps every step exact at 0.25x and 1.5x.
        for speed in [0.25_f64, 1.5, 2.0] {
            let mut c = AnimationClock::default();
            let mut prev = scale_clock(c.advance_at(0.0, Some(period), false, true), speed);
            for frame in 1..=30usize {
                let jitter = if frame % 2 == 0 { 0.004 } else { 0.0 };
                let cur = scale_clock(
                    c.advance_at(frame as f64 * period + jitter, Some(period), false, true),
                    speed,
                );
                let step = cur - prev;
                let expected = period * speed;
                assert!(
                    (step - expected).abs() <= expected * 0.05,
                    "speed {speed}x frame {frame}: step {step:.5} != {expected:.5}"
                );
                prev = cur;
            }
        }

        // Reduced motion freezes back to 0.0 and resets tracking.
        assert_eq!(clock.advance_at(12.016, Some(period), true, true), 0.0);
    }
}
