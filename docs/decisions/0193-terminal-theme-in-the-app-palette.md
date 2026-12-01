# 0193: Terminal theme in the app palette

Status: accepted, 2026-12-01.

## Context

TERM-21 asks for a terminal colour theme that the user picks in settings. The service stores `terminal.theme` (`system`, `dark` or `light`) and uses it to answer colour queries (TERM-15). The terminal surface paints with `cx.theme().palette.terminal`, the app theme's terminal colours, so the pick never reached the screen. Coverage marks TERM-21 partial for that reason.

## Decision

- **D1 One place.** The desktop writes the mapped `terminal.theme` into the active `Theme`'s `palette.terminal` where it installs the app theme: `follow_app_theme`, which runs on every store change and when the operating system's appearance changes, and the no-service branch of the rail toggle. The terminal surfaces do not change, so the session, remote, Teams and preview panes all follow the same palette. The ui terminal surface is untouched.
- **D2 Mapping.** `dark` and `light` name the ui's own terminal colours for that appearance (`Theme::new`). `system`, an unset setting and an unknown word keep the app appearance's own colours, which is today's behaviour. The words are the ones `appearance.theme` uses (`ThemeChoice`).
- **D3 Re-apply.** A change of `terminal.theme` or `appearance.theme` runs the same install. It replaces the installed theme only when the result differs, and then refreshes the windows. Nothing is built per surface.
- **D4 Source.** The setting comes from the store, which holds the values of the service the window is connected to. Over SSH the window follows the remote host's setting.
- **D5 Left to the service.** The service answers colour queries from the same setting, but `system` answers dark when `appearance.theme` is `system` (`crates/server/src/features/config.rs`, `terminal_theme`). With the operating system in light mode, the answers and the window can disagree. That fix belongs to the service and is not part of this decision.

## Consequences

- Patching `palette.terminal` needs no ui change, because `Theme` is a global with a public palette.
- The optional separate light theme and custom themes from TERM-21 build on the same install point.
