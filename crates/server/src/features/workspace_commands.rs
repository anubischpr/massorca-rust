//! Workspace slash commands (`/massorca:swarm`, `/massorca:boost`, `/massorca:plan`, `/massorca:grill-me`, `/massorca:teamwork`):
//! - Parses leading `/massorca:*` commands from Workspace prompts (`start`, `chat_start`, `prompt`, `queue`).
//! - Augments each command with its structured execution protocol while keeping the original command header intact
//!   so transcript inline command pills continue to render cleanly (without parenthesized `(/massorca:...)`
//!   fragments inside internal banners that would trigger duplicate pills).
//! - Tracks active Workspace `/massorca:swarm` and `/massorca:boost` missions in a lightweight zero-cost registry
//!   watched by the shared `swarm_monitor` loop, and auto-initializes persistent Workspace Swarm missions.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_store::now_ms;

use super::{usage, workspace_swarm};
use crate::context::AppState;

/// Canonical slash command tokens supported in Workspaces.
pub(crate) const CMD_SWARM: &str = "/massorca:swarm";
pub(crate) const CMD_BOOST: &str = "/massorca:boost";
pub(crate) const CMD_PLAN: &str = "/massorca:plan";
pub const CMD_GRILL_ME: &str = "/massorca:grill-me";
pub(crate) const CMD_TEAMWORK: &str = "/massorca:teamwork";

/// Default maximum number of concurrent child worker sessions recommended to a Workspace Swarm Coordinator.
const SWARM_MAX_CONCURRENT_WORKERS: usize = 4;
/// Bounded wait for background usage refresh on Swarm / Boost startup.
const STARTUP_USAGE_REFRESH_TIMEOUT: Duration = Duration::from_secs(4);

/// Which `/massorca:*` workspace command was invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceCommandKind {
    Swarm,
    Boost,
    Plan,
    GrillMe,
    Teamwork,
}

/// Parsed command token and raw objective extracted from a user prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedWorkspaceCommand {
    pub(crate) kind: WorkspaceCommandKind,
    pub(crate) objective: String,
}

/// Rewritten prompt produced from a recognized `/massorca:*` workspace command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InterceptedWorkspaceCommand {
    pub(crate) kind: WorkspaceCommandKind,
    pub(crate) objective: String,
    pub(crate) prompt: String,
}

/// Parses a leading `/massorca:swarm`, `/massorca:boost`, `/massorca:plan`, `/massorca:grill-me`, or `/massorca:teamwork` command from `text`.
///
/// Only matches when the command is the first whitespace-delimited token (case-insensitive) so prose mentioning
/// `/massorca:swarm` in the middle of a sentence is never accidentally intercepted.
pub(crate) fn parse_workspace_command(text: &str) -> Option<ParsedWorkspaceCommand> {
    let trimmed = text.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }
    let split_at = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let head = &trimmed[..split_at];
    let kind = if head.eq_ignore_ascii_case(CMD_SWARM) {
        WorkspaceCommandKind::Swarm
    } else if head.eq_ignore_ascii_case(CMD_BOOST) {
        WorkspaceCommandKind::Boost
    } else if head.eq_ignore_ascii_case(CMD_PLAN) {
        WorkspaceCommandKind::Plan
    } else if head.eq_ignore_ascii_case(CMD_GRILL_ME) {
        WorkspaceCommandKind::GrillMe
    } else if head.eq_ignore_ascii_case(CMD_TEAMWORK) {
        WorkspaceCommandKind::Teamwork
    } else {
        return None;
    };
    let objective = trimmed[split_at..].trim().to_owned();
    Some(ParsedWorkspaceCommand { kind, objective })
}

/// Intercepts a leading `/massorca:*` command and returns its augmented protocol prompt.
/// Returns `None` for normal prompts so they pass through untouched.
pub(crate) fn intercept_prompt(text: &str) -> Option<InterceptedWorkspaceCommand> {
    let parsed = parse_workspace_command(text)?;
    let prompt = render_augmented_prompt(&parsed);
    Some(InterceptedWorkspaceCommand {
        kind: parsed.kind,
        objective: parsed.objective,
        prompt,
    })
}

