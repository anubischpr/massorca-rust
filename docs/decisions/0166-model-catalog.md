# 0166: Model catalog for chats

Status: accepted, 2026-11-25.

## Context

Decision 0096 gave each kind the models and effort levels its picker offers, as a static seed. It also said that the
reference application (pv96) discovers each account's models from the vendor CLI, and that discovery was not ported, so
an account-scoped kind showed no models. AG-23 asks for a service-side catalog that merges the seed with what the
installed CLI reports for the account, so the picker and the chat composer can read one list.

## Decision

- **A new method and capability.** `agent.models { kind, account?, refresh? }` (capability `agent-models/1`, decision 0166)
  returns `{ models: [{ id, label, default?, efforts?, source }], fetched_at_ms?, error? }`. `source` is `declared` for a
  model the kind's `model.choices` names and `discovered` for one its vendor CLI lists and the declaration does not name.
  `efforts` follows `model.choices`: absent means every level of the kind, `[]` means the model takes no effort.
  `error` is `{ code, message }`, with `code` one of `cli_missing`, `not_signed_in`, `timed_out`, `failed` or
  `no_models`. A failed listing is data: the declared models are still returned. `agent.kinds` is unchanged.
- **Discovery is data in the kind declaration.** `model.discover` names the listing: `args` after the kind's program,
  an optional `stdin` written then closed, and a `format`. Two formats exist. `lines` reads `id<TAB>label` per line
  (`agy models`). `claude-control` reads a stream-json `control_response` whose `models` lists the CLI's picker rows
  (Claude's `list_models` control request, sent on stdin of a `-p` run). An unknown format is a declaration problem.
- **Kinds that discover.** `antigravity` (`agy models`) and `claude` (the `list_models` request, a short non-interactive
  run; pv96's comment says it starts no API turn, which was not checked against a real CLI here). `codex` is not discovered: its model list comes from the app-server JSON-RPC session,
  which is not a plain command. `gentle-shell` declares no model option (its model is set live over RPC, decision 0096),
  so a listing would have nowhere to go. No built-in kind runs `pi --list-models`, so the Pi table is not parsed.
- **Merge.** The declared choices come first, in declared order, with their label, default and efforts, even when the
  listing does not name them (decision 0096: a retired model stays until the declaration changes). Listed models the
  declaration does not name follow in listed order. A listed model is never the default. An id is kept only when it is a
  valid option value (decision 0094), so a value a start would refuse is not offered: Claude's bracketed ids, such as
  `opus[1m]`, are skipped.
- **Account scope.** The listing runs with the account's home variable (`credentials.home_env`) set to the account's
  home, read as a run reads it: the named account, else the active one, else the vendor's usual home when the kind has
  never had an account. The names a check removes (`account_strip_names`, which includes the run identity) are removed
  from its environment. The process is started with `massorca_process::command`, runs under a 15 second limit, and its
  stdout is read to at most 8 MiB. A stopped listing takes its process tree with it.
- **Cache.** Held in memory per (kind, account id), or per kind for the usual home. A fetched listing is served for
  10 minutes (`LISTING_FRESH_MS`). A failed listing is served for 30 seconds (`FAILURE_FRESH_MS`) and keeps the last
  answer beside it. `refresh: true` asks again. At most 256 listings are kept. A successful listing replaces the earlier
  one only after the vendor CLI answers.
- **Invalidation.** An account's answer is dropped when the account is signed in, imported (an import that updates an
  existing account too), removed, or discarded after a failed sign-in. When the kind's active account changes, the
  usual home's answer and those of the previous and the new active account are dropped, since the default request uses
  them. A kind whose package is removed loses every answer it has. A listing that was running when its account changed
  answers the calls that waited for it, but caches nothing.
- **Dedupe.** Concurrent requests for one (kind, account) share the listing already running. One call runs the vendor
  CLI and the others wait for its answer on a condition variable, so no thread starts per waiter. A refresh skips a
  fresh answer but still joins a running listing.
- **`not_signed_in`.** When a listing for an account fails with `failed` or `no_models`, the account's check decides
  the code: `not_signed_in` when it reports the account needs a sign-in. A timeout is never re-checked, so a slow CLI
  does not wait twice.
- **Refusals.** A kind that is not enabled is refused with `agent.kind_not_enabled`, as a start refuses it. An account
  of another kind, or an unknown one, is refused with `agent.account_not_found`. An account with no usable home is refused
  with `agent.credentials_invalid`, as a run refuses it.
- **Testing seam.** `MASSORCA_MODEL_LISTING_TIMEOUT_MS` replaces the 15 second limit, in whole milliseconds, for tests.

## Consequences

- Schema: none. Wire: `agent.models`, its params and result are additive, and the capability is gated on the client.
- The built-in `claude` and `antigravity` declarations gain `model.discover`. Each packaged copy under
  `packages/agents/massorca.<kind>/agents/` stays byte-identical to its built-in declaration.
- The cache lives in the service process. A restart empties it. The invalidation rules above drop what an account
  change makes wrong, and the TTL bounds anything they miss.
- Not in this version: the state-directory store that AG-23 names (the cache is in memory), the grouping of agy's
  effort variants (pv96's `groupAntigravityModelVariants`, so `agy` ids that differ only by effort are listed one by
  one), a Codex listing, and the desktop picker's use of `agent.models` (the desktop continues to read `agent.kinds`).

## Amendment: versioned model labels (2026-11-26)

The desktop shows a model choice's `label` as `agent.kinds` gives it, and the built-in declarations name only the family
(`Opus`), so every chip read "Opus" with no version.

- **What the vendor reports.** Claude's `list_models` rows carry `resolvedModel`, the model the alias runs now (for
  example `opus` resolves to `claude-opus-5-5`). The catalog keeps it beside the listed row. `agy models` prints
  `id<TAB>label` and names no resolved id; its label already names the model as the vendor shows it, so it is kept
  as listed. Codex is not listed (see above); its declared choices are concrete versioned ids (`gpt-5.5`) whose labels
  already carry the version.
