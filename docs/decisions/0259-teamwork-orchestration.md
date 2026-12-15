# 0259: Teamwork Orchestration Mode (`orchestration/2` + `teamwork/1`)

Status: accepted, 2026-12-13. Evolves `orchestration/1` ([0190](0190-orchestration-runs.md)), run scoping ([0191](0191-run-scope.md)), `terminal-host/1` reattach ([0242](0242-agent-terminal-host-reattach.md)), and auto-routing ([0247](0247-auto-route-by-usage.md)) into a restart-resilient, workspace-scoped autonomous orchestration harness.

## Context

`orchestration/1` (decision 0190) introduced durable Runs, tasks, terminal-only `orchestration_bindings`, and idempotent `orchestration_requests` receipts, while Bot Teams Swarm (decision 0250) proved quota-aware worker routing, isolated worktree execution, serialized `--no-ff` merge bring-back, and low-cost monitoring. However, building a multi-day, restart-resilient `/teamwork` mode on `orchestration/1` and `agent.delegate` exposes five structural gaps:

1. **Subtree cascade breaks Orchestrator rotation.** `agent.delegate` links children via `parent_id`, and `Agents::stop` walks `self.subtree(&root.id)` (`crates/core-agents/src/sessions.rs:2718-2725`), killing every active worker whenever an Orchestrator rotates or stops.
2. **Terminal-less Coordinators cannot bind Runs.** `0190-202611291808_orchestration_runs.sql` declared `orchestration_bindings.terminal_id TEXT PRIMARY KEY`. Chat-backed Coordinators have `MASSORCA_AGENT_SESSION` without `MASSORCA_TERMINAL_ID`, and SQLite cannot alter a primary key in place.
3. **Security gaps (`G4`, `G1`, `G-RO`).**
   - `G4`: `orchestration.reset` was classified `OPEN` in `run_guard.rs`, allowing any `Principal::Run` to wipe all Runs host-wide; `orchestration.task_create` and `task_update` were `OPEN`, and `orchestration.run_list`, `run_show`, `run_current`, `task_list`, and `request_show` were `READS` without `RunIdentity::permits` checks; `orchestration_runs` had no `project_id` or `base_workspace_id`.
   - `G1`: `spawn_chat_run` (`crates/core-agents/src/sessions/chat.rs`) did not inject `MASSORCA_HOME` and `MASSORCA_PROFILE` into `PipeSpec.env`, causing chat-backed Coordinators to miss profile-matched run authentication or inherit stale environment values.
   - `G-RO`: Read-only enforcement existed in `delegation.rs` but not uniformly in flat `Agents::start_session_as`, `set_mode_with_grant`, `resume_at`, and `fork`, allowing a read-only session to start in or switch to a writing mode.
4. **Windows `.cmd` argv limits and hookless agent kinds.** Passing multi-kilobyte task specs directly on argv breaks Windows `.cmd` shims (`CMD_SHIM_ARGV_PROMPT_MAX_BYTES = 2048`) and fails on kinds like `antigravity` (`status.mechanism: "none"`, `paste: "plain"`). Hookless kinds also lack turn-status hooks, requiring PTY activity timestamps and durable inbox persistence.
5. **Dual restart recovery ownership.** `Agents::sessions_to_resume_after_restart` resumes every interrupted session unconditionally on startup, which would resurrect Teamwork workers belonging to `paused`, `cancelled`, or `circuit_broken` Runs before the Teamwork supervisor reconciles Run phase.

## Decision

### 1. Non-Negotiable Technical Invariants (R1)