fn render_augmented_prompt(parsed: &ParsedWorkspaceCommand) -> String {
    let objective_line = if parsed.objective.is_empty() {
        "No explicit objective was supplied after the command; inspect the active workspace context and ask one concise clarifying question if the goal is still ambiguous before acting."
    } else {
        parsed.objective.as_str()
    };

    match parsed.kind {
        WorkspaceCommandKind::Swarm => format!(
            "[MassOrca Workspace Swarm Protocol]\n\
MassOrca activated Swarm Mode natively for this session. Do not look for or report an uninstalled slash command; execute this protocol directly.\n\
You are promoted to Coordinator for this Workspace Swarm mission (auto-initialized on the Swarm Board; verify or customize with `massorca swarm status` / `massorca swarm init`). Do not wait for pre-created bots; spawn and orchestrate unlisted ephemeral workers dynamically using the `massorca swarm` CLI.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Operating rules:\n\
1. Map scope first: briefly inspect the relevant files and partition the work into disjoint parallel per-task lanes with strict, non-overlapping file ownership. Plan waves/tasks with `massorca swarm thread` / `massorca swarm task` when organizing multi-wave execution.\n\
2. Dynamic worker spawning & smart model/effort sizing via `massorca swarm`: spawn each per-task worker with `massorca swarm add <name> --brief \"...\"` (cap at most {SWARM_MAX_CONCURRENT_WORKERS} concurrent active workers at once). Prefer omitting `--kind`, `--model`, and `--effort` (or passing `auto`) so MassOrca's smart task-complexity picker selects lightweight fast models + `low` effort for simple read/explore/list/summarize lanes, balanced models + `medium` effort for standard coding/verification, and top-tier models + `high` effort only for deep architecture, concurrency, security, or complex debugging. NEVER waste heavy models (`opus`, `pro`, `high` effort) on trivial file-reading or exploration workers. Pass `--read-only` for exploration/audit lanes and let writing workers run in isolated git worktrees (never pass `--same-workspace` for writing children on git worktrees; worktrees stay isolated with no automatic `node_modules`/`.venv` symlinks — prefer `pnpm`, `bun`, or `uv` when fast global package cache reuse is desired). If spawning directly via `massorca agent delegate`, always pass `--unlisted`.\n\
3. Dedicated verifier lane: whenever any code/config edits occur or 3+ workers run, spawn a dedicated read-only `verifier` (`massorca swarm add verifier --role verifier --read-only --brief \"...\"`) to independently audit diffs, formatting, lints, and tests before final sign-off.\n\
4. Swarm Board & waiting (NO polling loops, NO chained PowerShell calls): coordinate peer handoffs and completion signals (`[done]`, `[blocked]`, `[ready-for-review]`, `[changes-requested]`) on the Swarm Board (`massorca swarm post`, `massorca swarm wait --all`). Rely on automatic internal board wakeups or passively block with `massorca swarm wait --all` (or `massorca agent status <CHILD> --until done --timeout <SECS>`). NEVER run `massorca swarm read` in a polling loop, NEVER chain `massorca swarm` with repository/test commands in PowerShell (`;`, `&&`, `||`) — run each `massorca swarm` command in its own standalone invocation — and NEVER use `--until exited` (chat/ACP child sessions stay live between turns).\n\
5. Model failover & cleanup: switch a stalled/quota-limited worker's model with `massorca swarm model <member> <model>`, stop unneeded workers with `massorca swarm kill <member>`, integrate completed writer worktrees via `massorca agent bring-back <CHILD>`, close the mission with `massorca swarm close --summary \"...\"` (after resolving any verifier `[changes-requested]` and completing/cancelling pending/running tasks), and deliver one concise final synthesis.\n\
6. Progress visibility: maintain a clear `Plan` and keep an up-to-date ```massorca-checklist``` fenced block (`- [ ]` pending / `- [~]` in progress / `- [x]` done items; mark every item you or a worker is on right now `[~]`) as waves complete so Session summary stays accurate.\n\
7. Continuous Monitor: MassOrca's Monitor (`Awake`/`Sleeping`, 0 cost at rest) stays awake across waves until `massorca swarm close` or Coordinator exit, posting `[stall]` with `#seq` to the Swarm Board (never polluting main chat) and never editing code or killing processes."
        ),
        WorkspaceCommandKind::Boost => format!(
            "[MassOrca Boost Pipeline]\n\
MassOrca activated Boost Mode natively for this session. Do not look for or report an uninstalled slash command; execute this pipeline directly.\n\
Run a rigorous, multi-agent iterative pipeline matching Antigravity Boost.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Phase 1 — Mode Classification:\n\
- **`DeepCoder`** (DEFAULT for bugs, race conditions, deadlocks, algorithms, refactors, feature implementations, or any change request): implement the complete solution and focused tests, then run up to **3 independent `--read-only` Challenger rounds** (`massorca agent delegate --read-only --same-workspace --unlisted`) actively trying to break the live diff (edge cases, concurrency, error paths, contract regressions). Fix every valid Challenger finding and re-verify tests/lints after each round before concluding.\n\
- **`DeepInvestigator`** (strictly read-only ONLY when the user explicitly asks for root-cause analysis, audit, or explanation without code edits): spawn parallel `--read-only --same-workspace --unlisted` explorers to investigate independent hypotheses, then run a **round-2 independent falsification pass** challenging the primary hypothesis before delivering evidence-backed findings (`path:line`).\n\
\n\
Operating rules:\n\
1. Waiting & completion: wait via automatic completion notices or `massorca agent status <CHILD> --until done --timeout <SECS>` — NEVER use `--until exited`.\n\
2. Evidence & discipline: ground every claim in observed code (`path:line`), diffs, and real test/lint output.\n\
3. Progress visibility: include a concise ```massorca-checklist``` fenced block (`- [ ]` pending / `- [~]` in progress / `- [x]` done items; mark every item you or a worker is on right now `[~]`) tracking phases/challenger rounds; MassOrca's shared Monitor watches active Boost waves automatically."
        ),
        WorkspaceCommandKind::Plan => format!(
            "[MassOrca Read-Only Planning Mode]\n\
MassOrca activated Plan Mode natively for this session. Do not look for or report an uninstalled slash command; follow these planning rules directly.\n\
You are in strictly read-only planning mode. Explore the codebase, resolve real ambiguities, design a complete execution plan, run a quick review pass, and STOP for explicit user confirmation before editing any files.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Operating rules:\n\
1. Strictly read-only: inspect files, search code, and run read-only checks only. NEVER create, modify, or delete repository files, and NEVER run mutating commands.\n\
2. Discovery & clarifying questions: inspect the codebase first; whenever real ambiguity, missing constraints, or meaningful architecture/UX tradeoffs remain (even when an objective was passed), ask concise, targeted clarifying questions (one focused round) using a ```massorca-question``` fenced block (`question:`, optional `context:`, `multi: false|true`, and `- (Recommended) <option> — <rationale>` / `- <option> — <tradeoff>` lines) so MassOrca renders an interactive question card, and wait for the user's answer before locking down the final plan.\n\
3. Structured plan output: present your plan with these sections:\n\
   - `## Goal & Scope`: crisp problem statement, non-goals, and affected components.\n\
   - `## Plan`: ordered, concrete implementation steps naming exact files, interfaces, and boundaries.\n\
   - A ```massorca-checklist``` fenced code block containing `- [ ] <step>` items so MassOrca populates the Session summary checklist automatically.\n\
   - `## Tradeoffs & Risks`: alternatives considered, edge cases, and regression hazards.\n\
   - `## Verification criteria`: exact build, lint, and test commands (plus observable acceptance checks).\n\
   - `## Open decisions`: remaining questions or explicit defaults awaiting user sign-off.\n\
4. Iterative review & confirmation gate: double-check the plan against codebase invariants (optionally using a `--read-only --same-workspace --unlisted` reviewer if complex) and end by asking for explicit user confirmation before performing any edits."
        ),
        WorkspaceCommandKind::GrillMe => format!(
            "[MassOrca Read-Only Design Interview Mode]\n\
MassOrca activated Grill Me Mode natively for this session. Do not look for or report an uninstalled slash command; conduct this design interview directly.\n\
You are in strictly read-only design-interview mode. Relentlessly interview the user about every branch of their design, architecture, or plan, resolving upstream dependencies before downstream ones until a complete shared understanding is reached.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Operating rules:\n\
1. Inspect existing codebase first: before asking the user anything, inspect the relevant repository files, schemas, and tests so you answer every question that can already be verified directly from source.\n\
2. Walk the decision tree: systematically traverse every branch of the design/architecture decision tree (scope, contracts, data flow, edge cases, failure modes, and tradeoffs), resolving dependencies one by one.\n\
3. Exactly ONE focused question per turn via ```massorca-question```: ask exactly ONE focused question per turn inside a fenced ```massorca-question``` block so MassOrca renders an interactive card directly in chat, with your recommended answer marked `(Recommended)` and clear technical rationale, then STOP and wait for the user's answer before moving on. Never batch multiple questions or jump ahead. Use this exact block structure:\n\
```massorca-question\n\
question: <one crisp decision question>\n\
context: <concise technical context & why this choice matters>\n\
multi: false\n\
- (Recommended) <recommended option> — <clear technical rationale & tradeoffs>\n\
- <alternative option> — <tradeoffs>\n\
```\n\
(Set `multi: true` only when multiple choices genuinely apply simultaneously; the card always provides a custom-answer input automatically so do not add a redundant 'Other' option.)\n\
4. Strictly read-only: NEVER create, edit, or delete repository files, NEVER create commits, and NEVER implement code or run mutating commands during the interview. Reply in the user's language while keeping technical identifiers, file paths, and symbol names intact.\n\
5. Crisp final summary: once every branch of the decision tree is resolved, conclude with a crisp summary of all agreed design decisions, accepted tradeoffs, and explicit confirmation readiness before any implementation."
        ),
        WorkspaceCommandKind::Teamwork => format!(
            "[MassOrca Teamwork Mode — Phase 1 Sentinel]\n\
MassOrca activated Teamwork Mode natively for this session. Do not look for or report an uninstalled slash command; execute this two-phase protocol directly.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Phase 1 — Sentinel (Strictly Read-Only Planning & Approval Gate):\n\
1. Explore read-only first: inspect the repository, schemas, and tests without editing files, creating commits, or running mutating commands.\n\
2. Resolve ambiguities: whenever real product or architectural tradeoffs remain, ask focused questions via ```massorca-question``` cards and wait for user answers.\n\
3. Initialize the Teamwork Run: create the Run with `massorca teamwork start --title \"<title>\" --integrity-mode balanced` (supports `fast`, `balanced` default, or `strict`, plus `--max-parallel <N>` and `--verification-command \"<cmd>\"`).\n\
4. Build the Milestone & Task DAG: create ordered milestones with `massorca orchestration milestone-create`, and create tasks with `massorca orchestration task-create --milestone <ms_id> --role <role> --depends-on <id> --owned-path <path>` (writing `worker` tasks must declare disjoint `--owned-path` entries; include a read-only `auditor` per milestone and a final `success_auditor` in `balanced`/`strict`).\n\
5. Persist plan & open approval gate: write the plan artifact with `massorca orchestration artifact-write --kind plan --name plan.md --content \"...\"`, open the gate with `massorca orchestration gate-create --type plan-approval --pause-run true \"Approve Teamwork plan\"`, and STOP until the operator approves it with `massorca teamwork approve <gate_id>`.\n\
\n\
Phase 2 — Orchestrator (Execution, Supervision & Rotation):\n\
1. Flat role dispatches: once approved, MassOrca's durable `follow_teamwork` supervisor advances the DAG, enforces `max_parallel`, integrates Git worker branches sequentially into `teamwork/<run_slug>`, creates milestone checkpoints, and handles quota pause/auto-resume. Dispatch or inspect roles (`explorer`, `worker`, `critic`, `challenger`, `auditor`, `success_auditor`) via `massorca orchestration dispatch` / `dispatch-list`.\n\
2. Inbox & escalation: monitor unread worker updates and 3-strike/conflict gates via `massorca orchestration message-list --unread-only` and `massorca teamwork gates <run_id>`.\n\
3. Proactive rotation: call `massorca teamwork rotate <run_id> --summary \"...\" --next-steps \"...\"` before context exhaustion; rotation persists a durable `handoff` artifact and retires only the old Orchestrator while live workers continue uninterrupted.\n\
4. Clean-chat & Board/Inbox isolation: keep routine coordination on the Teamwork Board/Inbox (`massorca orchestration message-send` / `artifact-write` / `gate-create`); do NOT narrate routine `massorca orchestration` or `massorca teamwork` bookkeeping in chat. Surface only crisp milestone summaries, blockers/gates, or user-requested updates in chat, and maintain a concise ```massorca-checklist``` fenced block (`- [ ]` pending / `- [~]` in progress / `- [x]` done items; mark every item you or a worker is on right now `[~]`) as milestones and verification gates complete.\n\
5. Windows formatting verification: on Windows, always run per-package `cargo fmt -p <pkg> -- --check` instead of workspace-wide `cargo fmt --check` (which can fail with OS error 206 due to command-line length limits)."
        ),
    }
}

