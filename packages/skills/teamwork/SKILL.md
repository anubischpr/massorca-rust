---
name: teamwork
description: Runs MassOrca Teamwork Mode (orchestration/2 + teamwork/1) with Phase 1 read-only Sentinel planning and approval gates, followed by Phase 2 Orchestrator flat worker dispatch, rotation, integrity modes, merge queue, and final verification.
---

# teamwork

Use this guide to run autonomous multi-agent Teamwork campaigns in MassOrca (`orchestration/2` + `teamwork/1`).

## Two-Phase Teamwork Protocol

### Phase 1 — Sentinel (Strictly Read-Only)

1. **Explore first**: Inspect relevant files, schemas, tests, and constraints in read-only mode. Never edit workspace files, create commits, or run mutating commands during Phase 1.
2. **Resolve ambiguity**: Whenever real product, architectural, or scope ambiguity remains, ask concise targeted questions using ```massorca-question``` cards and wait for user answers before locking the plan.
3. **Create the Teamwork Run**:
   ```text
   massorca teamwork start --title "<run title>" --workspace <workspace> --integrity-mode balanced [--max-parallel 3] [--verification-command "<cmd>"]
   ```
4. **Build the Milestone & Task DAG**:
   - Create ordered milestones: `massorca orchestration milestone-create --run <run_id> --seq <N> --goal "<goal>" "<title>"`
   - Create tasks with explicit dependencies and disjoint ownership:
     ```text
     massorca orchestration task-create --run <run_id> --milestone <ms_id> --role <role> [--depends-on <task_id>...] [--owned-path <path>...] [--priority <N>] [--max-attempts 3] --body "<spec>" "<title>"
     ```
   - Writing `worker` tasks on Git repositories MUST declare disjoint `--owned-path` prefixes/globs; overlapping live writers are refused with `orchestration.path_overlap`.
   - In `balanced` and `strict` modes, attach a read-only `auditor` task to every milestone (depending on that milestone's workers) and a final read-only `success_auditor` task at the end of the DAG.
5. **Persist the Plan & Open the Approval Gate**:
   - Save the structured plan artifact:
     ```text
     massorca orchestration artifact-write --run <run_id> --kind plan --name plan.md --content "<markdown plan>"
     ```
   - Open the `plan_approval` Decision Gate and pause for human sign-off:
     ```text
     massorca orchestration gate-create --run <run_id> --type plan-approval --pause-run true "Approve Teamwork plan"
     ```
   - Do NOT dispatch writing workers until the operator approves the gate (`massorca teamwork approve <gate_id>`).

### Phase 2 — Orchestrator (Execution, Supervision & Rotation)

Once `plan_approval` is approved, the Run transitions to `running` and MassOrca's durable `follow_teamwork` supervisor automates DAG promotion, bounded parallel dispatch, git merge-queue integration into `teamwork/<run_slug>`, milestone checkpointing (`refs/massorca/teamwork/<run_id>/m<seq>`), PTY stall alerts, and quota pause/hysteresis auto-resume.

#### Flat Agent Roles

All agents launch as flat run-owned unlisted sessions (`parent_id = None`, `unlisted = true`, chat-first with terminal fallback when a kind has no chat adapter) with file-backed `PROMPT.md` and `< 512`-byte pointer prompts:
- `worker`: Writing role; runs in an isolated git worktree (`teamwork/<run_slug>-<dispatch>`) for Git projects or serialized in Folder projects.
- `explorer`: Read-only (`read_only = true`, locked to `plan`/read-only mode); codebase/schema reconnaissance.
- `critic`: Read-only; challenges plan assumptions and architecture boundaries.
- `challenger`: Read-only; probes edge cases, concurrency, error paths, and security invariants.
- `auditor`: Read-only; verifies milestone deliverables and tests, writing an `audit_report` artifact before milestone completion.
- `success_auditor`: Read-only; independently verifies final end-to-end Run deliverables against the plan/spec, writing a `success_audit` artifact before the Run reaches `completed`.
- `orchestrator`: Coordinator role; never edits files directly and rotates via `massorca teamwork rotate` (never `dispatch`).

#### Rotation Before Context Exhaustion

Rotate the Orchestrator proactively before context exhaustion:
```text
massorca teamwork rotate <run_id> --summary "<progress summary>" --next-steps "<next actions>"
```
Rotation writes a durable `handoff` artifact (`rotation-<seq>`), starts a new flat Orchestrator session referencing that artifact, and retires only the old Orchestrator session — active workers stay alive uninterrupted.

#### Failure Escalation, 3-Strike Circuit Breaker & Merge Queue

- Workers report completion or failure with `massorca orchestration worker-done --dispatch <dispatch_id> [--failed --error "<reason>"] [--summary "<summary>"]`.
- Three consecutive failures on a task (`attempt_count >= max_attempts`, default `3`) trip the 3-strike circuit breaker (`circuit_broken = true`, `status = blocked`) and open an `escalation` Decision Gate.
- Completed Git worker branches merge sequentially into `teamwork/<run_slug>`, run any configured `--verification-command`, and clean up merged worker worktrees.
- On merge conflict: `fast` mode spawns a conflict-resolution worker; `balanced`/`strict` modes preserve the worker worktree, open a `merge_conflict` Decision Gate, and pause the Run (`pause_reason = gate`). Resolve the conflict in the preserved worktree and run `massorca teamwork approve <gate_id>` to retry the merge.

#### Clean-Chat & Verification Rules

- **Board/Inbox isolation**: Keep routine coordination on the Teamwork Board and Inbox (`massorca orchestration message-send`, `artifact-write`, `gate-create`). Do NOT narrate routine `massorca orchestration` or `massorca teamwork` bookkeeping in chat; only surface concise milestone checkpoints, blockers/gates, or final deliverables to the user.
- **Windows formatting check**: On Windows, always run per-package `cargo fmt -p <pkg> -- --check` instead of workspace-wide `cargo fmt --check`, which can fail with OS error 206 due to command-line length limits.

## Integrity Modes

- `fast`: Minimal gates; auto-dispatches a conflict-resolution worker on merge conflicts before escalating; does not require milestone `auditor` or final `success_auditor` tasks to advance/complete.
- `balanced` *(default)*: Requires Phase 1 `plan_approval`, per-milestone `auditor`, final `success_auditor`, and immediate `escalation` / `merge_conflict` Decision Gates.
- `strict`: Enforces all `balanced` gates, requires `critic`/`challenger` verification alongside `auditor`, opens a `plan_approval` transition gate between milestones, and pauses the Run on any circuit breaker.

## CLI Protocol Reference

### `massorca teamwork` (Operator & Coordinator Commands)

- `massorca teamwork start [--title <TEXT>] [--project <PROJECT>] [--workspace <WORKSPACE>] [--integrity-mode <fast|balanced|strict>] [--max-parallel <N>] [--verification-command <CMD>] [--request-id <ID>]`: Create and bind a Teamwork Run (`orchestration.run_create` with `mode: teamwork`).
- `massorca teamwork config <RUN> [--max-parallel <N>] [--verification-command <CMD> | --clear-verification-command] [--auto-dispatch <BOOL>] [--stall-threshold-ms <MS>] [--quota-pause-pct <PCT>] [--quota-resume-pct <PCT>] [--request-id <ID>]`: Update mutable Teamwork Run configuration in place (`orchestration.run_config`).
- `massorca teamwork status <RUN>`: Show Run phase, pause reason, integrity mode, milestones, tasks, and dispatches (`orchestration.run_show`).
- `massorca teamwork board <RUN>`: Render the full Teamwork board: Run state, milestones, task DAG, live dispatches, pending gates, artifacts, and unread inbox count (`orchestration.run_show`).
- `massorca teamwork pause <RUN> [--reason <user|quota|gate|circuit_breaker>] [--request-id <ID>]`: Pause a Teamwork Run (`orchestration.run_phase`).
- `massorca teamwork resume <RUN> [--request-id <ID>]`: Resume a paused Teamwork Run (`orchestration.run_phase`).
- `massorca teamwork cancel <RUN> [--request-id <ID>]`: Cancel a Teamwork Run (`orchestration.run_phase`).
- `massorca teamwork gates <RUN> [--status <pending|approved|rejected|resolved|cancelled>]`: List Decision Gates (`orchestration.gate_list`).
- `massorca teamwork approve <GATE> [--reject] [--decision <TEXT>] [--resolved-by <WHO>] [--request-id <ID>]`: Approve (or reject with `--reject`) a pending Decision Gate (`orchestration.gate_resolve`).
- `massorca teamwork rotate <RUN> [--summary <TEXT>] [--next-steps <TEXT>] [--kind <KIND>] [--model <MODEL>] [--effort <EFFORT>] [--request-id <ID>]`: Rotate the Orchestrator with a durable handoff (`orchestration.rotate`).

### `massorca orchestration` (DAG, Dispatch, Inbox, Gates & Artifacts)

- Milestones: `milestone-create`, `milestone-list`, `milestone-update`
- Tasks: `task-create`, `task-list`, `task-update`
- Dispatches: `dispatch` (`--task`, `--role`, `--kind`, `--model`, `--effort`, `--owned-path`, `--dry-run`, `--preview-preamble`), `dispatch-list`, `worker-done`, `rotate`
- Inbox messaging: `message-send --to <recipient|orchestrator|user|@all|@idle|@role:...|@kind:...|@worktree:...> --body <TEXT>`, `message-list [--unread-only]`, `message-ack`
- Decision gates & blocking questions: `ask`, `gate-create`, `gate-list`, `gate-resolve`
- Structured artifacts: `artifact-write`, `artifact-read`, `artifact-list`
- Run lifecycle: `run-phase`, `run-show`, `run-use`, `run-current`, `run-list`
