//! User-chosen accent derivation in OKLCH with WCAG contrast validation (design-system 6.4).
//!
//! Six documented presets (`lavender`, `blue`, `teal`, `rose`, `orange`, `graphite`) plus custom
//! `#rrggbb` seeds derive `accent.*`, `text.on-accent`, and `border.focus` per theme without
//! altering status, agent, diff, or terminal colours.

use crate::tokens::{AccentColors, Appearance, Color, Palette};

/// Near-black foreground option for `text.on-accent` (design-system 2.6 / 6.4).
const NEAR_BLACK: Color = Color::rgba8(0x14, 0x14, 0x1a, 1.0);
/// White foreground option for `text.on-accent`.
const WHITE: Color = Color::rgba8(0xff, 0xff, 0xff, 1.0);

/// Minimum WCAG contrast ratio for `text.on-accent` and `accent.fg`.
const CONTRAST_AA: f32 = 4.5;
/// Minimum WCAG contrast ratio for `border.focus` across all five surfaces.
const CONTRAST_FOCUS: f32 = 3.0;

/// OKLCH lightness step between `default`, `hover`, and `pressed`.
const LIGHTNESS_STEP: f32 = 0.035;
/// Maximum OKLCH chroma kept for the `graphite` preset.
const GRAPHITE_MAX_CHROMA: f32 = 0.03;

/// Blend weight of `accent.default` over surfaces in dark mode (design-system 2.6).
const SUBTLE_BLEND_DARK: f32 = 0.18;
/// Blend weight of `accent.default` over surfaces in light mode (design-system 2.6).
const SUBTLE_BLEND_LIGHT: f32 = 0.11;

/// The six documented accent presets of `appearance.accent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccentPreset {
    Lavender,
    Blue,
    Teal,
    Rose,
    Orange,
    Graphite,
}

impl AccentPreset {
    pub const ALL: [Self; 6] = [
        Self::Lavender,
        Self::Blue,
        Self::Teal,
        Self::Rose,
        Self::Orange,
        Self::Graphite,
    ];

    /// The word stored by the service for this preset.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Lavender => "lavender",
            Self::Blue => "blue",
            Self::Teal => "teal",
            Self::Rose => "rose",
            Self::Orange => "orange",
            Self::Graphite => "graphite",
        }
    }

    /// The accessible label shown for this preset.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lavender => "Lavender",
            Self::Blue => "Blue",
            Self::Teal => "Teal",
            Self::Rose => "Rose",
            Self::Orange => "Orange",
            Self::Graphite => "Graphite",
        }
    }

    /// The documented seed colour for this preset.
    pub const fn seed(self) -> Color {
        match self {
            Self::Lavender => Palette::DARK.accent.r#default,
            Self::Blue => Color::rgba8(0x2c, 0x63, 0xdc, 1.0),
            Self::Teal => Color::rgba8(0x0f, 0x94, 0x88, 1.0),
            Self::Rose => Color::rgba8(0xd6, 0x45, 0x7a, 1.0),
            Self::Orange => Color::rgba8(0xd9, 0x73, 0x1a, 1.0),
            Self::Graphite => Color::rgba8(0x5b, 0x61, 0x70, 1.0),
        }
    }

    /// Matches a documented preset word, case-sensitively as stored by the service.
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.word() == word)
    }
}

/// A parsed `appearance.accent` value: either a documented preset or a custom `#rrggbb` seed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AccentSeed {
    Preset(AccentPreset),
    Custom(Color),
}

impl AccentSeed {
    /// Parses a stored `appearance.accent` string (preset word or `#rrggbb`).
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(preset) = AccentPreset::from_word(text) {
            return Some(Self::Preset(preset));
        }
        parse_hex(text).map(Self::Custom)
    }
}

/// Parses an opaque `#rrggbb` hex colour.
pub fn parse_hex(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::rgba8(r, g, b, 1.0))
}

