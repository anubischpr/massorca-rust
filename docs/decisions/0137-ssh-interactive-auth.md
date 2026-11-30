# 0137: Batch ssh by default, an interactive install, and typed login failures

Status: accepted, 2026-11-30.

## Context

0044, 0133 and 0135 run the system `ssh` for every SSH connection, always with
`BatchMode=yes`. Batch mode never asks the user anything, so a host that needs
a FIDO2 security key touch or PIN (`sk-ecdsa`, `sk-ed25519`), a password, a key
passphrase or a new host key failed. The failure was the generic
`host.unreachable`, and ssh's own touch notice went into a captured pipe,
where the user never saw it. The REM-06 inventory check rejected the row for
this: FIDO2 and Kerberos were not handled, and BatchMode blocked the prompts
they may need.

The reference build (pv96) runs its own SSH library and falls back to the
system ssh for FIDO2 keys and GSSAPI hosts. Its git runs use
`GIT_SSH_COMMAND='ssh -o BatchMode=yes'`, and it leaves a caller's
`SSH_ASKPASS` in place. It has no interactive install, so everything below
about prompts is a new decision, not a copy.

## Decision

**Two modes, one transport.** OpenSSH stays the only transport; no SSH library
is added. `SshMode` in `massorca-core-remote` (`crates/core-remote/src/ssh.rs`)
has two values, and `mode_options` gives the options each one puts before the
caller's own:

| Mode | Options | stderr | Used by |
| --- | --- | --- | --- |
| `Batch` (default) | `-o BatchMode=yes -o ConnectTimeout=15` | captured into the error | every ssh run, including the route dial and `host remove --uninstall` |
| `Interactive` | `-o ConnectTimeout=15` | this process's own, so the terminal | `host add-ssh --interactive` only |

In interactive mode ssh's stderr is inherited, so OpenSSH's own
`Confirm user presence for key ...` notice and its prompts reach the
terminal. OpenSSH reads a PIN, a password, a passphrase or a host key answer
from the terminal itself (`/dev/tty`, or the console on Windows), not from
stdin, so stdin can still carry the uploaded binary. On Windows the child
inherits the CLI's console, and `CREATE_NO_WINDOW` does not take it away. Each
install step is one ssh run (about six), and each one may ask again: there is
no connection reuse, because Windows OpenSSH has no ControlMaster.

**Background calls stay batch.** The route dial (0133), `host remove
--uninstall`, the desktop's install and probe, and git's ssh stay in batch mode
and fail fast. Nothing that runs unattended may wait on a prompt.

**No authentication method is chosen.** Neither mode passes
`PreferredAuthentications`, `GSSAPIAuthentication`, `PubkeyAuthentication`,
`PasswordAuthentication`, `IdentitiesOnly` or `SecurityKeyProvider`. The user's
`~/.ssh/config` decides between agent keys, security keys, Kerberos and
passwords. GSSAPI with an existing Kerberos ticket needs no prompt, so it
already works in batch mode when the config enables it. A test pins that no
mode, and no route dial, names one of these options.

**Typed login failures.** When a batch ssh exits 255, `classify` in
`crates/core-remote/src/ssh_failure.rs` reads OpenSSH's stderr wording, in this
order:

| Failure | OpenSSH printed | CLI code |
| --- | --- | --- |
| `HostKeyUnknown` | `Host key verification failed` | `ssh.host_key_unknown` |
| `SecurityKey` | an `-SK` key type, `sk-ecdsa` or `sk-ssh-ed25519`, `user presence`, `device not found`, or a PIN | `ssh.security_key_required` |
| `Kerberos` | a `Permission denied (...)` list of `gssapi-*` methods only, or a GSS or Kerberos failure line | `ssh.kerberos_failed` |
| `LoginRefused` | any other `Permission denied`, `sign_and_send_pubkey`, or `Too many authentication failures` | `ssh.login_refused` |

