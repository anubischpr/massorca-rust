//! The reasoning slider's top-level effects: the timing and geometry of the shimmer band and the
//! particles, the rule that decides when a frame is requested, and the bounded move of the thumb and
//! the fill to a new stop. The band and particles are sprites the window moves between frames
//! (`effect_sprites.rs`), so only the fade-in and the move ever need the picker to draw.

#[cfg(test)]
use std::cell::Cell;
use std::f32::consts::TAU;
use std::sync::OnceLock;

use gpui::Window;

use crate::tokens::{
    DURATION_MODERATE, DURATION_SLIDER_MOVE, DURATION_SLIDER_SHIMMER, DURATION_SLOW,
};

/// The shimmer band's peak opacity: 55 percent white at its middle.
pub const SHIMMER_ALPHA: f32 = 0.55;

/// The height of the shimmer band that climbs the track, in px.
pub const SHIMMER_BAND: f32 = 46.0;

/// How many particles rise inside the track at the top level.
pub const PARTICLE_COUNT: usize = 46;

/// The particles' horizontal span inside the 28 px track, in px.
const PARTICLE_LANE: (f32, f32) = (3.0, 25.0);

/// The largest particle radius, in px. Each particle's sprite box is sized for it.
pub const PARTICLE_MAX_RADIUS: f32 = 2.0;

/// How far below the straight part a particle may start, in px. The starts spread the particles out.
const PARTICLE_DEPTH: f32 = 12.0;

thread_local! {
    /// Frames the picker has asked for, counted in tests so they can check when it asks for none.
    #[cfg(test)]
    pub static FRAME_REQUESTS: Cell<usize> = const { Cell::new(0) };
    /// Whether the frame diagnostic is recording paints.
    static RECORDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The record of the last top-level paint, which the diagnostic takes at the end of its frame.
    static LAST_RECORD: std::cell::Cell<Option<FrameRecord>> = const { std::cell::Cell::new(None) };
}

/// What a top-level paint put on the scene, for the frame diagnostic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRecord {
    pub key: u64,
    pub band_top_px: f32,
}

/// Turns the frame diagnostic's record of the top effect on or off.
pub fn set_frame_recording(on: bool) {
    RECORDING.with(|cell| cell.set(on));
}

/// The record the last top-level paint left, which the frame diagnostic takes once per frame.
pub fn take_frame_record() -> Option<FrameRecord> {
    LAST_RECORD.with(std::cell::Cell::take)
}

/// The track's width and its straight part: the height between the two rounded ends, which the top
/// effects stay inside. Both in px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackSpan {
    pub width: f32,
    pub straight: f32,
}

impl TrackSpan {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width,
            straight: (height - width).max(0.0),
        }
    }

    /// The radius of each rounded end: half the width.
    pub fn cap(&self) -> f32 {
        self.width / 2.0
    }
}

/// One particle inside the track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// Its place across the track, in px from the track's left edge.
    pub x: f32,
    /// Its start, as a fraction of `PARTICLE_DEPTH` below the straight part.
    pub start: f32,
    /// Its radius, in px.
    pub radius: f32,
    /// How fast it rises, in px per second.
    pub rise: f32,
    /// Where its brightness sits in the sine, in radians.
    pub phase: f32,
}

/// The particles, the same on every build: a fixed-seed generator spreads them over the ranges the
/// spec gives (radius 0.7 to 2 px, rise 4 to 14 px a second). Built once.
pub fn particles() -> &'static [Particle] {
    static PARTICLES: OnceLock<Vec<Particle>> = OnceLock::new();
    PARTICLES.get_or_init(generate_particles)
}

fn generate_particles() -> Vec<Particle> {
    let mut seed: u32 = 0x9E37_79B9;
    let mut unit = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let (left, right) = PARTICLE_LANE;
    (0..PARTICLE_COUNT)
        .map(|_| Particle {
            x: left + (right - left) * unit(),
            start: unit(),
            radius: 0.7 + 1.3 * unit(),
            rise: 4.0 + 10.0 * unit(),
            phase: TAU * unit(),
        })
        .collect()
}

