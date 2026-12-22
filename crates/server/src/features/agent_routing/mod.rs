//! Shared quota-headroom, reset-horizon, and task-profile routing (`auto-route/1`, decisions 0247 & 0260) for
//! `agent.delegate`, opt-in `team.delegate`, Bot Teams Swarm ephemeral workers, and Teamwork dispatches.
//!
//! Routes by cached `usage/1` remaining quota headroom, estimated reset time (`resets_at_ms`), active batch load
//! distribution, Teamwork per-kind wave caps and run-history fairness, and task profile (complexity, error impact,
//! verifiability, ambiguity) to choose the best installed agent kind, model, and effort without triggering extra
//! polling or bypassing rate limits:
//! - worst of `5h` (`Session`) and `weekly` (`Weekly`) windows, falling back to `30d` (`Monthly`) when neither exists;
//! - stale, absent, or unusable readings score 60% with `stale_fallback: true`;
//! - candidates at `>= 90%` utilized are ineligible (`agent.no_eligible_agent` when none remain);
//! - single-shot delegation (`auto-route/1`) breaks ties by parent/fallback kind, `agents.default_kind`, then
//!   alphabetical kind id; Teamwork waves (`SW-02`, decision 0260) break ties by lowest run-history count, lowest
//!   active load, then deterministic per-tier rotation.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};

use massorca_core_agents::kind::ListingFormat;
use massorca_core_agents::{Agents, KindDecl};
use massorca_core_store::{BotRow, Store};
use massorca_protocol::methods::agents::{
    AgentDelegateParams, AgentKind, AgentModel, AutoRouteCandidate, AutoRouteDecision, ModelSource,
    PackageState,
};
use massorca_protocol::methods::usage::{
    AccountUsage, HOST_ACCOUNT, UsageState, UsageWindow, WindowKind,
};
use massorca_protocol::{ErrorBody, codes};

use super::usage::{KEPT_LIMITED_MS, KEPT_MS};

/// Candidates at or above this utilization percentage (<= 10% remaining headroom) are ineligible.
pub(super) const CUTOFF_UTILIZATION_PCT: f64 = 90.0;
/// Utilization percentage assigned to stale, absent, or unusable readings.
pub(super) const STALE_FALLBACK_UTILIZATION_PCT: f64 = 60.0;
/// Maximum pressure shift (percentage points) applied from window reset horizon (`-5.0..=+5.0`).
const RESET_HORIZON_WEIGHT_PCT: f64 = 10.0;
/// Per-task pressure penalty (percentage points) to spread concurrent workers across Frontier labs,
/// cleanly dominating the `10.0%` reset-horizon range (`-5.0..=+5.0`) (decision 0260).
pub(super) const BATCH_LOAD_PENALTY_PCT: f64 = 25.0;
/// Higher per-task penalty for Secondary/host agents whose rate-limit telemetry is absent and often uncached.
const SECONDARY_BATCH_LOAD_PENALTY_PCT: f64 = 35.0;
/// Per-excess-dispatch fairness penalty (percentage points) across a Teamwork Run so sequential waves and
/// auditors rotate across eligible kinds even when live load returns to 0 (`> RESET_HORIZON_WEIGHT_PCT`).
pub(super) const RUN_HISTORY_PENALTY_PCT: f64 = 12.0;
/// Ceiling on the run-history fairness penalty (3 excess dispatches) so low-utilization Frontier kinds
/// never get pushed below near-cutoff kinds or Secondary fallbacks in long Runs.
pub(super) const MAX_RUN_HISTORY_PENALTY_PCT: f64 = 36.0;
/// Capability penalty for Secondary agents on Heavy tasks so Frontier labs always take them unless >= 90% cutoff.
const SECONDARY_HEAVY_PENALTY_PCT: f64 = 35.0;
/// Capability penalty for Secondary agents on non-read-only Balanced write tasks.
const SECONDARY_WRITE_BALANCED_PENALTY_PCT: f64 = 22.0;
/// Modest capability penalty for Secondary agents on read-only Balanced tasks (e.g. verification/review).
const SECONDARY_READONLY_BALANCED_PENALTY_PCT: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentTier {
    Frontier,
    Secondary,
}

fn agent_tier(kind: &str) -> AgentTier {
    match kind {
        "claude" | "codex" | "antigravity" => AgentTier::Frontier,
        _ => AgentTier::Secondary,
    }
}

const MINUTE_MS: i64 = 60_000;
const SESSION_WINDOW_MS: i64 = 300 * MINUTE_MS;
const WEEKLY_WINDOW_MS: i64 = 7 * 24 * 60 * MINUTE_MS;
const MONTHLY_WINDOW_MS: i64 = 30 * 24 * 60 * MINUTE_MS;

const KIND_SETTING: &str = "agents.default_kind";
const LEGACY_KIND_SETTING: &str = "agents.default";
const DEFAULT_KIND: &str = "claude";

/// Qualitative level across task-profile dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskLevel {
    Low,
    Medium,
    High,
}

/// Overall model/effort tier derived from a [`TaskProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskTier {
    Lightweight,
    Balanced,
    Heavy,
}

/// Assessed profile of a delegated prompt or Swarm subtask across the four routing dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TaskProfile {
    pub(super) complexity: TaskLevel,
    pub(super) error_impact: TaskLevel,
    pub(super) verifiability: TaskLevel,
    pub(super) ambiguity: TaskLevel,
}

impl TaskProfile {
    /// Classifies a prompt/brief (plus optional Swarm role and `read_only` flag) into a [`TaskProfile`].
    pub(super) fn assess(prompt: &str, role: Option<&str>, read_only: bool) -> Self {
        let combined = match role {
            Some(role) if !role.trim().is_empty() => format!("{role} {prompt}"),
            _ => prompt.to_owned(),
        };
        let lower = combined.to_ascii_lowercase();
        let tokens: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .filter(|t| !t.is_empty())
            .collect();
        let has_any = |needles: &[&str]| tokens.iter().any(|t| needles.contains(t));
        let contains_any = |phrases: &[&str]| phrases.iter().any(|p| lower.contains(p));

        let high_impact_cues = [
            "migration",
            "migrate",
            "schema",
            "delete",
            "drop",
            "truncate",
            "auth",
            "oauth",
            "token",
            "credential",
            "credentials",
            "secret",
            "secrets",
            "permission",
            "permissions",
            "security",
            "deploy",
            "production",
            "release",
            "merge",
            "rebase",
            "concurrency",
            "lock",
            "locks",
            "race",
            "deadlock",
            "billing",
            "payment",
            "sql",
            "encrypt",
            "sandbox",
            "guard",
            "seguridad",
            "migracion",
            "migración",
            "produccion",
            "producción",
        ];
        let read_only_cues = [
            "read-only",
            "inspect",
            "explore",
            "explorar",
            "explora",
            "lee",
            "leer",
            "describe",
            "describir",
            "resume",
            "resumir",
            "summarize",
            "extrae",
            "extraer",
            "lectura",
            "revisa",
            "revisar",
            "review",
            "audit",
            "auditar",
            "list",
            "status",
            "search",
            "explain",
            "explica",
            "check",
            "verifica",
            "verificar",
        ];
        let error_impact = if has_any(&high_impact_cues) && !read_only {
            TaskLevel::High
        } else if read_only
            || (has_any(&read_only_cues)
                && !contains_any(&["fix", "implement", "edit", "write", "refactor"]))
        {
            TaskLevel::Low
        } else {
            TaskLevel::Medium
        };

        let verifiable_cues = [
            "test",
            "tests",
            "unit",
            "integration",
            "cargo",
            "clippy",
            "lint",
            "fmt",
            "typecheck",
            "compile",
            "reproduce",
            "regression",
            "assert",
            "spec",
            "verify",
            "verificar",
            "prueba",
            "pruebas",
        ];
        let open_ended_cues = [
            "design",
            "architecture",
            "arquitectura",
            "brainstorm",
            "tradeoff",
            "tradeoffs",
            "ux",
            "recommend",
            "strategy",
            "plan",
            "diseñar",
            "explore",
            "explorar",
            "investigate",
            "investigar",
        ];
        let verifiability = if has_any(&verifiable_cues) {
            TaskLevel::High
        } else if has_any(&open_ended_cues) {
            TaskLevel::Low
        } else {
            TaskLevel::Medium
        };

        let has_concrete_anchor = lower.contains('/')
            || lower.contains('\\')
            || lower.contains("--")
            || [".rs", ".ts", ".tsx", ".js", ".json", ".sql", ".md", ".toml"]
                .iter()
                .any(|ext| lower.contains(ext));
        let vague_cues = [
            "explore",
            "explora",
            "investigate",
            "investiga",
            "improve",
            "mejora",
            "why",
            "figure out",
            "what is wrong",
        ];
        let concrete_doc_cues = ["readme", "docs", "typo", "changelog", "status", "summary"];
        let ambiguity = if has_concrete_anchor
            || (verifiability == TaskLevel::High && !has_any(&vague_cues) && !lower.contains('?'))
            || (has_any(&concrete_doc_cues) && !has_any(&vague_cues) && !lower.contains('?'))
        {
            TaskLevel::Low
        } else if has_any(&vague_cues)
            || contains_any(&["figure out", "what is wrong", "por qué", "como mejorar"])
            || lower.contains('?')
            || tokens.len() <= 3
        {
            TaskLevel::High
        } else {
            TaskLevel::Medium
        };

        let orchestrator_role = role.map(str::trim).is_some_and(|r| {
            r.eq_ignore_ascii_case("coordinator")
                || r.eq_ignore_ascii_case("orchestrator")
                || r.eq_ignore_ascii_case("lead")
                || r.eq_ignore_ascii_case("planner")
                || r.eq_ignore_ascii_case("architect")
        });
        let success_auditor_role = role.map(str::trim).is_some_and(|r| {
            r.eq_ignore_ascii_case("success_auditor") || r.eq_ignore_ascii_case("success-auditor")
        });
        let audit_review_role = role.map(str::trim).is_some_and(|r| {
            r.eq_ignore_ascii_case("auditor")
                || r.eq_ignore_ascii_case("critic")
                || r.eq_ignore_ascii_case("challenger")
        });
        let high_complexity_cues = [
            "architecture",
            "arquitectura",
            "refactor",
            "refactoriza",
            "orchestrate",
            "orchestrator",
            "orquestador",
            "orquestar",
            "coordinator",
            "coordinador",
            "distributed",
            "concurrency",
            "concurrencia",
            "protocol",
            "migration",
            "root cause",
            "end-to-end",
            "e2e",
            "multi-file",
            "unify",
            "unificar",
            "extract",
            "integrate",
            "integrar",
            "security",
            "deadlock",
            "race",
        ];
        let non_empty_lines = prompt.lines().filter(|l| !l.trim().is_empty()).count();
        let multi_clause = if read_only {
            non_empty_lines >= 4 || prompt.len() >= 600
        } else {
            non_empty_lines >= 3 || prompt.len() >= 450
        };
        let full_impl_phrases = [
            "implementa completamente",
            "implement completely",
            "full implementation",
            "implementación completa",
            "implementacion completa",
            "código funcional y tests",
            "codigo funcional y tests",
            "functional code and tests",
            "worktree independiente",
            "independent worktree",
            "swarm coordinator",
            "coordinador del swarm",
        ];
        let complexity = if orchestrator_role
            || success_auditor_role
            || has_any(&high_complexity_cues)
            || contains_any(&[
                "root cause",
                "end-to-end",
                "state machine",
                "swarm coordinator",
                "coordinador del swarm",
            ])
            || (!read_only && contains_any(&full_impl_phrases))
            || multi_clause
        {
            TaskLevel::High
        } else if !audit_review_role
            && error_impact == TaskLevel::Low
            && !multi_clause
            && (prompt.len() <= 120
                || (read_only
                    && prompt.len() <= 350
                    && !has_any(&open_ended_cues)
                    && ambiguity != TaskLevel::High))
        {
            TaskLevel::Low
        } else {
            TaskLevel::Medium
        };

        Self {
            complexity,
            error_impact,
            verifiability,
            ambiguity,
        }
    }

