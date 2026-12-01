# 0139: Answering ssh's prompts through an askpass program MassOrca owns

Status: accepted, 2026-11-30. Extends 0137 (the prompt seam) and keeps 0044 (the system OpenSSH is the transport).

## Context

0137 lets an interactive install (`host add-ssh --interactive`) run ssh with its
stderr on the terminal, so ssh's own touch notices and prompts reach the user,
and OpenSSH reads a password, passphrase, PIN or host-key answer from the
terminal itself. That covers a terminal the user is sitting at. It does not
cover a run where the answer must come from MassOrca's own UI (the desktop,
REM-03's dialog) or where the terminal is not the one ssh reads.

REM-03 has to answer those prompts through a program MassOrca owns. Three
constraints bound the design:

- The transport stays the system OpenSSH (0044). FIDO2 keys, Kerberos, ProxyJump
  and the user's `~/.ssh/config` only work through it.
- ssh runs an askpass program with the prompt as its only argument, and runs it
  as a plain program, not through a shell. The program cannot be a subcommand
  name such as `massorca askpass`, and an environment variable cannot carry an
  argument.
- The installers ship the `massorca` binary alone (`crates/cli/Cargo.toml`), so
  a second helper binary would be a packaging change.

## Decision

**Option A: keep the system OpenSSH, and add an askpass program MassOrca owns.**
The helper is a mode of the `massorca` binary. `massorca_cli::run` checks first,
before any argument parsing, whether `MASSORCA_ASKPASS_ENDPOINT` is set **and**
argv has ssh's askpass shape: exactly one argument after the program. Only then
is the process the helper: it reads the prompt from `argv[1]` and the prompt type
from `SSH_ASKPASS_PROMPT`, answers through the run's broker, prints only the
answer on stdout, and exits. The variable alone is not enough, because ssh's own
children (`ProxyCommand`, `LocalCommand`, `KnownHostsCommand`, `Match exec`)
inherit it; a `massorca` they run with any other argv is the normal CLI. The
prompt text is data: the helper never prints it, and the broker shows it escaped.

The conditions set by the orchestrator, and how this decision meets each:

1. **OpenSSH version and `SSH_ASKPASS_REQUIRE`.** `SSH_ASKPASS_REQUIRE` first
   appears in OpenSSH 8.4, released 2020-09-27. The 8.4 release notes list it as
   the variable that "allow[s] some additional control over the use of ssh-askpass
   via a new $SSH_ASKPASS_REQUIRE environment variable", "including forcibly
   enabling and disabling its use". Sources read on 2026-11-30:
   - ssh(1) man page, https://man.openbsd.org/ssh.1: `force` uses the askpass
     program for passphrase input "regardless of whether DISPLAY is set";
     `prefer` and `never` are the other values. The page does not say whether a
     host-key confirmation goes through askpass.
   - OpenSSH 8.4 release notes, https://www.openssh.org/txt/release-8.4.
   - `readpass.c` on the portable master branch,
     https://raw.githubusercontent.com/openssh/openssh-portable/master/readpass.c:
     `read_passphrase` checks `SSH_ASKPASS_REQUIRE` ("force" turns askpass on),
     and `ask_permission()` calls `read_passphrase` with `RP_USE_ASKPASS` and
     treats an empty answer or "yes" as approval.

   Below 8.4, and any banner whose version cannot be read, the interactive path
   refuses with `ssh.askpass_unsupported` (exit 4) before any install step runs,
   and says what to do: upgrade OpenSSH, or run without `--interactive` with the
   key loaded in ssh-agent. Unparseable means refuse, never assume. `ssh -V` is
   the probe; `host ssh-info --version` shows the same answer.
2. **The secret.** The password, passphrase or PIN is read without echo at the
   CLI's terminal (`secret_input::prompt_hidden`), held in a zeroizing buffer
   (`zeroize`), and dropped as soon as it is written to the helper. The helper
   holds it only while writing the reply. It never goes on argv, into the
   environment, or into a log. The helper reads the reply line into a zeroizing
   buffer sized up front (no reallocation, no `BufReader`), through a zeroizing
   chunk, and writes the answer and its newline as one write from a zeroizing
   buffer. Copies that are not zeroized: the crossterm input buffer inside
   `prompt_hidden`; the serde buffers of the JSON reply on both sides (the
   broker's serializer and the helper's parser scratch); the kernel's socket or
   pipe buffers; and std's stdout `LineWriter`, which passes a write ending in a
   newline straight to the descriptor while its buffer is empty, as it is here,
   but that is std's behaviour, not a documented guarantee. All are memory of the
   same user.