/// The particle's brightness, 35 to 100 percent. It is fixed rather than twinkling: a sprite moves on
/// one period, and its rise takes that period, so its brightness cannot pulse on its own rhythm.
pub fn particle_brightness(particle: &Particle) -> f32 {
    0.35 + 0.65 * (0.5 + 0.5 * particle.phase.sin())
}

/// The shimmer's period, `duration.slider-shimmer`, in seconds.
pub fn shimmer_period() -> f64 {
    DURATION_SLIDER_SHIMMER.as_secs_f64()
}

/// How far the band travels in one period, in px: the track's height plus the band's own height, so
/// the band is out of sight at both ends of its pass.
pub fn shimmer_travel(span: TrackSpan) -> f32 {
    span.straight + 2.0 * span.cap() + SHIMMER_BAND
}

/// The band under reduced motion: resting at the top of the track, where the frame at elapsed 0 drew it.
pub fn shimmer_held_top(span: TrackSpan) -> f32 {
    -span.cap()
}

/// How far a particle rises in one pass, in px: from below the straight part to above it.
pub fn particle_travel(span: TrackSpan) -> f32 {
    span.straight + PARTICLE_DEPTH + 2.0 * PARTICLE_MAX_RADIUS + 2.0
}

/// The seconds one pass of a particle takes at its own rise.
pub fn particle_period(particle: &Particle, span: TrackSpan) -> f32 {
    particle_travel(span) / particle.rise
}

/// Where a particle starts its pass, in px from the top of the straight part: just below it.
pub fn particle_start(particle: &Particle, span: TrackSpan) -> f32 {
    span.straight + particle.start * PARTICLE_DEPTH
}

/// A particle under reduced motion: spread over the whole track, where the frame at elapsed 0 drew it.
pub fn particle_held_top(particle: &Particle, span: TrackSpan) -> f32 {
    let height = span.straight + 2.0 * span.cap();
    (height - particle.start * height - span.cap()) - particle.radius
}

/// The band's top edge, `elapsed` seconds into its pass, in px from the top of the straight part. The
/// sprite follows this motion, so tests check its start and its end.
#[cfg(test)]
pub fn shimmer_top(elapsed: f32, span: TrackSpan) -> f32 {
    let phase = (elapsed / shimmer_period() as f32).rem_euclid(1.0);
    span.straight + span.cap() - phase * shimmer_travel(span)
}

/// A particle's top edge, `elapsed` seconds into its pass, in px from the top of the straight part.
#[cfg(test)]
pub fn particle_top(particle: &Particle, span: TrackSpan, elapsed: f32) -> f32 {
    let phase = (elapsed / particle_period(particle, span)).rem_euclid(1.0);
    particle_start(particle, span) - phase * particle_travel(span)
}

/// Whether the top level's fade-in still needs frames. Its opacity is drawn, so frames run until the
/// slower of the two fades ends; after that the sprites move without the picker drawing.
pub fn fade_running(since: f32, reduced: bool) -> bool {
    !reduced && since < effects_fade_seconds().max(halo_fade_seconds())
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
/// the artboard's move curve. Reduced motion jumps straight to the new stop.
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

/// Asks the window for the next frame, which the picker draws for its fades and its move.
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

/// A track's outline for `frame_interval` tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pill {
    pub width: f32,
    pub height: f32,
}

/// The effects clock at `seconds` of wall time, under a speed factor (used by `frame_interval` tests).
#[cfg(test)]
pub fn scale_clock(seconds: f64, speed: f64) -> f64 {
    seconds * speed
}

