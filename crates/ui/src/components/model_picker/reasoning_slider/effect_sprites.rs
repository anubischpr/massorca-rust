//! The top-level particles as sprites: one sprite per particle, each moving on its own period in the
//! window's scene, which the window presents again between frames. The straight part of the track clips
//! them, which keeps them inside the track.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, InteractiveElement, IntoElement, ParentElement, Styled, TimedTransformation,
    Transformation, div, point, px, svg, white,
};

use super::effects::{
    PARTICLE_MAX_RADIUS, Particle, TrackSpan, particle_brightness, particle_held_top,
    particle_period, particle_start, particle_travel, particles,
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

/// The sprites of one track size, one per particle in `effects::particles()` order.
#[derive(Debug)]
struct Art {
    span: TrackSpan,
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

/// Each particle's box spans its whole pass, from the box's top to the travel's end, and is as wide as
/// its largest dot. Its dot is drawn at the particle's start inside the box.
fn build(span: TrackSpan) -> Art {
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
    Art { span, particles }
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

/// The top level's particles over a track of `span`, clipped to the straight part. `fade` is how far they
/// have faded in, 0 to 1.
pub fn top_effects(span: TrackSpan, fade: f32, reduced: bool) -> AnyElement {
    let art = art(span);
    let particle_sprites = particles()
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
        .children(particle_sprites)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> TrackSpan {
        TrackSpan::new(28.0, 220.0)
    }

    #[test]
    fn reduced_particles_hold_still() {
        for particle in particles() {
            let motion = particle_motion(particle, span(), true);
            assert_eq!(motion.period, 0.0, "x {}", particle.x);
            assert_eq!(motion.from, motion.to, "x {}", particle.x);
        }
    }

    #[test]
    fn animated_particles_start_in_their_box_and_travel_once_per_period() {
        for particle in particles() {
            let motion = particle_motion(particle, span(), false);
            assert_eq!(motion.from, 0.0, "the pose starts over the box, inside the straight part");
            assert_eq!(motion.to, -particle_travel(span()), "x {}", particle.x);
            assert!((motion.period - particle_period(particle, span())).abs() < 1e-6);
        }
    }

    #[test]
    fn every_particle_has_one_sprite_whose_box_spans_its_pass() {
        let art = art(span());
        assert_eq!(art.particles.len(), particles().len());
        for sprite in &art.particles {
            assert_eq!(sprite.height, particle_travel(span()));
        }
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
