//! The top-level effects as sprites: the shimmer band, and one sprite per particle. Each moves on its own
//! period in the window's scene, which the window presents again between frames, so the picker does not
//! draw while they move. The straight part of the track clips them, which keeps them inside the track.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, InteractiveElement, IntoElement, ParentElement, Styled, TimedTransformation,
    Transformation, div, point, px, svg, white,
};

use super::effects::{
    PARTICLE_MAX_RADIUS, Particle, SHIMMER_ALPHA, SHIMMER_BAND, TrackSpan, particle_brightness,
    particle_held_top, particle_period, particle_start, particle_travel, particles,
    shimmer_held_top, shimmer_period, shimmer_travel,
};

/// One sprite's motion: the translation in px of its pose at the start and at the end of each period.
/// A still sprite has no period.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Motion {
    from: f32,
    to: f32,
    period: f32,
}

/// One sprite's box and artwork: the box's left edge, width and height in px, and the SVG drawn in it.
#[derive(Debug)]
struct Sprite {
    left: f32,
    width: f32,
    height: f32,
    svg: Vec<u8>,
}

/// The sprites of one track size: the band, then one per particle in `effects::particles()` order.
#[derive(Debug)]
struct Art {
    span: TrackSpan,
    band: Sprite,
    particles: Vec<Sprite>,
}

thread_local! {
    /// The art of the last track size: the picker draws it again on every fade and move.
    static ART: RefCell<Option<Rc<Art>>> = const { RefCell::new(None) };
}

/// The art for `span`, built once per track size. The colours are fixed white, so the theme does not
/// change it; the level only decides whether it is drawn.
fn art(span: TrackSpan) -> Rc<Art> {
    ART.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(art) = cache.as_ref().filter(|art| art.span == span) {
            return Rc::clone(art);
        }
        let art = Rc::new(build(span));
        *cache = Some(Rc::clone(&art));
        art
    })
}

/// Where the band's box starts its pass, in px from the top of the straight part: the band's top edge is
/// then one cap below the straight part, out of sight.
fn band_start(span: TrackSpan) -> f32 {
    span.straight + span.cap()
}

/// The sprites' boxes: the band's box is as tall as its start plus its height, so the box overlaps the
/// straight part when its pass starts. Each particle's box spans its whole pass, from its start to the
/// travel's end, and is as wide as its largest dot.
fn build(span: TrackSpan) -> Art {
    let start = band_start(span);
    let band_height = start + SHIMMER_BAND;
    let band = Sprite {
        left: 0.0,
        width: span.width,
        height: band_height,
        svg: band_svg(span.width, band_height, start),
    };
    let half = PARTICLE_MAX_RADIUS + 1.0;
    let height = particle_travel(span);
    let particles = particles()
        .iter()
        .map(|particle| Sprite {
            left: particle.x - half,
            width: 2.0 * half,
            height,
            svg: dot_svg(
                2.0 * half,
                height,
                half,
                particle_start(particle, span) + particle.radius,
                particle.radius,
            ),
        })
        .collect();
    Art {
        span,
        band,
        particles,
    }
}

/// The band's artwork: a vertical gradient from clear to `SHIMMER_ALPHA` at its middle and back to clear,
/// filling the band's rows at `top` in a box `height` px tall.
fn band_svg(width: f32, height: f32, top: f32) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {width} {height}\"><defs><linearGradient id=\"band\" x1=\"0\" y1=\"0\" \
         x2=\"0\" y2=\"1\"><stop offset=\"0\" stop-color=\"#fff\" stop-opacity=\"0\"/>\
         <stop offset=\"0.5\" stop-color=\"#fff\" stop-opacity=\"{SHIMMER_ALPHA}\"/>\
         <stop offset=\"1\" stop-color=\"#fff\" stop-opacity=\"0\"/></linearGradient></defs>\
         <rect x=\"0\" y=\"{top}\" width=\"{width}\" height=\"{SHIMMER_BAND}\" fill=\"url(#band)\"/></svg>"
    )
    .into_bytes()
}

/// A particle's artwork: a white dot of `radius`, centred at (`cx`, `cy`), in a box `width` by `height` px.
fn dot_svg(width: f32, height: f32, cx: f32, cy: f32, radius: f32) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {width} {height}\"><circle cx=\"{cx}\" cy=\"{cy}\" r=\"{radius}\" \
         fill=\"#fff\"/></svg>"
    )
    .into_bytes()
}