/// Lifecycle state of the shared Monitor for a Workspace mission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceMonitorState {
    Awake,
    Sleeping,
}

/// One active Workspace command mission (`/massorca:swarm` or `/massorca:boost`) watched by the shared Monitor.
#[derive(Debug, Clone)]
pub(crate) struct WorkspaceSwarmMission {
    pub(crate) coordinator_session_id: String,
    pub(crate) kind: WorkspaceCommandKind,
    pub(crate) started_at_ms: i64,
    pub(crate) saw_children: bool,
    pub(crate) monitor_state: WorkspaceMonitorState,
    pub(crate) last_check_at_ms: Option<i64>,
    pub(crate) last_nudge_by_key: HashMap<String, i64>,
}

/// In-memory registry of active Workspace Swarm / Boost missions (zero-cost when empty).
#[derive(Debug, Default)]
pub(crate) struct WorkspaceSwarmRegistry {
    missions: Mutex<HashMap<String, WorkspaceSwarmMission>>,
}

static WORKSPACE_SWARMS: LazyLock<WorkspaceSwarmRegistry> =
    LazyLock::new(WorkspaceSwarmRegistry::default);

/// Process-wide Workspace Swarm registry observed by `follow_swarm_monitor`.
pub(crate) fn workspace_swarm_registry() -> &'static WorkspaceSwarmRegistry {
    &WORKSPACE_SWARMS
}

