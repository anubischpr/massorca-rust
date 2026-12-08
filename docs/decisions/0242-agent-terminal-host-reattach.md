# 0242: Agent Session Reattach and `host_lost` Auto-Resume Fallback

Status: accepted, 2026-12-07.

## Context
Decisions 0240 and 0241 moved plain PTYs into a per-profile `terminal-host` process (`terminal-host/1`), while agent runs in `core-agents` remained on an in-process `TerminalManager` (`agent_embedded`) until `I5-6`. As a result, `service restart` and `self_update` still killed running terminal agent sessions and forced a fresh `resume_after_restart`.

## Decision
- **Shared `TerminalBackend` (`core-terminal` + `core-agents` + `server`):** `AgentsConfig::terminals` uses `TerminalBackend` (`Embedded` for fast in-process unit tests, `LazyHost` backed by `ServerTerminals` for service runs). Both plain terminals and agent PTYs live in the same per-profile `terminal-host`.
- **Compatible `self_update` / restart continuity (Q7):** `ServerTerminals` keeps an existing `terminal-host/1` process alive across `service restart` and compatible `self_update`. A running host is shut down and replaced only when zero live terminals remain (on `service stop`, or at startup when an older-version host has zero live terminals) or when its `manifest.protocol` is incompatible with `terminal-host/1`.
- **Startup reattach (`Agents::reconcile_on_startup`):** At `Service::start`, `Agents` inspects `ServerTerminals::reattached_inventory()`:
  - Sessions whose `terminal_id` is still live or unverifiable in `reattached_inventory()` reattach in place (restoring `LiveRun`, persisted owner-only `hook-token`, `HookRunMeta`, `started` options, exit watching via `sweep_loop`, and `holds_secrets`) without marking stale or respawning.
  - Sessions whose `terminal_id` is present in `reattached_inventory()` with state `Exited` record the host's observed `ExitRecord`.
  - Terminal runs absent from `reattached_inventory()` record `ExitReason::HostLost` (`"host_lost"`, additive on `terminals::ExitReason` with `#[serde(other)] Unknown`, and added to `agent_sessions.exit_reason` via migration `0242`).
  - Chat runs (`terminal_id: None`) and `Embedded`-mode runs continue to record `service_stopped`.
- **Fallback to `resume_after_restart`:** `sessions_to_resume_after_restart` includes both `ServiceStopped` and `HostLost`, preserving decision 0054's `starts_as_admin` vault secret grant rule.

## Consequences
- Terminal agent sessions continue running uninterrupted across `service restart` and compatible `self_update`, keeping the same `terminal_id`, scrollback, `holds_secrets`, hooks, and exit watcher.
- If `terminal-host` crashes or the host OS reboots, sessions report `host_lost` and resumable sessions recover automatically via `resume_after_restart`.
