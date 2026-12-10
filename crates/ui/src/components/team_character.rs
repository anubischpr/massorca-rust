//! TeamCharacterMark: the six Bot Teams characters (`square`, `circle`, `triangle`, `hexagon`,
//! `diamond`, `blob`) with rounded geometry, organic asymmetric eyes, state-driven personality
//! motions, and working orbital/particle effects.

use crate::theme::ActiveTheme;
use crate::tokens::{Color, SIZE_ICON_SM};
use gpui::{
    App, Bounds, ElementId, Hsla, InteractiveElement, IntoElement, LineCap, LineJoin,
    ParentElement, PathBuilder, PathStyle, Pixels, Point, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, StrokeOptions, Styled, Transform, Window, canvas, div, point, px,
};
use std::cell::RefCell;
use std::f32::consts::{PI, TAU};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Coordinate grid of the character art (`64 x 64` viewBox).
const GRID: f32 = 64.0;
/// Pivot for whole-body motions (`32, 56` in viewBox units).
const BODY_PIVOT: (f32, f32) = (32.0, 56.0);
/// Center of the character grid.
const CENTER: (f32, f32) = (32.0, 32.0);

/// Stroke width used to round angular bodies (`triangle`, `hexagon`, `diamond`).
const ROUNDED_STROKE_WIDTH: f32 = 8.0;
/// Happy eye arc stroke width on the 64-unit grid.
const HAPPY_EYE_STROKE_WIDTH: f32 = 2.6;

/// Eye fill color (`#111111`).
const EYE_COLOR: Color = Color::rgba8(0x11, 0x11, 0x11, 1.0);
/// Lightning bolt color (`#fde047`).
const BOLT_COLOR: Color = Color::rgba8(0xfd, 0xe0, 0x47, 1.0);
/// Rainbow gradient stops for `Circle` working effect.
const RAINBOW: [Color; 6] = [
    Color::rgba8(0xf8, 0x71, 0x71, 1.0),
    Color::rgba8(0xfb, 0xbf, 0x24, 1.0),
    Color::rgba8(0x34, 0xd3, 0x99, 1.0),
    Color::rgba8(0x38, 0xbd, 0xf8, 1.0),
    Color::rgba8(0xa7, 0x8b, 0xfa, 1.0),
    Color::rgba8(0xf4, 0x72, 0xb6, 1.0),
];

/// Orbit tilt angles in degrees (`-22`, `38`, `98`).
const ORBIT_ANGLES: [f32; 3] = [-22.0, 38.0, 98.0];
/// Minimum rendered pixel size before working effects simplify to a soft aura.
pub const MIN_EFFECT_SIZE: f32 = 16.0;
/// Maximum rendered pixel size that uses compact in-bounds effect geometry.
const COMPACT_EFFECT_MAX_SIZE: f32 = 24.0;

/// The six Bot Teams character shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TeamShape {
    Square,
    Circle,
    Triangle,
    Hexagon,
    Diamond,
    Blob,
}

impl TeamShape {
    /// All six shapes in selector order.
    pub const ALL: [Self; 6] = [
        Self::Square,
        Self::Circle,
        Self::Triangle,
        Self::Hexagon,
        Self::Diamond,
        Self::Blob,
    ];

    /// Human-readable label for the shape.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Square => "Square",
            Self::Circle => "Circle",
            Self::Triangle => "Triangle",
            Self::Hexagon => "Hexagon",
            Self::Diamond => "Diamond",
            Self::Blob => "Blob",
        }
    }

    /// The signature fill color of this character.
    pub const fn color(self) -> Color {
        match self {
            Self::Square => Color::rgba8(0xf5, 0x9e, 0x0b, 1.0),
            Self::Circle => Color::rgba8(0x38, 0xbd, 0xf8, 1.0),
            Self::Triangle => Color::rgba8(0xa7, 0x8b, 0xfa, 1.0),
            Self::Hexagon => Color::rgba8(0x34, 0xd3, 0x99, 1.0),
            Self::Diamond => Color::rgba8(0xf4, 0x72, 0xb6, 1.0),
            Self::Blob => Color::rgba8(0xa3, 0xe6, 0x35, 1.0),
        }
    }

    /// Whether the body adds a matching rounded stroke around an angular polygon.
    const fn rounded_stroke(self) -> bool {
        matches!(self, Self::Triangle | Self::Hexagon | Self::Diamond)
    }

    /// Asymmetric eye placements `[left, right]` on the `64 x 64` grid.
    const fn eyes(self) -> [EyePlacement; 2] {
        match self {
            Self::Square => [
                EyePlacement::new(23.0, 29.0, -8.0, 1.25, 1.05),
                EyePlacement::new(41.0, 28.0, 10.0, 0.85, 1.2),
            ],
            Self::Circle => [
                EyePlacement::new(24.0, 29.0, 6.0, 0.85, 1.15),
                EyePlacement::new(41.0, 31.0, -14.0, 1.15, 0.8),
            ],
            Self::Triangle => [
                EyePlacement::new(25.0, 37.0, -12.0, 0.95, 0.85),
                EyePlacement::new(39.0, 38.0, 12.0, 0.7, 1.0),
            ],
            Self::Hexagon => [
                EyePlacement::new(23.0, 30.0, 10.0, 1.15, 0.95),
                EyePlacement::new(41.0, 31.0, -6.0, 0.8, 1.1),
            ],
            Self::Diamond => [
                EyePlacement::new(26.0, 29.0, -10.0, 0.75, 1.05),
                EyePlacement::new(38.0, 31.0, 16.0, 1.0, 0.75),
            ],
            Self::Blob => [
                EyePlacement::new(24.0, 30.0, -5.0, 0.9, 1.2),
                EyePlacement::new(41.0, 29.0, 12.0, 1.2, 0.85),
            ],
        }
    }

    /// Personality move pool (`repeats` weight selection, matching Electron `BOT_CHARACTER_MOTION`).
    const fn moves(self) -> &'static [CharacterMove] {
        match self {
            Self::Square => &[
                CharacterMove::Look,
                CharacterMove::Look,
                CharacterMove::Tilt,
                CharacterMove::Blink,
                CharacterMove::Attend,
            ],
            Self::Circle => &[
                CharacterMove::Hop,
                CharacterMove::Hop,
                CharacterMove::Happy,
                CharacterMove::Blink,
                CharacterMove::Shake,
            ],
            Self::Triangle => &[
                CharacterMove::Breathe,
                CharacterMove::Breathe,
                CharacterMove::Blink,
                CharacterMove::Happy,
                CharacterMove::Doze,
            ],
            Self::Hexagon => &[
                CharacterMove::Cross,
                CharacterMove::Cross,
                CharacterMove::Look,
                CharacterMove::Happy,
                CharacterMove::Hop,
            ],
            Self::Diamond => &[
                CharacterMove::Blink,
                CharacterMove::Blink,
                CharacterMove::Look,
                CharacterMove::Tilt,
                CharacterMove::Breathe,
            ],
            Self::Blob => &[
                CharacterMove::Doze,
                CharacterMove::Doze,
                CharacterMove::Breathe,
                CharacterMove::Look,
                CharacterMove::Blink,
            ],
        }
    }

    /// Working orbital/particle effect for this character.
    pub const fn working_effect(self) -> CharacterEffect {
        match self {
            Self::Square => CharacterEffect::Electrons,
            Self::Circle => CharacterEffect::Rainbow,
            Self::Triangle => CharacterEffect::Bands,
            Self::Hexagon => CharacterEffect::Bolts,
            Self::Diamond => CharacterEffect::Sparkles,
            Self::Blob => CharacterEffect::Dashes,
        }
    }

    /// Custom effect tint where the body color would hide the effect.
    const fn effect_color(self) -> Color {
        match self {
            Self::Square => Color::rgba8(0xfd, 0xe6, 0x8a, 1.0),
            Self::Triangle => Color::rgba8(0xe9, 0xd5, 0xff, 1.0),
            Self::Blob => Color::rgba8(0x10, 0xb9, 0x81, 1.0),
            Self::Circle | Self::Hexagon | Self::Diamond => self.color(),
        }
    }
}