/// Registers any multi-round Workspace command (`/massorca:swarm` or `/massorca:boost`) for monitoring,
/// auto-initializes persistent Swarm missions, and triggers a bounded background usage refresh when needed.
pub(crate) fn register_monitored_command(
    state: &Arc<AppState>,
    session_id: &str,
    kind: WorkspaceCommandKind,
    objective: &str,
) {
    match kind {
        WorkspaceCommandKind::Swarm => {
            workspace_swarm::auto_init_for_session(state, session_id, objective);
            workspace_swarm_registry().register(session_id, kind, now_ms());
            state.swarm_wakeup.notify_one();
            trigger_bounded_usage_refresh(state);
        }
        WorkspaceCommandKind::Boost => {
            workspace_swarm_registry().register(session_id, kind, now_ms());
            state.swarm_wakeup.notify_one();
            trigger_bounded_usage_refresh(state);
        }
        WorkspaceCommandKind::Plan
        | WorkspaceCommandKind::GrillMe
        | WorkspaceCommandKind::Teamwork => {}
    }
}

fn trigger_bounded_usage_refresh(state: &Arc<AppState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let state = Arc::clone(state);
    handle.spawn(async move {
        usage::refresh_missing_or_stale(&state, STARTUP_USAGE_REFRESH_TIMEOUT).await;
    });
}