1. **Flat run-owned workers (`Agents::start_session` + `orchestration_dispatches.session_id`).** Coordinators and workers are started as flat sessions (`parent_id: None`) via `Agents::start_session` / `Agents::start_teamwork_session` and linked to a Run through `orchestration_dispatches.session_id` and `orchestration_bindings.session_id`. Rotating or stopping an Orchestrator calls `Agents::stop(&old_session_id, force)` on that session alone, leaving active workers untouched.
2. **Terminal-backed default (`terminal-host/1`, ADR 0242).** Teamwork workers launch terminal-backed via `TerminalBackend::LazyHost` (`terminal-host/1`) so live workers survive `massorca-server` restarts and compatible `self_update` uninterrupted.
3. **File-backed `PROMPT.md` + `< 512` byte pointer prompt.** Full role contracts, milestone specs, owned paths, dependency artifacts, and CLI instructions are written atomically to `<profile>/orchestration/runs/<run_id>/dispatches/<dispatch_id>/PROMPT.md`. The agent process receives a single-line ASCII pointer prompt strictly under `MAX_POINTER_PROMPT_BYTES` (`512` bytes) with no `\r`, `\n`, NUL, or control characters.
4. **Post-commit filtered events.** `TOPIC_ORCHESTRATION_CHANGED` (`"orchestration.changed"`) is published on `AppState.events` strictly after the SQLite transaction commits. `events.subscribe` filters `TOPIC_ORCHESTRATION_CHANGED` for `Principal::Run` subscribers through `RunIdentity::permits(run.base_workspace_id, run.project_id)`.

### 2. Two-Phase Teamwork Protocol & Integrity Modes

- **Phase 1 (Sentinel):** Read-only exploration of the target project/workspace, ambiguity resolution, milestone and task DAG decomposition, persistence of a `plan` artifact, and creation of a `plan_approval` Decision Gate (`awaiting_plan_approval`).
- **Phase 2 (Orchestrator):** Runs the approved milestone DAG via flat dispatches across seven roles (`orchestrator`, `explorer`, `worker`, `critic`, `challenger`, `auditor`, `success_auditor`; the five non-writing verification/exploration roles execute with `read_only: true`).
  - **Worker coordination:** Dispatches write to disjoint `owned_paths_json` in isolated git worktrees branched from `teamwork/<run_slug>` (or serialized 1-at-a-time in `ProjectKind::Folder` workspaces), communicate via `orchestration_messages` (supporting `@all`, `@idle`, `@role:<role>`, `@kind:<kind>`, `@worktree:<id>` with `agent-queue/1` waking and unread inbox persistence for hookless kinds), block on `orchestration.ask` gates, and settle via idempotent, session-fenced `orchestration.worker_done`.
  - **3-Strike Circuit Breaker:** Failed or lost dispatches increment `attempt_count`; reaching `max_attempts` (`CIRCUIT_BREAK_FAILURES = 3`) sets `circuit_broken = 1`, marks the task `blocked`, and opens an `escalation` Decision Gate.
  - **Proactive Orchestrator Rotation (`orchestration.rotate`):** Writes a structured `handoff` artifact (`rotation-<seq>`), starts and binds a fresh flat Orchestrator session via `session_id`, retires the old dispatch, and stops only the old Orchestrator session while active workers continue uninterrupted.
- **Integrity Modes:** `fast` (minimal gates, automatic conflict-resolution worker), `balanced` (default: Phase 1 `plan_approval`, per-milestone `auditor`, final `success_auditor`, and `escalation` / `merge_conflict` gates), and `strict` (every milestone boundary pauses on a gate and requires `critic`/`challenger` verification).

### 3. Security Closures (`G1`, `G4`, `G-RO`) & Restart Exclusion