- **The label is derived, never looked up.** A resolved id of the shape `<vendor>-<family>-<n>[-<n>...]` (alphabetic
  words, numbers of one to three digits, an optional trailing eight-digit date, an optional bracketed variant) reads as
  the family title-cased and the numbers joined by dots: `claude-opus-5-5` is `Opus 5.5`, `claude-haiku-4-5-20251001`
  is `Haiku 4.5`. When the resolved id is missing, blank or of another shape, the listing row's own label is used if it
  reads as the declared family word and a plain dotted version (`Fable 5.2` for the declared `Fable`); any other label,
  such as `Default (recommended)` or `Fable 5.2 (legacy)`, keeps the declared label. A resolved id of another shape is
  logged at debug level by its value only. No table maps names to versions.
- **Where it shows.** `agent.models` gives the declared row the derived label. `agent.kinds` gives
  `model.choices[].label` the derived label from the catalog's last answered listing for the kind's default request
  (its active account, else the usual home when the kind has never had an account). `agent.kinds` never starts a
  listing for the usual home. A discovered row keeps the vendor's own label.
- **`agent.kinds` lists in the background.** The owner must see the version without running anything, and the desktop
  reads only `agent.kinds`. So when a detected, enabled kind that declares `model.discover` has an active account and
  the cache holds no fresh answer for it, `agent.kinds` starts one listing on its own thread and answers at once. The
  cache marks a background listing per (kind, account) until it ends, so repeated calls start no second one, and a
  listing already running (from `agent.models`) is joined, not repeated. The listing runs as `agent.models` runs it:
  the account's own home, the time limit, `not_signed_in` and the other failure rules. Only the active account is
  listed this way, never the usual home, so a service whose `PATH` finds a vendor CLI never lists a home no account
  names (the test harness runs the service on the developer's `PATH`, and its kinds with accounts are fake agents).
- **The event.** No event announces a change to the kinds; the desktop reads them on connect and on extension events.
  The narrowest agents event is `agent.accounts_changed` (id: the kind), so an answered background listing is
  announced under it, and the desktop now reads the kinds again on that event too, which also keeps a kind's
  `imported` mark current. A failed listing is not announced: the label stays declared, and the 30 second failure
  window bounds how often a later `agent.kinds` retries. An answered listing is fresh for 10 minutes, so the re-read
  it causes starts nothing.
- **Guard and refusals.** The started mark is held by a guard that the listing's thread owns; dropping it ends the mark
  however the thread ends, a panic included, so an account is never left without a later background listing. A
  listing refused before it can run (an account with no usable home, a kind no longer enabled) is remembered beside
  the cache for the 30 second failure window and never served as an answer; `agent.kinds` starts no attempt for it in
  that window, and an account change drops the refusal. A kind whose active account has no usable home (its
  `credentials.imported` is false) gets no background listing at all.
- **No new field.** Nothing in the desktop, the CLI or the tests matches on a model's label, so `label` changes meaning
  in place ("the label the vendor's current model reads as") and no `version` field is added. Wire: no shape change.

## Amendment: the codex listing (2026-11-30)

The first version left `codex` out, because its list comes from the app-server's JSON-RPC session. This amendment supersedes that exclusion.

- **Source.** The vendor's own `model/list` request, the list the app-server gives for the account. The kind declares `model.discover` with `args` `["app-server"]` and the format `codex-app-server`, and no `stdin`. The shape the upstream protocol source gives (`codex-rs/app-server-protocol`, `src/protocol/v2/model.rs`, https://raw.githubusercontent.com/openai/codex/main/codex-rs/app-server-protocol/src/protocol/v2/model.rs) was cited for this change, not fetched. The fixture the tests read is a recorded reply from codex-cli 0.172.0 on 2026-11-30: ids, labels, levels and the `nextCursor` key, with no account data.
- **Handshake, not pipelining.** `model.discover.stdin` is written once and closed, so the three messages could only go out together. Whether the app-server answers them then, and exits when its input ends, is not verified. The listing sends `initialize`, then `initialized`, then one `model/list` request per page, each sent once the previous reply has arrived. The messages are the chat client's, each one line without a `jsonrpc` member. The process is stopped once the answer is read. A `codex-app-server` declaration that names a `stdin` is a problem.
- **Pages.** Each page's `nextCursor` is sent back as the `cursor` of the next request. At most 10 pages are read, all within the listing's one deadline. A reply with no cursor, or an empty one, ends the listing.
- **Models.** A hidden model is not listed. A model is named by its `model` value, the one `-m` takes; its `id` stands in when `model` is empty. Its label is printable text: control characters, ANSI escape sequences and bidirectional overrides are removed, and the label is capped at 120 characters. A hyphen between a version's digits and its family word reads as a space, so `GPT-6.2-Sol` is shown as `GPT-6.2 Sol`. A level the listing gives is offered only where the declaration accepts it for that model, since a start refuses any other (decision 0094). `isDefault` is not read: the declaration keeps the default, and the codex declaration names none. A model's `defaultReasoningEffort` is not carried to the model row: the protocol has no slot for a per-model default level, and none was added.
- **Declared families.** The codex declaration names four families at the ids the capture confirms: GPT-6.2 Astra (`gpt-6.2-astra`), GPT-6.2 Sol (`gpt-6.2-sol`), GPT-6.1 Terra (`gpt-6.1-terra`) and GPT-6 Luna (`gpt-6-luna`). Their levels are the capture's: Astra, Sol and Terra up to ultra, Luna up to max, without `minimal`. The kind's level list keeps `minimal`, which no listed model offers, so a run that names it is decided by the kind as before. The declaration names no default model, as before.
- **Declared rows the listing names.** Where the codex listing names a declared model, the listing's label replaces the declaration's. Its levels replace the declaration's within the offered set: only the levels it names that the declaration accepts for that model are offered. A listing that names no levels for the model leaves the declared levels as they are, and a listing that names other models changes nothing for this one. `agent.kinds` takes the same labels and levels from the last listing. A Claude or agy listing does not replace the declaration: a Claude row keeps its declared label unless the listing resolves its id to a versioned one, as the versioned-label amendment sets out.
- **Featured rows.** `agent.models` lists the featured rows first, so the picker shows them before "More models". For each family the declaration names, in the declaration's order, the row that ranks highest comes first. A stable id ranks above a preview or a dated snapshot: `<vendor>-<version>-<family>` (`gpt-6.2-sol`), `<vendor>-<family>-<numbers>` (`claude-opus-5-5`) or one word (`opus`, the family's current model) are stable, and anything else (`gpt-6.3-sol-preview`, `gpt-6.2-sol-2026-11-01`) is not. Among stable rows an alias ranks first, then the higher version. A family that no listing names keeps its declared row. The other declared rows and the listed rows follow in their order, so an unknown family (`gpt-7-nova`) lands under "More models". Claude's declared aliases (`fable`, `opus`, `sonnet`, `haiku`) already satisfy the rule, since each alias is its family's current model, so the rule keeps them first, as before. For the recorded capture the featured four are `gpt-6.2-astra`, `gpt-6.2-sol`, `gpt-6.1-terra` and `gpt-6-luna`.
- **Desktop.** The picker takes the service's order for a kind's choices. It still shows the first four rows before "More models", which matches the four families each built-in kind with a listing declares.
- **Output limits and stderr.** A listing whose output passes 8 MiB fails as "the listing is too large", not as a vendor CLI that exited without listing. Stderr is a log: a line written to it never fails a listing.
- **Accountless listing.** With no account, the listing runs without the account's home variable, so the app-server uses the usual `CODEX_HOME`, as decision 0166 gives for a kind's usual home.
- **Accepted for now.** Featured rows are conveyed by order only: the wire carries no `featured` flag, and the CLI prints the rows in that order without marking the featured ones. A resumed or forked session checks its stored model against the declared choices only (decision 0168). A session started on a listed model that the declaration does not name is dropped on resume, with a note that the model is not among the declared models; Claude's listed models already behave so. The planned resume and fork follow-up stays in place whether or not a session's model came from a listing.
- **Not in this version.** A `featured` flag on the wire, and a per-model default level, each of which would need a protocol change.
- **Unconfirmed.** The capture is one run of codex-cli 0.172.0 on one account. Other versions, other accounts, hidden models and the use of `isDefault` are untested. The reply's fields beyond those listed here, and MassOrca's own listing run against the real CLI, have not been checked. The tests use the fake agent and the recorded fixture (`crates/cli/tests/fixtures/codex-model-list.json`).

