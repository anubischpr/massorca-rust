# 0241: Terminal Host Platform Specifics and Fallback

Status: accepted, 2026-12-06.

## Context
Decision 0240 moved PTYs into a per-profile `terminal-host` (`terminal-host/1`). On Windows, running `terminal-host serve` from `massorca.exe` blocks `self_update` with a sharing violation, naive spawns inherit the service's console or job, and per-PTY jobs must still prevent MSYS2/Git Bash breakaway (decision 0031). On Unix, naive `process_group(0)` spawns remain tied to the parent session/controlling terminal, and binding `terminal-host.sock` directly before `chmod` opens a permission race and can leave or follow unsafe filesystem entries.

## Decision
- **Windows relocation (`windows_relocate`):** Stage the host binary into `<profile>/terminal-host/runtime/<version>-<hash8>/<exe_name>` via owner-only atomic staging, read-only permissions, SHA-256 skip when unchanged, and strict refusal of symlinks/reparse points.
- **`self_update` coexistence (Q7) and pruning:** `HostManifest.executable` (`#[serde(default)]`) records the running host path. On compatible `terminal-host/1` restarts, the service reattaches without killing live shells; `prune_unused_runtime_dirs` cleans unheld runtime dirs and vetoes pruning if `terminal-host.lock` is held by an unverifiable manifest.
- **Detached breakaway spawn (`spawn_windows`, `massorca_process::spawn_detached_breakaway`):** Spawns via `massorca_process` (`one_spawn_path`) with `CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`, falling back cleanly on `ERROR_ACCESS_DENIED` when an outer job denies breakaway. Never kills by image name.
- **Unix detached session spawn (`massorca_process::spawn_detached_setsid`):** Spawns via `massorca_process` (`one_spawn_path`) with null stdio and `libc::setsid()` inside `pre_exec` (without `process_group(0)`, which would make `setsid()` fail with `EPERM`), detaching `terminal-host serve` into a new session with no controlling terminal so it survives service restarts, `SIGHUP`, and supervisor cgroup teardown.
- **Unix atomic socket publish (`host::unix_socket`):** Under `terminal-host.lock`, validates the profile dir and canonical `terminal-host.sock` via `lstat` (refusing symlinks, foreign owners, non-sockets, or live listeners) and the `<= 103`-byte `sun_path` ceiling; binds a sibling `.p<hex>` temporary socket with `reclaim_name(false)` and restricts it to `0600` before publishing; atomically publishes via `std::fs::hard_link` (+ temp unlink) or falls back to `std::fs::rename` after proving any incumbent dead or when the filesystem refuses hard links on sockets; verifies published `(dev, ino)` ownership; and unlinks `terminal-host.sock` on clean host shutdown only when its `(dev, ino)` still matches.
- **Unix peer-UID verification:** Both `connect_authenticated` (before sending the `HostToken` in `Hello`) and `serve_conn` verify via `lstat` (`uid == geteuid()`, regular socket, `mode & 0o077 == 0`) and connected socket `peer_creds()?.euid() == geteuid()` (`SO_PEERCRED` / `LOCAL_PEERCRED` / `getpeereid`).
- **Per-PTY job containment:** `ProcessTree::for_job` retains `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` without `JOB_OBJECT_LIMIT_BREAKAWAY_OK` or `SILENT_BREAKAWAY_OK`, trapping MSYS2/Git Bash children inside the PTY job.
- **Deferred slices:** Agent session reattach / `host_lost` auto-resume (`I5-6`) follows separately.

## Consequences
- `self_update` can swap `massorca.exe` while a compatible `terminal-host/1` process continues serving live terminals from its relocated runtime directory.
- On Unix, `terminal-host.sock` never appears with permissions wider than `0600`, symlinks and cross-user peers are rejected before auth tokens are sent, and the host cleanly survives service restarts in its own session.
- Pure Unix socket helpers (`.p<hex>` naming, `sun_path` bounds, `lstat` policy, link/rename decision logic, and inode-checked cleanup) run under Windows unit tests; `#[cfg(unix)]` syscalls (`setsid`, `hard_link`/`rename` on sockets, `peer_creds`) are cross-checked against `x86_64-unknown-linux-gnu` and require Unix CI for runtime execution.