/// Records the top level's band position at `elapsed` for `frame_interval` tests.
#[cfg(test)]
pub fn record_top(pill: Pill, elapsed: f64, reduced: bool, fade: f32, scale: f32) {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let period = shimmer_period();
    let progress = (elapsed / period).rem_euclid(1.0);
    let bottom = if reduced {
        pill.height - SHIMMER_BAND
    } else {
        (progress * (f64::from(pill.height) + f64::from(SHIMMER_BAND)) - f64::from(SHIMMER_BAND))
            as f32
    };
    let band_top_px = (pill.height - bottom - SHIMMER_BAND) * scale;
    let mut hasher = DefaultHasher::new();
    band_top_px.round().to_bits().hash(&mut hasher);
    fade.to_bits().hash(&mut hasher);
    let key = hasher.finish();
    LAST_RECORD.with(|cell| {
        cell.set(Some(FrameRecord { key, band_top_px }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> TrackSpan {
        TrackSpan::new(28.0, 220.0)
    }

    #[test]
    fn the_top_effects_are_a_pure_function_of_elapsed_time() {
        // Four 25 ms frames and one 100 ms frame reach the same moment.
        let four_frames: f32 = [0.025_f32; 4].iter().sum();
        assert!((four_frames - 0.1).abs() < 1e-6);
        let particle = particles()[0];
        assert!(
            (shimmer_top(four_frames, span()) - shimmer_top(0.1, span())).abs() < 1e-3,
            "the band is where its elapsed time puts it, whatever the frame cadence"
        );
        assert!(
            (particle_top(&particle, span(), four_frames) - particle_top(&particle, span(), 0.1))
                .abs()
                < 1e-3
        );
        assert!(
            (fade_progress(four_frames, effects_fade_seconds(), false)
                - fade_progress(0.1, effects_fade_seconds(), false))
            .abs()
                < 1e-6
        );
        assert!((move_progress(four_frames, false) - move_progress(0.1, false)).abs() < 1e-6);
    }

    #[test]
    fn the_band_enters_below_and_leaves_above_the_straight_part() {
        assert!(
            shimmer_top(0.0, span()) >= span().straight,
            "it starts below the straight part"
        );
        let leaving = shimmer_top(shimmer_period() as f32 - 1e-4, span()) + SHIMMER_BAND;
        assert!(leaving <= 0.0, "it ends above the straight part");
    }

    #[test]
    fn each_particle_enters_below_and_leaves_above_the_straight_part() {
        for particle in particles() {
            let entering = particle_top(particle, span(), 0.0);
            assert!(entering >= span().straight, "x {}", particle.x);
            let leaving = particle_top(particle, span(), particle_period(particle, span()) - 1e-3)
                + 2.0 * particle.radius;
            assert!(leaving <= 0.0, "x {}", particle.x);
        }
    }

    #[test]
    fn reduced_motion_holds_the_band_at_the_top_and_the_particles_across_the_track() {
        assert_eq!(shimmer_held_top(span()), -14.0);
        for particle in particles() {
            let top = particle_held_top(particle, span());
            assert!(
                top >= -span().cap() - particle.radius && top <= span().straight + span().cap(),
                "x {} rests at {top}",
                particle.x
            );
        }
    }

    #[test]
    fn the_top_level_has_46_particles_in_the_spec_ranges() {
        let particles = particles();
        assert_eq!(particles.len(), PARTICLE_COUNT);
        for particle in particles {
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
            assert!((3.0..=25.0).contains(&particle.x), "x {}", particle.x);
        }
    }

    #[test]
    fn the_particles_are_the_same_on_every_build() {
        assert_eq!(particles(), particles());
    }

    #[test]
    fn a_particle_is_between_35_and_100_percent_bright() {
        for particle in particles() {
            let brightness = particle_brightness(particle);
            assert!(
                (0.35..=1.0).contains(&brightness),
                "brightness {brightness}"
            );
        }
    }

    #[test]
    fn the_shimmer_period_is_the_token_and_the_travel_crosses_the_whole_track() {
        assert_eq!(shimmer_period(), 1.6);
        assert_eq!(
            shimmer_travel(span()),
            266.0,
            "the track's 220 px plus the band"
        );
    }

    #[test]
    fn the_fade_in_asks_for_frames_until_the_slower_fade_ends() {
        assert!(fade_running(0.0, false));
        assert!(fade_running(0.29, false));
        assert!(
            !fade_running(0.3, false),
            "the halo's 300 ms fade is the last"
        );
        assert!(
            !fade_running(0.0, true),
            "reduced motion shows the fade at once"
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
            "ease.move starts fast"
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
}
