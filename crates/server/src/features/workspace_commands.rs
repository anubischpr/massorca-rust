//! Workspace slash commands (`/massorca:swarm`, `/massorca:boost`, `/massorca:plan`):
//! - Parses leading `/massorca:*` commands from Workspace prompts (`start`, `chat_start`, `prompt`, `queue`).
//! - Augments each command with its structured execution protocol while keeping the original command header intact
//!   so transcript inline command pills continue to render cleanly.
//! - Tracks active Workspace `/massorca:swarm` missions in a lightweight zero-cost registry watched by the shared
//!   `swarm_monitor` loop.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use massorca_core_store::now_ms;

use crate::context::AppState;

/// Canonical slash command tokens supported in Workspaces.
pub(crate) const CMD_SWARM: &str = "/massorca:swarm";
pub(crate) const CMD_BOOST: &str = "/massorca:boost";
pub(crate) const CMD_PLAN: &str = "/massorca:plan";

/// Default maximum number of concurrent child worker sessions recommended to a Workspace Swarm Coordinator.
const SWARM_MAX_CONCURRENT_WORKERS: usize = 4;

/// Which `/massorca:*` workspace command was invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceCommandKind {
    Swarm,
    Boost,
    Plan,
}

impl WorkspaceCommandKind {
    /// Canonical slash token for this command.
    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Swarm => CMD_SWARM,
            Self::Boost => CMD_BOOST,
            Self::Plan => CMD_PLAN,
        }
    }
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

/// Parses a leading `/massorca:swarm`, `/massorca:boost`, or `/massorca:plan` command from `text`.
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
    let header = if parsed.objective.is_empty() {
        parsed.kind.token().to_owned()
    } else {
        format!("{} {}", parsed.kind.token(), parsed.objective)
    };
    let objective_line = if parsed.objective.is_empty() {
        "No explicit objective was supplied after the command; use the active conversation context or ask one concise clarifying question before acting."
    } else {
        parsed.objective.as_str()
    };

    match parsed.kind {
        WorkspaceCommandKind::Swarm => format!(
            "{header}\n\n\
[MassOrca Workspace Swarm Protocol]\n\
You are promoted to Coordinator for this Workspace session. Do not wait for pre-created bots; spawn and orchestrate ephemeral worker sessions dynamically.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Operating rules:\n\
1. Map scope first: briefly inspect the relevant files and partition the work into disjoint parallel lanes with strict, non-overlapping file ownership.\n\
2. Dynamic worker spawning: delegate independent lanes via `massorca agent delegate` (cap at most {SWARM_MAX_CONCURRENT_WORKERS} concurrent active child sessions at once). Use `--read-only --same-workspace` for read-only exploration/verification lanes; let writing workers run in their own worktrees (never pass `--same-workspace` for writing children on git worktrees).\n\
3. Dedicated verifier lane: spawn a read-only `verifier` worker after implementation lanes finish to independently audit diffs, formatting, lints, and tests before final sign-off.\n\
4. Waiting and completion: rely on MassOrca's automatic child completion notices or wait with `massorca agent status <CHILD> --until done --timeout <SECS>`. NEVER use `--until exited` (chat/ACP child sessions stay live between turns).\n\
5. Integration and synthesis: inspect results with `massorca agent status <CHILD> --json`, integrate completed writer worktrees via `massorca agent bring-back <CHILD>`, resolve any issues, and deliver one concise final synthesis.\n\
6. Progress visibility: maintain a clear `Plan`, keep an up-to-date ```orca-checklist``` fenced block (`- [ ]` / `- [x]` items) as milestones complete, and summarize `Child sessions` and `Results` so the Session summary stays accurate.\n\
7. Shared Monitor: MassOrca's lightweight Monitor is watching this mission for stalled children (>120s) and pending approvals; it may enqueue concise `[Monitor]` nudges into this session without editing code or killing processes."
        ),
        WorkspaceCommandKind::Boost => format!(
            "{header}\n\n\
[MassOrca Deep Research & Synthesis Mode (/massorca:boost)]\n\
Run a rigorous, evidence-backed deep analysis before proposing or making changes.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Operating rules:\n\
1. No premature edits: stay read-only during research. Do not edit source files, commit, or mutate workspace state unless the user explicitly asks to implement afterward.\n\
2. Parallel read-only exploration: when the question spans multiple independent modules, logs, or hypotheses, spawn parallel read-only explorers with `massorca agent delegate --read-only --same-workspace` and wait using automatic completion notices or `massorca agent status <CHILD> --until done --timeout <SECS>` (never `--until exited`).\n\
3. Strict evidence: ground every claim in concrete code (`path:line`), test results, or observed logs. Verify assumptions directly instead of speculating.\n\
4. Structured synthesis: deliver (a) root-cause / architectural findings with citations, (b) explicit alternatives and tradeoffs, (c) risks and unknowns, and (d) a concrete verification plan.\n\
5. Progress tracking: include a concise ```orca-checklist``` fenced block (`- [ ]` / `- [x]` items) when tracking multi-part research so Session summary stays clear."
        ),
        WorkspaceCommandKind::Plan => format!(
            "{header}\n\n\
[MassOrca Read-Only Planning Mode (/massorca:plan)]\n\
You are in strictly read-only planning mode. Explore the codebase, design a complete execution plan, and STOP for explicit user approval before editing any files.\n\
\n\
Objective:\n\
{objective_line}\n\
\n\
Operating rules:\n\
1. Strictly read-only: inspect files, search code, and run read-only checks only. NEVER create, modify, or delete repository files, and NEVER run mutating commands.\n\
2. Structured output: present your response with:\n\
   - `## Plan`: ordered, concrete implementation steps naming exact files, interfaces, and scope boundaries.\n\
   - An ```orca-checklist``` fenced code block containing `- [ ] <step>` items so MassOrca populates the Session summary checklist automatically.\n\
   - `## Risks`: edge cases, compatibility/regression hazards, and key tradeoffs.\n\
   - `## Verification criteria`: exact build, lint, and test commands (plus observable acceptance checks) that prove completion.\n\
3. Approval gate: end by asking for explicit user approval (or feedback on open decisions) and wait before performing any edits."
        ),
    }
}

