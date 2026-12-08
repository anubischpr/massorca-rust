# 0252: Board task dispatch to supervised terminals (`task.dispatch`)

Status: accepted, 2026-12-08.

## Context

Inventory items `AUTO-16` (`docs/inventory/automations.md`) and `CLI-14` (`docs/inventory/cli.md`) call for dispatching tasks to supervised worker terminals with a structured preamble, dry-run preview, idempotent retry safety, and a three-failure circuit breaker (`task.circuit_broken`).

Previously:
- Decision [0072](0072-bot-teams-core.md) introduced `task.start`, which always spawns a new session for a task's assigned bot and accepts only `{ task }`, with no ability to target an existing supervised terminal, override agent options, pass a dispatch preamble, or preview with `dry_run`.
- Decision [0190](0190-orchestration-runs.md) introduced Run-scoped orchestration (`orchestration.*`) and deferred terminal dispatch and preambles to a follow-up.

## Decision

- **D1 Capability and method.** Add capability `task-dispatch/1` (`capabilities::TASK_DISPATCH`) and RPC method `task.dispatch` (`tasks::DISPATCH`) at `Permission::Workspace`. Clients check `task-dispatch/1` before sending and refuse older hosts with `service.capability_missing`. All new optional fields on `TaskDispatchParams` and `TaskDispatchResult` use `#[serde(default)]`, and `DispatchTargetKind` includes `#[serde(other)] Unknown`.

- **D2 Target resolution (existing supervised terminal vs. spawned worker).**
  - When `terminal` (`--terminal` / `--to`) or `session` (`--session`) is supplied (mutually exclusive): resolves the live supervised `AgentSession` owning that terminal or matching that session id. Exited sessions and plain non-agent shell terminals are refused with `agent.not_live`, and unknown terminal ids with `terminal.not_found`. A session already assigned to a different Board task is refused with `agent.busy` to preserve the one-task-per-session link invariant.
  - When neither `terminal` nor `session` is supplied: spawns a new supervised worker terminal in the task's Board place (linked git worktree, linked folder, or team folder) using the task's bot or explicit `--agent` (`kind`), with optional `model`, `effort`, and `permission_mode` overrides. Unstarted tasks with neither a bot nor `--agent` fail with `task.no_bot` without incrementing `start_failures`.

- **D3 Preamble, redispatch, and `dry_run`.**
  - Dispatches to existing supervised terminals render a single-line structured preamble (`[task.dispatch task=... team=... session=...]`) carrying worker identity, task title and details, project context, return-path guidance (`massorca task show <id>`), and keep-open / redispatch instructions, so both plain-paste and bracketed-paste terminal kinds receive the entire dispatch in one prompt submission.
  - Dispatches that spawn a new supervised terminal render a multi-line preamble with full team/project goal and brief, worktree branch guidance, and return-path instructions.
  - Redispatching an already-linked active task to its own supervised session/terminal delivers a redispatch prompt instructing the worker to keep its supervised terminal open and wait for the next message.
  - `dry_run: true` (`--dry-run` / `--preview`) resolves the target and renders the exact prompt without creating workspaces, opening attempts, mutating `start_failures`, or sending terminal input.

- **D4 Idempotency (`request_id`) and circuit breaker (`task.circuit_broken`).**
  - `task.dispatch` shares `start_gate()` and `tasks.start_failures` with `task.start` (decision 0072 amendment). Three consecutive failed dispatch/start attempts record `task.circuit_broken` (`"Circuit broken: ..."`) and refuse further `task.dispatch` or `task.start` calls until `task.reopen` resets `start_failures`.
  - Successful `request_id` dispatches record bounded idempotency receipts (and spawned-session request ids) so retrying the same `request_id` for the same task and target returns `replayed: true` without spawning a second terminal or typing the prompt twice; reusing the same `request_id` for another task or target is refused with `request.invalid_params`.

- **D5 Run identity scoping (decision [0191](0191-run-identity-scoping.md)).**
  - `task.dispatch` is classified as `Scoped` and listed in `TERMINAL_WRITES` in `run_guard.rs`. Agent runs may dispatch only tasks and supervised agent terminals within their scope, never owner shell terminals, never bypass modes, and never sessions holding vault secrets (`holds_secrets: true`). Paired devices below `Permission::HostAdmin` are likewise refused dispatch to `holds_secrets` sessions.

- **D6 CLI and docs.** Add `massorca task dispatch <TASK>` with `--terminal` (alias `--to`), `--session`, `--agent`, `--model`, `--effort`, `--mode`, `--preamble`, `--force`, `--dry-run` (alias `--preview`), and `--request-id`, documented in `docs/cli.md` and covered by `command_coverage` and `task_dispatch` integration tests.

## Alternatives

- **Overloading `task.start` with optional dispatch parameters:** Rejected because `task.start` takes a simple `TaskRef` (`{ task }`) under `teams/1` and returns `Task`, whereas dispatch needs capability gating (`task-dispatch/1`), `TaskDispatchResult` (target kind, terminal id, session id, rendered prompt, `dry_run`, `replayed`), and `SCOPED` + `TERMINAL_WRITES` run-guard enforcement.
- **Allowing arbitrary plain shell terminals without an `AgentSession`:** Rejected because plain shells have no session lifecycle, status hooks, or `task.outcome` latching, and `run_guard` forbids agent runs from writing into owner shell terminals.

## Consequences

- Coordinators and operators can dispatch Board tasks into warm, already-supervised agent terminals or spawn new supervised worker terminals with custom preambles and dry-run previews while preserving the existing three-failure circuit breaker.
- Known gaps: Run-scoped `orchestration.dispatch`, `orchestration.dispatch_show`, `orchestration.worker_start` (AUTO-17), and desktop Board UI controls for targeting an existing terminal remain outside this decision.