    pub(super) fn tier(self) -> TaskTier {
        if self.complexity == TaskLevel::High
            || self.error_impact == TaskLevel::High
            || (self.ambiguity == TaskLevel::High && self.verifiability == TaskLevel::Low)
        {
            TaskTier::Heavy
        } else if self.complexity == TaskLevel::Low
            && self.error_impact == TaskLevel::Low
            && self.ambiguity != TaskLevel::High
        {
            TaskTier::Lightweight
        } else {
            TaskTier::Balanced
        }
    }

    pub(super) fn desired_effort(self) -> &'static str {
        match self.tier() {
            TaskTier::Heavy => {
                if self.complexity == TaskLevel::High
                    && (self.error_impact == TaskLevel::High || self.ambiguity == TaskLevel::High)
                {
                    "xhigh"
                } else {
                    "high"
                }
            }
            TaskTier::Balanced => {
                if self.error_impact == TaskLevel::High
                    || self.ambiguity == TaskLevel::High
                    || self.verifiability == TaskLevel::Low
                {
                    "high"
                } else {
                    "medium"
                }
            }
            TaskTier::Lightweight => "low",
        }
    }

    fn label(self) -> &'static str {
        match self.tier() {
            TaskTier::Lightweight => "lightweight",
            TaskTier::Balanced => "balanced",
            TaskTier::Heavy => "heavy",
        }
    }
}

/// In-flight per-kind reservations held between routing selection and session spawn so concurrent
/// workers distribute across healthy labs instead of piling onto one kind.
static ACTIVE_DELEGATE_RESERVATIONS: LazyLock<Mutex<HashMap<String, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// RAII reservation guard that releases a per-kind routing slot once the delegated spawn finishes or fails.
#[derive(Debug)]
pub(crate) struct KindReservation {
    kind: Option<String>,
}

impl KindReservation {
    fn acquire(kind: &str) -> Self {
        let mut guard = ACTIVE_DELEGATE_RESERVATIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard.entry(kind.to_owned()).or_insert(0) += 1;
        Self {
            kind: Some(kind.to_owned()),
        }
    }
}

impl Drop for KindReservation {
    fn drop(&mut self) {
        let Some(kind) = self.kind.take() else {
            return;
        };
        let mut guard = ACTIVE_DELEGATE_RESERVATIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = guard.get_mut(&kind) {
            if *count <= 1 {
                guard.remove(&kind);
            } else {
                *count -= 1;
            }
        }
    }
}

/// Complete smart-routing result for `agent.delegate` and Workspace Swarm worker spawns.
#[derive(Debug)]
pub(super) struct DelegatedSelection {
    pub(super) decision: AutoRouteDecision,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) _reservation: Option<KindReservation>,
}

/// Complete smart-routing result for an ephemeral Swarm worker.
#[derive(Debug, Clone)]
pub(super) struct SwarmWorkerSelection {
    pub(super) kind: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) tier: TaskTier,
}

/// Per-run load-balancing context for Teamwork wave and sequential routing (`SW-02`, decision 0260).
#[derive(Debug, Clone, Default)]
pub(crate) struct TeamworkBalance {
    /// Clamped `max_parallel` from the Run's `TeamworkConfig` for computing the per-kind wave cap.
    pub(crate) max_parallel: usize,
    /// Per-kind historical non-orchestrator dispatch counts in the current Teamwork Run.
    pub(crate) run_history: HashMap<String, usize>,
    /// Deterministic rotation seed (derived from `run_id` + total historical dispatches) so equal ties
    /// rotate across kinds instead of favoring `parent_kind` or alphabetical order.
    pub(crate) rotation_seed: u64,
    /// Session IDs excluded from active worker load counts (e.g. the Run's own Orchestrator session
    /// while mid-turn invoking `orchestration.dispatch`).
    pub(crate) ignored_session_ids: HashSet<String>,
}

/// Computes a deterministic rotation seed for a Teamwork Run and dispatch sequence index.
pub(crate) fn teamwork_rotation_seed(run_id: &str, total_dispatches: usize) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in run_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash.wrapping_add(total_dispatches as u64)
}

/// Complete smart-routing result for a Teamwork dispatch (`teamwork/1`, decision 0260).
#[derive(Debug)]
pub(crate) struct TeamworkWorkerSelection {
    pub(crate) kind: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) decision: AutoRouteDecision,
    pub(crate) decision_note: String,
    pub(crate) _reservation: Option<KindReservation>,
}

/// An eligible startable kind and the resolved account id `start_session` uses for it (`None` when host/no-account).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KindCandidate {
    pub(super) kind: String,
    pub(super) account: Option<String>,
}

/// A teammate bot candidate for opt-in `team.delegate --auto`.
#[derive(Debug, Clone)]
pub(super) struct BotCandidate {
    pub(super) bot: BotRow,
    pub(super) account: Option<String>,
    pub(super) competence_matches: usize,
}

#[derive(Debug, Clone)]
struct Score {
    utilization_pct: f64,
    effective_pressure: f64,
    window: Option<String>,
    stale_fallback: bool,
    detail: String,
}

#[derive(Debug, Clone)]
struct ScoredCandidate {
    kind: String,
    bot_name: Option<String>,
    bot_row: Option<BotRow>,
    competence_matches: usize,
    utilization_pct: f64,
    effective_pressure: f64,
    active_load: usize,
    run_history: usize,
    cap_exceeded: bool,
    rotation_rank: usize,
    window: Option<String>,
    stale_fallback: bool,
    eligible: bool,
    reason: Option<String>,
    detail: String,
}

impl ScoredCandidate {
    fn into_wire(self) -> AutoRouteCandidate {
        AutoRouteCandidate {
            kind: self.kind,
            bot: self.bot_name,
            utilization_pct: self.utilization_pct,
            window: self.window,
            stale_fallback: self.stale_fallback,
            eligible: self.eligible,
            reason: self.reason,
        }
    }
}

/// Reads `agents.default_kind` (falling back to legacy `agents.default`, then `claude`).
pub(super) fn default_kind(store: &Store) -> Result<String, ErrorBody> {
    for key in [KIND_SETTING, LEGACY_KIND_SETTING] {
        let stored = store
            .get_setting("core", key)
            .map_err(|error| ErrorBody::new(codes::INTERNAL, error.to_string()))?;
        if let Some(kind) = stored
            .and_then(|json| serde_json::from_str::<String>(&json).ok())
            .map(|kind| kind.trim().to_owned())
            .filter(|kind| !kind.is_empty())
        {
            return Ok(kind);
        }
    }
    Ok(DEFAULT_KIND.to_owned())
}

/// Computes active per-kind load from real `Working` sessions, in-flight atomic routing reservations,
/// and sibling `waiting` workers in the caller's active Workspace Swarm mission (never inflated by idle chats).
pub(super) fn compute_active_loads(
    agents: &Agents,
    store: &Store,
    parent_session_id: &str,
) -> HashMap<String, usize> {
    let mut loads = agents.active_working_kind_counts();
    {
        let reserved = ACTIVE_DELEGATE_RESERVATIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (kind, count) in reserved.iter() {
            *loads.entry(kind.clone()).or_insert(0) += *count;
        }
    }
    if let Ok(Some(mission)) = store
        .get_workspace_swarm_mission_by_coordinator(parent_session_id)
        .or_else(|_| store.get_workspace_swarm_mission_by_member_session(parent_session_id))
        && mission.status == "active"
        && let Ok(members) = store.list_workspace_swarm_members(&mission.id)
    {
        for member in members {
            if !matches!(member.role.as_str(), "worker" | "verifier") {
                continue;
            }
            if member.state == "waiting"
                && let Some(kind) = member.kind
            {
                // Waiting sibling slots not currently in `Working` still represent active sibling load.
                *loads.entry(kind).or_insert(0) += 1;
            }
        }
    }
    loads
}

