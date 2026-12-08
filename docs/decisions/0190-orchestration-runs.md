# 0190: Orchestration Runs and their tasks (CLI-12, first version)

Status: accepted, 2026-11-29. Coordinator agents create Runs and tasks through `massorca orchestration`. They recover
from a lost mutation response with `request-show`.

## Context

CLI-12 (docs/inventory/cli.md) asks for a lightweight Run that a coordinator terminal binds to. Tasks belong to a Run,
and every durable mutation carries a request id, so a caller whose response was lost can tell whether it took effect.
AUTO-15 and AUTO-16 (docs/inventory/automations.md) name the task statuses. Dispatch, workers, messages and gates come
later (CLI-13, CLI-14, AUTO-16 to AUTO-18).

The Bot Teams Board (decision [0072](0072-bot-teams-core.md)) already owns `task.*`, the `tasks` table and the
`massorca task` command. A Board task belongs to a team and runs a bot. A Run task is a unit of a coordinator's plan.
The owner's direction makes orchestration one delegation engine for both modes. This first version keeps the two
records apart, so no Board behaviour changes, and a later decision can join them under one engine.

## Decision

- D1 Names. Capability `orchestration/1`. The methods are `orchestration.run_create`, `run_use`, `run_current`,
  `run_list`, `run_show`, `task_create`, `task_list`, `task_update`, `request_show` and `reset`. The tables are
  `orchestration_runs`, `orchestration_tasks`, `orchestration_bindings` and `orchestration_requests`. The protocol
  types are `OrchestrationRun`, `RunTask` and `RunTaskStatus`. None of these names is used by `task.*`, `team.*` or
  `automation.*`.
- D2 Store. One migration step, `0190-202611291808_orchestration_runs.sql`, adds the four tables. A task's status is
  `pending`, `ready`, `dispatched`, `completed`, `failed` or `blocked`, and a CHECK refuses any other word. Removing a
  Run cascades to its tasks and bindings.
- D3 Request ids. Every mutation takes the optional `request_id` that `workspace.create`, `terminal.create`,
  `agent.start` and `agent.delegate` take, with the same rules: a blank id is refused, and a repeated id changes nothing
  and answers with the record the first call touched, as it is now (`repeated: true`). Those creates keep the id on
  the record they make. Run and task mutations also include binds, status changes and resets, which make no record. So
  the id is kept in `orchestration_requests` instead, with the method, the Run, the record it touched and a SHA-256 of
  its parameters. The service reads the receipt before it checks anything else, so a retry answers even when what the
  first call checked, such as its terminal, has gone since. The lookup and the change also run in one immediate store
  transaction, so two retries racing take effect once. A refused mutation rolls back and keeps no id, so the caller
  may retry it. An id used by another method, or by the same method with other parameters, is refused with
  `orchestration.request_reused`. The parameters of `run_create` are its title only: the terminal is who calls, so a
  retry from elsewhere is the same request, and its answer names the terminal the first call bound. Without an id the
  service makes one. The CLI always sends one, from `--request-id` or generated. An id is at most 128 characters, a
  title 512 and a task body 65,536; a longer one is refused.
- D4 `request_show`. It answers `applied`, with the method, Run, record and time, or `unknown`. `unknown` means the id
  never took effect, so a retry with the same id is safe.
- D5 Recovery hint. When a CLI mutation fails for any reason but D6, the error names `massorca orchestration
  request-show <id>` in its message and in `data.recovery`, with `data.request_id`. The error code and exit code stay
  the ones the failure had.
- D6 Contract check (CLI-03). The client refuses every orchestration call to a host that does not offer
  `orchestration/1`, before anything is sent. The CLI reports it as `orchestration.migration_required`, with no
  recovery hint, because nothing was sent.
- D7 Binding. The service sets `MASSORCA_TERMINAL_ID` in every terminal it starts, with its `MASSORCA_HOME` and
  `MASSORCA_PROFILE` (`core-terminal` shell environment). The CLI sends the id as `terminal` only to that service: the
  local service (no `--host`) of the same profile and home. Another target gets no terminal, as outside a terminal.
  `run_create` binds the terminal when given. `run_use` needs it and replaces the terminal's earlier binding. A
  terminal binds to one Run, and a Run may have many terminals. A new request accepts only a terminal the terminal
  manager knows, live or exited. Otherwise it refuses with `orchestration.terminal_unknown`, before anything is
  stored. Outside a terminal, `task-create` and `task-list` take `--run`. `run-current` and `run-use` are refused,
  because there is no terminal to read or bind. The variable is an address, not a credential: a caller with
  `workspace` permission may bind any terminal it names. That is the access it already has to `terminal.input`. A
  binding stays when its terminal goes away; CLI-14 will clean those up.
- D8 Reset. `reset` clears exactly one scope. `all` removes every Run, and its tasks and bindings go with it. `tasks`
  removes every task and keeps the Runs and their bindings. `messages` clears nothing until messages exist (CLI-13).
  It answers with what it cleared, and a repeated id answers with the first counts. No reset removes a request id. A
  retried reset therefore never clears work made after it, and a retried create whose record a reset removed answers
  `repeated: true` and `record_gone: true`, with no record, and creates nothing.
- D9 Permission. Mutations need `workspace`, and reads need `read`. No method widens who can reach the service. A
  paired device keeps the scopes it was granted.
- D10 Status changes. Any of the six statuses may follow any other in this version. Dispatch, the circuit breaker and
  the worker lifecycle (AUTO-16, AUTO-17) will own the transitions they need.
- D11 Retired commands. `orchestration coordinator-start` and `coordinator-stop` take any arguments, print that
  coordination moved to the orchestration skill, and do nothing. They send no request, so they have no command
  descriptor. They are listed as local commands.
  - Amended 2026-11-30: no orchestration skill ships, so the message names what does: the section "Starting a child
    session" of the bundled massorca skill, then `run-create`, `task-create` and `task-update`.

## Amendment 2026-12-08: Board task dispatch to supervised terminals (AUTO-16, CLI-14)

While Run-scoped `orchestration.dispatch`, `orchestration.dispatch_show`, and `orchestration.worker_start` remain out of scope for `orchestration/1`, Board tasks (`task.*`, decision [0072](0072-bot-teams-core.md)) now support `task.dispatch` (`task-dispatch/1`, `massorca task dispatch`) as specified in decision [0252](0252-task-dispatch-to-terminals.md). It dispatches Board tasks to existing live supervised agent terminals or spawns new supervised worker terminals while preserving the three-failure circuit breaker (`task.circuit_broken`) and run-identity scoping (`run_guard.rs`).

## Not in this version

- Run-scoped `orchestration.dispatch` and `dispatch_show` (AUTO-16, CLI-14; Board task dispatch is covered by decision [0252](0252-task-dispatch-to-terminals.md)).
- Workers and their lifecycle (`orchestration.worker_start`, AUTO-17, CLI-14).
- Messages, questions and decision gates (CLI-13, AUTO-18). `reset --scope messages` clears nothing yet.
- Group addresses that reach a Run's live dispatches (AUTO-15).
- The legacy `orchestration.run` loop (AUTO-24), which stays a drop.
- A desktop view of Runs.
