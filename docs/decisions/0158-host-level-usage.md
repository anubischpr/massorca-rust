# 0158: Host-level usage

Status: accepted, 2026-11-30. Covers the usage rows of agent kinds that have no MassOrca account, on top of 0154 (usage
source). 0176 (account credential access) does not apply here, since no credential is lent. Design rulings A116 (Gentle Shell usage on This computer) and A118 (a kind that is not installed has no
ring) shape the wording; A118 is not yet recorded in `docs/design/agreements.md`.

## Context

0154 gives each agent account its own usage row. Some kinds have no account in MassOrca: Antigravity runs with its own
sign-in, and Gentle Shell with its own configuration. Their usage had no source, so the rail showed nothing for them.

Antigravity's `agy` answers its quota through its own CLI: `agy -p /usage --output-format json` in print mode, with the
Google credential that agy keeps in the OS keyring. Nothing outside agy can authenticate the quota endpoint, so the
service lends no credential, and 0176 does not apply.

## Decision

- **Reserved id.** A host-level row has the account id `host` (`massorca_protocol::methods::usage::HOST_ACCOUNT`) under
  its kind. No account can take it: account ids are UUIDs. The client renders the row as "on This computer" (A116).
- **Listed where the agent is.** A reader's row is listed only when its kind is detected on this host. Antigravity is
  detected when its declared program, `["agy"]`, resolves through `resolve_first` over `VendorSearch::host()`, the
  search path the service's agents use on this host. A kind that does not resolve has no row at all (A118). A detected
  reader lists its row even when it has nothing to read (`no_data`, no error, no ring).
- **Test builds never search PATH.** In a build with test hooks (the `test-hooks` feature, which the server's test targets
  enable through a dev-dependency) a reader's program comes only from
  `massorca_core_agents::antigravity_usage::host_programs::register_program(kind, path)`, whose guard removes it on drop.
  With none registered the row is not listed and a read reports `NotConfigured`, whatever PATH holds. This is the rule of
  the usage endpoint's reach gate (`vendor_endpoint::reachable_origin`): with hooks built, a kind with no fake origin
  never goes out. The guard is `program_of` in `usage/host.rs`, which every reader's context passes through. The registry
  sits in core-agents because the server's integration tests reach core-agents' test hooks only through a dev-dependency,
  and the test-hooks gate test (`core-agents/tests/test_hooks_gate.rs`) allows the feature only in a dev-dependency
  section or core-agents' own manifest. Production builds have no registry, so PATH is searched as before.
- **One path with account rows.** A host row goes through the same machinery as an account's: the cache, `usage.list`
  from the cache, `usage.refresh` with one fetch per row, the 60-second cadence, the doubling backoff up to 15 minutes,
  and the 30-minute and 24-hour retention of 0154 and ACC-15. `selected()` accepts the id. Its gap is the 60-second
  cadence, not the 5-second gap of an account, whatever the caller asks (`gap_of`): a refresh cannot start the agent
  more often than that. Its read runs on its own task and is marked in flight until its result is stored, so neither a
  refresh request nor the refresher waits for the agent, and no second read starts meanwhile (`begin_fetch`,
  `skips_fetch`). A parked row, or one whose agent failed to start, waits its backoff even when refreshed; the
  signed-out exemption that accounts have does not apply to a host row. Host rows never show `refreshing` and never take
  a delegated refresh, since no credential is lent.
- **The reader table.** `crates/server/src/features/usage/host.rs` holds one entry per reader:

  ```rust
  struct HostReader { kind: &'static str, detect: fn(&Ctx) -> bool, read: fn(&Ctx) -> HostRead }
  ```

  `Ctx` holds the kind's built-in declaration, the program it resolves to on this host, and the host's profile folder.
  A read runs on its own task, on the blocking pool, as described under **One path with account rows**. `HostRead` is
  one of:
  - `NotConfigured`: the row is kept with state `no_data`, no error and no ring. A reader with no program on this host
    reports it too;
  - `Reading`: the windows, stored as an `ok` reading;
  - `UpdateRequired`: the agent cannot report usage, so the row waits for an update;
  - `Failed(fixed text)`: an `error` with normal backoff;
  - `SignedOut`: state `signed_out`;
  - `Absent`: the agent's program is no longer a file on this host. The row is stored as an `error` with the normal
    backoff, so a program that is still listed is not started on every tick. The row is dropped once detection finds no
    agent (A118). `Refused` waits for the reader that can be refused (below).

  A key-refused outcome (`key_refused` on the wire, later) joins the table with the first reader that can be refused.
  Nothing constructs it yet, and an unconstructed variant fails the clippy gate.
- **Known difference.** `agy models` (0166) resolves its program with `SearchEnv::current()`, the process PATH, while host
  readers use `VendorSearch::host()`. The difference predates this decision. On Windows, a PATH entry that only the
  registry merge adds can resolve for one and not the other.
- **Gentle Shell, next.** It is detected always, and its reader reads its gateway's usage with the key the agents
  session holds. The table takes it as one more entry; no loop or cache changes.