## Amendment: the Gentle Shell listing (2026-12-01)

The first version left `gentle-shell` out, since it declared no model option and no table was parsed. Its pi model table
supports a listing, so `gentle-shell` declares `model.discover` with `args` `["--list-models"]` and the format `pi-table`.
This amendment supersedes the exclusion of Gentle Shell and of the Pi table in the decision above.

- **Format.** `pi-table` reads the table `--list-models` prints after a preamble of the CLI's own messages. The header is
  the first line whose first two words are `provider` and `model` (in any case), and it needs a `thinking` column. Rows
  follow until the first blank line after a row, or the end. Columns are read by header name and whitespace runs, never by
  fixed widths. A row needs as many cells as the header, a `thinking` cell of `yes` or `no`, and an id that is a valid
  option value: `provider/model`, the value `--model` takes. Any other row is skipped. The label is the model name. `yes`
  leaves `efforts` absent, so the model takes every level of the kind; `no` gives `[]`. At most 200 rows are kept, and a
  line longer than 512 bytes is skipped.
- **No table is a failure.** Output with no header, or with a header and no `thinking` column, fails the listing as
  `failed`. A header with no rows is an empty table, which fails as `no_models` as an empty listing does for the other
  formats. A failed run is never shown as "no models".
- **The command may provision.** `--list-models` can run Gentle Shell's own self-update and provisioning in the account
  home, and it can print a failure before its table. So a `pi-table` listing is never started by the background listing
  `agent.kinds` begins, nor by a timer. It runs only when an `agent.models` call asks for it: `agent models`, or the
  desktop's read of a kind's models, which it makes when it connects and when a kind's account changes.