Anything else, such as a refused connection or an unknown host name, stays
`host.unreachable`. All four codes exit 4, as `host.unreachable` did. The
message starts with what to do, then quotes ssh: for example `this host needs a
security key touch or PIN, which a batch ssh cannot ask for; run massorca host
add-ssh <target> --interactive in a terminal, or load the key into ssh-agent`.
`SshError` keeps its variants, and `SshError::auth_failure` gives the
classification, so no existing match breaks. The desktop's own code table still
maps these failures to `host.unreachable`; moving it onto `auth_failure` is
left for the desktop.

**Debug entry point.** `massorca host ssh-info [--json]` also prints both
modes' options (`batch_options`, `interactive_options` in JSON). It still spawns
nothing.

**The prompt seam.** `interactive_prompt_wiring` in
`crates/core-remote/src/ssh.rs` is the one place where an interactive ssh
command is set up for prompts. Today it changes nothing: the user's own
`SSH_ASKPASS` and `SSH_ASKPASS_REQUIRE` pass through, and OpenSSH asks on the
terminal. A later decision on password and passphrase prompts (REM-03) can set
an askpass program MassOrca owns there. MassOrca puts no secret on ssh's argv
or in its environment, stores no key material, and writes nothing into
`~/.ssh`.

## What a fake ssh proves and what it does not

The tests run a fake `ssh` (the `massorca-fake-ssh` example, named through
`MASSORCA_SSH`, with throwaway `HOME`, `USERPROFILE` and `PATH`). It prints the
stderr lines real OpenSSH prints for each case and exits with the matching code.
No test reads or uses a real ssh config, known_hosts file, agent, key, socket
or host.

Proven by the tests:

- **argv:** batch runs carry `-o BatchMode=yes -o ConnectTimeout=15`;
  interactive runs carry `-o ConnectTimeout=15` and no `BatchMode`; the
  caller's options and `--` follow unchanged.
- **Option choice:** no mode and no route dial passes
  `PreferredAuthentications`, any `GSSAPI*` option, `PubkeyAuthentication`,
  `PasswordAuthentication`, `IdentitiesOnly` or `SecurityKeyProvider`.
- **Error mapping:** each stderr wording above maps to its failure and CLI
  code, with exit 4 and a message naming `--interactive`. Network failures and
  non-255 exits stay unclassified (`host.unreachable`).
- **Interactive versus batch selection:** `host add-ssh` runs batch without the
  flag and interactive with `--interactive`; the route dial and
  `host remove --uninstall` keep batch.
- **TTY and askpass wiring:** in interactive mode the fake's stderr (the touch
  notice) reaches the CLI's own stderr, not the error; a captured run's stderr
  is empty; the user's `SSH_ASKPASS` reaches ssh unchanged.

Not proven, because it needs real hardware, a real KDC or a real OpenSSH:

- An actual security key touch or PIN entry, and whether OpenSSH prints its
  touch notice to the terminal in a given setup.
- A real GSSAPI ticket exchange with a KDC, and that OpenSSH's GSSAPI works
  under `BatchMode=yes` with a valid ticket.
- That real OpenSSH (Linux, macOS, or Windows OpenSSH) reads a password,
  passphrase or host key answer from the terminal while its stdin is a pipe,
  and that the Windows console is inherited as described.
- That the stderr wordings match every OpenSSH version; they were taken from
  OpenSSH's source messages, not captured from each release.

The REM-06 row must not be marked done on these tests alone: the items above
need one manual check with a real security key, and one against a Kerberos
realm.

## Alternatives

- **Always interactive when a terminal is attached.** Rejected: the same
  command would behave differently in a script and in a terminal, and an
  install started from a terminal but left unattended would wait on a touch.
  An explicit flag is predictable and testable.
- **ControlMaster, so one interactive login serves every install step.**
  Rejected for now: Windows OpenSSH does not support it, and Windows is a
  primary platform.
- **An askpass program MassOrca ships, now.** Deferred to REM-03: it would
  handle passwords and passphrases, which this decision does not.
- **A new `SshError` variant for login failures.** Rejected: it breaks every
  exhaustive match over `SshError`, including the desktop's.

## Consequences

- A batch login failure now has its own code instead of `host.unreachable`.
  Scripts that matched `host.unreachable` for a refused login see one of the
  four `ssh.*` codes; the exit code (4) is unchanged.
- `host ssh-info --json` has two more fields.
- An interactive install may ask once per step.