3. **The IPC.** The endpoint is owner-only: on Unix a socket in a folder created
   with mode 0700 in the temporary directory, checked after creation; on Windows
   a named pipe created first-instance, with one instance, whose descriptor is
   `O:<user SID>D:P(A;;GA;;;<user SID>)`: the owner is set explicitly to the
   current user's SID, and the one ACE grants that SID only. An owner-rights
   (`OW`) ACE is not used, because an elevated administrator's objects are owned
   by the Administrators group, so `OW` would admit every elevated administrator
   process. The client opens the pipe with `SECURITY_SQOS_PRESENT |
   SECURITY_IDENTIFICATION`, so the server can identify it but never impersonate
   it. The helper refuses an endpoint that is not owned by its effective user
   (Unix: socket and folder uid; Windows: the pipe server's process user, checked
   before anything is sent), and refuses a folder other users can enter. A
   missing endpoint is refused at once, with no wait. Every read and write on
   either side is bounded (Unix: socket timeouts; Windows: overlapped I/O that
   is cancelled with `CancelIoEx` at its bound and waited for), so a silent peer
   cannot hold the endpoint.
4. **The nonce, and why it is per run, not single-use.** Each ssh run gets a
   fresh nonce (244 random bits, two UUIDs) and a fresh endpoint. The endpoint
   path and the nonce reach ssh's environment as `MASSORCA_ASKPASS_ENDPOINT` and
   `MASSORCA_ASKPASS_NONCE`, and nowhere else. A single-use nonce cannot hold
   here: OpenSSH runs the askpass program once per prompt (a password, then a
   passphrase, then a host key, and so on), and the environment is fixed when ssh
   starts, so one nonce must serve every prompt of its run. The nonce therefore
   meets the per-run condition set by the orchestrator, and it
   grants only this: asking this run's broker a question that the user then
   confirms at their own terminal, and getting that one answer back. It does not
   open any stored secret, and it stops working when the run ends. The broker
   checks the nonce in constant time (`subtle`) before it shows anything to the
   user, and refuses a wrong nonce without a prompt. The broker deletes the
   endpoint and forgets the nonce when its ssh run ends (`PromptBroker::drop`).
   The nonce is never logged.
5. **The prompt type, and the owner's rule for each.** ssh tells its askpass
   program what it asks in `SSH_ASKPASS_PROMPT`; the helper sends that value to
   the broker with the prompt. Two OpenSSH callers matter, and they read an
   empty answer in opposite ways (`sshconnect.c` and `readpass.c`, portable
   master; not re-fetched for this correction, which the fake-ssh tests cover):
   - The host-key question goes through `confirm()` in `sshconnect.c`, which
     calls `read_passphrase` without the ask-permission flag, so
     `SSH_ASKPASS_PROMPT` is **unset**. There an empty answer means **no**.
   - `ask_permission()` in `readpass.c` sets `SSH_ASKPASS_PROMPT=confirm` (for
     example an agent key marked for confirmation). There an empty answer, or
     `yes`, means **yes**.
   - A notice, such as a security-key touch, runs the askpass program with
     `SSH_ASKPASS_PROMPT=none`; ssh reads nothing from it and later stops it.

   The owner's rule, as the broker applies it:
   - **Unset: a secret.** Read without echo, never shown.
   - **`confirm`: a yes-or-no question.** Answered `yes` only when the person
     types the word `yes` (after trimming). Enter, an empty answer, any other
     text, a closed dialog (`Declined`), a timeout or any error is a refusal:
     the helper prints nothing and exits non-zero, which both callers read as
     no. Never an empty answer, which `ask_permission()` would read as yes.
   - **`none`: a notice.** The broker replies at once that it was shown, lets
     the helper go (and with it the only Windows pipe instance), then shows the
     escaped text on the terminal. Nothing is read, the terminal is not held,
     and it is never treated as a question. The helper exits 0 with no output.
   - **Any other value: treated as `confirm`,** so an unknown type fails closed.
   - **The host-key question keeps its earlier rule.** It is recognised by its
     text, "continue connecting" and "(yes/no", whether the type is unset or
     `confirm` (or unknown). The escaped prompt, which carries ssh's fingerprint
     line, is shown with an explicit question whose default is no: only `yes`
     gets `yes`, everything else, Enter included, gets an explicit `no`.

   Whether OpenSSH sends its host-key question through askpass under `force` is
   not confirmed against a real ssh (point 8 and "What a fake ssh proves"). The
   design works either way: if askpass is used, the broker answers; if not, ssh
   asks on the terminal itself, which is still safe.
