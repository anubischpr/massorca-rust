# 0194: Orchestration messages between a Run's coordinator and its tasks (CLI-13, AUTO-18, slice 1)

Status: accepted, 2026-12-01. A Run's coordinator and its agents exchange messages through
`massorca orchestration send|check|reply|inbox`. This is the first of four slices of CLI-13 and AUTO-18.

## Context

AUTO-18 (docs/inventory/automations.md) and CLI-13 (docs/inventory/cli.md) ask for messages between agents of a Run:
a type, a priority, a thread, a reply, and a read model. Decision [0190](0190-orchestration-runs.md) built the Runs,
their tasks and the request receipts, and deferred dispatch (AUTO-16, CLI-14), workers (AUTO-17) and messages (this
decision). Decision [0191](0191-run-identity-scoping.md) gives an agent run its identity on the wire and scopes what a
run may reach to its project. A message in a Run must therefore say who wrote it, and a run must not reach a Run of
another project.

## Decision

- D1 Names. Capability `orchestration-messages/1`, separate from `orchestration/1`, so a host with runs but without
  messages is refused by the client (CLI-03). Methods `orchestration.send`, `orchestration.check`,
  `orchestration.reply` and `orchestration.inbox`. The table is `orchestration_messages`. The protocol types are
  `OrchestrationMessageKind` (the nine AUTO-18 types), `OrchestrationPriority` (`normal`, `high`, `urgent`),
  `MessageAddressKind`, and the params and results `MessageSendParams`, `MessageCheckParams`, `MessageReplyParams`,
  `MessageInboxParams`, `MessageSent`, `MessageCheck` and `MessageInbox`.
- D2 Store. Migration `0194-202612011042_orchestration_messages.sql` adds one table with foreign keys to
  `orchestration_runs` (cascading) and `orchestration_tasks` (cascading), and to the message it answers (cleared when
  that message goes). A recipient is `coordinator`, a task of the Run, or a session. A session recipient exists only as
  the target of a reply: a task has no session until dispatch binds one (AUTO-16). A message is never edited; only its
  `read_at` changes.
- D3 Sender from identity (decision 0191). A run's request never names its sender. An agent run is its own session.
  It is the Run's coordinator when the terminal its session runs in is bound to that Run (decision 0190, D7); otherwise
  it is a worker that writes as its session and is answered as that session. An owner or a paired device acts as the
  coordinator. A `from` field is refused for a run with `orchestration.sender_not_allowed`; an owner may name only
  `coordinator`. Coordinator status comes from the session's own terminal in the store, never from a param, so a run
  cannot take another Run's coordinator terminal by naming it.
- D4 Addressing. `send` writes to `coordinator` or to a task of the Run; an unknown task is refused with
  `orchestration.task_not_found`. `reply` writes to the sender of the message it answers, on that message's thread, with
  `in_reply_to` set; only the message's recipient may answer it, otherwise `orchestration.message_unknown`. `check`
  returns the caller's unread messages, which it marks read. `inbox` is the coordinator's view: every message of the Run,
  or those to one recipient. A worker that calls `inbox` is refused with `orchestration.not_coordinator`.
- D5 Run scope (decision 0191, D4). Orchestration Runs have no workspace, so a Run's place is the workspaces of the
  terminals bound to it. A run may use a Run only when every bound terminal's workspace and project pass the run's
  `RunIdentity::permits`. A Run with no bound terminal, or with a terminal this host no longer knows, is outside every
  scope and fails closed. The refusal is `permission.run_scope` with the D5 shape of decision 0191, and names the way out.
  The check is made by the handler, after the request id is looked up (D6), so a retry answers as the first call did.
  `orchestration.send`, `check`, `reply` and `inbox` are classified as handler-checked in `run_guard.rs`.
- D6 Receipts (decision 0190, D3). `send` and `reply` take a request id and record the message as the receipt's
  subject. `check` takes one too, since it marks messages read; its receipt lists the message ids it returned, so a
  retry returns the same messages. The hash covers the caller's principal (its owner, device or agent run) as well as
  the sender and the parameters, so a receipt answers only the principal that made the request. For an agent run, the
  scope check runs before a retry is answered, so a retry from a run now outside its scope is refused. An id reused by
  another principal, or with other parameters, is refused with `orchestration.request_reused`. Its message names only
  that the id was used for another request or with other parameters: it does not name the other request's method, and
  `data` carries no method. `inbox` reads only, and takes no request id.
