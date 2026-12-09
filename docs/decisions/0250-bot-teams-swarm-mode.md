# 0250: Bot Teams Swarm Mode

Status: accepted, 2026-12-08.

## Context

Bot Teams previously relied on a user-designated `lead` bot (decision 0072), failed with `task.no_bot` when a team had zero bots, and interrupted the user with Conference Room choice cards (`team.room_answer`, decision 0121) whenever no bot was `@`-mentioned and no lead existed. It also lacked ephemeral mission workers, per-team worker concurrency caps with automatic lane dispatch, isolated git worktree `bring-back` before worker teardown, and a zero-cost-when-idle stall monitor.

Swarm Mode makes every Team work from minute zero—even with zero user roster bots—while preserving direct `@SpecificUserBot` fast paths and non-blocking Conference Room interactions.

## Decision

### 1. Fixed Non-Deletable System Roles (`Coordinator` and `Monitor`)

- Every Team has two fixed system roles stored in `team_system_roles` (separate from the permanent user `bots` roster):
  - **`Coordinator`** (default character `hexagon`, default agent kind from `agents.default_kind` / `claude`): eliminates `lead` bot ambiguity, acts as sole planner and decomposer, classifies unaddressed or `@Coordinator` Conference Room messages, prioritizes user roster bots, spawns ephemeral dynamic workers with usage-aware and profile-matched `(kind, model, effort)`, handles failure retries/reassignments/escalations, and synthesizes final mission answers in the user's language.
  - **`Monitor`** (default character `diamond`, defaults to a fast/lightweight model such as `haiku` for `claude` or `gpt-6-luna` for `codex`): silent stall watchdog only — observes active missions after real silence thresholds and posts concise `[stall]` `@mention` pings without assigning tasks, interrupting on command failures, or posting user approval cards.
- Both roles are configurable (`character` across the 6 canonical keys `square`, `circle`, `triangle`, `hexagon`, `diamond`, `blob`, plus `kind`, `model`, `effort`, `enabled`) via `team.system_role_update`, and cannot be deleted or shadowed by `team.bot_add` / `team.bot_rm` (`team.system_role_fixed`).
- Existing teams receive deterministic `Coordinator`, `Monitor`, and `team_swarm_configs` (`max_concurrent_workers = 5`) rows via migration `0244-202612081810_team_swarm_core.sql`, and new teams provision them on creation.

### 2. Natural Conference Room Routing & Non-Blocking Room

- **`@SpecificUserBot`** (or explicit `to` / reply to a user bot): routes directly to that user bot (fast path) without waking `Monitor` and without spawning dynamic workers. If that bot's run needs Swarm orchestration, it may escalate explicitly via `team.swarm_escalate`.
- **No `@` (or `@Coordinator`)**: routes to `Coordinator` without interrupting the user with choice cards and without requiring any user bots:
  - **Conversation / quick query** (greetings, status questions, quick lookups): `Coordinator` answers directly in the Conference Room without creating Board tasks, without spawning ephemeral workers, and without waking `Monitor`.
  - **Work request**: launches a Swarm mission (`team_missions`), creates Board tasks (`tasks`), assigns user bots or ephemeral dynamic workers, and wakes `Monitor`.
- Room posting never blocks on background task execution or earlier missions; users can keep chatting or launching additional work in parallel.
- **Peer-to-peer handoffs & status signals**: User bots and ephemeral workers may collaborate directly in the Conference Room via `@<peer>` (e.g. `@implementer` <-> `@verifier`), waking the mentioned peer directly without routing every intermediate hop through `Coordinator` (bounded by a handoff guard to prevent loops). Workers and bots tag `@Coordinator [done]` on final deliverables or `@Coordinator [blocked]` when blocked or needing escalation/reassignment.

### 3. User-Bot Priority, Usage + Task-Profile Ephemeral Routing, and Automatic Lane Queue

- For each mission subtask, `Coordinator` scores free user roster bots by competence (job and skill word overlap, reusing `team_delegate` word matching):
  - Free matching user bot -> assigned directly (`tasks.bot_id`).
  - No matching user bot, or all matching user bots are busy -> spawns an **ephemeral dynamic worker** (`team_swarm_workers`, assigned one of the 6 characters, role, brief, and a routed `(kind, model, effort)` triple). Ephemeral workers appear in the Conference Room and active work groups for the mission and are archived (`status = 'archived'`) on completion without polluting `bots`.
