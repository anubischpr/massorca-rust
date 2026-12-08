# 0256: Shell readiness barrier, OSC 7 tracking, and Linux long-path handling

Status: accepted, 2026-12-08.

## Context

`docs/inventory/coverage.md` recorded two remaining Phase 1 partial gaps in `crates/core-terminal`:

- `TERM-11`: `Screen` tracked OSC 0/2 window titles, but did not track working-directory updates
  from OSC 7 (`file://`) or provide a startup readiness barrier for startup commands.
- `TERM-18`: Unix process-tree management existed, but Linux long data/workspace paths failed on
  the 104-byte Unix domain socket `sun_path` ceiling in `terminal-host` and on `PATH_MAX`
  (`ENAMETOOLONG`) checks in shell/directory launch paths. Per Q3 scope, macOS privacy-prompt
  wrapping remains deferred to v1.1.

## Decision

1. **Incremental OSC 7 working-directory tracking (`crates/core-terminal/src/osc7.rs`, `screen.rs`, `manager.rs`):**
   - `Screen` parses `OSC 7 ; <URI>` terminated by BEL (`0x07`) or ST (`ESC \`), across arbitrary
     read boundaries, with a 32 KiB sequence buffer so deep Linux paths are never truncated.
   - `parse_osc7_uri` validates the `file://` scheme, rejects control characters, NUL bytes, and
     malformed percent-escapes, decodes UTF-8 percent-encoding, normalizes Windows drive URIs
     (`/C:/...`), and strips redundant trailing slashes.
   - `Terminal::info_locked` returns the latest valid OSC 7 path when present, otherwise the
     terminal's initial `cwd`.

2. **Event-driven startup readiness barrier (`crates/core-terminal/src/readiness.rs`, `shell.rs`, `manager.rs`, `backend.rs`, `host/`):**
   - `ShellKind` classifies shells by executable stem (`zsh`, `bash`, `fish`, `pwsh`,
     `powershell`, `cmd`, `sh`, `other`) including versioned names and Nix store paths, and
     distinguishes interactive invocations from one-shot command flags (`-c`, `-Command`, `/c`).
   - `ReadinessScanner` scans PTY output byte-by-byte for `OSC 133;A`, `OSC 133;B`, `CSI ?2004h`
     (bracketed paste), and `CSI ?1034h` (meta mode).
   - `TerminalManager::create_with_startup`, `TerminalBackend`, and `HostTerminalClient` accept
     an optional `StartupSpec` with `StartupBarrier` (`Auto`, `WaitForSignal`, `Immediate`)
     and expose `readiness` / `wait_for_ready`.
   - Under `Auto`, interactive `zsh`/`bash`/`fish`/`pwsh`/`powershell` starts hold the startup
     command (and subsequent user input behind it) until a readiness signal arrives or the bounded
     deadline (`DEFAULT_READINESS_TIMEOUT = 15 s`, or caller override) expires, waking via
     `Condvar` without polling or fixed sleeps. Cursor-position reports (`ESC [ row ; col R`)
     bypass the hold so ConPTY never stalls.

3. **Linux long-path handling (`crates/core-terminal/src/long_path.rs`, `pty.rs`, `shell.rs`, `host/unix_socket*.rs`):**
   - **Host Unix socket relocation (`host::unix_socket_policy`):** When
     `<profile>/terminal-host.sock` would reach or exceed `MAX_UNIX_SOCKET_PATH_BYTES` (104
     bytes), `unix_socket_location` relocates the socket to
     `/tmp/massorca-<uid>/<fnv1a64(profile_dir)>.sock`. Both `bind_and_publish` and
     `verify_unix_endpoint_before_connect` enforce `lstat` ownership (`uid == current_uid()`),
     non-symlink, and `0700` permissions on the private `/tmp/massorca-<uid>` folder and `0600` on
     the socket.
   - **Beyond-`PATH_MAX` traversal (`long_path`):** Directory checks, executable checks, shebang
     reads, and `shell::resolve_program` fall back to component-by-component `rustix::fs::openat`
     / `statat` / `accessat` traversal on Unix `ENAMETOOLONG`. On Linux, `pty::spawn` opens `cwd`
     beyond `PATH_MAX` via `openat` and spawns through `/proc/self/fd/<fd>` while keeping the
     original `cwd` in `TerminalInfo`.
   - **Deferred (Q3):** macOS `login`/privacy-prompt wrapping remains deferred to v1.1.

## Consequences

- `TerminalInfo.cwd` stays synchronized with shells that emit OSC 7 across both `Embedded` and
  `HostProxy` (`terminal-host/1`) backends without changing `crates/protocol` wire schemas.
- Callers (`core-agents` and future terminal startup features) can submit startup commands with
  `create_with_startup` without fragile `sleep` delays.
- Linux profiles in deep directories no longer fail the 104-byte `sun_path` limit, and workspaces
  beyond `PATH_MAX` can be validated and launched cleanly on Linux.
- Runtime execution of `#[cfg(unix)]` / `#[cfg(target_os = "linux")]` `openat`, `/proc/self/fd`,
  and relocated `/tmp/massorca-<uid>` socket tests requires Linux CI; cross-compilation is
  verified via `x86_64-unknown-linux-gnu`.