6. **Display.** ssh's prompt text is shown as data. Control characters and
   bidirectional marks become `\u{..}` escapes (`ssh_prompt::escape_for_display`),
   so a prompt cannot move the cursor, repaint the screen or reorder the text.
   A prompt is classified on its whole text (up to the 16 KiB request bound) and
   cut to 1024 characters only for display, so padding cannot push the host-key
   question past the cut and turn it into a secret. A yes-or-no answer is echoed
   as it is typed, escaped the same way; a secret is not echoed.
7. **Dialog.** The terminal answerer is the only UI in this PR. The desktop
   dialog, which uses the existing dialog component (A112) and no new control,
   is a later PR.
8. **Windows askpass behaviour is unverified.** The Win32-OpenSSH documentation
   read does not describe `SSH_ASKPASS` or `ssh -V` output: the wiki FAQ
   (https://github.com/PowerShell/Win32-OpenSSH/wiki/Frequently-Asked-Questions),
   the TTY page
   (https://github.com/PowerShell/Win32-OpenSSH/wiki/TTY-PTY-support-in-Windows-OpenSSH),
   and the README on `L1-Prod`
   (https://raw.githubusercontent.com/PowerShell/Win32-OpenSSH/L1-Prod/README.md)
   say nothing on either, and do not state the upstream OpenSSH version. The
   version gate is therefore the only guard on Windows. Whether Win32-OpenSSH
   honours `SSH_ASKPASS_REQUIRE=force`, and how its banner reads, is a manual
   check on a real Windows host.

**The pipe on Windows and decision 0007.** The named-pipe DACL and the owner
check call Win32 directly, so they need `unsafe`. Decision 0007 allows `unsafe`
in named Windows modules, and this one is `ssh_pipe_windows.rs`, with a
module-level `#![allow(unsafe_code)]` as `windows_job.rs` has. Every block states
its invariant. No other module in the crate allows `unsafe`. The pipe is opened
for overlapped I/O on both sides so each read, write and wait for the peer can
be bounded: an operation still pending at its bound is cancelled with
`CancelIoEx` and then waited for, so neither its `OVERLAPPED` nor its buffer is
used after the call returns. A server connection no longer calls
`FlushFileBuffers` on drop, which could wait forever for a client that never
reads; it reads, bounded by the write timeout, until the client closes, then
disconnects.

**A question that times out.** The broker asks each prompt on a thread of its
own and waits at most 300 seconds for the user. The terminal reader polls a
cancel token (`AnswerCancel`) and stops at the deadline, or as soon as the
broker gives up, without taking another key; its raw-mode guard then restores
the terminal, so echo is never left off. The broker gives the cancelled reader
5 seconds to finish, and a lock held by the reading thread makes the next
prompt wait until the previous reader has returned, so a line typed late can
never answer a later prompt; whatever the late reader returns is discarded. A
timeout is a refusal, never a yes. When the run ends first, the endpoint and
nonce are gone, so any later request is refused, and a prompt still on screen
ends at its own deadline.

## Rejected: option B, an embedded SSH library in place of the system OpenSSH

Replacing the system OpenSSH with an embedded SSH library would make MassOrca
answer prompts itself, with no askpass program at all. It is rejected:

- It would break FIDO2 security keys, GSSAPI/Kerberos and ProxyJump through a
  bastion, which the system OpenSSH and the user's config already support (0137,
  0133).
- It would stop reading the user's `~/.ssh/config`, known_hosts and agent, which
  is the host-key and identity policy the user already trusts.
- It would contradict 0044, which chose the system OpenSSH as the one transport.

## Threat model of the endpoint

- **Another local user** cannot reach the endpoint: its folder (Unix) or its
  DACL (Windows) admits only this user, and the helper refuses an endpoint or
  folder it does not own.
- **The same user** already controls the terminal that receives the prompt, the
  files and the processes of that user, and so could read the answer from
  memory whatever this design does. The per-run nonce therefore does not defend
  against them, and does not claim to. It bounds what a process that reads the
  ssh environment can do: ask a question that the user confirms, once per prompt.
- **ssh's environment** is readable by processes of the same user, and by ssh's
  own children (a `ProxyCommand`, for example). The nonce is visible to them.
  That is the cost of the per-run nonce, and it is accepted for the reason above.
  Those children also inherit `MASSORCA_ASKPASS_ENDPOINT`; a `massorca` they run
  with ordinary arguments stays the CLI, because the helper also needs ssh's
  argv shape (one argument).
- **A squatter** that creates a socket or pipe under the expected name is refused
  by the owner check on the helper's side, and cannot receive the answer.

## What a fake ssh proves and what it does not

The tests run the `massorca-fake-ssh` example through `MASSORCA_SSH` or
`SystemSsh::with_program`, with throwaway `HOME`, `USERPROFILE` and `PATH`, and a
scripted terminal in the test process. No test reads or uses a real ssh config,
known_hosts file, agent, key or host.

Proven by the tests (`crates/cli/tests/host_askpass.rs`, unit tests in
`crates/core-remote`):

- The askpass wiring of an interactive run: `SSH_ASKPASS` is the helper,
  `SSH_ASKPASS_REQUIRE=force`, and the endpoint and nonce are in the environment;
  with no broker, nothing is set and the user's own `SSH_ASKPASS` passes through.
- The nonce is never on argv, and the secret is on neither argv, environment nor
  the log of the fake's run.
- A password reaches the helper and the fake receives the answer; a wrong nonce is
  refused and the user is never asked; a declined prompt is refused.
- A host-key question is answered `no` on Enter and `yes` only on the typed word,
  and one longer than 1024 characters is still a host-key question.
- The fake passes `SSH_ASKPASS_PROMPT` as ssh does. Unset asks for a secret (read
  hidden); `confirm` answers `yes` only on the typed word, while Enter, a closed
  dialog, a timeout or an error makes the helper exit non-zero with no answer;
  `none` returns at once, reads nothing and is shown; an unknown value behaves as
  `confirm`.
- A question that times out is refused, its reader finishes before the next
  prompt is asked, and its late answer is discarded; a cancelled terminal read
  leaves the next line unread.
- `massorca` with the endpoint variable set and ordinary CLI arguments runs the
  CLI.
- On Windows (where CI runs there): the descriptor names the user's SID as owner
  and only ACE, with no `OW`; a read from a silent peer ends at its bound, and a
  server connection whose client stays open lets go of the pipe.
- A prompt's escape sequences are shown escaped.
- A missing endpoint refuses at once; a folder other users can enter is refused
  (Unix).
- A version below 8.4, or an unreadable one, is refused with
  `ssh.askpass_unsupported` before any install step; a version of 8.4 or later
  passes the gate.
- The endpoint is removed, and its folder with it, when the run ends.

Not proven, because it needs real OpenSSH, real hardware or a real Windows host:

- That real OpenSSH calls the askpass program for a password, a passphrase, a PIN
  and a host-key question under `force`, on each platform.
- That real OpenSSH banners parse as the tests assume, for every release.
- The Windows pipe: the owner check, the DACL and the first-instance rule. They
  are unit-tested only where CI runs on Windows, and the owner check is exercised
  against the same user only.
- Win32-OpenSSH's own behaviour (see point 8).
- Echo suppression at a real terminal, and that the escape rules hold for every
  terminal.
- The FIDO2 PIN flow end to end, and the Kerberos flow.

## Consequences

- `host add-ssh --interactive` now refuses with `ssh.askpass_unsupported` below
  OpenSSH 8.4, which a user on an older ssh will see. The message names the fix.
- An interactive install replaces the user's own `SSH_ASKPASS` for its ssh steps,
  since the broker is supplied. A batch install never prompts and leaves it alone.
- `host ssh-info --version` runs `ssh -V`; the default still runs nothing (0137).
- Each interactive ssh step starts its own broker, with its own endpoint and nonce.
- The `massorca` binary, not a new one, is the helper, so the installers are
  unchanged.
- On Unix, a CLI killed with SIGKILL (or any end that skips `PromptBroker::drop`)
  leaves its `/tmp/massorca-askpass-*` folder and socket behind. The folder is
  owner-only and the nonce died with the process, so nothing answers through it;
  nothing removes it automatically, and it can be deleted by hand.