- D12 Binding (B1). A Run's coordinator is the run whose own terminal is bound to the Run, so binding is a grant of
  authority. An agent run binds only its own terminal, and only to a Run it creates: `run-create` refuses another
  terminal with `permission.run_scope` ("may bind only its own terminal"). A terminal already bound to another Run is not
  rebound by a run, which is refused ("may not rebind terminal ..., which is already bound to Run ..."). `run-use` by an
  agent run checks the target Run as a message does (decision 0191, D4): every bound terminal must be in the run's scope,
  and a Run with no terminal is refused. After those checks, `run-use` by an agent run is refused, because joining an
  existing Run would make the run its coordinator. The owner binds any terminal to any Run, as before. Relaxing the join
  refusal needs a record of which session created a Run; that is not in slice 1.
- D13 Shared read state (S2, a slice-1 limit). The owner, the paired devices and every coordinator run of a Run share one
  read state: `check` marks messages read for the coordinator address as a whole. One coordinator's `check` therefore
  hides messages from the others. Per-coordinator read state is not built in slice 1.
- D7 Types. `dispatch` and `worker_done` are accepted by the wire and refused with
  `orchestration.message_type_deferred` until dispatch settlement exists (AUTO-16, AUTO-17). A type or priority word this
  build does not know is refused with `request.invalid_params`.
- D8 Reset (decision 0190, D8, amended). `reset --scope messages` now clears every message. `tasks` clears the messages
  addressed to the tasks it removes, and keeps the rest. `all` clears every Run and so every message. No reset removes a
  request id, so a retried message answers `repeated` with `record_gone` when its message has been cleared.
- D9 Limits. A subject holds 200 characters and a body 6000 bytes, as team messages do (decision 0129, via the shared
  checks in `features/message_text.rs`). A payload is JSON text of at most 64 KiB. A thread must name a thread of the Run.
- D10 Client and CLI. The client refuses every message call on a host without `orchestration-messages/1` before anything
  is sent; the CLI reports `orchestration.migration_required`, as decision 0190 does for runs. The CLI sends the calling
  terminal as `terminal` only to the local service of its profile, as decision 0190, D7 does. A run's server ignores that
  param and reads its own terminal.

## Slice plan

- Slice 1 (this decision): the table, the four methods, the sender and scope rules, the receipts, the CLI.
- Slice 2: the error codes and settlement once dispatch exists: `dispatch` and `worker_done` (AUTO-16, AUTO-17), the
  binding of a task to its session, and the `worker_done` settlement codes (unknown task, unknown dispatch, mismatch,
  inactive, stale, duplicate).
- Slice 3: groups (`@all`, `@idle`, provider groups, `@worktree:<id>`), excluding the coordinator, and `check --wait` with a
  timeout.
- Slice 4: asks and decision gates, decided together with AUTO-19.

- D14 Indexes (S3). The migration adds `orchestration_messages_by_task` on `to_task_id` and
  `orchestration_messages_by_reply` on `in_reply_to`. The recipient queries compare their columns directly, so the
  recipient index `orchestration_messages_by_recipient` serves the unread and inbox reads.

## Not in this version

- A worker reads only the messages addressed to its own session. A message to a task stays in the coordinator's inbox
  until slice 2 binds a task to a session.
- Dispatch, `worker_done` and their settlement (AUTO-16, AUTO-17, slice 2).
- Groups and `check --wait` (slice 3). Asks and gates (slice 4).
- Delivery tracking (AUTO-18's delivery contract) and restart reconciliation of pending deliveries.

## Evidence

- Binding (D12): `crates/cli/tests/orchestration_run_binding.rs`, five cases with fake agent runs, including a Run whose
  terminals are in two projects (its join is refused, and its messages stay refused).
- Replay (D6): `a_replayed_check_is_not_answered_to_another_coordinator` and
  `a_reused_request_id_does_not_name_the_method_of_the_other_request` in `crates/cli/tests/orchestration_messages.rs`.
- Store: `crates/core-store/src/orchestration_messages_tests.rs`, including a plan test that no recipient query scans the
  table, and an index test for the task and reply indexes (the migration adds both, D14).
- Store (older): `crates/core-store/src/orchestration_messages_tests.rs` (a check marks unread messages read once, a repeated
  request id takes effect once, replies link their thread, unknown references are refused, each reset scope removes what
  it names).
- Server rules: `crates/server/src/features/orchestration/messages_tests.rs` (who speaks, the refused `from` field, the
  deferred types, a run's scope over its terminals, payload limits, the reply subject, a stored message's words).
- Client: `crates/client/src/orchestration_calls.rs`, a host without messages is refused before anything is sent.
- CLI: `crates/cli/tests/orchestration_messages.rs`, with fake agent runs as in `run_scope_live`: a worker's message is
  read once by its coordinator, a reply joins its thread, a worker cannot read the inbox, the deferred types are refused,
  a run cannot message a Run of another project, and a repeated request id answers from its receipt.
- Not covered by a test that runs a request: a run's `from` field through the CLI, since the CLI has no such flag; it is
  covered by the handler unit test that refuses it.
