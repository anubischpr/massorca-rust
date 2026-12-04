# 0233: Appearance accent derivation and live theme binding

Status: accepted, 2026-12-04.

## Context

SET-01 specifies that `appearance.accent` (already declared and validated by the service in `crates/server/src/features/config_keys.rs`) lets the user choose from six presets (`lavender`, `blue`, `teal`, `rose`, `orange`, `graphite`) or a custom `#rrggbb` seed, with live application across the desktop UI and WCAG contrast verification. In `origin/main`, the Settings -> Appearance row was a disabled placeholder (`Planned::Swatches`) and `follow_app_theme` ignored `appearance.accent`.

## Decision

- **D1 OKLCH derivation in `crates/ui::accent`.** `derive_accent` takes an `AccentSeed` (`AccentPreset` or `#rrggbb`), the active `Palette`, and `Appearance`:
  - `lavender` returns the exact canonical `tokens.json` `accent.*`, `text.on-accent`, and `border.focus` tokens (`Palette::DARK` / `Palette::LIGHT`).
  - `blue` (`#2c63dc`), `teal` (`#0f9488`), `rose` (`#d6457a`), `orange` (`#d9731a`), `graphite` (`#5b6170`, chroma clamped to `0.03`), and custom `#rrggbb` seeds convert to OKLCH, preserve hue and chroma (with sRGB gamut-preserving chroma reduction), fit `accent.default`/`hover`/`pressed` to at least 4.5:1 against `text.on-accent` (white `#ffffff` or near-black `#14141a`), fit `accent.fg` to at least 4.5:1 on `frame`, `canvas`, `raised`, and `overlay`, fit `border.focus` to at least 3.0:1 on all five surfaces (including `sunken`), and compute solid `accent.subtle.*` sRGB blends (18% in dark, 11% in light).
  - If a lightness search at the seed's chroma cannot satisfy a contrast constraint (such as saturated yellow on light surfaces), chroma is stepped down until every pair passes.
- **D2 Live theme patching.** `Theme::with_accent` updates only `palette.accent`, `palette.text.on_accent`, and `palette.border.focus`. Status, agent, diff, and terminal colours remain untouched. `Shell::follow_app_theme` applies both `terminal.theme` and `appearance.accent` on every store update and OS appearance change.
- **D3 Settings row.** `Planned::Swatches` is replaced by `Live::Colour("appearance.accent")`, backed by `live_row`, rendering the six preset swatches, an optional active custom swatch, a custom `#rrggbb` `TextField` with validation, `config.set`/`config.reset`, and the contrast-checked status line.
- **D4 Focus shadow slice.** `Theme.shadows.focus` is a `&'static [ShadowToken]` slice generated from `tokens.json`. Controls that paint focus via `theme.palette.border.focus` follow the dynamic focus colour immediately; controls that paint `theme.shadows.focus` (`FocusRing`, `Button`, `Switch`, `Checkbox`, `IconButton`) continue to use the static lavender `ShadowToken` slice unless `Shadows` is later made owned or `FocusRing` reads `palette.border.focus`.

## Alternatives

- **Precomputed preset tables only:** Rejected because custom `#rrggbb` seeds are part of `appearance.accent` and require runtime OKLCH derivation and WCAG validation.
- **Mutating `Shadows` to `Vec` or leaked `'static` slices:** Rejected to keep `Theme: Copy` and avoid changing generated token types outside SET-01.

## Consequences

- Any preset or valid `#rrggbb` colour updates primary buttons, switches, checkboxes, active indicators, subtle fills, and `border.focus` across the desktop app without restart, and every derived pair is verified against WCAG 4.5:1 / 3.0:1 thresholds.
- Follow-up work can switch `FocusRing` and shadow-based controls from `theme.shadows.focus` to `theme.palette.border.focus` if focus ring shadows should also dynamically tint.
