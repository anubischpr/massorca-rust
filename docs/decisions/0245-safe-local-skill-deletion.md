# 0245: Safe local skill deletion (SKL-14)

Status: accepted, 2026-12-06. Amends `0150-skill-placement.md` (adds safe deletion and trash recovery for local skills; placement remains separate).

## Context

`skills.unplace` (decision 0150) only removes copies MassOrca placed via `skills.place`. Local skills discovered in agent home or repository roots had no safe deletion path with recovery.

## Decision

- **Server-built plan only.** `skills.delete_preview` and `skills.delete` run a fresh `skills::discover` scan and only consider `Home` and `Repo` roots. Client-supplied paths are never accepted; `Bundled` (`.system`) and `Plugin` roots are refused; batches are capped at 512 skills.
- **Link refusal & fail-closed guard.** Any symlink, Windows junction, or reparse point (`symlink_metadata`) at the owning root or target path is refused. `skills.delete_preview` emits a SHA-256 `guard_token` over the target paths and observed file/directory mtimes and sizes; `skills.delete` re-scans under lock and fails closed with `skill.delete_guard_mismatch` if anything changed or the token is missing/stale.
- **Reversible trash with crash-safe journal.** Eligible skill folders are moved into `<profile>/skills/trash/<trash-id>/` (`manifest.json` + `skill/`), falling back to a link-refusing staged copy + remove across volumes. A crash-safe journal (`<profile>/skills/trash/journal.json`) is recovered at service startup alongside `recover_placements`, and per-skill failures are isolated.
- **Manual purge only & access control.** `skills.trash.list`, `skills.trash.restore`, and manual `skills.trash.purge` manage trash; nothing is purged automatically. All five methods require `HostAdmin` under additive capability `skills-delete/1` and are refused to agent runs in `run_guard.rs` (decision 0191).