/// Formats an opaque `Color` as lowercase `#rrggbb`.
pub fn format_hex(color: Color) -> String {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The contrast-checked accent token set derived for one theme appearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DerivedAccent {
    pub accent: AccentColors,
    pub text_on_accent: Color,
    pub border_focus: Color,
}

/// Derives `accent.*`, `text.on-accent`, and `border.focus` for `seed` on `palette` (`appearance`).
///
/// The `lavender` preset returns the exact tokens from `tokens.json`; all other seeds follow
/// design-system §6.4 OKLCH derivation and §2.6 surface blends.
pub fn derive_accent(seed: AccentSeed, palette: &Palette, appearance: Appearance) -> DerivedAccent {
    if seed == AccentSeed::Preset(AccentPreset::Lavender) {
        let canonical = match appearance {
            Appearance::Dark => Palette::DARK,
            Appearance::Light => Palette::LIGHT,
        };
        return DerivedAccent {
            accent: canonical.accent,
            text_on_accent: canonical.text.on_accent,
            border_focus: canonical.border.focus,
        };
    }

    let seed_color = match seed {
        AccentSeed::Preset(preset) => preset.seed(),
        AccentSeed::Custom(color) => color,
    };

    let oklch = Oklch::from_srgb(seed_color);
    let chroma = if seed == AccentSeed::Preset(AccentPreset::Graphite) {
        oklch.c.min(GRAPHITE_MAX_CHROMA)
    } else {
        oklch.c
    };

    let seed_mapped = to_srgb_gamut(oklch.l, chroma, oklch.h);
    let contrast_white = seed_mapped.contrast(WHITE);
    let contrast_black = seed_mapped.contrast(NEAR_BLACK);

    // Pick whichever foreground reads better, preferring white for mid-luminance seeds where
    // neither passes at the seed lightness so `pressed` can still darken below `default`.
    let text_on_accent = if contrast_white >= contrast_black {
        WHITE
    } else if contrast_black >= CONTRAST_AA {
        NEAR_BLACK
    } else {
        WHITE
    };

    let (l_default, c_default, default_color) =
        fit_on_accent(oklch.l, chroma, oklch.h, text_on_accent);

    let (hover_target_l, pressed_target_l) = match appearance {
        Appearance::Dark => (
            (l_default + LIGHTNESS_STEP).min(1.0),
            (l_default - LIGHTNESS_STEP).max(0.0),
        ),
        Appearance::Light => {
            let hover_l = (l_default - LIGHTNESS_STEP).max(0.0);
            (hover_l, (hover_l - LIGHTNESS_STEP).max(0.0))
        }
    };

    let (_, _, hover_color) = fit_on_accent(hover_target_l, c_default, oklch.h, text_on_accent);
    let (_, _, pressed_color) = fit_on_accent(pressed_target_l, c_default, oklch.h, text_on_accent);

    let fg_surfaces = [
        palette.surface.frame,
        palette.surface.canvas,
        palette.surface.raised,
        palette.surface.overlay,
    ];
    let (l_fg, c_fg, fg_color) = fit_on_surfaces(
        oklch.l,
        chroma,
        oklch.h,
        &fg_surfaces,
        CONTRAST_AA,
        appearance,
    );

    let focus_surfaces = [
        palette.surface.frame,
        palette.surface.canvas,
        palette.surface.sunken,
        palette.surface.raised,
        palette.surface.overlay,
    ];
    let (_, _, border_focus) = fit_on_surfaces(
        l_fg,
        c_fg,
        oklch.h,
        &focus_surfaces,
        CONTRAST_FOCUS,
        appearance,
    );

    let blend_alpha = match appearance {
        Appearance::Dark => SUBTLE_BLEND_DARK,
        Appearance::Light => SUBTLE_BLEND_LIGHT,
    };

    DerivedAccent {
        accent: AccentColors {
            r#default: default_color,
            hover: hover_color,
            pressed: pressed_color,
            fg: fg_color,
            on: text_on_accent,
            subtle_frame: blend_srgb(palette.surface.frame, default_color, blend_alpha),
            subtle_canvas: blend_srgb(palette.surface.canvas, default_color, blend_alpha),
            subtle_raised: blend_srgb(palette.surface.raised, default_color, blend_alpha),
            subtle_overlay: blend_srgb(palette.surface.overlay, default_color, blend_alpha),
        },
        text_on_accent,
        border_focus,
    }
}

/// Finds `(l, c, color)` closest to `start_l` toward the safe contrast pole where
/// `color.contrast(on_accent) >= CONTRAST_AA`, shifting lightness and (if needed) chroma.
fn fit_on_accent(start_l: f32, start_c: f32, h: f32, on_accent: Color) -> (f32, f32, Color) {
    let initial = to_srgb_gamut(start_l, start_c, h);
    if initial.contrast(on_accent) >= CONTRAST_AA {
        return (start_l, start_c, initial);
    }

    let pole = if on_accent == WHITE { 0.0 } else { 1.0 };
    if let Some((l, color)) = search_lightness(start_l, pole, start_c, h, |color| {
        color.contrast(on_accent) >= CONTRAST_AA
    }) {
        return (l, start_c, color);
    }

    let mut c = start_c;
    while c > 0.0 {
        c = (c - 0.005).max(0.0);
        if let Some((l, color)) = search_lightness(start_l, pole, c, h, |color| {
            color.contrast(on_accent) >= CONTRAST_AA
        }) {
            return (l, c, color);
        }
    }

    (pole, 0.0, to_srgb_gamut(pole, 0.0, h))
}

/// Finds `(l, c, color)` moving toward the readable pole (lighter in dark, darker in light)
/// where `color` achieves at least `min_contrast` against every surface in `surfaces`.
fn fit_on_surfaces(
    start_l: f32,
    start_c: f32,
    h: f32,
    surfaces: &[Color],
    min_contrast: f32,
    appearance: Appearance,
) -> (f32, f32, Color) {
    let passes = |color: Color| surfaces.iter().all(|s| color.contrast(*s) >= min_contrast);

    let initial = to_srgb_gamut(start_l, start_c, h);
    if passes(initial) {
        return (start_l, start_c, initial);
    }

    let pole = match appearance {
        Appearance::Dark => 1.0,
        Appearance::Light => 0.0,
    };

    if let Some((l, color)) = search_lightness(start_l, pole, start_c, h, passes) {
        return (l, start_c, color);
    }

    let mut c = start_c;
    while c > 0.0 {
        c = (c - 0.005).max(0.0);
        if let Some((l, color)) = search_lightness(start_l, pole, c, h, passes) {
            return (l, c, color);
        }
    }

    (pole, 0.0, to_srgb_gamut(pole, 0.0, h))
}

/// Steps OKLCH lightness from `from_l` toward `to_l` and returns the first candidate passing `pred`.
fn search_lightness(
    from_l: f32,
    to_l: f32,
    c: f32,
    h: f32,
    pred: impl Fn(Color) -> bool,
) -> Option<(f32, Color)> {
    const STEPS: usize = 250;
    for step in 0..=STEPS {
        let t = step as f32 / STEPS as f32;
        let l = from_l + (to_l - from_l) * t;
        let color = to_srgb_gamut(l, c, h);
        if pred(color) {
            return Some((l, color));
        }
    }
    None
}

fn blend_srgb(surface: Color, accent: Color, alpha: f32) -> Color {
    let inv = 1.0 - alpha;
    let r = ((surface.r * inv + accent.r * alpha).clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = ((surface.g * inv + accent.g * alpha).clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = ((surface.b * inv + accent.b * alpha).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba8(r, g, b, 1.0)
}

#[derive(Clone, Copy, Debug)]
struct Oklch {
    l: f32,
    c: f32,
    h: f32,
}

impl Oklch {
    fn from_srgb(color: Color) -> Self {
        let r = srgb_to_linear(color.r);
        let g = srgb_to_linear(color.g);
        let b = srgb_to_linear(color.b);

        let l_ = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_993 * b).cbrt();
        let m_ = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s_ = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();

        let l = 0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_;
        let a = 1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_;
        let b_ok = 0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_;

        let c = a.hypot(b_ok);
        let h = if c < 1e-6 { 0.0 } else { b_ok.atan2(a) };
        Self { l, c, h }
    }
}

/// Converts `(l, c, h)` into the sRGB gamut by reducing chroma while keeping lightness and hue.
fn to_srgb_gamut(l: f32, c: f32, h: f32) -> Color {
    let l = l.clamp(0.0, 1.0);
    let (sin_h, cos_h) = h.sin_cos();

    let linear_rgb = |chroma: f32| -> [f32; 3] {
        let a = chroma * cos_h;
        let b = chroma * sin_h;

        let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
        let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

        let l3 = l_ * l_ * l_;
        let m3 = m_ * m_ * m_;
        let s3 = s_ * s_ * s_;

        [
            4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
            -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3,
            -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
        ]
    };

    let in_gamut = |rgb: [f32; 3]| rgb.iter().all(|v| (0.0..=1.0).contains(v));

    let mut rgb = linear_rgb(c);
    if !in_gamut(rgb) {
        let mut lo = 0.0_f32;
        let mut hi = c;
        for _ in 0..24 {
            let mid = 0.5 * (lo + hi);
            if in_gamut(linear_rgb(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        rgb = linear_rgb(lo);
    }

    let r = (linear_to_srgb(rgb[0]).clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (linear_to_srgb(rgb[1]).clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (linear_to_srgb(rgb[2]).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba8(r, g, b, 1.0)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_wcag_valid(derived: &DerivedAccent, palette: &Palette, label: &str) {
        assert_eq!(derived.accent.on, derived.text_on_accent, "{label}");
        assert!(
            derived.accent.r#default.contrast(derived.text_on_accent) >= CONTRAST_AA,
            "{label}: default on-accent contrast {:.2}",
            derived.accent.r#default.contrast(derived.text_on_accent)
        );
        assert!(
            derived.accent.hover.contrast(derived.text_on_accent) >= CONTRAST_AA,
            "{label}: hover on-accent contrast {:.2}",
            derived.accent.hover.contrast(derived.text_on_accent)
        );
        assert!(
            derived.accent.pressed.contrast(derived.text_on_accent) >= CONTRAST_AA,
            "{label}: pressed on-accent contrast {:.2}",
            derived.accent.pressed.contrast(derived.text_on_accent)
        );
        for (name, surface) in [
            ("frame", palette.surface.frame),
            ("canvas", palette.surface.canvas),
            ("raised", palette.surface.raised),
            ("overlay", palette.surface.overlay),
        ] {
            assert!(
                derived.accent.fg.contrast(surface) >= CONTRAST_AA,
                "{label}: accent.fg on {name} contrast {:.2}",
                derived.accent.fg.contrast(surface)
            );
        }
        for (name, surface) in [
            ("frame", palette.surface.frame),
            ("canvas", palette.surface.canvas),
            ("sunken", palette.surface.sunken),
            ("raised", palette.surface.raised),
            ("overlay", palette.surface.overlay),
        ] {
            assert!(
                derived.border_focus.contrast(surface) >= CONTRAST_FOCUS,
                "{label}: border.focus on {name} contrast {:.2}",
                derived.border_focus.contrast(surface)
            );
        }
    }

    #[test]
    fn lavender_returns_the_exact_tokens_json_values() {
        for (appearance, palette) in [
            (Appearance::Dark, Palette::DARK),
            (Appearance::Light, Palette::LIGHT),
        ] {
            let derived = derive_accent(
                AccentSeed::Preset(AccentPreset::Lavender),
                &palette,
                appearance,
            );
            assert_eq!(derived.accent, palette.accent, "{appearance:?}");
            assert_eq!(
                derived.text_on_accent, palette.text.on_accent,
                "{appearance:?}"
            );
            assert_eq!(derived.border_focus, palette.border.focus, "{appearance:?}");
        }
    }

    #[test]
    fn all_six_presets_satisfy_wcag_contrast_in_dark_and_light() {
        for preset in AccentPreset::ALL {
            for (appearance, palette) in [
                (Appearance::Dark, Palette::DARK),
                (Appearance::Light, Palette::LIGHT),
            ] {
                let derived = derive_accent(AccentSeed::Preset(preset), &palette, appearance);
                assert_wcag_valid(
                    &derived,
                    &palette,
                    &format!("{} ({appearance:?})", preset.word()),
                );
            }
        }
    }

    #[test]
    fn extreme_custom_seeds_shift_lightness_and_chroma_to_pass_wcag() {
        for hex in [
            "#ffff00", "#00ff00", "#ff0000", "#00ffff", "#ff00ff", "#000000", "#ffffff", "#808080",
            "#2c63dc",
        ] {
            let seed = AccentSeed::parse(hex).expect("valid hex");
            for (appearance, palette) in [
                (Appearance::Dark, Palette::DARK),
                (Appearance::Light, Palette::LIGHT),
            ] {
                let derived = derive_accent(seed, &palette, appearance);
                assert_wcag_valid(&derived, &palette, &format!("{hex} ({appearance:?})"));
            }
        }
    }

    #[test]
    fn non_lavender_subtle_fills_use_documented_srgb_blend_percentages() {
        for (appearance, palette, alpha) in [
            (Appearance::Dark, Palette::DARK, SUBTLE_BLEND_DARK),
            (Appearance::Light, Palette::LIGHT, SUBTLE_BLEND_LIGHT),
        ] {
            let derived =
                derive_accent(AccentSeed::Preset(AccentPreset::Teal), &palette, appearance);
            assert_eq!(
                derived.accent.subtle_frame,
                blend_srgb(palette.surface.frame, derived.accent.r#default, alpha)
            );
            assert_eq!(
                derived.accent.subtle_canvas,
                blend_srgb(palette.surface.canvas, derived.accent.r#default, alpha)
            );
            assert_eq!(
                derived.accent.subtle_raised,
                blend_srgb(palette.surface.raised, derived.accent.r#default, alpha)
            );
            assert_eq!(
                derived.accent.subtle_overlay,
                blend_srgb(palette.surface.overlay, derived.accent.r#default, alpha)
            );
        }
    }

    #[test]
    fn parses_presets_and_hex_colours_only() {
        assert_eq!(
            AccentSeed::parse("teal"),
            Some(AccentSeed::Preset(AccentPreset::Teal))
        );
        assert_eq!(
            AccentSeed::parse("#2C63DC"),
            Some(AccentSeed::Custom(Color::rgba8(0x2c, 0x63, 0xdc, 1.0)))
        );
        assert_eq!(AccentSeed::parse("Teal"), None);
        assert_eq!(AccentSeed::parse("#2c63d"), None);
        assert_eq!(AccentSeed::parse("2c63dc"), None);
    }
}