/// Position and transform of one eye on the `64 x 64` grid.
#[derive(Clone, Copy, Debug, PartialEq)]
struct EyePlacement {
    x: f32,
    y: f32,
    rotate_deg: f32,
    scale_x: f32,
    scale_y: f32,
}

impl EyePlacement {
    const fn new(x: f32, y: f32, rotate_deg: f32, scale_x: f32, scale_y: f32) -> Self {
        Self {
            x,
            y,
            rotate_deg,
            scale_x,
            scale_y,
        }
    }
}

/// Live activity state driving a character's motions and effects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CharacterState {
    #[default]
    Idle,
    Working,
    Waiting,
    Done,
    Stuck,
    Unreachable,
}

/// Personality motions shared across the six characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CharacterMove {
    Blink,
    Look,
    Hop,
    Happy,
    Breathe,
    Tilt,
    Cross,
    Doze,
    Shake,
    Attend,
}

impl CharacterMove {
    pub const fn duration(self) -> Duration {
        let ms = match self {
            Self::Blink => 600,
            Self::Look => 1_300,
            Self::Hop => 700,
            Self::Happy => 1_300,
            Self::Breathe => 1_400,
            Self::Tilt => 1_300,
            Self::Cross => 1_200,
            Self::Doze => 1_450,
            Self::Shake => 600,
            Self::Attend => 1_400,
        };
        Duration::from_millis(ms)
    }
}

/// Per-character working effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CharacterEffect {
    Electrons,
    Rainbow,
    Bands,
    Bolts,
    Sparkles,
    Dashes,
}

/// Picks a personality move for `shape`. Working characters never doze.
pub fn pick_character_move(shape: TeamShape, working: bool, unit_random: f32) -> CharacterMove {
    let moves = shape.moves();
    let pool: Vec<CharacterMove> = if working {
        moves
            .iter()
            .copied()
            .filter(|m| *m != CharacterMove::Doze)
            .collect()
    } else {
        moves.to_vec()
    };
    let clamped = unit_random.clamp(0.0, 0.999_999);
    let idx = ((clamped * pool.len() as f32).floor() as usize).min(pool.len() - 1);
    pool[idx]
}