impl WorkspaceSwarmRegistry {
    /// Registers (or refreshes) an active monitored mission for `coordinator_session_id`.
    pub(crate) fn register(
        &self,
        coordinator_session_id: &str,
        kind: WorkspaceCommandKind,
        now: i64,
    ) {
        let mut guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guard.get_mut(coordinator_session_id)
            && existing.monitor_state == WorkspaceMonitorState::Awake
            && existing.kind == kind
        {
            return;
        }
        guard.insert(
            coordinator_session_id.to_owned(),
            WorkspaceSwarmMission {
                coordinator_session_id: coordinator_session_id.to_owned(),
                kind,
                started_at_ms: now,
                saw_children: false,
                monitor_state: WorkspaceMonitorState::Awake,
                last_check_at_ms: None,
                last_nudge_by_key: HashMap::new(),
            },
        );
    }

    /// Puts `coordinator_session_id`'s mission to sleep immediately (e.g. on `workspace.swarm.close`).
    pub(crate) fn sleep(&self, coordinator_session_id: &str) {
        let mut guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        guard.remove(coordinator_session_id);
    }

    /// True while at least one Workspace swarm or boost mission is awake and needs monitoring.
    pub(crate) fn has_active(&self) -> bool {
        let guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .values()
            .any(|mission| mission.monitor_state == WorkspaceMonitorState::Awake)
    }