/// Lifecycle state of the shared Monitor for a Workspace `/massorca:swarm` mission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceMonitorState {
    Awake,
    Sleeping,
}

/// One active Workspace `/massorca:swarm` mission watched by the shared Monitor.
#[derive(Debug, Clone)]
pub(crate) struct WorkspaceSwarmMission {
    pub(crate) coordinator_session_id: String,
    pub(crate) started_at_ms: i64,
    pub(crate) saw_children: bool,
    pub(crate) monitor_state: WorkspaceMonitorState,
    pub(crate) last_check_at_ms: Option<i64>,
    pub(crate) last_nudge_by_key: HashMap<String, i64>,
}

/// In-memory registry of active Workspace `/massorca:swarm` missions (zero-cost when empty).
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

/// Registers an active Workspace `/massorca:swarm` mission and wakes the shared Monitor.
pub(crate) fn register_workspace_swarm(state: &AppState, session_id: &str) {
    workspace_swarm_registry().register(session_id, now_ms());
    state.swarm_wakeup.notify_one();
}

/// Registers any multi-round Workspace command (`/massorca:swarm` or `/massorca:boost`) for monitoring.
pub(crate) fn register_monitored_command(
    state: &std::sync::Arc<AppState>,
    session_id: &str,
    kind: WorkspaceCommandKind,
    _objective: &str,
) {
    if kind == WorkspaceCommandKind::Swarm {
        register_workspace_swarm(state, session_id);
    }
}

impl WorkspaceSwarmRegistry {
    /// Registers (or refreshes) an active Workspace swarm mission for `coordinator_session_id`.
    pub(crate) fn register(&self, coordinator_session_id: &str, now: i64) {
        let mut guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(
            coordinator_session_id.to_owned(),
            WorkspaceSwarmMission {
                coordinator_session_id: coordinator_session_id.to_owned(),
                started_at_ms: now,
                saw_children: false,
                monitor_state: WorkspaceMonitorState::Awake,
                last_check_at_ms: None,
                last_nudge_by_key: HashMap::new(),
            },
        );
    }

    /// True while at least one Workspace swarm mission is awake and needs monitoring.
    pub(crate) fn has_active(&self) -> bool {
        let guard = self.missions.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .values()
            .any(|mission| mission.monitor_state == WorkspaceMonitorState::Awake)
    }