/// Determines which working effect renders at `size`, or `None` when not actively working.
pub fn active_effect(
    shape: TeamShape,
    state: CharacterState,
    animated: bool,
    size: f32,
) -> Option<ActiveEffect> {
    if state != CharacterState::Working {
        return None;
    }
    if !animated || size < MIN_EFFECT_SIZE {
        Some(ActiveEffect::Aura)
    } else {
        Some(ActiveEffect::Effect(shape.working_effect()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveEffect {
    Aura,
    Effect(CharacterEffect),
}

/// Persistent animation state held per rendered `TeamCharacterMark` instance inside element state
/// (never subscribed to parent views via `observe_keyed_state`, and never spawning background timer loops).
struct CharacterAnimState {
    shape: TeamShape,
    last_state: CharacterState,
    active_move: Option<(CharacterMove, Instant)>,
    working_epoch: Option<Instant>,
    hovered: bool,
    rng_seed: u64,
}

impl CharacterAnimState {
    fn new(shape: TeamShape, initial_state: CharacterState, key_seed: u64) -> Self {
        Self {
            shape,
            last_state: initial_state,
            active_move: None,
            working_epoch: (initial_state == CharacterState::Working).then(Instant::now),
            hovered: false,
            rng_seed: key_seed ^ 0x9e37_79b9_7f4a_7c15,
        }
    }

    fn next_unit(&mut self) -> f32 {
        // Simple xorshift64 for lightweight deterministic personality pacing without rand dep.
        let mut x = self.rng_seed;
        if x == 0 {
            x = 0x517c_c1b7_2722_0a95;
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_seed = x;
        ((x >> 40) as f32) / ((1u64 << 24) as f32)
    }

    fn start_move(&mut self, mv: CharacterMove, now: Instant) {
        self.active_move = Some((mv, now));
    }

    fn sync_in_paint(
        &mut self,
        shape: TeamShape,
        next_state: CharacterState,
        animated: bool,
        now: Instant,
    ) {
        self.shape = shape;
        if let Some((mv, started)) = self.active_move
            && now.saturating_duration_since(started) >= mv.duration()
        {
            self.active_move = None;
        }

        if next_state != self.last_state {
            self.last_state = next_state;
            if animated {
                match next_state {
                    CharacterState::Done => self.start_move(CharacterMove::Happy, now),
                    CharacterState::Stuck => self.start_move(CharacterMove::Shake, now),
                    CharacterState::Waiting => self.start_move(CharacterMove::Attend, now),
                    _ => {}
                }
            } else {
                self.active_move = None;
            }
        }

        if next_state == CharacterState::Working && animated {
            self.working_epoch.get_or_insert(now);
        } else {
            self.working_epoch = None;
        }
    }
}

/// A Bot Teams character mark at a given size and live state.
#[derive(Debug, IntoElement)]
pub struct TeamCharacterMark {
    id: Option<ElementId>,
    shape: TeamShape,
    name: SharedString,
    size: f32,
    state: CharacterState,
    still: bool,
}

impl TeamCharacterMark {
    pub fn new(shape: TeamShape, name: impl Into<SharedString>) -> Self {
        Self {
            id: None,
            shape,
            name: name.into(),
            size: SIZE_ICON_SM,
            state: CharacterState::Idle,
            still: false,
        }
    }

    /// Overrides the element id used for keyed animation state when multiple marks share `name`.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The mark's edge in logical pixels; it is square.
    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    /// Live state driving orbital/particle effects and state gestures.
    pub fn state(mut self, state: CharacterState) -> Self {
        self.state = state;
        self
    }

    /// Keeps the character still (e.g. inside dense lists or form options). Hover still reacts unless reduced-motion is on.
    pub fn still(mut self, still: bool) -> Self {
        self.still = still;
        self
    }
}

impl RenderOnce for TeamCharacterMark {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let reduced = cx.reduce_motion();
        let animated = !reduced && !self.still && self.state != CharacterState::Unreachable;
        let palette = cx.theme().palette;
        let element_id = self.id.unwrap_or_else(|| {
            ElementId::from(SharedString::from(format!("team-character-{}", self.name)))
        });
        let shape = self.shape;
        let state_now = self.state;
        let key_seed = hash_name(self.name.as_ref()) ^ (shape as u64).wrapping_mul(0x9e37);

        let now_init = cx.background_executor().now();
        let anim = window.with_global_id(element_id.clone(), |global_id, window| {
            window.with_element_state::<Rc<RefCell<CharacterAnimState>>, _>(
                global_id,
                |existing, _| {
                    let state = existing.unwrap_or_else(|| {
                        Rc::new(RefCell::new(CharacterAnimState {
                            working_epoch: (state_now == CharacterState::Working)
                                .then_some(now_init),
                            ..CharacterAnimState::new(shape, state_now, key_seed)
                        }))
                    });
                    (state.clone(), state)
                },
            )
        });

        let effect = active_effect(shape, state_now, animated, self.size);
        let indicator = match state_now {
            CharacterState::Stuck => Some((
                Hsla::from(palette.agent.error),
                Hsla::from(palette.surface.canvas),
            )),
            CharacterState::Waiting => Some((
                Hsla::from(palette.agent.waiting),
                Hsla::from(palette.surface.canvas),
            )),
            _ => None,
        };
        let dimmed = state_now == CharacterState::Unreachable;

        let hover_anim = anim.clone();
        div()
            .id(element_id)
            .flex_none()
            .size(px(self.size))
            .role(Role::Image)
            .aria_label(self.name)
            .debug_selector(|| "team-character".to_owned())
            .on_hover(move |hovered, window, cx| {
                if reduced {
                    return;
                }
                let now = cx.background_executor().now();
                let started = {
                    let mut anim = hover_anim.borrow_mut();
                    let entered = *hovered && !anim.hovered;
                    anim.hovered = *hovered;
                    if entered
                        && anim.active_move.is_none()
                        && anim.last_state != CharacterState::Unreachable
                    {
                        let mv = pick_character_move(
                            anim.shape,
                            anim.last_state == CharacterState::Working,
                            anim.next_unit(),
                        );
                        anim.start_move(mv, now);
                        true
                    } else {
                        false
                    }
                };
                if started {
                    window.refresh();
                }
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        // Never paint or schedule frames when clipped or offscreen.
                        let content_mask = window.content_mask().bounds;
                        let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
                        let visible = bounds.size.width > px(0.)
                            && bounds.size.height > px(0.)
                            && bounds.intersects(&content_mask)
                            && bounds.intersects(&viewport);
                        if !visible {
                            return;
                        }

                        let now = cx.background_executor().now();
                        let (active_move, working_elapsed) = {
                            let mut anim = anim.borrow_mut();
                            anim.sync_in_paint(shape, state_now, animated, now);
                            let mv = anim.active_move.and_then(|(mv, started)| {
                                let elapsed = now.saturating_duration_since(started);
                                (elapsed < mv.duration()).then_some((
                                    mv,
                                    elapsed.as_secs_f32() / mv.duration().as_secs_f32(),
                                ))
                            });
                            let work = anim
                                .working_epoch
                                .map(|epoch| now.saturating_duration_since(epoch).as_secs_f32());
                            (mv, work)
                        };

                        paint_character(
                            window,
                            bounds,
                            shape,
                            effect,
                            active_move,
                            working_elapsed,
                            indicator,
                            dimmed,
                        );

                        // Request frames ONLY inside leaf paint while actively animating and visible.
                        let needs_frame = !reduced
                            && (active_move.is_some()
                                || (animated && state_now == CharacterState::Working));
                        if needs_frame {
                            #[cfg(test)]
                            FRAME_REQUESTS.with(|count| count.set(count.get() + 1));
                            window.request_animation_frame();
                        }
                    },
                )
                .size_full(),
            )
    }
}

fn hash_name(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in name.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

/// Computed per-frame transform offsets in `64 x 64` grid space.
#[derive(Clone, Copy, Debug, Default)]
struct MotionPose {
    body_translate: (f32, f32),
    body_rotate_deg: f32,
    body_scale: (f32, f32),
    eyes_translate: (f32, f32),
    eyes_scale: (f32, f32),
    eye_cross_dx: f32,
    happy_eyes: bool,
}

impl MotionPose {
    fn identity() -> Self {
        Self {
            body_translate: (0.0, 0.0),
            body_rotate_deg: 0.0,
            body_scale: (1.0, 1.0),
            eyes_translate: (0.0, 0.0),
            eyes_scale: (1.0, 1.0),
            eye_cross_dx: 0.0,
            happy_eyes: false,
        }
    }
}

fn compute_pose(
    active_move: Option<(CharacterMove, f32)>,
    working_secs: Option<f32>,
) -> MotionPose {
    let mut pose = MotionPose::identity();
    if let Some(secs) = working_secs {
        // `.bc-working .bc-body { animation: bc-lean 1s ease-in-out infinite; }`
        let wave = 0.5 - 0.5 * (secs * TAU).cos();
        pose.body_rotate_deg += 5.0 + 3.0 * wave;
        pose.body_translate.0 += wave;
    }
    if let Some((mv, t)) = active_move {
        let t = t.clamp(0.0, 1.0);
        match mv {
            CharacterMove::Blink => {
                // 2 blinks over 600ms (0.28s each)
                let sub = (t * 2.0).fract();
                let open = 1.0 - 0.92 * triangle_wave(sub);
                pose.eyes_scale.1 *= open;
            }
            CharacterMove::Look => {
                // 0 -> -4 (25..45%) -> +4 (60..85%) -> 0
                let dx = if t < 0.25 {
                    -4.0 * ease_in_out(t / 0.25)
                } else if t < 0.45 {
                    -4.0
                } else if t < 0.60 {
                    -4.0 + 8.0 * ease_in_out((t - 0.45) / 0.15)
                } else if t < 0.85 {
                    4.0
                } else {
                    4.0 * (1.0 - ease_in_out((t - 0.85) / 0.15))
                };
                pose.eyes_translate.0 += dx;
            }
            CharacterMove::Hop => {
                let (dy, sy) = if t < 0.12 {
                    (0.0, 1.0 - 0.10 * (t / 0.12))
                } else if t < 0.45 {
                    let u = ease_out((t - 0.12) / 0.33);
                    (-9.0 * u, 0.90 + 0.14 * u)
                } else if t < 0.80 {
                    let u = ease_in_out((t - 0.45) / 0.35);
                    (-9.0 * (1.0 - u), 1.04 - 0.09 * u)
                } else {
                    let u = (t - 0.80) / 0.20;
                    (0.0, 0.95 + 0.05 * u)
                };
                pose.body_translate.1 += dy;
                pose.body_scale.1 *= sy;
            }
            CharacterMove::Happy => {
                pose.happy_eyes = true;
                let s = 1.0 + 0.04 * triangle_wave(t);
                pose.body_scale.0 *= s;
                pose.body_scale.1 *= s;
            }
            CharacterMove::Breathe => {
                let s = 1.0 + 0.04 * triangle_wave(t);
                pose.body_scale.0 *= s;
                pose.body_scale.1 *= s;
            }
            CharacterMove::Tilt => {
                let angle = if t < 0.30 {
                    -8.0 * ease_in_out(t / 0.30)
                } else if t < 0.70 {
                    -8.0
                } else {
                    -8.0 * (1.0 - ease_in_out((t - 0.70) / 0.30))
                };
                pose.body_rotate_deg += angle;
            }
            CharacterMove::Cross => {
                let dx = if t < 0.25 {
                    3.0 * ease_in_out(t / 0.25)
                } else if t < 0.75 {
                    3.0
                } else {
                    3.0 * (1.0 - ease_in_out((t - 0.75) / 0.25))
                };
                pose.eye_cross_dx += dx;
            }
            CharacterMove::Doze => {
                let hold = if t < 0.30 {
                    ease_in_out(t / 0.30)
                } else if t < 0.75 {
                    1.0
                } else {
                    1.0 - ease_in_out((t - 0.75) / 0.25)
                };
                pose.eyes_scale.1 *= 1.0 - 0.88 * hold;
                pose.body_rotate_deg += 4.0 * hold;
                pose.body_translate.1 += hold;
            }
            CharacterMove::Shake => {
                let dx = if t < 0.15 {
                    -3.0 * (t / 0.15)
                } else if t < 0.35 {
                    -3.0 + 6.0 * ((t - 0.15) / 0.20)
                } else if t < 0.55 {
                    3.0 - 5.0 * ((t - 0.35) / 0.20)
                } else if t < 0.75 {
                    -2.0 + 4.0 * ((t - 0.55) / 0.20)
                } else {
                    2.0 * (1.0 - (t - 0.75) / 0.25)
                };
                pose.body_translate.0 += dx;
            }
            CharacterMove::Attend => {
                let hold = if t < 0.20 {
                    ease_in_out(t / 0.20)
                } else if t < 0.80 {
                    1.0
                } else {
                    1.0 - ease_in_out((t - 0.80) / 0.20)
                };
                pose.eyes_translate.1 += 3.0 * hold;
                let s = 1.0 + 0.12 * hold;
                pose.eyes_scale.0 *= s;
                pose.eyes_scale.1 *= s;
            }
        }
    }
    pose
}

fn triangle_wave(t: f32) -> f32 {
    0.5 - 0.5 * (t * TAU).cos()
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

#[allow(clippy::too_many_arguments)]
fn paint_character(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    shape: TeamShape,
    effect: Option<ActiveEffect>,
    active_move: Option<(CharacterMove, f32)>,
    working_secs: Option<f32>,
    indicator: Option<(Hsla, Hsla)>,
    dimmed: bool,
) {
    #[cfg(test)]
    PAINTS.with(|count| count.set(count.get() + 1));
    let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let size = f32::from(bounds.size.width);
    let scale = size / GRID;
    let alpha = if dimmed { 0.45 } else { 1.0 };
    let mut body_color: Hsla = shape.color().into();
    body_color.a *= alpha;
    let mut eye_color: Hsla = EYE_COLOR.into();
    eye_color.a *= alpha;
    let mut effect_color: Hsla = shape.effect_color().into();
    effect_color.a *= alpha;

    let pose = compute_pose(active_move, working_secs);
    let secs = working_secs.unwrap_or(0.0);

    // Aura or back-layer orbital/particle effect.
    match effect {
        Some(ActiveEffect::Aura) => {
            paint_aura(window, origin, scale, body_color);
        }
        Some(ActiveEffect::Effect(fx)) => {
            paint_marks(window, origin, size, fx, effect_color, secs, true);
            paint_orbits(window, origin, size, fx, effect_color, secs, true);
        }
        None => {}
    }

    // Body + eyes transformed around BODY_PIVOT.
    paint_body(window, origin, scale, shape, body_color, pose);
    paint_eyes(window, origin, scale, shape, eye_color, pose);

    // Front-layer orbital/particle effect.
    if let Some(ActiveEffect::Effect(fx)) = effect {
        paint_orbits(window, origin, size, fx, effect_color, secs, false);
        paint_marks(window, origin, size, fx, effect_color, secs, false);
    }

    // Non-motion state badge for Stuck / Waiting so state never depends on motion alone.
    if let Some((dot_color, knockout)) = indicator {
        let cx = origin.0 + 54.0 * scale;
        let cy = origin.1 + 54.0 * scale;
        let outer = (9.5 * scale).max(4.5);
        let inner = (6.5 * scale).max(3.0);
        paint_disc(window, cx, cy, outer, knockout);
        paint_disc(window, cx, cy, inner, dot_color);
    }
}

fn transform_body_point(
    origin: (f32, f32),
    scale: f32,
    pose: MotionPose,
    gx: f32,
    gy: f32,
) -> Point<Pixels> {
    let px_rel = (gx - BODY_PIVOT.0) * pose.body_scale.0;
    let py_rel = (gy - BODY_PIVOT.1) * pose.body_scale.1;
    let rad = pose.body_rotate_deg.to_radians();
    let (sin, cos) = rad.sin_cos();
    let rx = px_rel * cos - py_rel * sin;
    let ry = px_rel * sin + py_rel * cos;
    let final_gx = BODY_PIVOT.0 + rx + pose.body_translate.0;
    let final_gy = BODY_PIVOT.1 + ry + pose.body_translate.1;
    point(
        px(origin.0 + final_gx * scale),
        px(origin.1 + final_gy * scale),
    )
}

fn paint_body(
    window: &mut Window,
    origin: (f32, f32),
    scale: f32,
    shape: TeamShape,
    color: Hsla,
    pose: MotionPose,
) {
    let pt = |gx: f32, gy: f32| transform_body_point(origin, scale, pose, gx, gy);

    // Build fill path.
    let mut fill = PathBuilder::fill();
    match shape {
        TeamShape::Square => {
            // Rounded 48x48 square (x: 8..56, y: 8..56, corner r=14).
            let r = 14.0;
            let k = r * 0.552_284_7;
            fill.move_to(pt(22.0, 8.0));
            fill.line_to(pt(42.0, 8.0));
            fill.cubic_bezier_to(pt(56.0, 22.0), pt(42.0 + k, 8.0), pt(56.0, 22.0 - k));
            fill.line_to(pt(56.0, 42.0));
            fill.cubic_bezier_to(pt(42.0, 56.0), pt(56.0, 42.0 + k), pt(42.0 + k, 56.0));
            fill.line_to(pt(22.0, 56.0));
            fill.cubic_bezier_to(pt(8.0, 42.0), pt(22.0 - k, 56.0), pt(8.0, 42.0 + k));
            fill.line_to(pt(8.0, 22.0));
            fill.cubic_bezier_to(pt(22.0, 8.0), pt(8.0, 22.0 - k), pt(22.0 - k, 8.0));
            fill.close();
        }
        TeamShape::Circle => {
            let r = 24.0;
            let k = r * 0.552_284_7;
            fill.move_to(pt(32.0, 8.0));
            fill.cubic_bezier_to(pt(56.0, 32.0), pt(32.0 + k, 8.0), pt(56.0, 32.0 - k));
            fill.cubic_bezier_to(pt(32.0, 56.0), pt(56.0, 32.0 + k), pt(32.0 + k, 56.0));
            fill.cubic_bezier_to(pt(8.0, 32.0), pt(32.0 - k, 56.0), pt(8.0, 32.0 + k));
            fill.cubic_bezier_to(pt(32.0, 8.0), pt(8.0, 32.0 - k), pt(32.0 - k, 8.0));
            fill.close();
        }
        TeamShape::Triangle => {
            fill.move_to(pt(32.0, 12.0));
            fill.line_to(pt(53.0, 48.0));
            fill.line_to(pt(11.0, 48.0));
            fill.close();
        }
        TeamShape::Hexagon => {
            fill.move_to(pt(32.0, 9.0));
            fill.line_to(pt(53.0, 21.0));
            fill.line_to(pt(53.0, 43.0));
            fill.line_to(pt(32.0, 55.0));
            fill.line_to(pt(11.0, 43.0));
            fill.line_to(pt(11.0, 21.0));
            fill.close();
        }
        TeamShape::Diamond => {
            fill.move_to(pt(32.0, 10.0));
            fill.line_to(pt(54.0, 32.0));
            fill.line_to(pt(32.0, 54.0));
            fill.line_to(pt(10.0, 32.0));
            fill.close();
        }
        TeamShape::Blob => {
            // M32 8C48 8 56 18 56 32C56 48 46 56 32 56C18 56 8 48 8 34C8 18 18 8 32 8Z
            fill.move_to(pt(32.0, 8.0));
            fill.cubic_bezier_to(pt(56.0, 32.0), pt(48.0, 8.0), pt(56.0, 18.0));
            fill.cubic_bezier_to(pt(32.0, 56.0), pt(56.0, 48.0), pt(46.0, 56.0));
            fill.cubic_bezier_to(pt(8.0, 34.0), pt(18.0, 56.0), pt(8.0, 48.0));
            fill.cubic_bezier_to(pt(32.0, 8.0), pt(8.0, 18.0), pt(18.0, 8.0));
            fill.close();
        }
    }
    if let Ok(path) = fill.build() {
        window.paint_path(path, color);
    }

    if shape.rounded_stroke() {
        let stroke_w = ROUNDED_STROKE_WIDTH * scale * pose.body_scale.0;
        let mut stroke = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
            line_width: stroke_w,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
        }));
        match shape {
            TeamShape::Triangle => {
                stroke.move_to(pt(32.0, 12.0));
                stroke.line_to(pt(53.0, 48.0));
                stroke.line_to(pt(11.0, 48.0));
                stroke.close();
            }
            TeamShape::Hexagon => {
                stroke.move_to(pt(32.0, 9.0));
                stroke.line_to(pt(53.0, 21.0));
                stroke.line_to(pt(53.0, 43.0));
                stroke.line_to(pt(32.0, 55.0));
                stroke.line_to(pt(11.0, 43.0));
                stroke.line_to(pt(11.0, 21.0));
                stroke.close();
            }
            TeamShape::Diamond => {
                stroke.move_to(pt(32.0, 10.0));
                stroke.line_to(pt(54.0, 32.0));
                stroke.line_to(pt(32.0, 54.0));
                stroke.line_to(pt(10.0, 32.0));
                stroke.close();
            }
            _ => {}
        }
        if let Ok(path) = stroke.build() {
            window.paint_path(path, color);
        }
    }
}

fn paint_eyes(
    window: &mut Window,
    origin: (f32, f32),
    scale: f32,
    shape: TeamShape,
    color: Hsla,
    pose: MotionPose,
) {
    let eyes = shape.eyes();
    if pose.happy_eyes {
        let stroke_w = (HAPPY_EYE_STROKE_WIDTH * scale).max(1.0);
        for eye in eyes {
            let mut stroke = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
                line_width: stroke_w,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
            }));
            let start = transform_body_point(origin, scale, pose, eye.x - 5.0, eye.y + 2.0);
            let ctrl = transform_body_point(origin, scale, pose, eye.x, eye.y - 5.0);
            let end = transform_body_point(origin, scale, pose, eye.x + 5.0, eye.y + 2.0);
            stroke.move_to(start);
            stroke.curve_to(end, ctrl);
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        }
        return;
    }

    for (idx, eye) in eyes.iter().enumerate() {
        let cross_dx = if idx == 0 {
            pose.eye_cross_dx
        } else {
            -pose.eye_cross_dx
        };
        let eye_pt = |lx: f32, ly: f32| -> Point<Pixels> {
            // 1. Scale around origin by placement scale
            let sx = lx * eye.scale_x;
            let sy = ly * eye.scale_y;
            // 2. Rotate by placement rotation
            let rad = eye.rotate_deg.to_radians();
            let (sin, cos) = rad.sin_cos();
            let rx = sx * cos - sy * sin;
            let ry = sx * sin + sy * cos;
            // 3. Apply eye motion (look / blink / attend / cross) in grid coords around (32, 32)
            let gx_pre = eye.x + rx;
            let gy_pre = eye.y + ry;
            let gx = CENTER.0
                + (gx_pre - CENTER.0) * pose.eyes_scale.0
                + pose.eyes_translate.0
                + cross_dx;
            let gy = CENTER.1 + (gy_pre - CENTER.1) * pose.eyes_scale.1 + pose.eyes_translate.1;
            // 4. Apply whole-body transform
            transform_body_point(origin, scale, pose, gx, gy)
        };

        // BOT_TEAM_EYE_PATH:
        // M0-5 C2.6-5.2 3.6-2.4 3.2.6 C2.9 3.6 1.4 5-.4 4.8 C-2.6 4.6-3.6 2.2-3.2-.8 C-2.9-3.4-1.8-4.9 0-5Z
        let mut path = PathBuilder::fill();
        path.move_to(eye_pt(0.0, -5.0));
        path.cubic_bezier_to(eye_pt(3.2, 0.6), eye_pt(2.6, -5.2), eye_pt(3.6, -2.4));
        path.cubic_bezier_to(eye_pt(-0.4, 4.8), eye_pt(2.9, 3.6), eye_pt(1.4, 5.0));
        path.cubic_bezier_to(eye_pt(-3.2, -0.8), eye_pt(-2.6, 4.6), eye_pt(-3.6, 2.2));
        path.cubic_bezier_to(eye_pt(0.0, -5.0), eye_pt(-2.9, -3.4), eye_pt(-1.8, -4.9));
        path.close();
        if let Ok(built) = path.build() {
            window.paint_path(built, color);
        }
    }
}