/// Computes the smart routing decision (kind, model, effort) for `agent.delegate` using cached `UsageBook` snapshots,
/// real active `Working` + sibling reservations, and the prompt's [`TaskProfile`].
pub(super) fn route_agent_delegate_smart(
    agents: &Agents,
    store: &Store,
    params: &AgentDelegateParams,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<DelegatedSelection, ErrorBody> {
    route_agent_delegate_smart_with_role(agents, store, params, snapshots, now_ms, None, &[])
}

/// [`route_agent_delegate_smart`] with optional Swarm member `role` and excluded kinds for quota failover.
#[allow(
    dead_code,
    reason = "convenience wrapper for non-swarm callers that assess params.prompt directly"
)]
pub(super) fn route_agent_delegate_smart_with_role(
    agents: &Agents,
    store: &Store,
    params: &AgentDelegateParams,
    snapshots: &[AccountUsage],
    now_ms: i64,
    role: Option<&str>,
    exclude_kinds: &[&str],
) -> Result<DelegatedSelection, ErrorBody> {
    route_agent_delegate_smart_with_brief(
        agents,
        store,
        params,
        &params.prompt,
        snapshots,
        now_ms,
        role,
        exclude_kinds,
    )
}

/// [`route_agent_delegate_smart`] assessing `assessment_text` (e.g. a clean Swarm brief without wrapper banners),
/// narrowing candidates when an explicit `model` is requested without `kind`, and filling any omitted `kind`,
/// `model`, and `effort` from the routing criteria.
#[expect(
    clippy::too_many_arguments,
    reason = "passes caller params alongside clean assessment_text, role context, usage snapshots, and failover exclusions"
)]
pub(super) fn route_agent_delegate_smart_with_brief(
    agents: &Agents,
    store: &Store,
    params: &AgentDelegateParams,
    assessment_text: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
    role: Option<&str>,
    exclude_kinds: &[&str],
) -> Result<DelegatedSelection, ErrorBody> {
    route_agent_delegate_smart_with_profile(
        agents,
        store,
        params,
        assessment_text,
        snapshots,
        now_ms,
        role,
        exclude_kinds,
        None,
    )
}

/// [`route_agent_delegate_smart_with_brief`] accepting an optional precomputed [`TaskProfile`] override (e.g. from
/// Workspace Swarm's semantic brief classifier) so kind selection uses the exact same tier as model selection.
#[expect(
    clippy::too_many_arguments,
    reason = "shares delegation routing entry point with explicit Swarm TaskProfile override"
)]
pub(super) fn route_agent_delegate_smart_with_profile(
    agents: &Agents,
    store: &Store,
    params: &AgentDelegateParams,
    assessment_text: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
    role: Option<&str>,
    exclude_kinds: &[&str],
    profile_override: Option<TaskProfile>,
) -> Result<DelegatedSelection, ErrorBody> {
    let pool = agents.delegable_kinds(params).map_err(ErrorBody::from)?;
    let default = default_kind(store)?;
    let candidates: Vec<KindCandidate> = pool
        .candidates
        .into_iter()
        .filter(|entry| {
            !exclude_kinds
                .iter()
                .any(|ex| ex.eq_ignore_ascii_case(&entry.kind))
        })
        .map(|entry| KindCandidate {
            kind: entry.kind,
            account: entry.account,
        })
        .collect();
    let candidates = if params.kind.is_none()
        && let Some(explicit_model) = params.model.as_deref()
    {
        let narrowed: Vec<KindCandidate> = candidates
            .iter()
            .filter(|c| kind_offers_model(agents, &c.kind, c.account.as_deref(), explicit_model))
            .cloned()
            .collect();
        if narrowed.is_empty() {
            candidates
        } else {
            narrowed
        }
    } else {
        candidates
    };
    let profile = profile_override
        .unwrap_or_else(|| TaskProfile::assess(assessment_text, role, params.read_only));
    let loads = compute_active_loads(agents, store, &params.parent);
    let (_, mut decision) = decide_for_kinds_with_profile(
        &candidates,
        &pool.parent_kind,
        &default,
        snapshots,
        now_ms,
        &loads,
        Some((profile.tier(), params.read_only)),
    )?;
    let reservation = KindReservation::acquire(&decision.chosen_kind);
    let winner_account = candidates
        .iter()
        .find(|c| c.kind == decision.chosen_kind)
        .and_then(|c| c.account.as_deref());
    let (model, effort) = match agents.declared_kind(&decision.chosen_kind) {
        Ok(decl) => select_model_and_effort_for_agents(
            agents,
            &decl,
            winner_account,
            profile,
            params.model.as_deref(),
            params.effort.as_deref(),
        ),
        Err(_) => (params.model.clone(), params.effort.clone()),
    };
    enrich_decision_reason(&mut decision, profile, model.as_deref(), effort.as_deref());
    Ok(DelegatedSelection {
        decision,
        model,
        effort,
        _reservation: Some(reservation),
    })
}

fn kind_offers_model(agents: &Agents, kind: &str, account: Option<&str>, model_id: &str) -> bool {
    if let Ok(view) = agents.agent_models(kind, account, false)
        && !view.models.is_empty()
    {
        let has_discovered = view
            .models
            .iter()
            .any(|m| m.source == ModelSource::Discovered);
        let authoritative = has_discovered
            && agents
                .declared_kind(kind)
                .ok()
                .and_then(|d| d.model)
                .and_then(|m| m.discover)
                .is_some_and(|d| d.format == ListingFormat::CodexAppServer);
        if view.models.iter().any(|m| {
            (!authoritative || m.source == ModelSource::Discovered)
                && (m.id == model_id || m.variants.iter().any(|v| v.id == model_id))
        }) {
            return true;
        }
        if authoritative {
            return false;
        }
    }
    agents.declared_kind(kind).ok().is_some_and(|decl| {
        decl.model.as_ref().is_some_and(|m| {
            m.choices.iter().any(|c| c.id == model_id)
                || m.discover
                    .as_ref()
                    .is_some_and(|d| d.variant_planners.iter().any(|vp| vp.variant == model_id))
        })
    })
}

/// Selects the best installed agent kind, model, and effort for a Bot Teams Swarm ephemeral worker, reusing the exact
/// same quota, reset-horizon, active-load, and task-profile logic as `agent.delegate`.
#[expect(
    clippy::too_many_arguments,
    reason = "shared swarm worker selector across store, agents, subtask context, usage snapshots, batch load, and exclusions"
)]
pub(super) fn route_swarm_worker(
    agents: &Agents,
    store: &Store,
    project_id: Option<&str>,
    role: &str,
    brief: &str,
    read_only: bool,
    fallback_kind: &str,
    fallback_model: Option<&str>,
    fallback_effort: Option<&str>,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
    exclude_kinds: &[&str],
) -> Result<SwarmWorkerSelection, ErrorBody> {
    let profile = TaskProfile::assess(brief, Some(role), read_only);
    let tier = profile.tier();
    let pool = agents.routable_kinds(project_id).map_err(ErrorBody::from)?;
    let candidates: Vec<KindCandidate> = pool
        .into_iter()
        .filter(|entry| {
            !exclude_kinds
                .iter()
                .any(|ex| ex.eq_ignore_ascii_case(&entry.kind))
        })
        .map(|entry| KindCandidate {
            kind: entry.kind,
            account: entry.account,
        })
        .collect();
    let default = default_kind(store)?;
    if !candidates.is_empty()
        && let Ok((winner, decision)) = decide_for_kinds_with_profile(
            &candidates,
            fallback_kind,
            &default,
            snapshots,
            now_ms,
            batch_loads,
            Some((tier, read_only)),
        )
    {
        tracing::debug!(
            kind = %winner.kind,
            role,
            read_only,
            note = %decision_note(&decision),
            "swarm worker auto-routed"
        );
        let winner_account = candidates
            .iter()
            .find(|c| c.kind == winner.kind)
            .and_then(|c| c.account.as_deref());
        let (model, effort) = match agents.declared_kind(&winner.kind) {
            Ok(decl) => select_model_and_effort_for_agents(
                agents,
                &decl,
                winner_account,
                profile,
                None,
                None,
            ),
            Err(_) => (None, None),
        };
        return Ok(SwarmWorkerSelection {
            kind: winner.kind,
            model,
            effort,
            tier,
        });
    }
    let (model, effort) = match agents.declared_kind(fallback_kind) {
        Ok(decl) => select_model_and_effort_for_agents(
            agents,
            &decl,
            None,
            profile,
            fallback_model,
            fallback_effort,
        ),
        Err(_) => (
            fallback_model.map(str::to_owned),
            fallback_effort.map(str::to_owned),
        ),
    };
    Ok(SwarmWorkerSelection {
        kind: fallback_kind.to_owned(),
        model,
        effort,
        tier,
    })
}