- **Once per installed program version.** The version is the resolved program file's path, size and modified time, read
  from its metadata; `--version` is not run, since it may provision too. The listing runs once per version. Its outcome, a
  table or a failure, is kept for that version, so a failure is not retried until the program file changes, and `refresh`
  does not run the program again for the version. An account change drops the answer as it does for the other kinds, so
  the next on-demand call runs the program once more.
- **Exit status.** A run that printed a table lists it even when it exits non-zero, as a setup that failed before its table
  does. The table is read from standard output.
- **Memory only.** The answer and its version stamp are cached in the service, as the other listings are. Nothing is
  written to the profile, so a restart runs the program once more for the current version.
- **Unconfirmed.** The format rests on one captured run of Gentle Shell 5.0.0 on pi 1.6.0. The fixture
  (`crates/core-agents/tests/fixtures/pi-model-table.txt`, copied to `crates/cli/tests/fixtures/`) carries the eleven
  captured model names and the `glm5.3` row. Its preamble lines and its other cells are approximations, and it has one
  synthetic row without thinking. The capture does not show which stream carries the table; standard output is assumed.
  What a run provisions was not observed.

- **When a client may list (amendment of 2026-12-01).** `agent.kinds` shows each model block's `listing`: `background`
  for a listing a client may read at any time, `on_demand` for one that runs a program that may change the vendor's own
  files (Gentle Shell's `pi-table`). A client reads an `on_demand` listing only when the person asks for the models, such
  as when a picker opens, never on connect or in the background. Absent means the kind lists no models or the service is
  older; an unknown value is treated like `on_demand`.