- **`G4` (Orchestration Run-Scope Isolation):**
  - `orchestration.reset` moves from `OPEN` to `HOST_WIDE` in `run_guard.rs`, refusing all `Principal::Run` callers.
  - Every other `orchestration.*` method (`orchestration/1`, `orchestration/2`, `teamwork/1`) moves to `HANDLER` in `run_guard.rs` and enforces `require_run_scope` / `RunIdentity::permits` against the resolved `OrchestrationRunRow`'s `(base_workspace_id, project_id)`:
    - `run_create` resolves `(base_workspace_id, project_id)` from `workspace`, `project`, `terminal`, or `session_id`, validates consistency, fails closed when a `Principal::Run` omits place arguments, and preserves legacy nullable `project_id`/`base_workspace_id` for `Principal::Owner` `orchestration/1` `manual` calls.
    - `run_use` and `run_current` validate both the caller's `terminal`/`session_id` and the target/bound Run.
    - `run_list` filters returned runs by `RunIdentity::permits`.
    - `run_show`, `task_create`, `task_list`, `task_update`, and M1/M2 handlers enforce `require_run_scope` on the resolved Run.
    - `request_show` enforces `require_run_scope` on the receipt's `run_id` and refuses `Principal::Run` on host-wide reset receipts (`run_id: None`) or deleted/unresolvable runs.
- **`G1` (Chat Run Environment Isolation):** `spawn_chat_run` derives `(MASSORCA_HOME, MASSORCA_PROFILE)` from `self.profile_dir()` and injects both into `PipeSpec.env` so chat Coordinators authenticate cleanly as `Principal::Run`.
- **`G-RO` (Read-Only Mode Lock):** `modes.rs` and `sessions.rs` (`start_session_as`, `set_mode_with_grant`, `resume_at`, and `fork`) lock `read_only: true` sessions to read-only modes (`plan`, `read-only`, `read-only-never`) and refuse transitions into writing modes with `AGENT_MODE_UNAVAILABLE`.
- **Restart Exclusion:** `Store::is_orchestration_dispatch_session` identifies Teamwork dispatch sessions (`orchestration_dispatches.session_id`), and `Agents::sessions_to_resume_after_restart` skips them so `follow_teamwork` controls recovery strictly by Run phase.

### 4. Database Schemas (`0252` & `0253`)

Per ADR 0119, both migrations are standalone `.sql` files in `crates/core-store/migrations/`, leaving `crates/core-store/src/migrations.rs` frozen:

- **`0252-202612131900_orchestration_scope_and_sessions.sql`** (starts with `-- foreign_keys_off`):
  - Adds nullable `project_id` (`REFERENCES projects(id) ON DELETE CASCADE`) and `base_workspace_id` (`REFERENCES workspaces(id) ON DELETE SET NULL`) plus `idx_orchestration_runs_project` to `orchestration_runs`.
  - Rebuilds `orchestration_bindings` with `id TEXT PRIMARY KEY`, nullable unique `terminal_id`, nullable unique `session_id`, and `CHECK(terminal_id IS NOT NULL OR session_id IS NOT NULL)`, migrating existing rows as `'term:' || terminal_id` so both terminal and terminal-less chat Coordinators bind via `bind_terminal` / `bind_session`.
- **`0253-202612131910_teamwork_orchestration.sql`**:
  - Extends `orchestration_runs` (`mode`, `phase`, `pause_reason`, `integrity_mode`, `integration_branch`, `integration_workspace_id`, `config_json`) and `orchestration_tasks` (`milestone_id`, `role`, `depends_on_json`, `owned_paths_json`, `attempt_count`, `max_attempts`, `circuit_broken`, `priority`).
  - Creates `orchestration_milestones`, `orchestration_dispatches`, `orchestration_messages` (atomic per-run `seq` allocation inside `TransactionBehavior::Immediate`), `orchestration_gates`, and `orchestration_artifacts`.

### 5. Supervisor (`follow_teamwork`) & Serialized Merge Queue (`integrate.rs`)