    /// Returns snapshots of all currently awake Workspace swarm missions.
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
    fn parses_all_three_workspace_commands_case_insensitively_and_ignores_non_commands() {
        let swarm = parse_workspace_command("  /massorca:swarm  Ship wave 10 lanes ").unwrap();
        assert_eq!(swarm.kind, WorkspaceCommandKind::Swarm);
        assert_eq!(swarm.objective, "Ship wave 10 lanes");

        let boost = parse_workspace_command("/MASSORCA:BOOST investigate auth deadlock").unwrap();
        assert_eq!(boost.kind, WorkspaceCommandKind::Boost);
        assert_eq!(boost.objective, "investigate auth deadlock");

        let plan = parse_workspace_command("/massorca:plan").unwrap();
        assert_eq!(plan.kind, WorkspaceCommandKind::Plan);
        assert_eq!(plan.objective, "");

        assert!(parse_workspace_command("explain /massorca:swarm please").is_none());
        assert!(parse_workspace_command("/massorca:swarming extra").is_none());
        assert!(parse_workspace_command("/other:cmd hi").is_none());
        assert!(parse_workspace_command("normal prompt").is_none());
    }

    #[test]
    fn rewrites_swarm_prompt_with_coordinator_protocol_and_never_until_exited() {
        let intercepted = intercept_prompt("/massorca:swarm refactor billing").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Swarm);
        assert_eq!(intercepted.objective, "refactor billing");
        assert!(
            intercepted
                .prompt
                .starts_with("/massorca:swarm refactor billing\n")
        );
        assert!(intercepted.prompt.contains("Coordinator"));
        assert!(intercepted.prompt.contains("disjoint parallel lanes"));
        assert!(intercepted.prompt.contains("massorca agent delegate"));
        assert!(intercepted.prompt.contains("verifier"));
        assert!(intercepted.prompt.contains("--until done"));
        assert!(intercepted.prompt.contains("NEVER use `--until exited`"));
        assert!(intercepted.prompt.contains("orca-checklist"));
        assert!(intercepted.prompt.contains("Session summary"));
    }

    #[test]
    fn rewrites_boost_prompt_with_deep_research_and_no_premature_edits() {
        let intercepted = intercept_prompt("/massorca:boost audit websocket reconnects").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Boost);
        assert_eq!(intercepted.objective, "audit websocket reconnects");
        assert!(
            intercepted
                .prompt
                .starts_with("/massorca:boost audit websocket reconnects\n")
        );
        assert!(intercepted.prompt.contains("No premature edits"));
        assert!(intercepted.prompt.contains("--read-only --same-workspace"));
        assert!(intercepted.prompt.contains("--until done"));
        assert!(intercepted.prompt.contains("tradeoffs"));
        assert!(intercepted.prompt.contains("verification plan"));
    }

    #[test]
    fn rewrites_plan_prompt_as_strictly_read_only_with_checklist_and_approval_gate() {
        let intercepted = intercept_prompt("/massorca:plan add rate limiting").unwrap();
        assert_eq!(intercepted.kind, WorkspaceCommandKind::Plan);
        assert_eq!(intercepted.objective, "add rate limiting");
        assert!(
            intercepted
                .prompt
                .starts_with("/massorca:plan add rate limiting\n")
        );
        assert!(intercepted.prompt.contains("Strictly read-only"));
        assert!(intercepted.prompt.contains("## Plan"));
        assert!(intercepted.prompt.contains("orca-checklist"));
        assert!(intercepted.prompt.contains("## Risks"));
        assert!(intercepted.prompt.contains("## Verification criteria"));
        assert!(intercepted.prompt.contains("explicit user approval"));
    }

    #[test]
    fn workspace_swarm_registry_tracks_wake_and_sleep_lifecycle() {
        let registry = WorkspaceSwarmRegistry::default();
        assert!(!registry.has_active());

        registry.register("coord-1", 1_000);
        assert!(registry.has_active());
        assert_eq!(registry.list_active().len(), 1);

        let mut mission = registry.get("coord-1").expect("registered mission");
        mission.saw_children = true;
        mission.last_check_at_ms = Some(21_000);
        registry.commit(mission.clone());
        assert!(registry.has_active());
        assert!(registry.get("coord-1").unwrap().saw_children);

        mission.monitor_state = WorkspaceMonitorState::Sleeping;
        registry.commit(mission);
        assert!(!registry.has_active());
        assert!(registry.get("coord-1").is_none());
    }
}
