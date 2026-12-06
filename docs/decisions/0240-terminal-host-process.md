# 0240: Standalone Terminal Host Process

Status: accepted, 2026-12-06.

## Context
Decision 0033 hosted `TerminalManager` inside the `massorca` service process, ending live PTYs on `service restart` or `self_update`. Keeping shells alive requires an independent per-profile terminal host process.

## Decision
- **Per-profile host (`massorca terminal-host serve`):** Hidden CLI subcommand starting `start_host` (`crates/core-terminal/src/host/`) around `TerminalManager` under an exclusive `<profile>/terminal-host.lock`.
- **Owner-only local IPC & token auth:** Binds `<profile>/terminal-host.sock` (`0600`) on Unix or `\\.\pipe\massorca-terminal-host-<profile>-<fnv1a64(dir)>` (`owner_only_security_descriptor()`) on Windows after writing a 256-bit hex token atomically owner-only to `<profile>/terminal-host.token`. Clients authenticate in the `hello` frame (`subtle::ConstantTimeEq`, 10 s timeout).
- **Atomic manifest (`<profile>/terminal-host.json`):** Written atomically once bound (`orca_terminal_host`, `instance_id`, `pid`, `version`, `protocol: "terminal-host/1"`, `profile`, `endpoint`, `started_at_ms`; token excluded).
- **Lifecycle RPCs:** Reuses `massorca-protocol` framing (`MAX_FRAME_LEN_LOCAL`) for `ping`, `status`, `shutdown_if_empty`, and `shutdown`.

## Consequences
- `service.rs` and `terminals/1` stay unchanged in Slice 1; later slices add `terminal-host/1` proxy backend, service reattach, Windows runtime relocation, Unix socket handover, and agent session reattach.
