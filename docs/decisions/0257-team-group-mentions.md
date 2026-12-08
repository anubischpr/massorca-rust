# 0257: Group bot mentions in team messages (AUTO-18)

Status: accepted, 2026-12-08. Amends [0129: Team messages](0129-team-messages.md).

## Context

- Decision [0129](0129-team-messages.md) implemented typed team messages (`team.message_send`, `team.message_reply`, `team.inbox`, capability `team-messages/1`) along single delegation edges (`parent` or one delegated `<child task>`).
- Inventory AUTO-18 (`docs/inventory/automations.md`, `docs/inventory/coverage.md`) also calls for group bot mentions: `@all`, `@idle`, provider groups such as `@claude` and `@codex`, and `@worktree` groups.
- Bot Teams enforces delegation-tree boundaries (0129) and run-identity scoping (0191) without placing `to` under the generic run guard: `team_message` itself is the boundary that prevents a bot run from reaching unrelated tasks on the team Board.

## Decision

- **Syntax in `TeamMessageSendParams::to`.** Single non-group addresses (`parent`, `<parent_id>`, `<child_id>`) keep their exact decision 0129 behaviour. When `to` starts with `@` or contains `,`, it is parsed as a comma-separated list of direct edges and group mentions:
  - `@all` (case-insensitive): all eligible delegated children of the sender's task.
  - `@idle` (case-insensitive): eligible delegated children whose live session activity is `Idle` or `Done` (ready between turns; `Working`, `Waiting` on a person, and sessions with no reported activity are excluded).
  - `@<provider>` (e.g. `@claude`, `@codex`): eligible delegated children whose bot kind (or session kind when the bot was removed) matches `<provider>` ASCII case-insensitively.
  - `@worktree:<selector>` (case-insensitive `worktree:` prefix): eligible delegated children running in a git worktree (`WorkspaceKind::Worktree`, never `WorkspaceKind::Folder`) whose workspace id, case-insensitive workspace name, workspace branch, or task branch matches `<selector>`.
  - `@worktree` (bare): eligible delegated children sharing the sender task's own git worktree; refused with `request.invalid_params` when the sender does not run in a worktree.
- **Candidate scope.** Group expansion considers only direct delegated children of the sender's task (`task_delegation_children`, ordered by `created_at, child_task_id`) that are still unsettled (`outcome.is_none()`) and have a running session (`Session::Known` where `execution.state != TerminalState::Exited`). Direct edges (`parent`, `<child_id>`) continue to allow inbox delivery even when a task's run has exited or settled.
- **Deterministic, deduplicated delivery.** Group targets expand in canonical delegation order (`created_at, child_task_id`), deduplicated by recipient `task.id`. Combining overlapping mentions (for example `@codex,@idle,@worktree:parser-wt`) delivers at most one message per matching child task, while distinct delegated tasks owned by the same bot each receive their own message.
- **Validation and refusals.**
  - `worker_done` settles exactly one task and is refused for any group mention or multi-target list (`request.invalid_params`).
  - Malformed mentions (`@`, whitespace inside `@...`, `@worktree:` with an empty selector, unknown `@prefix:`, empty comma items) are refused with `request.invalid_params`.
  - A valid group mention that matches zero eligible children is refused with `team.message_no_edge`, so the caller knows nothing was delivered.
  - `thread` and `reply_to` are validated for every expanded recipient before any row is stored, so a failure stores nothing.
- **Wire compatibility.** No protocol schema change is required (`team-messages/1`). `team.message_send` returns `TeamMessageSent` carrying the first delivered `TeamMessage` in deterministic order while every expanded recipient receives its own `team_messages` row and thread.

## Known gaps

- `TeamMessageSent` carries only one `TeamMessage` (`message`) to preserve wire compatibility without adding a new protocol field; callers inspect individual deliveries via `team.inbox` or future protocol expansion.
- Per decision 0129, messages down the delegation tree wait in each child's inbox (`MessageDelivery::Inbox`) and do not wake child runs or post room lines; waking live children on `high`/`urgent` broadcasts remains deferred.
- `dispatch`, `merge_ready`, `decision_gate`, and `heartbeat` message types and standalone orchestration Run dispatches (AUTO-15..AUTO-18) remain separate future work.