    /// Returns snapshots of all currently awake Workspace missions.
    pub(crate) fn list_active(&self) -> Vec<WorkspaceSwarmMission> {
        let guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .values()
            .filter(|mission| mission.monitor_state == WorkspaceMonitorState::Awake)
            .cloned()
            .collect()
    }

    /// Updates a mission entry after a monitor check; removes it if it has transitioned to `Sleeping`.
    pub(crate) fn commit(&self, mission: WorkspaceSwarmMission) {
        let mut guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        match mission.monitor_state {
            WorkspaceMonitorState::Awake => {
                // Only update if the mission was not re-registered with a newer `started_at_ms`.
                if guard
                    .get(&mission.coordinator_session_id)
                    .is_some_and(|cur| cur.started_at_ms == mission.started_at_ms)
                {
                    guard.insert(mission.coordinator_session_id.clone(), mission);
                }
            }
            WorkspaceMonitorState::Sleeping => {
                if guard
                    .get(&mission.coordinator_session_id)
                    .is_some_and(|cur| cur.started_at_ms == mission.started_at_ms)
                {
                    guard.remove(&mission.coordinator_session_id);
                }
            }
        }
    }

    /// Removes a mission entry (e.g., when its Coordinator session was forgotten).
    pub(crate) fn remove(&self, coordinator_session_id: &str, started_at_ms: i64) {
        let mut guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        if guard
            .get(coordinator_session_id)
            .is_some_and(|cur| cur.started_at_ms == started_at_ms)
        {
            guard.remove(coordinator_session_id);
        }
    }

    #[cfg(test)]
    pub(crate) fn get(&self, coordinator_session_id: &str) -> Option<WorkspaceSwarmMission> {
        let guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        guard.get(coordinator_session_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_four_workspace_commands_case_insensitively_and_ignores_non_commands() {
        let swarm = parse_workspace_command("  /massorca:swarm  Ship wave 10 lanes ").unwrap();
        assert_eq!(swarm.kind, WorkspaceCommandKind::Swarm);
        assert_eq!(swarm.objective, "Ship wave 10 lanes");

        let boost = parse_workspace_command("/MASSORCA:BOOST investigate auth deadlock").unwrap();
        assert_eq!(boost.kind, WorkspaceCommandKind::Boost);
        assert_eq!(boost.objective, "investigate auth deadlock");

        let plan = parse_workspace_command("/massorca:plan").unwrap();
        assert_eq!(plan.kind, WorkspaceCommandKind::Plan);
        assert_eq!(plan.objective, "");

        let grill =
            parse_workspace_command("  /MASSORCA:GRILL-ME  design plugin sandboxing ").unwrap();
        assert_eq!(grill.kind, WorkspaceCommandKind::GrillMe);
        assert_eq!(grill.objective, "design plugin sandboxing");

        let grill_empty = parse_workspace_command(CMD_GRILL_ME).unwrap();
        assert_eq!(grill_empty.kind, WorkspaceCommandKind::GrillMe);
        assert_eq!(grill_empty.objective, "");

        let teamwork = parse_workspace_command("  /MASSORCA:TEAMWORK  Ship billing v2 ").unwrap();
        assert_eq!(teamwork.kind, WorkspaceCommandKind::Teamwork);
        assert_eq!(teamwork.objective, "Ship billing v2");

        let teamwork_empty = parse_workspace_command(CMD_TEAMWORK).unwrap();
        assert_eq!(teamwork_empty.kind, WorkspaceCommandKind::Teamwork);
        assert_eq!(teamwork_empty.objective, "");

        assert!(parse_workspace_command("explain /massorca:swarm please").is_none());
        assert!(parse_workspace_command("please /massorca:grill-me later").is_none());
        assert!(parse_workspace_command("please /massorca:teamwork later").is_none());
        assert!(parse_workspace_command("/massorca:swarming extra").is_none());
        assert!(parse_workspace_command("/massorca:grill-me-harder").is_none());
        assert!(parse_workspace_command("/massorca:teamworking").is_none());
        assert!(parse_workspace_command("/other:cmd hi").is_none());
        assert!(parse_workspace_command("normal prompt").is_none());
    }

    #[test]
    fn rewrites_swarm_prompt_with_swarm_cli_verifier_and_no_slash_prefix() {
        let intercepted = intercept_prompt("/massorca:swarm refactor billing").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Swarm);
        assert_eq!(intercepted.objective, "refactor billing");
        assert!(!intercepted.prompt.starts_with('/'));
        assert!(intercepted.prompt.contains("activated Swarm Mode natively"));
        assert!(intercepted.prompt.contains("refactor billing"));
        assert!(!intercepted.prompt.contains("(/massorca:"));
        assert!(intercepted.prompt.contains("Coordinator"));
        assert!(intercepted.prompt.contains("massorca swarm add"));
        assert!(intercepted.prompt.contains("massorca swarm close"));
        assert!(intercepted.prompt.contains("--unlisted"));
        assert!(intercepted.prompt.contains("verifier"));
        assert!(intercepted.prompt.contains("--until done"));
        assert!(intercepted.prompt.contains("NEVER use `--until exited`"));
        assert!(intercepted.prompt.contains("massorca-checklist"));
        assert!(!intercepted.prompt.contains("```orca-checklist"));
        assert!(intercepted.prompt.contains("Session summary"));
        assert!(intercepted.prompt.contains("smart task-complexity picker"));
        assert!(intercepted.prompt.contains("NEVER waste heavy models"));
        assert!(intercepted.prompt.contains("massorca swarm wait --all"));
        assert!(
            intercepted
                .prompt
                .contains("NEVER run `massorca swarm read` in a polling loop")
        );
        assert!(intercepted.prompt.contains("NEVER chain `massorca swarm`"));
        assert!(intercepted.prompt.contains("pnpm"));
        assert!(intercepted.prompt.contains("uv"));
    }

    #[test]
    fn rewrites_boost_prompt_with_deep_coder_challenger_and_deep_investigator() {
        let intercepted = intercept_prompt("/massorca:boost fix websocket reconnect race").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Boost);
        assert_eq!(intercepted.objective, "fix websocket reconnect race");
        assert!(!intercepted.prompt.starts_with('/'));
        assert!(intercepted.prompt.contains("activated Boost Mode natively"));
        assert!(intercepted.prompt.contains("fix websocket reconnect race"));
        assert!(!intercepted.prompt.contains("(/massorca:"));
        assert!(intercepted.prompt.contains("DeepCoder"));
        assert!(intercepted.prompt.contains("Challenger"));
        assert!(intercepted.prompt.contains("DeepInvestigator"));
        assert!(intercepted.prompt.contains("falsification"));
        assert!(
            intercepted
                .prompt
                .contains("--read-only --same-workspace --unlisted")
        );
        assert!(intercepted.prompt.contains("--until done"));
        assert!(intercepted.prompt.contains("NEVER use `--until exited`"));
        assert!(intercepted.prompt.contains("massorca-checklist"));
        assert!(!intercepted.prompt.contains("```orca-checklist"));
    }