- **Antigravity's reader.** It calls `antigravity_usage::read_usage` in core-agents:
  - the version probe `agy --version` runs first (15 seconds: a busy host can take seconds to start a program). A
    printed version below 1.1.11 is `update_required`, and `/usage` never runs. A probe that times out, fails or prints
    no version says nothing about the version: it is `error` with a fixed text and the usual backoff, never
    `update_required` (amendment of 2026-12-01: a slow probe of agy 1.5.20 had read as an update request). A refresh
    the person asks for reads a host row in `error` or `update_required` again once its interval has passed, without
    waiting out its backoff; the background refresher still waits it out;
  - `--disable-slash-commands` is never passed: with it, `/usage` is sent to the model as a prompt, which is a billed
    turn;
  - a usage read that times out is retried once after 1.5 seconds, then reported as `error`, unless the timed-out run
    already ran a model turn: that turn spent its quota, so its version is latched and the run is not retried;
  - a version whose label the latch cannot store (`1.2.11-`, say) is `update_required` and is never read, since a billed
    turn could not be recorded for it;
  - one agy run at a time in the process, behind one gate;
  - output is capped at 512 KiB per stream, read as data and never logged. Failures map to fixed texts, from the
    `AGY_ERROR` line when there is one, else from its sentences. Window names are cut at 80 characters;
  - a window is named by its group ("Gemini Models"), since its kind already says weekly or five-hour and agy's bucket
    names ("Weekly Limit Remaining") would contradict the percent used drawn beside them. The bucket's name is added
    ("group · bucket") only for a window of unknown kind or one that shares its window with another bucket of the
    group. A reset time at or before the epoch, which agy sends for a pool with nothing to reset, is no reset time
    (amendment of 2026-12-01);
  - a program is the absolute path of an existing file that the caller resolved. Spaces in it are allowed, since it is
    never run through a shell. A file that is there but fails to start (a missing interpreter, say) is an `error` with
    the normal backoff; `not installed` is only for a file that is gone.
- **Billed-turn latch.** If `/usage` ran as a model turn (a `num_turns` above zero, or a conversation id, and no
  reading), the agy version is recorded in `<profile>/usage/antigravity-billed.json`; so is a timed-out run that shows
  such a turn. That version is never asked again: its row is `update_required`. The latch survives restarts and holds
  only version strings, and only labels its own rule accepts. A different version is a different string and is read.
- **Update required, no retry loop.** The row keeps state `update_required` with no figures and no error. Its next read
  waits the longest wait, 15 minutes, which is a version probe and nothing more. An explicit `usage.refresh` inside
  that wait answers the cache, as a failed account read does.
- **Wire.** `UsageSource::Cli` (`cli`), `UsageState::UpdateRequired` (`update_required`) and `HOST_ACCOUNT`. All three are
  additive, and an older client reads the new state and source as unknown.

## Consequences

- A machine with Antigravity installed lists its `host` row in production. In a build with test hooks no row appears
  unless a test registers a program, so the service tests see the same rows whether or not agy is installed.
- Reading Antigravity takes up to about 70 seconds (probe, read, pause, retry). The read runs on its own task, so neither
  the refresher nor a refresh request waits for it; one read per row runs at a time, and a fetch that comes while it is
  in flight is skipped.
- Gentle Shell reuses the table: one entry, one reader, and no new cadence.

## Remaining

- When Antigravity gets accounts (accounts phase 1), its account rows take over the `host` entry for that kind: the
  host row is listed only for a kind with no account. No Antigravity account exists yet, so the code does not enforce
  this.
- A decoy `agy` on the service's own PATH cannot be set up in-process, because the test crate may not change PATH
  without unsafe, which this workspace denies. The host-layer tests put a decoy on an injected search path and assert it
  findable first, so a passing test proves the decoy would have been found. The service tests register a fake, and a
  refresh answers before its read lands, so they wait for the row to read.
- `Ctx` carried no `Agents` handle until Gentle Shell added it with its key read (amendment below).

## Amendment 2026-11-30: Gentle Shell

Gentle Shell registers in `READERS` (`usage/nan_api.rs`); no second path. Its row is listed when the kind is declared,
valid and enabled on this host (`Agents::kind_enabled`) and the gateway's origin is reachable from the build: always in
production, only with a fake loopback origin in a build with test hooks, so the service tests list no Gentle Shell row.

- **Read.** `GET https://cloud-api.nan.builders/api/usage/quota` with `Authorization: Bearer <key>` and
  `Accept: application/json`, the key lent by `Agents::with_usual_key` (0176, amendment for Gentle Shell). The client is
  the official endpoint's (no proxy, no redirect, 1 MiB), with a 15-second limit. Source `official_api`.
- **Mapping.** Each `models[]` entry with a non-empty `model` and an allowance (`fullCap` when positive, else `cap`) is a
  monthly window (43200 minutes) named by its model, at `tokensUsed / allowance * 100`, unclamped, limited at 100,
  resetting at `periodEnd`; most used first. A metered entry whose `tokensUsed` is not a finite non-negative number fails
  the whole read, and so does a percent that is not finite (a tiny allowance). A model name loses its control
  characters and is cut to 64 characters; at most 24 windows are kept, the most used. No metered entry is not reported
  (`no_data`, no error).
- **No key** reads as not configured: the row is kept as `no_data`, with no error and no ring, and nothing is sent.
- **A refused key.** HTTP 401 or 403 is the new `HostRead::Refused`, stored as the new state `key_refused`
  (`UsageState::KeyRefused`, additive; an older client reads it as unknown). The key's fingerprint is kept in the row's
  marks and the same key is not sent again until it changes; the row is read each minute, as a file read only. Never
  `refreshing`, never a delegated refresh. Other failures are errors with the usual backoff.
- **Remote hosts.** The reader runs on the host that runs the agent. A remote host's service environment may lack the
  `NAN_API_KEY` the person's shell has, even when that shell has it, and it reads that host's `auth.json`.
- **Diagnosis.** After each read one debug line gives the status class, the number of model entries, how many were
  metered, and the names of the keys the mapping did not use (only `[A-Za-z0-9_]{1,40}`, at most 20, the rest counted).
  Never a value, a model name or the key.
- `Ctx` now carries the `Agents` handle, the key source and the refused fingerprint.