/// Calibrated Teamwork task-profile classifier: prevents structured multi-line task briefs
/// (`title\nbody` with acceptance criteria or common backend words) from blanket-escalating
/// routine fixes/lints/contracts into `Heavy` + `xhigh` (aligning with Swarm's semantic calibration).
pub(super) fn assess_teamwork_task_profile(
    brief: &str,
    role: &str,
    read_only: bool,
) -> TaskProfile {
    let role_trimmed = role.trim();
    let lower = brief.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|t| !t.is_empty())
        .collect();
    let has_any = |needles: &[&str]| tokens.iter().any(|t| needles.contains(t));
    let contains_any = |phrases: &[&str]| phrases.iter().any(|p| lower.contains(p));

    let is_orchestrator = role_trimmed.eq_ignore_ascii_case("orchestrator")
        || role_trimmed.eq_ignore_ascii_case("coordinator");
    let is_success_auditor = role_trimmed.eq_ignore_ascii_case("success_auditor")
        || role_trimmed.eq_ignore_ascii_case("success-auditor");
    let is_audit_review = role_trimmed.eq_ignore_ascii_case("auditor")
        || role_trimmed.eq_ignore_ascii_case("critic")
        || role_trimmed.eq_ignore_ascii_case("challenger");
    let is_explorer = role_trimmed.eq_ignore_ascii_case("explorer");

    if is_orchestrator || is_success_auditor {
        return TaskProfile {
            complexity: TaskLevel::High,
            error_impact: TaskLevel::Medium,
            verifiability: TaskLevel::High,
            ambiguity: TaskLevel::Low,
        };
    }

    let deep_heavy_tokens = [
        "architecture",
        "arquitectura",
        "redesign",
        "rediseñar",
        "redisenar",
        "deadlock",
        "concurrency",
        "concurrencia",
        "mutex",
        "security",
        "seguridad",
        "vulnerability",
        "vulnerabilidad",
        "oauth",
        "encrypt",
        "encryption",
        "migration",
        "migracion",
        "migración",
        "protocol",
        "protocolo",
        "distributed",
        "distribuido",
        "corruption",
        "corrupt",
    ];
    let deep_heavy_phrases = [
        "race condition",
        "state machine",
        "root cause",
        "root-cause",
        "causa raiz",
        "causa raíz",
        "memory leak",
        "async ordering",
        "cross-crate",
        "multi-crate",
        "deep architecture",
    ];
    let is_deep_heavy = has_any(&deep_heavy_tokens) || contains_any(&deep_heavy_phrases);

    if is_audit_review {
        return if is_deep_heavy {
            TaskProfile {
                complexity: TaskLevel::High,
                error_impact: TaskLevel::Medium,
                verifiability: TaskLevel::High,
                ambiguity: TaskLevel::Low,
            }
        } else {
            TaskProfile {
                complexity: TaskLevel::Medium,
                error_impact: TaskLevel::Medium,
                verifiability: TaskLevel::High,
                ambiguity: TaskLevel::Low,
            }
        };
    }

    if is_explorer {
        return if is_deep_heavy {
            TaskProfile {
                complexity: TaskLevel::Medium,
                error_impact: TaskLevel::Low,
                verifiability: TaskLevel::Medium,
                ambiguity: TaskLevel::Medium,
            }
        } else {
            TaskProfile {
                complexity: TaskLevel::Low,
                error_impact: TaskLevel::Low,
                verifiability: TaskLevel::High,
                ambiguity: TaskLevel::Low,
            }
        };
    }

    let routine_light_tokens = [
        "typo",
        "typos",
        "readme",
        "changelog",
        "docs",
        "comment",
        "comments",
        "fmt",
        "format",
        "formatting",
    ];
    let code_logic_tokens = [
        "implement",
        "implementa",
        "implementar",
        "fix",
        "corrige",
        "refactor",
        "migration",
        "schema",
        "endpoint",
        "service",
        "handler",
        "query",
        "ledger",
        "auth",
        "billing",
        "webhook",
        "test",
        "tests",
    ];

    if read_only || (has_any(&routine_light_tokens) && !has_any(&code_logic_tokens)) {
        return TaskProfile {
            complexity: TaskLevel::Low,
            error_impact: TaskLevel::Low,
            verifiability: TaskLevel::High,
            ambiguity: TaskLevel::Low,
        };
    }

    if is_deep_heavy {
        let critical_xhigh =
            has_any(&["security", "seguridad", "deadlock", "corruption", "encrypt"])
                && (lower.contains('?')
                    || contains_any(&["root cause", "race condition", "systemic", "production"]));
        return TaskProfile {
            complexity: TaskLevel::High,
            error_impact: if critical_xhigh {
                TaskLevel::High
            } else {
                TaskLevel::Medium
            },
            verifiability: TaskLevel::High,
            ambiguity: TaskLevel::Low,
        };
    }

    // Standard coding / bugfix / lint / contract / test worker tasks stay Balanced (`medium`).
    TaskProfile {
        complexity: TaskLevel::Medium,
        error_impact: TaskLevel::Medium,
        verifiability: TaskLevel::High,
        ambiguity: TaskLevel::Low,
    }
}

/// Selects the best installed agent kind, model, and effort for a Teamwork worker (`teamwork/1`, decisions 0259
/// & 0260), reusing `decide_for_kinds_with_balance`, `assess_teamwork_task_profile`, active working counts, and
/// `UsageBook` snapshots (excluding kinds at `>= 90%` utilization and preferring Frontier-tier agents for heavy or
/// writing work).
#[expect(
    clippy::too_many_arguments,
    reason = "shared teamwork selector across agents, store, task context, usage snapshots, batch loads, and exclusions"
)]
pub(crate) fn route_teamwork_worker(
    agents: &Agents,
    store: &Store,
    project_id: Option<&str>,
    role: &str,
    brief: &str,
    read_only: bool,
    fallback_kind: Option<&str>,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
    exclude_kinds: &[&str],
    reserve: bool,
) -> Result<TeamworkWorkerSelection, ErrorBody> {
    route_teamwork_worker_balanced(
        agents,
        store,
        project_id,
        role,
        brief,
        read_only,
        fallback_kind,
        explicit_model,
        explicit_effort,
        snapshots,
        now_ms,
        batch_loads,
        exclude_kinds,
        reserve,
        None,
    )
}

/// [`route_teamwork_worker`] with SW-02 Teamwork wave balancing (`max_parallel` per-kind cap, Run-history
/// fairness penalty, unbiased tie-breaking, and structured `decision_note`, decision 0260).
#[expect(
    clippy::too_many_arguments,
    reason = "shared balanced teamwork selector across agents, store, task context, usage snapshots, loads, exclusions, and run balance"
)]
pub(crate) fn route_teamwork_worker_balanced(
    agents: &Agents,
    store: &Store,
    project_id: Option<&str>,
    role: &str,
    brief: &str,
    read_only: bool,
    fallback_kind: Option<&str>,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
    exclude_kinds: &[&str],
    reserve: bool,
    balance: Option<&TeamworkBalance>,
) -> Result<TeamworkWorkerSelection, ErrorBody> {
    let profile = assess_teamwork_task_profile(brief, role, read_only);
    let pool = agents.routable_kinds(project_id).map_err(ErrorBody::from)?;
    let candidates: Vec<KindCandidate> = pool
        .into_iter()
        .filter(|entry| {
            !exclude_kinds
                .iter()
                .any(|ex| ex.eq_ignore_ascii_case(&entry.kind))
        })
        .map(|entry| KindCandidate {
            kind: entry.kind,
            account: entry.account,
        })
        .collect();
    if candidates.is_empty() {
        return Err(ErrorBody::new(
            codes::AGENT_NO_ELIGIBLE_AGENT,
            "no eligible installed agent kind is available for teamwork dispatch",
        ));
    }
    let default = default_kind(store)?;
    let fallback = fallback_kind.unwrap_or(&default);
    let ignored_sessions = balance.map(|b| &b.ignored_session_ids);
    let mut combined_loads: HashMap<String, usize> = HashMap::new();
    for (session_id, kind) in agents.active_working_session_kinds() {
        if ignored_sessions.is_some_and(|ignored| ignored.contains(&session_id)) {
            continue;
        }
        *combined_loads.entry(kind).or_insert(0) += 1;
    }
    {
        let reserved = ACTIVE_DELEGATE_RESERVATIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (kind, count) in reserved.iter() {
            *combined_loads.entry(kind.clone()).or_insert(0) += *count;
        }
    }
    for (kind, count) in batch_loads {
        *combined_loads.entry(kind.clone()).or_insert(0) += *count;
    }
    let (winner, mut decision) = decide_for_kinds_with_balance(
        &candidates,
        fallback,
        &default,
        snapshots,
        now_ms,
        &combined_loads,
        Some((profile.tier(), read_only)),
        balance,
    )?;
    let reservation = reserve.then(|| KindReservation::acquire(&winner.kind));
    let winner_account = candidates
        .iter()
        .find(|c| c.kind == winner.kind)
        .and_then(|c| c.account.as_deref());
    let (model, effort) = select_model_and_effort_for_kind_profile(
        agents,
        &winner.kind,
        winner_account,
        profile,
        explicit_model,
        explicit_effort,
    );
    enrich_decision_reason(&mut decision, profile, model.as_deref(), effort.as_deref());
    let note = decision_note(&decision);
    tracing::info!(
        kind = %winner.kind,
        model = ?model,
        effort = ?effort,
        role,
        read_only,
        utilization_pct = decision.utilization_pct,
        tie_break = ?decision.tie_break_used,
        note = %note,
        "teamwork worker auto-routed"
    );
    Ok(TeamworkWorkerSelection {
        kind: winner.kind,
        model,
        effort,
        decision,
        decision_note: note,
        _reservation: reservation,
    })
}

fn select_model_and_effort_for_kind_profile(
    agents: &Agents,
    kind: &str,
    account: Option<&str>,
    profile: TaskProfile,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    match agents.declared_kind(kind) {
        Ok(decl) => select_model_and_effort_for_agents(
            agents,
            &decl,
            account,
            profile,
            explicit_model,
            explicit_effort,
        ),
        Err(_) => (
            explicit_model.map(str::to_owned),
            explicit_effort.map(str::to_owned),
        ),
    }
}

/// Resolves the calibrated model and effort for a Teamwork dispatch or rotation
/// even when the caller pinned an explicit `--kind` rather than `"auto"`.
#[expect(
    clippy::too_many_arguments,
    reason = "teamwork dispatch and rotation pass explicit role, brief, and overrides together"
)]
pub(crate) fn select_teamwork_model_and_effort(
    agents: &Agents,
    kind: &str,
    account: Option<&str>,
    role: &str,
    brief: &str,
    read_only: bool,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let profile = assess_teamwork_task_profile(brief, role, read_only);
    select_model_and_effort_for_kind_profile(
        agents,
        kind,
        account,
        profile,
        explicit_model,
        explicit_effort,
    )
}

/// Shared selector over already-materialized [`AgentKind`] views (used by Swarm routing tests & diagnostics).
#[expect(
    clippy::too_many_arguments,
    reason = "shared selector over AgentKind views for Swarm routing without duplicated logic"
)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn route_swarm_worker_views(
    available_kinds: &[AgentKind],
    role: Option<&str>,
    brief: &str,
    read_only: bool,
    fallback_kind: &str,
    fallback_model: Option<&str>,
    fallback_effort: Option<&str>,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
    exclude_kinds: &[&str],
) -> SwarmWorkerSelection {
    let profile = TaskProfile::assess(brief, role, read_only);
    let tier = profile.tier();
    let enabled: Vec<&AgentKind> = available_kinds
        .iter()
        .filter(|k| {
            k.package.state == PackageState::Enabled
                && k.problems.is_empty()
                && !exclude_kinds
                    .iter()
                    .any(|ex| ex.eq_ignore_ascii_case(&k.id))
        })
        .collect();
    let installed: Vec<&AgentKind> = enabled.iter().copied().filter(|k| k.installed).collect();
    let pool = if !installed.is_empty() {
        installed
    } else {
        enabled
    };
    let candidates: Vec<KindCandidate> = pool
        .iter()
        .map(|k| KindCandidate {
            kind: k.id.clone(),
            account: None,
        })
        .collect();
    if !candidates.is_empty()
        && let Ok((winner, _)) = decide_for_kinds_with_profile(
            &candidates,
            fallback_kind,
            fallback_kind,
            snapshots,
            now_ms,
            batch_loads,
            Some((tier, read_only)),
        )
        && let Some(kind_view) = pool.iter().find(|k| k.id == winner.kind)
    {
        let (model, effort) = select_model_and_effort_for_view(kind_view, profile);
        return SwarmWorkerSelection {
            kind: kind_view.id.clone(),
            model,
            effort,
            tier,
        };
    }
    let resolved_fallback = available_kinds
        .iter()
        .find(|k| {
            !exclude_kinds
                .iter()
                .any(|ex| ex.eq_ignore_ascii_case(&k.id))
        })
        .map_or_else(|| fallback_kind.to_owned(), |k| k.id.clone());
    SwarmWorkerSelection {
        kind: resolved_fallback,
        model: fallback_model.map(str::to_owned),
        effort: fallback_effort
            .map(str::to_owned)
            .or_else(|| Some(profile.desired_effort().to_owned())),
        tier,
    }
}