- **Usage & Subtask-Profile Routing**: Rather than cloning `Coordinator`'s own kind, model, and effort, ephemeral worker routing consults installed enabled agent kinds (`agents.kinds()`), live `UsageBook::cached_snapshots` quota telemetry (remaining headroom and reset time, avoiding exhausted/near-limit kinds at `>= 90%` when healthy alternatives exist), and a four-factor subtask profile (complexity, error impact, verifiability, ambiguity) so simple/verifiable/read-only subtasks use fast models with `low`/`medium` effort while complex/high-impact/ambiguous subtasks use stronger models with `high` effort.
- **Failure Recovery & Fast-Exit Diagnostics**: `core-agents` captures terminal and chat `stderr` tails immediately on exit (including `<100ms` fast exits and non-zero exits) into `exit_outputs` and `agent_session_archives`. When a worker fails, `task_outcome` surfaces the exact `stderr` + `exit_code` and `Coordinator` attempts bounded automatic retry/reassignment onto an alternative healthy agent or free bot before synthesizing the final mission report in the user's language.
- Per-team concurrency cap defaults to **5** (`team_swarm_configs.max_concurrent_workers`, configurable `1..=64` via `team.swarm_config_update`).
- Overflow subtasks enter the lane queue (`team_mission_tasks.queue_state = 'queued'`, Board column `Open` / `To do`). When any task settles, `on_task_settled` automatically dispatches the next queued subtask(s) without user confirmation.

### 4. Disk Isolation (Git Worktrees) & Conflict-Checked `bring-back`

- **Read-only** subtasks share the Team or project workspace in read-only mode (`read_only = true`, kind's read-only/plan permission mode) and never create new worktrees.
- **Parallel writers** on a linked `ProjectKind::Git` project automatically receive isolated git worktrees and branches via `task_start` / `Workspaces` (spawning all `git` child processes strictly via `massorca_process` inside `massorca_core_git`).
- **Non-Git folders** (team folder or `ProjectKind::Folder`) serialize writers **1 at a time** per folder in the lane queue so concurrent writers never clobber shared files.
- Before closing/archiving an ephemeral writer worker in an isolated git worktree, `swarm_dispatch` executes a conflict-checked `--no-ff` merge (`Git::merge_no_ff`) serialized by `BRING_BACK_GATE`:
  - Clean merge -> records `bring_back_status = 'merged'` and merge commit SHA, then archives the worker.
  - Conflict -> `Git::merge_no_ff` aborts cleanly, records `bring_back_status = 'conflict'` with conflicting paths, and posts an `@Coordinator` alert in the Conference Room. Failed merges can be retried via `team.swarm_bring_back`.

### 5. Silent Stall Watchdog (`swarm_monitor`-style)

- `follow_swarm_monitor` awaits `AppState::swarm_wakeup` with zero CPU/token cost when no active missions exist.
- Wakes immediately when a mission launches; checks active missions periodically in read-only fashion; **never assigns tasks, never interrupts on command failures, never posts `"Waiting for you"` user cards, never edits code, and never kills processes**.
- Posts a concise `@<target> [stall]` ping to `@Coordinator` or the waiting member only after a genuine silence threshold (stalled waiting/working tasks, unresolved merge conflicts, or unanswered `@mention` handoffs, rate-limited by cooldown).
- Returns to `sleeping` (0 cost) as soon as all mission tasks close.

### 6. Schema, Capability, and Protocol

- **Migration:** `crates/core-store/migrations/0244-202612081810_team_swarm_core.sql` (independent of `0243-*`).
- **Capability:** `team-swarm/1`, event topic `team.swarm_changed`.
- **Methods:** `team.swarm_show`, `team.swarm_config_update`, `team.system_role_list`, `team.system_role_update`, `team.mission_list`, `team.mission_show`, `team.mission_cancel`, `team.swarm_worker_list`, `team.swarm_escalate`, `team.swarm_bring_back`.
- **CLI:** `massorca team swarm {show, config, roles, role-update, missions, mission, cancel, workers, escalate, bring-back}`.

## Consequences

- Teams with zero user bots are immediately usable through `Coordinator` and ephemeral workers.
- Legacy choice-card fallback (`team.room_answer`) remains supported for any pre-existing cards in storage, while new Conference Room messages route through `Coordinator` without interrupting the user.
- PR 3 (`bt-swarm-ui`) can render Swarm system roles, active work groups, ephemeral workers, concurrency cap, and lane queue directly from `team.swarm_show` and `team.swarm_changed`.