/// The band's motion: one travel up the track per period, from the box's own place. Reduced motion holds
/// the band at the top of the track.
fn band_motion(span: TrackSpan, reduced: bool) -> Motion {
    if reduced {
        let held = shimmer_held_top(span) - band_start(span);
        return Motion {
            from: held,
            to: held,
            period: 0.0,
        };
    }
    Motion {
        from: 0.0,
        to: -shimmer_travel(span),
        period: shimmer_period() as f32,
    }
}

/// A particle's motion: one pass per period, at its own rise. Reduced motion holds it where the frame at
/// elapsed 0 drew it.
fn particle_motion(particle: &Particle, span: TrackSpan, reduced: bool) -> Motion {
    if reduced {
        let held = particle_held_top(particle, span) - particle_start(particle, span);
        return Motion {
            from: held,
            to: held,
            period: 0.0,
        };
    }
    Motion {
        from: 0.0,
        to: -particle_travel(span),
        period: particle_period(particle, span),
    }
}

/// One sprite in the scene, at `alpha` (0 to 1). Its pose starts at its box, so the box overlaps the
/// straight part and the scene keeps the sprite.
fn sprite(sprite: &Sprite, motion: Motion, alpha: f32) -> impl IntoElement {
    let pose = |translation: f32| {
        Transformation::translate(point(px(0.), px(translation))).with_alpha(alpha)
    };
    let timed = TimedTransformation::new(Duration::from_secs_f32(motion.period))
        .from(pose(motion.from))
        .to(pose(motion.to));
    svg()
        .data(&sprite.svg)
        .absolute()
        .top_0()
        .left(px(sprite.left))
        .w(px(sprite.width))
        .h(px(sprite.height))
        .text_color(white())
        .with_timed_transformation(timed)
}

/// The top level's effects over a track of `span`: the band, then the particles, clipped to the straight
/// part. `fade` is how far they have faded in, 0 to 1.
pub fn top_effects(span: TrackSpan, fade: f32, reduced: bool) -> AnyElement {
    let art = art(span);
    let band = sprite(&art.band, band_motion(span, reduced), fade);
    let particles = particles()
        .iter()
        .zip(&art.particles)
        .map(|(particle, particle_art)| {
            sprite(
                particle_art,
                particle_motion(particle, span, reduced),
                particle_brightness(particle) * fade,
            )
        });
    div()
        .debug_selector(|| "reasoning-effects".to_owned())
        .absolute()
        .left_0()
        .top(px(span.cap()))
        .w(px(span.width))
        .h(px(span.straight))
        .overflow_hidden()
        .child(band)
        .children(particles)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> TrackSpan {
        TrackSpan::new(28.0, 220.0)
    }

    #[test]
    fn reduced_sprites_hold_still() {
        let band = band_motion(span(), true);
        assert_eq!(band.period, 0.0);
        assert_eq!(band.from, band.to);
        for particle in particles() {
            let motion = particle_motion(particle, span(), true);
            assert_eq!(motion.period, 0.0, "x {}", particle.x);
            assert_eq!(motion.from, motion.to, "x {}", particle.x);
        }
    }

    #[test]
    fn animated_sprites_start_in_their_box_and_travel_once_per_period() {
        let band = band_motion(span(), false);
        assert_eq!(
            band.from, 0.0,
            "the pose starts over the box, inside the straight part"
        );
        assert_eq!(band.to, -shimmer_travel(span()));
        assert_eq!(band.period, shimmer_period() as f32);
        for particle in particles() {
            let motion = particle_motion(particle, span(), false);
            assert_eq!(motion.from, 0.0, "x {}", particle.x);
            assert_eq!(motion.to, -particle_travel(span()), "x {}", particle.x);
            assert!((motion.period - particle_period(particle, span())).abs() < 1e-6);
        }
    }

    #[test]
    fn the_band_box_reaches_past_the_straight_part_at_its_start() {
        let art = art(span());
        assert!(
            art.band.height > span().straight + span().cap(),
            "the band's pass starts inside its box"
        );
        assert_eq!(art.particles.len(), particles().len());
    }

    #[test]
    fn the_art_of_a_track_size_is_built_once() {
        let first = art(span());
        let again = art(span());
        assert!(Rc::ptr_eq(&first, &again), "the same size reuses its art");
        let other = art(TrackSpan::new(28.0, 240.0));
        assert!(!Rc::ptr_eq(&first, &other), "another size builds its own");
    }
}