/// Computes the automatic routing decision for `team.delegate --auto` among startable teammate bots.
pub(super) fn route_team_delegate(
    candidates: &[BotCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<(BotRow, AutoRouteDecision), ErrorBody> {
    decide_for_bots(candidates, parent_kind, default_kind, snapshots, now_ms)
}

/// Formats a single-line run note recording the routing decision.
pub(crate) fn decision_note(decision: &AutoRouteDecision) -> String {
    format!(
        "Auto-routed to {} ({})",
        decision.chosen_kind, decision.reason
    )
}

/// Selects `(model, effort)` for an explicit `kind` when either `explicit_model` or `explicit_effort` is `None`,
/// assessing the prompt with [`TaskProfile::assess`] and combining live-discovered models with declared choices.
pub(super) fn select_options_for_kind(
    agents: &Agents,
    kind: &str,
    prompt: &str,
    role: Option<&str>,
    read_only: bool,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    if explicit_model.is_some() && explicit_effort.is_some() {
        return (
            explicit_model.map(str::to_owned),
            explicit_effort.map(str::to_owned),
        );
    }
    let profile = TaskProfile::assess(prompt, role, read_only);
    match agents.declared_kind(kind) {
        Ok(decl) => select_model_and_effort_for_agents(
            agents,
            &decl,
            None,
            profile,
            explicit_model,
            explicit_effort,
        ),
        Err(_) => (
            explicit_model.map(str::to_owned),
            explicit_effort.map(str::to_owned),
        ),
    }
}

/// Selects a valid `(model, effort)` pair for `decl` matching `profile`, combining live-discovered models from
/// [`Agents::agent_models`] with `decl.model.choices` and preserving any caller-supplied explicit values.
pub(super) fn select_model_and_effort_for_agents(
    agents: &Agents,
    decl: &KindDecl,
    account: Option<&str>,
    profile: TaskProfile,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let listed = agents
        .agent_models(&decl.id, account, false)
        .ok()
        .map(|view| view.models)
        .unwrap_or_default();
    select_model_and_effort_with_listed(decl, &listed, profile, explicit_model, explicit_effort)
}

/// Selects a valid `(model, effort)` pair for `decl` matching `profile`, preserving any caller-supplied explicit values.
#[cfg(test)]
pub(super) fn select_model_and_effort(
    decl: &KindDecl,
    profile: TaskProfile,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    select_model_and_effort_with_listed(decl, &[], profile, explicit_model, explicit_effort)
}

pub(super) fn select_model_and_effort_with_listed(
    decl: &KindDecl,
    listed: &[AgentModel],
    profile: TaskProfile,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let model = match explicit_model {
        Some(m) => Some(m.to_owned()),
        None => choose_model_for_tier(decl, listed, profile.tier()),
    };
    let effort = match explicit_effort {
        Some(e) => Some(e.to_owned()),
        None => choose_effort_for_profile(decl, listed, model.as_deref(), profile),
    };
    if decl
        .option_args(model.as_deref(), effort.as_deref())
        .is_ok()
    {
        return (model, effort);
    }
    if decl.option_args(model.as_deref(), None).is_ok() {
        return (model, None);
    }
    if decl.option_args(None, effort.as_deref()).is_ok() {
        return (None, effort);
    }
    (None, None)
}

fn has_model_token(id: &str, label: &str, keywords: &[&str]) -> bool {
    let lower_id = id.to_ascii_lowercase();
    let lower_label = label.to_ascii_lowercase();
    lower_id
        .split(|c: char| !c.is_ascii_alphanumeric())
        .chain(lower_label.split(|c: char| !c.is_ascii_alphanumeric()))
        .any(|token| !token.is_empty() && keywords.contains(&token))
}

fn has_model_prefix(id: &str, label: &str, prefixes: &[&str]) -> bool {
    let lower_id = id.to_ascii_lowercase();
    let lower_label = label.to_ascii_lowercase();
    lower_id
        .split(|c: char| !c.is_ascii_alphanumeric())
        .chain(lower_label.split(|c: char| !c.is_ascii_alphanumeric()))
        .any(|token| !token.is_empty() && prefixes.iter().any(|prefix| token.starts_with(prefix)))
}

fn is_lightweight_model(id: &str, label: &str, efforts: Option<&[String]>) -> bool {
    if efforts.is_some_and(|list| list.is_empty()) {
        return true;
    }
    has_model_token(
        id,
        label,
        &["haiku", "mini", "nano", "flash", "lite", "luna", "fast"],
    ) || has_model_prefix(id, label, &["gemma", "mimo"])
}

fn is_heavy_model(id: &str, label: &str) -> bool {
    has_model_token(
        id,
        label,
        &[
            "opus", "astra", "ultra", "pro", "fable", "max", "neon", "carbon",
        ],
    )
}

fn is_deepseek_pro(id: &str, label: &str) -> bool {
    has_model_prefix(id, label, &["deepseek"]) && has_model_token(id, label, &["pro"])
}

fn is_legacy_qwen36(id: &str, label: &str) -> bool {
    id.to_ascii_lowercase().contains("qwen3.6") || label.to_ascii_lowercase().contains("qwen3.6")
}

/// Smaller fallback models inside the Balanced band (`Terra`, `Helium`, `Hydrogen`, `Qwen3.8-Max`,
/// `GLM5.3`, `HY4`) compensate by promoting `medium` desired effort up to `high`.
fn needs_balanced_high_effort(model_id: &str) -> bool {
    has_model_token(model_id, "", &["terra", "helium", "hydrogen", "hy4"])
        || (has_model_prefix(model_id, "", &["qwen"]) && has_model_token(model_id, "", &["max"]))
        || (has_model_prefix(model_id, "", &["glm"]) && !has_model_token(model_id, "", &["flash"]))
        || is_deepseek_pro(model_id, "")
}

fn model_rank(
    id: &str,
    label: &str,
    is_default: bool,
    efforts: Option<&[String]>,
    tier: TaskTier,
) -> u8 {
    let has = |tokens: &[&str]| has_model_token(id, label, tokens);
    let has_prefix = |prefixes: &[&str]| has_model_prefix(id, label, prefixes);
    let lightweight = is_lightweight_model(id, label, efforts);
    let heavy = is_heavy_model(id, label);
    let fable = has(&["fable"]);
    let deepseek_pro = is_deepseek_pro(id, label);
    let legacy_qwen36 = is_legacy_qwen36(id, label);
    let gemini_flash = has_prefix(&["gemini"]) && has(&["flash"]);
    let primary_flash = has(&["haiku", "luna"])
        || (!has_prefix(&["mimo"])
            && (gemini_flash || (has_prefix(&["deepseek", "qwen", "glm"]) && has(&["flash"]))));
    let small_mid_fallback = has(&["hydrogen", "terra", "mini", "nano", "lite", "fast"])
        || efforts.is_some_and(|list| list.is_empty());

    match tier {
        TaskTier::Heavy => {
            if (!fable && has(&["opus"]))
                || has(&["astra", "neon"])
                || (has_prefix(&["kimi"]) && has(&["pro"]))
            {
                0
            } else if has(&["carbon"]) || (has_prefix(&["qwen"]) && has(&["max"])) {
                1
            } else if (!lightweight && has_prefix(&["glm"])) || has(&["hy4"]) {
                2
            } else if heavy && !fable && !deepseek_pro {
                3
            } else if fable || deepseek_pro {
                4
            } else if has(&["sonnet", "sol", "terra"]) {
                5
            } else {
                9
            }
        }
        TaskTier::Balanced => {
            if (is_default && !lightweight && !fable && !deepseek_pro && !legacy_qwen36)
                || has(&["sol", "neon"])
                || (has_prefix(&["kimi"]) && has(&["pro"]))
            {
                0
            } else if has(&["sonnet", "terra", "helium"])
                || (has_prefix(&["qwen"]) && has(&["max"]))
            {
                1
            } else if has(&["hydrogen"]) || (!lightweight && has_prefix(&["glm"])) || has(&["hy4"])
            {
                2
            } else if !lightweight && !heavy && !legacy_qwen36 {
                3
            } else if heavy && !fable && !deepseek_pro {
                4
            } else if fable || deepseek_pro || legacy_qwen36 {
                5
            } else {
                9
            }
        }
        TaskTier::Lightweight => {
            if primary_flash {
                0
            } else if has(&["helium"]) {
                1
            } else if small_mid_fallback && !has_prefix(&["gemma", "mimo"]) && !has(&["hy4"]) {
                2
            } else if has(&["sol"])
                || (!heavy
                    && !has_prefix(&["gemma", "mimo"])
                    && !has(&["hy4"])
                    && !legacy_qwen36
                    && !deepseek_pro)
            {
                3
            } else if has_prefix(&["gemma", "mimo"])
                || has(&["hy4"])
                || legacy_qwen36
                || deepseek_pro
            {
                4
            } else {
                5
            }
        }
    }
}

fn choose_model_from_choices<T>(
    choices: &[T],
    tier: TaskTier,
    id: impl Fn(&T) -> &str,
    label: impl Fn(&T) -> &str,
    default: impl Fn(&T) -> bool,
    efforts: impl Fn(&T) -> Option<&[String]>,
) -> Option<&T> {
    choices
        .iter()
        .enumerate()
        .min_by_key(|(idx, choice)| {
            (
                model_rank(
                    id(choice),
                    label(choice),
                    default(choice),
                    efforts(choice),
                    tier,
                ),
                *idx,
            )
        })
        .map(|(_, choice)| choice)
}

fn pick_effort_from_levels(
    allowed_levels: &[&str],
    model_efforts: Option<&[String]>,
    default_effort: Option<&str>,
    profile: TaskProfile,
    selected_model: Option<&str>,
) -> Option<String> {
    if model_efforts.is_some_and(|allowed| allowed.is_empty()) || allowed_levels.is_empty() {
        return None;
    }
    let filtered: Vec<&str> = allowed_levels
        .iter()
        .copied()
        .filter(|id| model_efforts.is_none_or(|allowed| allowed.iter().any(|a| a == id)))
        .collect();
    if filtered.is_empty() {
        return None;
    }
    let mut wanted = profile.desired_effort();
    if profile.tier() == TaskTier::Balanced
        && wanted == "medium"
        && selected_model.is_some_and(needs_balanced_high_effort)
    {
        wanted = "high";
    }
    let preference: &[&str] = match wanted {
        "xhigh" => &["xhigh", "high", "max", "medium"],
        "high" => &["high", "xhigh", "medium", "max"],
        "medium" => &["medium", "high", "low"],
        _ => &["low", "minimal", "medium"],
    };
    preference
        .iter()
        .find(|&&wanted| filtered.contains(&wanted))
        .map(|&id| id.to_owned())
        .or_else(|| {
            default_effort
                .filter(|d| filtered.contains(d))
                .map(str::to_owned)
        })
        .or_else(|| filtered.first().map(|&id| id.to_owned()))
}

#[cfg_attr(not(test), allow(dead_code))]
fn select_model_and_effort_for_view(
    kind: &AgentKind,
    profile: TaskProfile,
) -> (Option<String>, Option<String>) {
    let choices = kind
        .model
        .as_ref()
        .map(|m| m.choices.as_slice())
        .unwrap_or(&[]);
    let chosen = choose_model_from_choices(
        choices,
        profile.tier(),
        |c| c.id.as_str(),
        |c| c.label.as_str(),
        |c| c.default,
        |c| c.efforts.as_deref(),
    );
    let model = chosen.map(|c| c.id.clone());
    let model_efforts = chosen.and_then(|c| c.efforts.as_deref());
    let levels: Vec<&str> = match model_efforts {
        Some(list) => list.iter().map(String::as_str).collect(),
        None => kind
            .effort
            .as_ref()
            .map(|e| e.levels.iter().map(|l| l.id.as_str()).collect())
            .unwrap_or_default(),
    };
    let default_effort = chosen
        .and_then(|c| c.default_effort.as_deref())
        .or_else(|| kind.effort.as_ref().and_then(|e| e.default.as_deref()));
    let effort = pick_effort_from_levels(
        &levels,
        model_efforts,
        default_effort,
        profile,
        model.as_deref(),
    );
    (model, effort)
}

fn choose_model_for_tier(decl: &KindDecl, listed: &[AgentModel], tier: TaskTier) -> Option<String> {
    let model_decl = decl.model.as_ref()?;
    let authoritative_discovered = model_decl
        .discover
        .as_ref()
        .is_some_and(|discover| discover.format == ListingFormat::CodexAppServer);
    if !listed.is_empty() {
        let mut standalone: Vec<&AgentModel> = listed
            .iter()
            .filter(|m| m.variants.is_empty() && decl.option_args(Some(&m.id), None).is_ok())
            .collect();
        if authoritative_discovered {
            let discovered: Vec<&AgentModel> = standalone
                .iter()
                .copied()
                .filter(|m| m.source == ModelSource::Discovered)
                .collect();
            if !discovered.is_empty() {
                standalone = discovered;
            }
        }
        if let Some(prefix) = model_decl
            .discover
            .as_ref()
            .and_then(|discover| discover.featured_prefix.as_deref())
        {
            let prefix_lower = prefix.to_ascii_lowercase();
            let featured: Vec<&AgentModel> = standalone
                .iter()
                .copied()
                .filter(|m| m.id.to_ascii_lowercase().starts_with(&prefix_lower))
                .collect();
            if !featured.is_empty() {
                standalone = featured;
            }
        }
        if let Some(chosen) = choose_model_from_choices(
            &standalone,
            tier,
            |c| c.id.as_str(),
            |c| c.label.as_str(),
            |c| c.default,
            |c| c.efforts.as_deref(),
        ) {
            return Some(chosen.id.clone());
        }
    }
    choose_model_from_choices(
        &model_decl.choices,
        tier,
        |c| c.id.as_str(),
        |c| c.label.as_str(),
        |c| c.default,
        |c| c.efforts.as_deref(),
    )
    .map(|c| c.id.clone())
}

fn choose_effort_for_profile(
    decl: &KindDecl,
    listed: &[AgentModel],
    selected_model: Option<&str>,
    profile: TaskProfile,
) -> Option<String> {
    let effort_decl = decl.effort.as_ref()?;
    let listed_choice =
        selected_model.and_then(|model_id| listed.iter().find(|m| m.id == model_id));
    let declared_choice = selected_model.and_then(|model_id| {
        decl.model
            .as_ref()
            .and_then(|m| m.choices.iter().find(|c| c.id == model_id))
    });
    let model_efforts = listed_choice
        .and_then(|m| m.efforts.as_deref())
        .or_else(|| declared_choice.and_then(|c| c.efforts.as_deref()));
    let default_effort = listed_choice
        .and_then(|m| m.default_effort.as_deref())
        .or(effort_decl.default.as_deref());
    let allowed_levels: Vec<&str> = effort_decl.levels.iter().map(|l| l.id.as_str()).collect();
    pick_effort_from_levels(
        &allowed_levels,
        model_efforts,
        default_effort,
        profile,
        selected_model,
    )
}

fn enrich_decision_reason(
    decision: &mut AutoRouteDecision,
    profile: TaskProfile,
    model: Option<&str>,
    effort: Option<&str>,
) {
    let mut extras = Vec::new();
    if let Some(model) = model {
        extras.push(format!("model={model}"));
    }
    if let Some(effort) = effort {
        extras.push(format!("effort={effort}"));
    }
    extras.push(format!("profile={}", profile.label()));
    if !extras.is_empty() {
        decision.reason = format!("{}; {}", decision.reason, extras.join(", "));
    }
}

/// Pure routing decision over candidate agent kinds.
#[cfg(test)]
pub(super) fn decide_for_kinds(
    candidates: &[KindCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<AutoRouteDecision, ErrorBody> {
    let empty_loads = HashMap::new();
    let (_, decision) = decide_for_kinds_with_loads(
        candidates,
        parent_kind,
        default_kind,
        snapshots,
        now_ms,
        &empty_loads,
    )?;
    Ok(decision)
}

#[cfg(test)]
fn decide_for_kinds_with_loads(
    candidates: &[KindCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
) -> Result<(ScoredCandidate, AutoRouteDecision), ErrorBody> {
    decide_for_kinds_with_profile(
        candidates,
        parent_kind,
        default_kind,
        snapshots,
        now_ms,
        batch_loads,
        None,
    )
}

fn decide_for_kinds_with_profile(
    candidates: &[KindCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
    task_context: Option<(TaskTier, bool)>,
) -> Result<(ScoredCandidate, AutoRouteDecision), ErrorBody> {
    decide_for_kinds_with_balance(
        candidates,
        parent_kind,
        default_kind,
        snapshots,
        now_ms,
        batch_loads,
        task_context,
        None,
    )
}

/// Pure SW-02 balanced routing decision over candidate agent kinds with optional per-kind wave cap,
/// run-history fairness penalty, and deterministic unbiased tie-breaking (decision 0260).
#[expect(
    clippy::too_many_arguments,
    reason = "pure deterministic routing decision taking candidates, context, snapshots, loads, profile, and Teamwork balance"
)]
fn decide_for_kinds_with_balance(
    candidates: &[KindCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
    batch_loads: &HashMap<String, usize>,
    task_context: Option<(TaskTier, bool)>,
    balance: Option<&TeamworkBalance>,
) -> Result<(ScoredCandidate, AutoRouteDecision), ErrorBody> {
    let prefer_frontier = matches!(task_context, Some((TaskTier::Heavy, _) | (_, false)));
    let mut scored: Vec<ScoredCandidate> = candidates
        .iter()
        .map(|candidate| {
            let usage =
                lookup_account_usage(snapshots, &candidate.kind, candidate.account.as_deref());
            let load = batch_loads.get(&candidate.kind).copied().unwrap_or(0);
            let run_history = balance
                .and_then(|b| b.run_history.get(&candidate.kind).copied())
                .unwrap_or(0);
            build_scored(
                candidate.kind.clone(),
                None,
                None,
                0,
                load,
                run_history,
                score_usage(usage, now_ms, load, &candidate.kind, task_context),
            )
        })
        .collect();

    let mut per_kind_cap: Option<usize> = None;
    let mut cap_overflow = false;
    if let Some(bal) = balance {
        // Normalize run-history fairness relative to the least-used eligible candidate in the same
        // tier so long Runs never inflate Frontier pressure above Secondary fallbacks.
        let min_frontier_hist = scored
            .iter()
            .filter(|c| c.eligible && agent_tier(&c.kind) == AgentTier::Frontier)
            .map(|c| c.run_history)
            .min()
            .unwrap_or(0);
        let min_secondary_hist = scored
            .iter()
            .filter(|c| c.eligible && agent_tier(&c.kind) == AgentTier::Secondary)
            .map(|c| c.run_history)
            .min()
            .unwrap_or(0);
        for item in &mut scored {
            if !item.eligible {
                continue;
            }
            let min_hist = match agent_tier(&item.kind) {
                AgentTier::Frontier => min_frontier_hist,
                AgentTier::Secondary => min_secondary_hist,
            };
            let excess = item.run_history.saturating_sub(min_hist);
            if excess > 0 {
                let history_penalty =
                    ((excess as f64) * RUN_HISTORY_PENALTY_PCT).min(MAX_RUN_HISTORY_PENALTY_PCT);
                item.effective_pressure += history_penalty;
            }
        }

        // Per-kind concurrency cap for Teamwork waves: ceil(max_parallel / eligible_frontier_kinds)
        // when at least two eligible Frontier kinds have headroom, overflowing gracefully if every
        // eligible Frontier kind is already at or above the cap.
        let eligible_frontier_kinds = scored
            .iter()
            .filter(|c| c.eligible && agent_tier(&c.kind) == AgentTier::Frontier)
            .count();
        if bal.max_parallel > 0 && eligible_frontier_kinds >= 2 {
            let cap = bal.max_parallel.div_ceil(eligible_frontier_kinds);
            per_kind_cap = Some(cap);
            let any_uncapped_frontier = scored.iter().any(|c| {
                c.eligible && agent_tier(&c.kind) == AgentTier::Frontier && c.active_load < cap
            });
            if any_uncapped_frontier {
                for item in &mut scored {
                    if item.eligible
                        && agent_tier(&item.kind) == AgentTier::Frontier
                        && item.active_load >= cap
                    {
                        item.cap_exceeded = true;
                    }
                }
            } else {
                cap_overflow = true;
            }
        }

        // Deterministic per-tier modular rotation so equal-pressure, equal-history, equal-load ties
        // never systematically bias toward parent_kind or alphabetical `"antigravity"`.
        let mut frontier_kinds: Vec<String> = scored
            .iter()
            .filter(|c| c.eligible && agent_tier(&c.kind) == AgentTier::Frontier)
            .map(|c| c.kind.clone())
            .collect();
        frontier_kinds.sort();
        frontier_kinds.dedup();
        let mut secondary_kinds: Vec<String> = scored
            .iter()
            .filter(|c| c.eligible && agent_tier(&c.kind) == AgentTier::Secondary)
            .map(|c| c.kind.clone())
            .collect();
        secondary_kinds.sort();
        secondary_kinds.dedup();

        for item in &mut scored {
            let list = match agent_tier(&item.kind) {
                AgentTier::Frontier => &frontier_kinds,
                AgentTier::Secondary => &secondary_kinds,
            };
            let n = list.len();
            if n > 0
                && let Some(pos) = list.iter().position(|k| k == &item.kind)
            {
                let start = (bal.rotation_seed as usize) % n;
                item.rotation_rank = (pos + n - start) % n;
            }
        }
    }

    select_winner(
        scored,
        parent_kind,
        default_kind,
        false,
        prefer_frontier,
        balance.is_some(),
        per_kind_cap,
        cap_overflow,
    )
}

/// Pure routing decision over candidate teammate bots.
pub(super) fn decide_for_bots(
    candidates: &[BotCandidate],
    parent_kind: &str,
    default_kind: &str,
    snapshots: &[AccountUsage],
    now_ms: i64,
) -> Result<(BotRow, AutoRouteDecision), ErrorBody> {
    let scored: Vec<ScoredCandidate> = candidates
        .iter()
        .map(|candidate| {
            let usage =
                lookup_account_usage(snapshots, &candidate.bot.kind, candidate.account.as_deref());
            build_scored(
                candidate.bot.kind.clone(),
                Some(candidate.bot.name.clone()),
                Some(candidate.bot.clone()),
                candidate.competence_matches,
                0,
                0,
                score_usage(usage, now_ms, 0, &candidate.bot.kind, None),
            )
        })
        .collect();
    let (winner, decision) = select_winner(
        scored,
        parent_kind,
        default_kind,
        true,
        false,
        false,
        None,
        false,
    )?;
    let bot = winner.bot_row.expect("bot candidate always carries BotRow");
    Ok((bot, decision))
}

fn build_scored(
    kind: String,
    bot_name: Option<String>,
    bot_row: Option<BotRow>,
    competence_matches: usize,
    active_load: usize,
    run_history: usize,
    score: Score,
) -> ScoredCandidate {
    let eligible = score.utilization_pct < CUTOFF_UTILIZATION_PCT;
    let reason = if eligible {
        score.stale_fallback.then(|| score.detail.clone())
    } else {
        Some(format!(
            "{} ({:.1}% meets or exceeds {:.1}% cutoff)",
            score.detail, score.utilization_pct, CUTOFF_UTILIZATION_PCT
        ))
    };
    ScoredCandidate {
        kind,
        bot_name,
        bot_row,
        competence_matches,
        utilization_pct: score.utilization_pct,
        effective_pressure: score.effective_pressure,
        active_load,
        run_history,
        cap_exceeded: false,
        rotation_rank: 0,
        window: score.window,
        stale_fallback: score.stale_fallback,
        eligible,
        reason,
        detail: score.detail,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "sorts eligible and ineligible candidates with optional SW-02 balance and cap context"
)]
fn select_winner(
    scored: Vec<ScoredCandidate>,
    parent_kind: &str,
    default_kind: &str,
    with_bots: bool,
    prefer_frontier: bool,
    balanced: bool,
    per_kind_cap: Option<usize>,
    cap_overflow: bool,
) -> Result<(ScoredCandidate, AutoRouteDecision), ErrorBody> {
    let mut eligible: Vec<ScoredCandidate> = Vec::new();
    let mut ineligible: Vec<ScoredCandidate> = Vec::new();
    for item in scored {
        if item.eligible {
            eligible.push(item);
        } else {
            ineligible.push(item);
        }
    }
    eligible
        .sort_by(|a, b| cmp_candidates(a, b, parent_kind, default_kind, prefer_frontier, balanced));
    ineligible
        .sort_by(|a, b| cmp_candidates(a, b, parent_kind, default_kind, prefer_frontier, balanced));

    if eligible.is_empty() {
        return Err(no_eligible_agent_error(ineligible));
    }

    let winner = eligible[0].clone();
    let tie_break_used = detect_tie_break(
        &eligible,
        &winner,
        parent_kind,
        default_kind,
        with_bots,
        prefer_frontier,
        balanced,
    );
    let reason = build_reason(
        &winner,
        tie_break_used.as_deref(),
        balanced,
        per_kind_cap,
        cap_overflow,
    );

    let mut all_candidates = eligible;
    all_candidates.extend(ineligible);
    let candidates = all_candidates
        .into_iter()
        .map(ScoredCandidate::into_wire)
        .collect();

    let decision = AutoRouteDecision {
        chosen_kind: winner.kind.clone(),
        utilization_pct: winner.utilization_pct,
        window: winner.window.clone(),
        stale_fallback: winner.stale_fallback,
        tie_break_used,
        reason,
        candidates,
    };
    Ok((winner, decision))
}

fn cmp_candidates(
    a: &ScoredCandidate,
    b: &ScoredCandidate,
    parent_kind: &str,
    default_kind: &str,
    prefer_frontier: bool,
    balanced: bool,
) -> Ordering {
    let base = if balanced {
        a.cap_exceeded
            .cmp(&b.cap_exceeded)
            .then_with(|| a.effective_pressure.total_cmp(&b.effective_pressure))
    } else {
        a.effective_pressure.total_cmp(&b.effective_pressure)
    };
    let with_tier = base.then_with(|| {
        if prefer_frontier {
            (agent_tier(&a.kind) != AgentTier::Frontier)
                .cmp(&(agent_tier(&b.kind) != AgentTier::Frontier))
        } else {
            Ordering::Equal
        }
    });
    if balanced {
        with_tier
            .then_with(|| a.run_history.cmp(&b.run_history))
            .then_with(|| a.active_load.cmp(&b.active_load))
            .then_with(|| a.rotation_rank.cmp(&b.rotation_rank))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| b.competence_matches.cmp(&a.competence_matches))
            .then_with(|| a.bot_name.cmp(&b.bot_name))
    } else {
        with_tier
            .then_with(|| (a.kind != parent_kind).cmp(&(b.kind != parent_kind)))
            .then_with(|| (a.kind != default_kind).cmp(&(b.kind != default_kind)))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| b.competence_matches.cmp(&a.competence_matches))
            .then_with(|| a.bot_name.cmp(&b.bot_name))
    }
}

fn detect_tie_break(
    sorted_eligible: &[ScoredCandidate],
    winner: &ScoredCandidate,
    parent_kind: &str,
    default_kind: &str,
    with_bots: bool,
    prefer_frontier: bool,
    balanced: bool,
) -> Option<String> {
    let tied: Vec<&ScoredCandidate> = sorted_eligible
        .iter()
        .skip(1)
        .filter(|other| {
            (!balanced || other.cap_exceeded == winner.cap_exceeded)
                && other
                    .effective_pressure
                    .total_cmp(&winner.effective_pressure)
                    == Ordering::Equal
        })
        .collect();
    if tied.is_empty() {
        return None;
    }
    if with_bots && tied.iter().all(|other| other.kind == winner.kind) {
        if tied
            .iter()
            .any(|other| other.competence_matches < winner.competence_matches)
        {
            return Some("competence".to_owned());
        }
        return Some("bot_name".to_owned());
    }
    if prefer_frontier
        && agent_tier(&winner.kind) == AgentTier::Frontier
        && tied
            .iter()
            .any(|other| agent_tier(&other.kind) != AgentTier::Frontier)
    {
        if !balanced {
            return Some("frontier_tier".to_owned());
        }
        let same_tier: Vec<&ScoredCandidate> = tied
            .iter()
            .copied()
            .filter(|other| agent_tier(&other.kind) == AgentTier::Frontier)
            .collect();
        if same_tier.is_empty() {
            return Some("frontier_tier".to_owned());
        }
    }
    if balanced {
        let same_tier: Vec<&ScoredCandidate> = if prefer_frontier {
            tied.into_iter()
                .filter(|other| agent_tier(&other.kind) == agent_tier(&winner.kind))
                .collect()
        } else {
            tied
        };
        let after_hist: Vec<&ScoredCandidate> = same_tier
            .into_iter()
            .filter(|other| other.run_history == winner.run_history)
            .collect();
        if after_hist.is_empty() {
            return Some("run_history".to_owned());
        }
        let after_load: Vec<&ScoredCandidate> = after_hist
            .into_iter()
            .filter(|other| other.active_load == winner.active_load)
            .collect();
        if after_load.is_empty() {
            return Some("active_load".to_owned());
        }
        return Some("rotation".to_owned());
    }
    if winner.kind == parent_kind && tied.iter().any(|other| other.kind != parent_kind) {
        return Some("parent_kind".to_owned());
    }
    if winner.kind == default_kind && tied.iter().any(|other| other.kind != default_kind) {
        return Some("default_kind".to_owned());
    }
    Some("alphabetical".to_owned())
}

fn build_reason(
    winner: &ScoredCandidate,
    tie_break: Option<&str>,
    balanced: bool,
    per_kind_cap: Option<usize>,
    cap_overflow: bool,
) -> String {
    let mut base = if let Some(bot) = &winner.bot_name {
        format!("bot {bot} ({}) scored {}", winner.kind, winner.detail)
    } else {
        winner.detail.clone()
    };
    if balanced {
        let cap_info = match (per_kind_cap, cap_overflow) {
            (Some(cap), true) => format!(", cap={cap}/kind overflow"),
            (Some(cap), false) => format!(", cap={cap}/kind"),
            (None, _) => String::new(),
        };
        base = format!(
            "{base} [pressure={:.1}%, load={}, run_history={}{cap_info}]",
            winner.effective_pressure, winner.active_load, winner.run_history
        );
    }
    match tie_break {
        Some(rule) => format!("{base}; tie broken by {rule}"),
        None => base,
    }
}

fn no_eligible_agent_error(ineligible: Vec<ScoredCandidate>) -> ErrorBody {
    let message = if ineligible.is_empty() {
        "no eligible agent kind is available for automatic routing".to_owned()
    } else {
        format!(
            "every eligible agent kind is at or above {:.0}% quota utilization; automatic routing refused rather than exceeding the guard",
            CUTOFF_UTILIZATION_PCT
        )
    };
    let wire: Vec<AutoRouteCandidate> = ineligible
        .into_iter()
        .map(ScoredCandidate::into_wire)
        .collect();
    let mut error = ErrorBody::new(codes::AGENT_NO_ELIGIBLE_AGENT, message);
    error.data = Some(serde_json::json!({
        "cutoff_pct": CUTOFF_UTILIZATION_PCT,
        "candidates": wire,
    }));
    error
}

/// Finds the cached `AccountUsage` for `(kind, account)`, falling back to `HOST_ACCOUNT` when `account` is `None`.
pub(super) fn lookup_account_usage<'a>(
    snapshots: &'a [AccountUsage],
    kind: &str,
    account: Option<&str>,
) -> Option<&'a AccountUsage> {
    let target = account.unwrap_or(HOST_ACCOUNT);
    snapshots
        .iter()
        .find(|usage| usage.kind == kind && usage.account == target)
}

fn capability_penalty(kind: &str, task_context: Option<(TaskTier, bool)>) -> f64 {
    let Some((tier, read_only)) = task_context else {
        return 0.0;
    };
    if agent_tier(kind) == AgentTier::Frontier {
        return 0.0;
    }
    match tier {
        TaskTier::Heavy => SECONDARY_HEAVY_PENALTY_PCT,
        TaskTier::Balanced if !read_only => SECONDARY_WRITE_BALANCED_PENALTY_PCT,
        TaskTier::Balanced => SECONDARY_READONLY_BALANCED_PENALTY_PCT,
        TaskTier::Lightweight => 0.0,
    }
}

/// Scores a single cached `AccountUsage` using remaining quota, reset horizon, active batch load, and capability tier.
fn score_usage(
    usage: Option<&AccountUsage>,
    now_ms: i64,
    batch_load: usize,
    kind: &str,
    task_context: Option<(TaskTier, bool)>,
) -> Score {
    let per_load = match agent_tier(kind) {
        AgentTier::Frontier => BATCH_LOAD_PENALTY_PCT,
        AgentTier::Secondary if task_context.is_some() => SECONDARY_BATCH_LOAD_PENALTY_PCT,
        AgentTier::Secondary => BATCH_LOAD_PENALTY_PCT,
    };
    let load_penalty = (batch_load as f64) * per_load + capability_penalty(kind, task_context);
    let Some(usage) = usage else {
        return fallback_score(
            "no cached usage reading; using 60.0% absent fallback",
            load_penalty,
        );
    };
    match usage.state {
        UsageState::Ok => {
            if is_stale(usage, now_ms) {
                return fallback_score(
                    "cached usage reading is stale; using 60.0% fallback",
                    load_penalty,
                );
            }
            match extract_window(&usage.windows) {
                Some(picked) => {
                    let reset_adj =
                        reset_adjustment(picked.resets_at_ms, picked.duration_ms, now_ms);
                    let detail = match picked.resets_at_ms {
                        Some(resets_at) if resets_at > now_ms => {
                            let mins = (resets_at - now_ms) / MINUTE_MS;
                            format!(
                                "{:.1}% {} utilized (resets in {mins}m)",
                                picked.pct, picked.label
                            )
                        }
                        _ => format!("{:.1}% {} utilized", picked.pct, picked.label),
                    };
                    Score {
                        utilization_pct: picked.pct,
                        effective_pressure: picked.pct + reset_adj + load_penalty,
                        window: Some(picked.label.to_owned()),
                        stale_fallback: false,
                        detail,
                    }
                }
                None => fallback_score(
                    "cached usage reading has no 5h, weekly, or 30d window; using 60.0% fallback",
                    load_penalty,
                ),
            }
        }
        UsageState::Error | UsageState::Refreshing => {
            let recent = usage
                .windows_read_at_ms
                .is_some_and(|read| now_ms - read <= kept_limit_ms(usage));
            if recent && let Some(picked) = extract_window(&usage.windows) {
                let reset_adj = reset_adjustment(picked.resets_at_ms, picked.duration_ms, now_ms);
                return Score {
                    utilization_pct: picked.pct,
                    effective_pressure: picked.pct + reset_adj + load_penalty,
                    window: Some(picked.label.to_owned()),
                    stale_fallback: false,
                    detail: format!(
                        "{:.1}% {} utilized (recent kept reading)",
                        picked.pct, picked.label
                    ),
                };
            }
            fallback_score(
                "usage reading is in error without a usable recent reading; using 60.0% fallback",
                load_penalty,
            )
        }
        UsageState::Pending
        | UsageState::NoData
        | UsageState::SignedOut
        | UsageState::UpdateRequired
        | UsageState::KeyRefused
        | UsageState::Unknown => fallback_score(
            format!(
                "usage reading is {}; using 60.0% fallback",
                state_label(usage.state)
            ),
            load_penalty,
        ),
    }
}

fn reset_adjustment(resets_at_ms: Option<i64>, duration_ms: i64, now_ms: i64) -> f64 {
    let Some(resets_at) = resets_at_ms else {
        return 0.0;
    };
    if duration_ms <= 0 {
        return 0.0;
    }
    let remaining_ms = (resets_at - now_ms).clamp(0, duration_ms);
    let remaining_fraction = (remaining_ms as f64) / (duration_ms as f64);
    (remaining_fraction - 0.5) * RESET_HORIZON_WEIGHT_PCT
}

fn fallback_score(detail: impl Into<String>, load_penalty: f64) -> Score {
    Score {
        utilization_pct: STALE_FALLBACK_UTILIZATION_PCT,
        effective_pressure: STALE_FALLBACK_UTILIZATION_PCT + load_penalty,
        window: None,
        stale_fallback: true,
        detail: detail.into(),
    }
}

fn kept_limit_ms(usage: &AccountUsage) -> i64 {
    if usage.windows.iter().any(|window| window.limited) {
        KEPT_LIMITED_MS
    } else {
        KEPT_MS
    }
}

fn is_stale(usage: &AccountUsage, now_ms: i64) -> bool {
    let Some(read_at) = usage.windows_read_at_ms.or(usage.fetched_at_ms) else {
        return false;
    };
    now_ms - read_at > kept_limit_ms(usage)
}

fn state_label(state: UsageState) -> &'static str {
    match state {
        UsageState::Pending => "pending",
        UsageState::Ok => "ok",
        UsageState::NoData => "no_data",
        UsageState::Error => "error",
        UsageState::SignedOut => "signed_out",
        UsageState::Refreshing => "refreshing",
        UsageState::UpdateRequired => "update_required",
        UsageState::KeyRefused => "key_refused",
        UsageState::Unknown => "unknown",
    }
}