- **`follow_teamwork` (`crates/server/src/features/orchestration/supervisor.rs`):**
  - Subscribes to `state.agent_changes` and `state.events` (`TOPIC_USAGE_CHANGED`) before the service accept loop begins, running on a 20s `MissedTickBehavior::Skip` interval with `swept` startup retry, `RecvError::Lagged` full resync, `blocking_state`, and a serialized `SUPERVISOR_GATE` mutex.
  - Startup reconciliation reattaches live `terminal-host/1` dispatches, settles exited dispatches honestly, and resumes `ServiceStopped`/`HostLost` dispatches **only** when `run.phase == 'running'` and `!task.circuit_broken` (never resurrecting `paused`, `cancelled`, `failed`, `completed`, or `awaiting_plan_approval` runs), falling back to `lost`/`failed` + circuit breaker when resume fails.
  - Promotes `pending` -> `ready` tasks across the dependency DAG, dispatches up to `max_parallel` respecting disjoint `owned_paths_json`, monitors PTY activity via `TerminalInfo.last_output_at_ms` (`WireTerminalInfo` with `#[serde(default)]`) to emit cooldown-bounded `@role:orchestrator` stall alerts, advances milestones and creates checkpoints, and applies quota pause (`>= 90%`) with automatic hysteresis resume (`< 85%`) on `TOPIC_USAGE_CHANGED`.
- **Serialized Merge Queue (`crates/server/src/features/orchestration/integrate.rs`):**
  - For `ProjectKind::Git`, creates/reopens `teamwork/<run_slug>` and its integration worktree, serializes `Git::merge_no_ff` under `MERGE_GATE`, runs optional `verification_command`, cleans up merged temporary worker worktrees (retaining conflicted/failed ones), routes conflicts to a conflict worker (`fast`) or `merge_conflict` gate (`balanced`/`strict`), and writes milestone refs `refs/massorca/teamwork/<run_id>/m<seq>` via `Git::update_ref`.
  - For `ProjectKind::Folder`, integration operations are clean no-ops and writing workers serialize 1-at-a-time in the base workspace.

### 6. M0–M3 Scope Boundary

- **In scope (M0–M3):** Security closures (`G4`, `G1`, `G-RO`), migrations `0252`–`0253`, `orchestration/2` + `teamwork/1` protocol/client/server/CLI, flat worker dispatch, `PROMPT.md`, rotation, `follow_teamwork`, `integrate.rs`, bundled `packages/skills/teamwork/SKILL.md`, `/massorca:teamwork` server command interception, `massorca teamwork` CLI, and deterministic `fake_agent` E2E verification (`teamwork_e2e.rs`) for CLI/VPS dogfooding.
- **Explicitly deferred:** Milestone 4 (Desktop GPUI composer autocomplete and Teamwork panels) and Milestone 5 (Android Companion integration) remain out of scope until Gate M3 passes.

## Alternatives Considered

- **Reusing `agent.delegate` `parent_id` trees:** Rejected because `Agents::stop` cascades across `self.subtree(&root.id)`, killing live workers during Orchestrator rotation or interruption.
- **Keeping `orchestration_bindings` terminal-only:** Rejected because chat-backed Coordinators have `session_id` without `MASSORCA_TERMINAL_ID`.
- **Keeping `orchestration.*` in `OPEN` / `READS` in `run_guard.rs`:** Rejected because `orchestration.reset` allowed cross-project data loss and unscoped reads/mutations leaked other projects' runs and receipts (`G4`).
- **Passing full task specifications via argv:** Rejected because Windows `.cmd` shims enforce `CMD_SHIM_ARGV_PROMPT_MAX_BYTES = 2048` and `antigravity` requires compact plain-paste prompts (`PROMPT.md` + `< 512` byte pointer).

## Consequences

- **Positive:** Project A agent runs cannot wipe, list, read, or mutate Project B orchestration runs; chat Coordinators without terminals can bind and drive runs; Orchestrator rotation preserves active workers; workers survive server restarts and resume strictly by Run phase.
- **Tradeoffs:** Legacy `orchestration/1` `manual` runs created by `Principal::Owner` without project/workspace keep nullable scope columns (`project_id = NULL`, `base_workspace_id = NULL`), which intentionally fail closed for `Principal::Run` callers.
