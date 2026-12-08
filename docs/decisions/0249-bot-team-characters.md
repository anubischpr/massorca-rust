# 0249: Bot Team Characters and Per-Bot Character Persistence

Status: accepted, 2026-12-08.

## Context

`TeamCharacter` originally shipped with flat monochromatic polygons (`Triangle`, `Square`, `Circle`, `Diamond`, `Hexagon`, `Star`) shared at the team level only (`crates/ui/src/components/team_character.rs`), while individual bots had no persisted character shape. The Electron reference (`bot-team-character-art.ts` / `bot-team-character-motion.ts`) defines six distinct rounded colorful characters (`square`, `circle`, `triangle`, `hexagon`, `diamond`, `blob`) with organic asymmetric eyes and state-driven animations.

## Decision

1. **Six canonical character variants (`TeamCharacter`):**
   - `Square` (`"square"`, `#f59e0b`)
   - `Circle` (`"circle"`, `#38bdf8`)
   - `Triangle` (`"triangle"`, `#a78bfa`, default)
   - `Hexagon` (`"hexagon"`, `#34d399`)
   - `Diamond` (`"diamond"`, `#f472b6`)
   - `Blob` (`"blob"`, `#a3e635`)
   - `Star` is replaced by `Blob`. Legacy `"star"` values in JSON (`#[serde(alias = "star")]`), SQLite, server mappers, and CLI (`#[value(alias = "star")]`) map cleanly to `Blob`.

2. **Per-bot character persistence (migration `0243-202612081800_bot_character.sql`):**
   - Adds `character TEXT NOT NULL DEFAULT 'triangle'` to `bots`.
   - Deterministically assigns existing bots in each team across the six characters in creation order and normalizes any `'star'` rows in `teams` and `bots` to `'blob'`.
   - `team.bot_add` accepts optional `character` and assigns the first unused character in the team (cycling when all six are used) when omitted.
   - `team.bot_update` accepts optional `character` to change a bot's character.

3. **GPUI character component and reduced motion:**
   - `TeamCharacterMark` in `crates/ui/src/components/team_character.rs` renders the rounded Bezier bodies, organic asymmetric eyes, state-driven animations (`idle`, `working`/`running`, `waiting`, `done`, `stuck`/`error`), and per-character working effects (`electrons`, `rainbow`, `bands`, `bolts`, `sparkles`, `dashes`).
   - Idle characters schedule periodic personality moves without requesting continuous per-frame repaints while resting, and `cx.reduce_motion()` suppresses motion.

## Consequences

- Existing databases migrate automatically via `0243` without touching frozen `src/migrations.rs`.
- `TeamCharacter` wire keys and the `bots.character` column are shared seamlessly with Bot Teams swarm features.