struct PickedWindow {
    pct: f64,
    label: &'static str,
    resets_at_ms: Option<i64>,
    duration_ms: i64,
}

/// Extracts worst utilization from `5h` (`Session`) and `weekly` (`Weekly`); if neither exists, falls back to `30d`
/// (`Monthly`).
fn extract_window(windows: &[UsageWindow]) -> Option<PickedWindow> {
    let short_or_weekly = windows
        .iter()
        .filter_map(|window| {
            let (label, default_dur) = match window.window {
                WindowKind::Session => ("5h", SESSION_WINDOW_MS),
                WindowKind::Weekly => ("weekly", WEEKLY_WINDOW_MS),
                WindowKind::Monthly | WindowKind::Unknown => return None,
            };
            let duration_ms = window
                .window_minutes
                .map(|m| i64::from(m) * MINUTE_MS)
                .filter(|&d| d > 0)
                .unwrap_or(default_dur);
            window_pct(window).map(|pct| PickedWindow {
                pct,
                label,
                resets_at_ms: window.resets_at_ms,
                duration_ms,
            })
        })
        .max_by(|a, b| a.pct.total_cmp(&b.pct));
    if short_or_weekly.is_some() {
        return short_or_weekly;
    }
    windows
        .iter()
        .filter_map(|window| {
            if window.window != WindowKind::Monthly {
                return None;
            }
            let duration_ms = window
                .window_minutes
                .map(|m| i64::from(m) * MINUTE_MS)
                .filter(|&d| d > 0)
                .unwrap_or(MONTHLY_WINDOW_MS);
            window_pct(window).map(|pct| PickedWindow {
                pct,
                label: "30d",
                resets_at_ms: window.resets_at_ms,
                duration_ms,
            })
        })
        .max_by(|a, b| a.pct.total_cmp(&b.pct))
}

fn window_pct(window: &UsageWindow) -> Option<f64> {
    let finite = window
        .used_percent
        .filter(|pct| pct.is_finite())
        .map(|pct| pct.max(0.0));
    if window.limited {
        Some(finite.unwrap_or(100.0).max(100.0))
    } else {
        finite
    }
}

#[cfg(test)]
mod tests;