fn paint_aura(window: &mut Window, origin: (f32, f32), scale: f32, color: Hsla) {
    let cx = origin.0 + CENTER.0 * scale;
    let cy = origin.1 + CENTER.1 * scale;
    for (radius_grid, alpha) in [(38.0, 0.14), (32.0, 0.24), (27.0, 0.32)] {
        let mut c = color;
        c.a *= alpha;
        paint_disc(window, cx, cy, radius_grid * scale, c);
    }
}

fn paint_disc(window: &mut Window, cx: f32, cy: f32, r: f32, color: Hsla) {
    let k = r * 0.552_284_7;
    let mut path = PathBuilder::fill();
    path.move_to(point(px(cx), px(cy - r)));
    path.cubic_bezier_to(
        point(px(cx + r), px(cy)),
        point(px(cx + k), px(cy - r)),
        point(px(cx + r), px(cy - k)),
    );
    path.cubic_bezier_to(
        point(px(cx), px(cy + r)),
        point(px(cx + r), px(cy + k)),
        point(px(cx + k), px(cy + r)),
    );
    path.cubic_bezier_to(
        point(px(cx - r), px(cy)),
        point(px(cx - k), px(cy + r)),
        point(px(cx - r), px(cy + k)),
    );
    path.cubic_bezier_to(
        point(px(cx), px(cy - r)),
        point(px(cx - r), px(cy - k)),
        point(px(cx - k), px(cy - r)),
    );
    path.close();
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

/// Maps a local orbit parameter `t` (radians) on the squashed ellipse `(32 * 1.36, 32 * 0.36)`
/// rotated by `angle_deg` around `CENTER` into window pixels.
fn orbit_point(
    origin: (f32, f32),
    scale: f32,
    angle_deg: f32,
    t: f32,
    radius: f32,
) -> Point<Pixels> {
    let lx = radius * t.cos() * 1.36;
    let ly = radius * t.sin() * 0.36;
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let gx = CENTER.0 + lx * cos - ly * sin;
    let gy = CENTER.1 + lx * sin + ly * cos;
    point(px(origin.0 + gx * scale), px(origin.1 + gy * scale))
}

fn paint_orbits(
    window: &mut Window,
    origin: (f32, f32),
    size: f32,
    effect: CharacterEffect,
    color: Hsla,
    secs: f32,
    back_layer: bool,
) {
    let scale = size / GRID;
    let compact = size <= COMPACT_EFFECT_MAX_SIZE;
    let orbit_radius = if compact { 22.0 } else { 32.0 };
    let band_radius = if compact { 21.0 } else { 31.0 };
    let count = match effect {
        CharacterEffect::Rainbow => 3,
        CharacterEffect::Electrons | CharacterEffect::Bands | CharacterEffect::Dashes => 2,
        CharacterEffect::Bolts | CharacterEffect::Sparkles => return,
    };

    // Parameter interval: back half is sin(t) < 0 -> [PI, TAU], front half is [0, PI].
    let (t_start, t_end) = if back_layer { (PI, TAU) } else { (0.0, PI) };

    for (index, &angle) in ORBIT_ANGLES.iter().take(count).enumerate() {
        match effect {
            CharacterEffect::Rainbow => {
                let spin_period = match index {
                    0 => 1.1,
                    1 => -1.5,
                    _ => 0.9,
                };
                let spin = secs / spin_period;
                let segments = 18;
                let width = (3.2 * scale).max(1.2);
                for seg in 0..segments {
                    let t0 = t_start + (t_end - t_start) * (seg as f32 / segments as f32);
                    let t1 = t_start + (t_end - t_start) * ((seg + 1) as f32 / segments as f32);
                    let tm = 0.5 * (t0 + t1);
                    let u = ((tm / TAU) + spin).rem_euclid(1.0);
                    let seg_color = sample_rainbow(u, color.a);
                    stroke_orbit_arc(
                        window,
                        origin,
                        scale,
                        angle,
                        orbit_radius,
                        t0,
                        t1,
                        width,
                        seg_color,
                    );
                }
            }
            CharacterEffect::Electrons => {
                let mut ring_color = color;
                ring_color.a *= 0.6;
                stroke_orbit_arc(
                    window,
                    origin,
                    scale,
                    angle,
                    orbit_radius,
                    t_start,
                    t_end,
                    (1.8 * scale).max(1.0),
                    ring_color,
                );
                // Electron particle
                let period = if index == 1 { -1.35 } else { 1.0 };
                let phase = (secs / period) * TAU;
                let in_back = phase.sin() < 0.0;
                if in_back == back_layer {
                    let pt = orbit_point(origin, scale, angle, phase, orbit_radius);
                    paint_disc(
                        window,
                        f32::from(pt.x),
                        f32::from(pt.y),
                        (3.4 * scale).max(1.8),
                        color,
                    );
                }
            }
            CharacterEffect::Bands => {
                // `.bc-pulse`: opacity 0.45..0.95 over 1s
                let wave = 0.5 - 0.5 * (secs * TAU).cos();
                let mut band_color = color;
                band_color.a *= 0.45 + 0.50 * wave;
                stroke_orbit_arc(
                    window,
                    origin,
                    scale,
                    angle,
                    band_radius,
                    t_start,
                    t_end,
                    (7.0 * scale).max(2.0),
                    band_color,
                );
            }
            CharacterEffect::Dashes => {
                let spin_period = if index == 1 { -1.5 } else { 1.1 };
                let spin_rad = (secs / spin_period) * TAU;
                // Dash 16 / gap 11 around perimeter ~ 2*PI*32 = 201 => ~7.4 dashes per ring
                let dashes = 7usize;
                let width = (2.6 * scale).max(1.2);
                let span = TAU / dashes as f32;
                let dash_frac = 16.0 / (16.0 + 11.0);
                for k in 0..dashes {
                    let a0 = (k as f32) * span + spin_rad;
                    let a1 = a0 + span * dash_frac;
                    paint_wrapped_dash(
                        window,
                        origin,
                        scale,
                        angle,
                        orbit_radius,
                        a0,
                        a1,
                        back_layer,
                        width,
                        color,
                    );
                }
            }
            CharacterEffect::Bolts | CharacterEffect::Sparkles => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_wrapped_dash(
    window: &mut Window,
    origin: (f32, f32),
    scale: f32,
    angle: f32,
    radius: f32,
    a0: f32,
    a1: f32,
    back_layer: bool,
    width: f32,
    color: Hsla,
) {
    let steps = 8usize;
    let mut current: Option<PathBuilder> = None;
    for i in 0..=steps {
        let t = a0 + (a1 - a0) * (i as f32 / steps as f32);
        let in_back = t.sin() < 0.0;
        if in_back == back_layer {
            let pt = orbit_point(origin, scale, angle, t, radius);
            if let Some(ref mut path) = current {
                path.line_to(pt);
            } else {
                let mut path =
                    PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
                        line_width: width,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        miter_limit: 4.0,
                    }));
                path.move_to(pt);
                current = Some(path);
            }
        } else if let Some(path) = current.take()
            && let Ok(built) = path.build()
        {
            window.paint_path(built, color);
        }
    }
    if let Some(path) = current.take()
        && let Ok(built) = path.build()
    {
        window.paint_path(built, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_orbit_arc(
    window: &mut Window,
    origin: (f32, f32),
    scale: f32,
    angle_deg: f32,
    radius: f32,
    t0: f32,
    t1: f32,
    width: f32,
    color: Hsla,
) {
    let steps = 16usize;
    let mut path = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    }));
    for step in 0..=steps {
        let t = t0 + (t1 - t0) * (step as f32 / steps as f32);
        let pt = orbit_point(origin, scale, angle_deg, t, radius);
        if step == 0 {
            path.move_to(pt);
        } else {
            path.line_to(pt);
        }
    }
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

fn sample_rainbow(u: f32, alpha: f32) -> Hsla {
    let scaled = u.clamp(0.0, 1.0) * (RAINBOW.len() - 1) as f32;
    let idx = (scaled.floor() as usize).min(RAINBOW.len() - 2);
    let frac = scaled - idx as f32;
    let a: Hsla = RAINBOW[idx].into();
    let b: Hsla = RAINBOW[idx + 1].into();
    let mut mixed = a.blend(b.opacity(frac));
    // Linear RGB/HSLA blend fallback: interpolate channels directly for smooth stops
    mixed.h = lerp_hue(a.h, b.h, frac);
    mixed.s = a.s + (b.s - a.s) * frac;
    mixed.l = a.l + (b.l - a.l) * frac;
    mixed.a = alpha;
    mixed
}

fn lerp_hue(a: f32, b: f32, t: f32) -> f32 {
    let diff = (b - a + 0.5).rem_euclid(1.0) - 0.5;
    (a + diff * t).rem_euclid(1.0)
}

type MarkPlace = (f32, f32, f32, f32, f32);

fn mark_places(compact: bool, back_layer: bool) -> &'static [MarkPlace] {
    const BACK_FULL: [MarkPlace; 3] = [
        (-2.0, 10.0, -25.0, 1.1, 0.0),
        (66.0, 16.0, 20.0, 1.2, -0.2),
        (68.0, 52.0, 35.0, 0.9, -0.45),
    ];
    const FRONT_FULL: [MarkPlace; 1] = [(8.0, 56.0, 200.0, 0.9, -0.65)];
    const BACK_COMPACT: [MarkPlace; 3] = [
        (6.5, 11.5, -25.0, 0.9, 0.0),
        (56.5, 13.0, 20.0, 0.9, -0.2),
        (55.0, 52.0, 35.0, 0.85, -0.45),
    ];
    const FRONT_COMPACT: [MarkPlace; 1] = [(8.5, 53.5, 200.0, 0.85, -0.65)];

    match (compact, back_layer) {
        (true, true) => &BACK_COMPACT,
        (true, false) => &FRONT_COMPACT,
        (false, true) => &BACK_FULL,
        (false, false) => &FRONT_FULL,
    }
}

fn mark_polygon_grid(
    effect: CharacterEffect,
    place: MarkPlace,
    secs: f32,
) -> Option<(f32, Vec<(f32, f32)>)> {
    let (gx, gy, rot, mark_scale, delay) = place;
    let (local_scale, opacity) = match effect {
        CharacterEffect::Bolts => {
            // `.bc-zap`: 0.85s cycle
            let phase = ((secs - delay) / 0.85).rem_euclid(1.0);
            if phase < 0.18 {
                (1.0, 1.0)
            } else if phase < 0.30 {
                (1.0, 0.25)
            } else if phase < 0.45 {
                (1.15, 1.0)
            } else {
                (1.0, 0.0)
            }
        }
        CharacterEffect::Sparkles => {
            // `.bc-twinkle`: 0.9s ease-in-out
            let phase = ((secs - delay) / 0.90).rem_euclid(1.0);
            let wave = triangle_wave(phase);
            (0.55 + 0.55 * wave, 0.25 + 0.75 * wave)
        }
        _ => return None,
    };
    if opacity <= 0.01 {
        return None;
    }

    let pts: &[(f32, f32)] = match effect {
        // M3-9 L-4 1 h4 l-3 8 L6-2 H2 Z => (3,-9), (-4,1), (0,1), (-3,9), (6,-2), (2,-2)
        CharacterEffect::Bolts => &[
            (3.0, -9.0),
            (-4.0, 1.0),
            (0.0, 1.0),
            (-3.0, 9.0),
            (6.0, -2.0),
            (2.0, -2.0),
        ],
        // M0-6 l1.6 4.4 L6 0 1.6 1.6 0 6 -1.6 1.6 -6 0 -1.6-1.6 Z
        CharacterEffect::Sparkles => &[
            (0.0, -6.0),
            (1.6, -1.6),
            (6.0, 0.0),
            (1.6, 1.6),
            (0.0, 6.0),
            (-1.6, 1.6),
            (-6.0, 0.0),
            (-1.6, -1.6),
        ],
        _ => return None,
    };

    let (sin, cos) = rot.to_radians().sin_cos();
    let total_scale = mark_scale * local_scale;
    let vertices = pts
        .iter()
        .map(|&(mx, my)| {
            let sx = mx * total_scale;
            let sy = my * total_scale;
            let rx = sx * cos - sy * sin;
            let ry = sx * sin + sy * cos;
            (gx + rx, gy + ry)
        })
        .collect();
    Some((opacity, vertices))
}

fn paint_marks(
    window: &mut Window,
    origin: (f32, f32),
    size: f32,
    effect: CharacterEffect,
    color: Hsla,
    secs: f32,
    back_layer: bool,
) {
    if !matches!(effect, CharacterEffect::Bolts | CharacterEffect::Sparkles) {
        return;
    }
    let scale = size / GRID;
    let compact = size <= COMPACT_EFFECT_MAX_SIZE;

    for &place in mark_places(compact, back_layer) {
        let Some((opacity, vertices)) = mark_polygon_grid(effect, place, secs) else {
            continue;
        };
        let mut mark_color = match effect {
            CharacterEffect::Bolts => Hsla::from(BOLT_COLOR),
            _ => color,
        };
        mark_color.a *= opacity;

        let mut path = PathBuilder::fill();
        for (i, (gx, gy)) in vertices.into_iter().enumerate() {
            let p = point(px(origin.0 + gx * scale), px(origin.1 + gy * scale));
            if i == 0 {
                path.move_to(p);
            } else {
                path.line_to(p);
            }
        }
        path.close();
        let _ = Transform::default();
        if let Ok(built) = path.build() {
            window.paint_path(built, mark_color);
        }
    }
}

#[cfg(test)]
thread_local! {
    static FRAME_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PAINTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AnyView, AppContext, Context, Entity, Render, StyleRefinement, TestAppContext,
        VisualTestContext,
    };

    fn take_frame_requests() -> usize {
        FRAME_REQUESTS.with(|count| count.replace(0))
    }

    fn take_paint_count() -> usize {
        PAINTS.with(|count| count.replace(0))
    }

    #[test]
    fn all_six_shapes_have_distinct_colors_and_effects() {
        let mut colors = Vec::new();
        let mut effects = Vec::new();
        for shape in TeamShape::ALL {
            colors.push(shape.color());
            effects.push(shape.working_effect());
        }
        assert_eq!(TeamShape::ALL.len(), 6);
        for i in 0..6 {
            for j in (i + 1)..6 {
                assert_ne!(colors[i], colors[j], "duplicate color");
                assert_ne!(effects[i], effects[j], "duplicate effect");
            }
        }
    }

    #[test]
    fn eyes_sit_well_inside_64_grid_for_every_shape() {
        for shape in TeamShape::ALL {
            for eye in shape.eyes() {
                assert!(
                    (12.0..=52.0).contains(&eye.x) && (12.0..=52.0).contains(&eye.y),
                    "{shape:?} eye {eye:?} out of bounds"
                );
            }
        }
    }

    #[test]
    fn working_character_never_picks_doze() {
        for sample in [0.0, 0.1, 0.25, 0.5, 0.75, 0.99] {
            for shape in TeamShape::ALL {
                assert_ne!(
                    pick_character_move(shape, true, sample),
                    CharacterMove::Doze,
                    "{shape:?} dozed while working at {sample}"
                );
            }
        }
    }

    #[test]
    fn active_effect_uses_aura_when_small_or_not_animated() {
        assert_eq!(
            active_effect(TeamShape::Square, CharacterState::Idle, true, 32.0),
            None
        );
        assert_eq!(
            active_effect(TeamShape::Square, CharacterState::Unreachable, true, 32.0),
            None
        );
        assert_eq!(
            active_effect(TeamShape::Square, CharacterState::Working, true, 12.0),
            Some(ActiveEffect::Aura)
        );
        assert_eq!(
            active_effect(TeamShape::Square, CharacterState::Working, false, 32.0),
            Some(ActiveEffect::Aura)
        );
        assert_eq!(
            active_effect(TeamShape::Square, CharacterState::Working, true, 16.0),
            Some(ActiveEffect::Effect(CharacterEffect::Electrons))
        );
        assert_eq!(
            active_effect(TeamShape::Hexagon, CharacterState::Working, true, 20.0),
            Some(ActiveEffect::Effect(CharacterEffect::Bolts))
        );
        assert_eq!(
            active_effect(TeamShape::Square, CharacterState::Working, true, 24.0),
            Some(ActiveEffect::Effect(CharacterEffect::Electrons))
        );
    }

    #[test]
    fn compact_bolts_stay_inside_bounds_without_clipping() {
        for size in [16.0_f32, 20.0, 24.0] {
            let scale = size / GRID;
            let mut visible_bolts = 0usize;
            for step in 0..17 {
                let secs = step as f32 * 0.05;
                for back_layer in [true, false] {
                    for &place in mark_places(true, back_layer) {
                        let Some((_opacity, vertices)) =
                            mark_polygon_grid(CharacterEffect::Bolts, place, secs)
                        else {
                            continue;
                        };
                        visible_bolts += 1;
                        for (gx, gy) in vertices {
                            let px_x = gx * scale;
                            let px_y = gy * scale;
                            assert!(
                                (0.0..=size).contains(&px_x) && (0.0..=size).contains(&px_y),
                                "bolt vertex ({px_x}, {px_y}) out of {size}x{size} bounds"
                            );
                        }
                    }
                }
            }
            assert!(visible_bolts > 0, "bolts must be visible at {size}px");
        }
    }

    #[gpui::test]
    fn working_hexagon_at_20px_renders_and_requests_frames(cx: &mut TestAppContext) {
        let (_view, vcx) = cx.add_window_view(|_, _| MarkStage {
            shape: TeamShape::Hexagon,
            state: CharacterState::Working,
            size: 20.0,
        });
        take_frame_requests();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = vcx.debug_bounds("team-character").expect("20px mark drawn");
        assert_eq!(f32::from(bounds.size.width), 20.0);
        assert_eq!(f32::from(bounds.size.height), 20.0);
        assert!(take_frame_requests() > 0);
    }

    struct MarkStage {
        shape: TeamShape,
        state: CharacterState,
        size: f32,
    }

    impl gpui::Render for MarkStage {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            // Offset away from GPUI's default `(0, 0)` test pointer so resting tests stay unhovered.
            div().pl(px(48.)).pt(px(48.)).child(
                TeamCharacterMark::new(self.shape, "mara")
                    .size(self.size)
                    .state(self.state),
            )
        }
    }

    #[gpui::test]
    fn all_shapes_and_states_render_cleanly_in_gpui(cx: &mut TestAppContext) {
        for shape in TeamShape::ALL {
            for state in [
                CharacterState::Idle,
                CharacterState::Working,
                CharacterState::Waiting,
                CharacterState::Done,
                CharacterState::Stuck,
                CharacterState::Unreachable,
            ] {
                let (_view, vcx) = cx.add_window_view(|_, _| MarkStage {
                    shape,
                    state,
                    size: 28.0,
                });
                vcx.update(|window, cx| window.draw(cx).clear(cx));
                assert!(
                    vcx.debug_bounds("team-character").is_some(),
                    "{shape:?} in {state:?} failed to render"
                );
            }
        }
    }

    #[gpui::test]
    fn reduced_motion_renders_with_zero_animation_frames(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_view, vcx) = cx.add_window_view(|_, _| MarkStage {
            shape: TeamShape::Circle,
            state: CharacterState::Working,
            size: 28.0,
        });
        take_frame_requests();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(take_frame_requests(), 0);
        assert!(vcx.debug_bounds("team-character").is_some());
    }

    #[gpui::test]
    fn idle_character_requests_zero_animation_frames_while_resting(cx: &mut TestAppContext) {
        let (_view, vcx) = cx.add_window_view(|_, _| MarkStage {
            shape: TeamShape::Square,
            state: CharacterState::Idle,
            size: 28.0,
        });
        take_frame_requests();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(take_frame_requests(), 0);
    }

    #[gpui::test]
    fn working_character_requests_animation_frames_when_motion_enabled(cx: &mut TestAppContext) {
        let (_view, vcx) = cx.add_window_view(|_, _| MarkStage {
            shape: TeamShape::Hexagon,
            state: CharacterState::Working,
            size: 28.0,
        });
        take_frame_requests();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(take_frame_requests() > 0);
    }

    mod frame_renders_tests {
        use super::*;

        const FRAMES: usize = 20;

        #[derive(Default)]
        struct Renders {
            root: std::cell::Cell<usize>,
            parent: std::cell::Cell<usize>,
            sibling: std::cell::Cell<usize>,
        }

        impl Renders {
            fn reset(&self) {
                self.root.set(0);
                self.parent.set(0);
                self.sibling.set(0);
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

        struct FrameParent {
            renders: Rc<Renders>,
            shape: TeamShape,
            state: CharacterState,
            still: bool,
            offset_x: f32,
            clipped: bool,
        }

        impl Render for FrameParent {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.parent.set(self.renders.parent.get() + 1);
                let mark = TeamCharacterMark::new(self.shape, "mara")
                    .size(28.0)
                    .state(self.state)
                    .still(self.still);
                let content = div().pl(px(self.offset_x)).pt(px(48.)).child(mark);
                if self.clipped {
                    div()
                        .size(px(32.))
                        .overflow_hidden()
                        .child(div().pt(px(120.)).child(content))
                } else {
                    content
                }
            }
        }

        struct FrameRoot {
            renders: Rc<Renders>,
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

        fn run_frames(cx: &mut VisualTestContext, frames: usize) {
            for _ in 0..frames {
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                });
                cx.run_until_parked();
            }
        }

        fn framed_character(
            cx: &mut TestAppContext,
            state: CharacterState,
            still: bool,
            offset_x: f32,
            clipped: bool,
            cache_sibling: bool,
        ) -> (
            Entity<FrameRoot>,
            Entity<FrameParent>,
            Rc<Renders>,
            &mut VisualTestContext,
        ) {
            let renders = Rc::new(Renders::default());
            let shared = renders.clone();
            let (root, cx) = cx.add_window_view(move |_, cx| {
                let sibling = cx.new(|_| FrameSibling {
                    renders: shared.clone(),
                });
                let parent = cx.new(|_| FrameParent {
                    renders: shared.clone(),
                    shape: TeamShape::Hexagon,
                    state,
                    still,
                    offset_x,
                    clipped,
                });
                FrameRoot {
                    renders: shared,
                    sibling,
                    parent,
                    cache_sibling,
                }
            });
            let parent = root.read_with(cx, |root, _| root.parent.clone());
            (root, parent, renders, cx)
        }

        #[gpui::test]
        fn idle_character_has_zero_background_ticks_and_zero_repaints(cx: &mut TestAppContext) {
            let (_root, _parent, renders, cx) =
                framed_character(cx, CharacterState::Idle, false, 48.0, false, true);
            renders.reset();
            take_frame_requests();
            take_paint_count();

            cx.executor().advance_clock(Duration::from_secs(35));
            cx.run_until_parked();
            run_frames(cx, FRAMES);

            assert_eq!(take_frame_requests(), 0);
            assert_eq!(take_paint_count(), 0);
            assert_eq!(renders.root.get(), 0);
            assert_eq!(renders.parent.get(), 0);
            assert_eq!(renders.sibling.get(), 0);
        }

        #[gpui::test]
        fn still_and_reduced_motion_working_characters_request_zero_frames(
            cx: &mut TestAppContext,
        ) {
            for (reduced, still) in [(false, true), (true, false)] {
                cx.update(|cx| cx.set_reduce_motion(reduced));
                let (_root, _parent, renders, cx) =
                    framed_character(cx, CharacterState::Working, still, 48.0, false, true);
                renders.reset();
                take_frame_requests();
                take_paint_count();

                run_frames(cx, FRAMES);

                assert_eq!(take_frame_requests(), 0);
                assert_eq!(take_paint_count(), 0);
                assert_eq!(renders.root.get(), 0);
                assert_eq!(renders.parent.get(), 0);
                assert_eq!(renders.sibling.get(), 0);
            }
        }

        #[gpui::test]
        fn offscreen_and_clipped_working_characters_request_zero_frames(cx: &mut TestAppContext) {
            for (offset_x, clipped) in [(5_000.0, false), (48.0, true)] {
                let (_root, _parent, renders, cx) =
                    framed_character(cx, CharacterState::Working, false, offset_x, clipped, true);
                renders.reset();
                take_frame_requests();
                take_paint_count();

                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert_eq!(take_frame_requests(), 0);
                assert_eq!(take_paint_count(), 0);

                renders.reset();
                run_frames(cx, FRAMES);
                assert_eq!(take_frame_requests(), 0);
                assert_eq!(take_paint_count(), 0);
                assert_eq!(renders.root.get(), 0);
                assert_eq!(renders.parent.get(), 0);
                assert_eq!(renders.sibling.get(), 0);
            }
        }

        #[gpui::test]
        fn working_character_animates_with_bounded_paints_and_zero_cached_sibling_renders(
            cx: &mut TestAppContext,
        ) {
            let (_root, _parent, renders, cx) =
                framed_character(cx, CharacterState::Working, false, 48.0, false, true);
            renders.reset();
            take_frame_requests();
            take_paint_count();

            run_frames(cx, FRAMES);

            assert_eq!(take_paint_count(), FRAMES);
            assert_eq!(take_frame_requests(), FRAMES);
            assert_eq!(renders.sibling.get(), 0);
            assert!(renders.parent.get() <= FRAMES);
            assert!(renders.root.get() <= FRAMES);
        }

        #[gpui::test]
        fn transition_to_done_runs_bounded_gesture_then_stops(cx: &mut TestAppContext) {
            let (_root, parent, renders, cx) =
                framed_character(cx, CharacterState::Working, false, 48.0, false, true);
            parent.update(cx, |parent, cx| {
                parent.state = CharacterState::Done;
                cx.notify();
            });
            cx.run_until_parked();
            take_frame_requests();
            take_paint_count();

            // First frame after transitioning to Done schedules frames while Happy move plays.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(take_paint_count(), 1);
            assert_eq!(take_frame_requests(), 1);

            // Once Happy duration elapses, no further animation frames or repaints occur.
            cx.executor()
                .advance_clock(CharacterMove::Happy.duration() + Duration::from_millis(50));
            run_frames(cx, 1);
            take_frame_requests();
            take_paint_count();
            renders.reset();

            run_frames(cx, FRAMES);
            assert_eq!(take_frame_requests(), 0);
            assert_eq!(take_paint_count(), 0);
            assert_eq!(renders.root.get(), 0);
            assert_eq!(renders.parent.get(), 0);
            assert_eq!(renders.sibling.get(), 0);
        }
    }
}