    #[test]
    fn rewrites_plan_prompt_with_discovery_questions_structured_sections_and_gate() {
        let intercepted = intercept_prompt("/massorca:plan add rate limiting").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Plan);
        assert_eq!(intercepted.objective, "add rate limiting");
        assert!(!intercepted.prompt.starts_with('/'));
        assert!(intercepted.prompt.contains("activated Plan Mode natively"));
        assert!(intercepted.prompt.contains("add rate limiting"));
        assert!(!intercepted.prompt.contains("(/massorca:"));
        assert!(intercepted.prompt.contains("Strictly read-only"));
        assert!(intercepted.prompt.contains("clarifying questions"));
        assert!(intercepted.prompt.contains("## Goal & Scope"));
        assert!(intercepted.prompt.contains("## Plan"));
        assert!(intercepted.prompt.contains("massorca-question"));
        assert!(intercepted.prompt.contains("massorca-checklist"));
        assert!(!intercepted.prompt.contains("```orca-checklist"));
        assert!(intercepted.prompt.contains("## Tradeoffs & Risks"));
        assert!(intercepted.prompt.contains("## Verification criteria"));
        assert!(intercepted.prompt.contains("## Open decisions"));
        assert!(intercepted.prompt.contains("explicit user confirmation"));
    }

    #[test]
    fn rewrites_grill_me_prompt_with_read_only_single_question_interview_protocol() {
        let intercepted =
            intercept_prompt("/massorca:grill-me design multi-tenant billing").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::GrillMe);
        assert_eq!(intercepted.objective, "design multi-tenant billing");
        assert!(!intercepted.prompt.starts_with('/'));
        assert!(
            intercepted
                .prompt
                .contains("activated Grill Me Mode natively")
        );
        assert!(intercepted.prompt.contains("design multi-tenant billing"));
        assert!(!intercepted.prompt.contains("(/massorca:"));
        assert!(
            intercepted
                .prompt
                .contains("Inspect existing codebase first")
        );
        assert!(intercepted.prompt.contains("decision tree"));
        assert!(
            intercepted
                .prompt
                .contains("exactly ONE focused question per turn")
        );
        assert!(intercepted.prompt.contains("```massorca-question"));
        assert!(intercepted.prompt.contains("recommended answer"));
        assert!(intercepted.prompt.contains("(Recommended)"));
        assert!(intercepted.prompt.contains("STOP and wait"));
        assert!(intercepted.prompt.contains("Strictly read-only"));
        assert!(intercepted.prompt.contains("NEVER create, edit, or delete"));
        assert!(intercepted.prompt.contains("NEVER create commits"));
        assert!(intercepted.prompt.contains("user's language"));
        assert!(intercepted.prompt.contains("crisp summary"));

        let without_objective = intercept_prompt(CMD_GRILL_ME).unwrap();
        assert_eq!(without_objective.kind, WorkspaceCommandKind::GrillMe);
        assert!(without_objective.objective.is_empty());
        assert!(
            without_objective
                .prompt
                .contains("No explicit objective was supplied")
        );
    }

    #[test]
    fn rewrites_teamwork_prompt_with_sentinel_and_orchestrator_protocol_and_no_slash_prefix() {
        let intercepted = intercept_prompt("/massorca:teamwork build merge queue").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Teamwork);
        assert_eq!(intercepted.objective, "build merge queue");
        assert!(!intercepted.prompt.starts_with('/'));
        assert!(!intercepted.prompt.contains("(/massorca:"));
        assert!(intercepted.prompt.contains("Phase 1 — Sentinel"));
        assert!(intercepted.prompt.contains("Phase 2 — Orchestrator"));
        assert!(intercepted.prompt.contains("build merge queue"));
        assert!(intercepted.prompt.contains("massorca teamwork start"));
        assert!(intercepted.prompt.contains("plan-approval"));
        assert!(intercepted.prompt.contains("massorca teamwork approve"));
        assert!(intercepted.prompt.contains("massorca teamwork rotate"));
        assert!(intercepted.prompt.contains("success_auditor"));
        assert!(intercepted.prompt.contains("massorca-checklist"));
    }

    #[test]
    fn workspace_swarm_registry_tracks_swarm_and_boost_wake_and_sleep_lifecycle() {
        let registry = WorkspaceSwarmRegistry::default();
        assert!(!registry.has_active());

        registry.register("coord-1", WorkspaceCommandKind::Swarm, 1_000);
        registry.register("boost-1", WorkspaceCommandKind::Boost, 1_100);
        assert!(registry.has_active());
        assert_eq!(registry.list_active().len(), 2);

        let mut mission = registry.get("coord-1").expect("registered mission");
        assert_eq!(mission.kind, WorkspaceCommandKind::Swarm);
        mission.saw_children = true;
        mission.last_check_at_ms = Some(21_000);
        registry.commit(mission.clone());
        assert!(registry.has_active());
        assert!(registry.get("coord-1").unwrap().saw_children);

        mission.monitor_state = WorkspaceMonitorState::Sleeping;
        registry.commit(mission);
        assert!(registry.get("coord-1").is_none());
        assert!(registry.has_active(), "boost-1 still awake");

        registry.sleep("boost-1");
        assert!(!registry.has_active());
    }

    #[test]
    fn long_swarm_prompt_past_legacy_8k_expanded_limit_passes_prompt_check() {
        let user_brief = "x".repeat(6 * 1024);
        let raw = format!("/massorca:swarm\n{user_brief}");
        let intercepted = intercept_prompt(&raw).expect("swarm command intercepted");
        assert!(
            intercepted.prompt.len() > 8 * 1024,
            "expanded wire prompt exceeds legacy 8 KiB cap ({} bytes)",
            intercepted.prompt.len()
        );
        massorca_core_agents::launch::check_prompt(&intercepted.prompt)
            .expect("expanded swarm prompt passes MAX_PROMPT_BYTES");
    }
}
