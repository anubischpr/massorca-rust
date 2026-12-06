# 0241: Terminal Host Platform Specifics and Fallback

Status: accepted, 2026-12-06.

## Context
Decision 0240 moved PTYs into a per-profile `terminal-host` (`terminal-host/1`). On Windows, running `terminal-host serve` from `massorca.exe` blocks `self_update` with a sharing violation, naive spawns inherit the service's console or job, and per-PTY jobs must still prevent MSYS2/Git Bash breakaway (decision 0031).

## Decision
- **Windows relocation (`windows_relocate`):** Stage the host binary into `<profile>/terminal-host/runtime/<version>-<hash8>/<exe_name>` via owner-only atomic staging, read-only permissions, SHA-256 skip when unchanged, and strict refusal of symlinks/reparse points.
- **`self_update` coexistence (Q7) and pruning:** `HostManifest.executable` (`#[serde(default)]`) records the running host path. On compatible `terminal-host/1` restarts, the service reattaches without killing live shells; `prune_unused_runtime_dirs` cleans unheld runtime dirs and vetoes pruning if `terminal-host.lock` is held by an unverifiable manifest.
- **Detached breakaway spawn (`spawn_windows`, `massorca_process::spawn_detached_breakaway`):** Spawns via `massorca_process` (`one_spawn_path`) with `CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`, falling back cleanly on `ERROR_ACCESS_DENIED` when an outer job denies breakaway. Never kills by image name.
- **Per-PTY job containment:** `ProcessTree::for_job` retains `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` without `JOB_OBJECT_LIMIT_BREAKAWAY_OK` or `SILENT_BREAKAWAY_OK`, trapping MSYS2/Git Bash children inside the PTY job.
- **Deferred slices:** Unix `setsid` / atomic socket handover (`I5-5`) and agent session reattach / `host_lost` auto-resume (`I5-6`) follow separately.

## Consequences
- `self_update` can swap `massorca.exe` while a compatible `terminal-host/1` process continues serving live terminals from its relocated runtime directory.
