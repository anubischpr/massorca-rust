# 0135: One system OpenSSH transport and its binary order

Status: accepted, 2026-11-29.

## Context

REM-06 describes two transports: an in-process SSH library by default, and the
system `ssh` binary for proxies, FIDO2 keys, GSSAPI hosts and
`ORCA_SSH_FORCE_SYSTEM_TRANSPORT=1`. This rewrite has no in-process library.
0044 and 0133 run the system `ssh` for every SSH connection, so the user's
config, agent and host-key policy apply to all of them. The reference build
(pv96) found its binary in a fixed order that this build did not follow: here
`PATH` came first on Windows, the System32 copy was only a fallback, and POSIX
had no fixed locations at all.

## Decision

**One transport.** Every SSH connection runs the system `ssh`: the route dial
(0133), the bootstrap and probe of `host add-ssh`, and `host remove --uninstall`.
REM-06's selection rules therefore do not apply. Proxies, FIDO2 keys and GSSAPI
are OpenSSH's own concern, read from the user's configuration, so no transport
is chosen for them. `ORCA_SSH_FORCE_SYSTEM_TRANSPORT` is not read.

**Binary order.** `resolve_ssh` in `massorca-core-remote` picks the program
and spawns nothing to find it:

1. `MASSORCA_SSH`, when set and not empty: an absolute path, used without checking
   that it exists. A relative path is refused, so a typo never falls back to another
   ssh. An empty value counts as unset.
2. The first existing fixed location: on POSIX `/usr/bin/ssh`,
   `/usr/local/bin/ssh`, `/opt/homebrew/bin/ssh`; on Windows
   `%SystemRoot%\System32\OpenSSH\ssh.exe`, with `C:\Windows` when `SystemRoot`
   is unset, empty or not absolute.
3. The first executable `ssh` (`ssh.exe` on Windows) on `PATH`.
4. Otherwise not found.

Every caller uses this one resolver: `SystemSsh::new` (bootstrap, uninstall and
connections) and the client's route dial through `find_system_ssh`.

**Behaviour changes.**

- Windows: the System32 OpenSSH is now preferred over `PATH`. Before, a `PATH`
  copy (for example one from Git) won. A `PATH` copy is used only when the
  Windows feature is absent.
- POSIX: the fixed locations are tried before `PATH`. On macOS and most Linux
  `/usr/bin/ssh` is found first, so the system ssh now wins over a Homebrew, nix or
  `~/bin` ssh that comes earlier on `PATH`. Users who want another ssh set
  `MASSORCA_SSH`.
- `MASSORCA_SSH` now also applies to bootstrap, the probe and
  `host remove --uninstall`. Before, only the route dial read it. A relative one is
  refused there too, with `usage.invalid_ssh_target` (exit 2).
- A missing ssh now says how to fix it: install OpenSSH or set `MASSORCA_SSH`
  to its absolute path. The error code is unchanged (`ssh.not_found`).
- `massorca host ssh-info [--json]` prints the program and its source (`env`,
  `fixed_path` or `path`), or `not found`; it exits 0 either way, as
  `service tools` reports a missing tool.

**Not built.** Out of REM-06's row and not in this rewrite: ControlMaster
connection reuse, interactive prompts (every connection runs in batch mode,
`BatchMode=yes`), SOCKS proxying, and file transfer or SFTP (so no folder
downloads over SSH).

## Alternatives

- **`PATH` first on Windows, as before.** Keeps a `PATH` copy in charge even
  when the Windows feature is installed. Rejected: the System32 OpenSSH is the
  one Windows ships and the one REM-06 names.
- **Run `ssh -V` to check a candidate.** Rejected: resolving must not spawn ssh,
  and a wrong program fails at its first use with its own error.

## Consequences

- One function decides the program, and the tests pass its inputs in, so no
  test reads this computer's `PATH`, fixed locations or `~/.ssh`.
- The CLI tests name `massorca-fake-ssh` through `MASSORCA_SSH`, with throwaway
  `HOME`, `USERPROFILE` and `PATH`.
