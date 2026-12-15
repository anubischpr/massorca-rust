//! Orchestration Runs (`orchestration.*`, capabilities `orchestration/1`, `orchestration/2`, `teamwork/1`,
//! decisions 0190 & 0259): Runs, milestones, task DAGs, flat dispatches, group messaging, decision gates,
//! structured artifacts, and request receipts that resolve a lost mutation response.
//! Apart from the Bot Teams Board (`task.*`, decision 0072).
//!
//! Every mutation takes an optional `request_id`. A repeated id takes effect once and answers with the record the first
//! call touched, as `workspace.create` does; `orchestration.request_show` says whether an id took effect. An id is never
//! forgotten, and reusing one with other parameters is refused with `orchestration.request_reused`.

use serde::{Deserialize, Serialize};

/// Params: [`RunCreateParams`]. Result: [`RunMutation`]. (`orchestration/1`)
pub const RUN_CREATE: &str = "orchestration.run_create";
/// Params: [`RunUseParams`]. Result: [`RunMutation`]. (`orchestration/1`)
pub const RUN_USE: &str = "orchestration.run_use";
/// Params: [`RunCurrentParams`]. Result: [`OrchestrationRun`]. Refused with `orchestration.not_bound`. (`orchestration/1`)
pub const RUN_CURRENT: &str = "orchestration.run_current";
/// Params: none. Result: [`RunList`], oldest first. (`orchestration/1`)
pub const RUN_LIST: &str = "orchestration.run_list";
/// Params: [`RunRef`]. Result: [`RunDetails`]. (`orchestration/1`)
pub const RUN_SHOW: &str = "orchestration.run_show";
/// Params: [`RunPhaseParams`]. Result: [`RunMutation`]. (`teamwork/1`)
pub const RUN_PHASE: &str = "orchestration.run_phase";
/// Params: [`RunConfigParams`]. Result: [`RunMutation`]. (`teamwork/1`)
pub const RUN_CONFIG: &str = "orchestration.run_config";
/// Params: [`RunTaskCreateParams`]. Result: [`RunTaskMutation`]. (`orchestration/1`)
pub const TASK_CREATE: &str = "orchestration.task_create";
/// Params: [`RunTaskListParams`]. Result: [`RunTaskList`], oldest first. (`orchestration/1`)
pub const TASK_LIST: &str = "orchestration.task_list";
/// Params: [`RunTaskUpdateParams`]. Result: [`RunTaskMutation`]. (`orchestration/1`)
pub const TASK_UPDATE: &str = "orchestration.task_update";
/// Params: [`MilestoneCreateParams`]. Result: [`MilestoneMutation`]. (`orchestration/2`)
pub const MILESTONE_CREATE: &str = "orchestration.milestone_create";
/// Params: [`MilestoneListParams`]. Result: [`MilestoneList`]. (`orchestration/2`)
pub const MILESTONE_LIST: &str = "orchestration.milestone_list";
/// Params: [`MilestoneUpdateParams`]. Result: [`MilestoneMutation`]. (`orchestration/2`)
pub const MILESTONE_UPDATE: &str = "orchestration.milestone_update";
/// Params: [`MessageSendParams`]. Result: [`MessageSendResult`]. (`orchestration/2`)
pub const MESSAGE_SEND: &str = "orchestration.message_send";
/// Params: [`MessageListParams`]. Result: [`MessageList`]. (`orchestration/2`)
pub const MESSAGE_LIST: &str = "orchestration.message_list";
/// Params: [`MessageAckParams`]. Result: [`MessageAckResult`]. (`orchestration/2`)
pub const MESSAGE_ACK: &str = "orchestration.message_ack";
/// Params: [`WorkerDoneParams`]. Result: [`WorkerDoneResult`]. (`orchestration/2`)
pub const WORKER_DONE: &str = "orchestration.worker_done";
/// Params: [`AskParams`]. Result: [`AskResult`]. (`orchestration/2`)
pub const ASK: &str = "orchestration.ask";
/// Params: [`GateCreateParams`]. Result: [`GateMutation`]. (`orchestration/2`)
pub const GATE_CREATE: &str = "orchestration.gate_create";
/// Params: [`GateListParams`]. Result: [`GateList`]. (`orchestration/2`)
pub const GATE_LIST: &str = "orchestration.gate_list";
/// Params: [`GateResolveParams`]. Result: [`GateMutation`]. (`orchestration/2`)
pub const GATE_RESOLVE: &str = "orchestration.gate_resolve";
/// Params: [`ArtifactWriteParams`]. Result: [`ArtifactMutation`]. (`orchestration/2`)
pub const ARTIFACT_WRITE: &str = "orchestration.artifact_write";
/// Params: [`ArtifactReadParams`]. Result: [`RunArtifact`]. (`orchestration/2`)
pub const ARTIFACT_READ: &str = "orchestration.artifact_read";
/// Params: [`ArtifactListParams`]. Result: [`ArtifactList`]. (`orchestration/2`)
pub const ARTIFACT_LIST: &str = "orchestration.artifact_list";
/// Params: [`DispatchParams`]. Result: [`DispatchResult`]. (`teamwork/1`)
pub const DISPATCH: &str = "orchestration.dispatch";
/// Params: [`DispatchListParams`]. Result: [`DispatchList`]. (`teamwork/1`)
pub const DISPATCH_LIST: &str = "orchestration.dispatch_list";
/// Params: [`RotateParams`]. Result: [`RotateResult`]. (`teamwork/1`)
pub const ROTATE: &str = "orchestration.rotate";
/// Params: [`RequestShowParams`]. Result: [`RequestReceipt`]. (`orchestration/1`)
pub const REQUEST_SHOW: &str = "orchestration.request_show";
/// Params: [`ResetParams`]. Result: [`ResetResult`]. (`orchestration/1`)
pub const RESET: &str = "orchestration.reset";

/// The longest `request_id` a mutation may carry, in characters.
pub const MAX_REQUEST_ID_LEN: usize = 128;
/// The longest Run, milestone, gate, or task title, in characters.
pub const MAX_TITLE_LEN: usize = 512;
/// The longest task body, message body, or artifact content, in characters.
pub const MAX_BODY_LEN: usize = 65_536;

/// Consecutive task failures before the 3-strike circuit breaker trips (decision 0259).
pub const CIRCUIT_BREAK_FAILURES: u32 = 3;
/// Default max concurrent worker dispatches per Run (clamped `1..=16`).
pub const DEFAULT_MAX_PARALLEL: usize = 3;
/// Compact pointer prompt byte ceiling for Windows `.cmd` shim safety.
pub const MAX_POINTER_PROMPT_BYTES: usize = 512;
/// Utilization percentage at or above which Teamwork pauses active runs (`quota`).
pub const QUOTA_PAUSE_PCT: f64 = 90.0;
/// Utilization percentage strictly below which quota-paused Teamwork runs auto-resume.
pub const QUOTA_RESUME_PCT: f64 = 85.0;
/// Default PTY silence threshold (3 minutes) before emitting a stall alert.
pub const DEFAULT_STALL_THRESHOLD_MS: i64 = 180_000;
/// Default blocking `orchestration.ask` wait timeout (5 minutes).
pub const DEFAULT_ASK_TIMEOUT_MS: i64 = 300_000;

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

/// Whether an orchestration Run operates in legacy `manual` mode or autonomous `teamwork` mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationMode {
    #[default]
    Manual,
    Teamwork,
    #[serde(other)]
    Unknown,
}

impl OrchestrationMode {
    pub const ALL: [Self; 2] = [Self::Manual, Self::Teamwork];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Teamwork => "teamwork",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Lifecycle phase of an orchestration Run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Planning,
    AwaitingPlanApproval,
    #[default]
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl RunPhase {
    pub const ALL: [Self; 7] = [
        Self::Planning,
        Self::AwaitingPlanApproval,
        Self::Running,
        Self::Paused,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::AwaitingPlanApproval => "awaiting_plan_approval",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|phase| phase.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Why a Teamwork Run is currently paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    User,
    Quota,
    Gate,
    CircuitBreaker,
    #[serde(other)]
    Unknown,
}

impl PauseReason {
    pub const ALL: [Self; 4] = [Self::User, Self::Quota, Self::Gate, Self::CircuitBreaker];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Quota => "quota",
            Self::Gate => "gate",
            Self::CircuitBreaker => "circuit_breaker",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Verification and gate strictness for a Teamwork Run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrityMode {
    Fast,
    #[default]
    Balanced,
    Strict,
    #[serde(other)]
    Unknown,
}

impl IntegrityMode {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Balanced, Self::Strict];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Strict => "strict",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Lifecycle status of a Teamwork milestone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStatus {
    #[default]
    Pending,
    Active,
    Verifying,
    Completed,
    Failed,
    Blocked,
    #[serde(other)]
    Unknown,
}

impl MilestoneStatus {
    pub const ALL: [Self; 6] = [
        Self::Pending,
        Self::Active,
        Self::Verifying,
        Self::Completed,
        Self::Failed,
        Self::Blocked,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Role of a Teamwork task or dispatch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationRole {
    Orchestrator,
    Explorer,
    #[default]
    Worker,
    Critic,
    Challenger,
    Auditor,
    SuccessAuditor,
    #[serde(other)]
    Unknown,
}

impl OrchestrationRole {
    pub const ALL: [Self; 7] = [
        Self::Orchestrator,
        Self::Explorer,
        Self::Worker,
        Self::Critic,
        Self::Challenger,
        Self::Auditor,
        Self::SuccessAuditor,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Explorer => "explorer",
            Self::Worker => "worker",
            Self::Critic => "critic",
            Self::Challenger => "challenger",
            Self::Auditor => "auditor",
            Self::SuccessAuditor => "success_auditor",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == word)
            .unwrap_or(Self::Unknown)
    }

    /// True for non-writing verification and exploration roles (`read_only: true`).
    pub const fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::Explorer | Self::Critic | Self::Challenger | Self::Auditor | Self::SuccessAuditor
        )
    }
}

/// Execution status of one flat worker or Orchestrator dispatch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchStatus {
    #[default]
    Starting,
    Running,
    Completed,
    Failed,
    Cancelled,
    Lost,
    #[serde(other)]
    Unknown,
}

impl DispatchStatus {
    pub const ALL: [Self; 6] = [
        Self::Starting,
        Self::Running,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
        Self::Lost,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Lost => "lost",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Kind of a durable Teamwork inbox message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    #[default]
    Chat,
    WorkerDone,
    Question,
    Answer,
    Handoff,
    System,
    Alert,
    #[serde(other)]
    Unknown,
}

impl MessageKind {
    pub const ALL: [Self; 7] = [
        Self::Chat,
        Self::WorkerDone,
        Self::Question,
        Self::Answer,
        Self::Handoff,
        Self::System,
        Self::Alert,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::WorkerDone => "worker_done",
            Self::Question => "question",
            Self::Answer => "answer",
            Self::Handoff => "handoff",
            Self::System => "system",
            Self::Alert => "alert",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Kind of a Teamwork Decision Gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateType {
    PlanApproval,
    Escalation,
    MergeConflict,
    Ask,
    SuccessAudit,
    #[serde(other)]
    Unknown,
}

impl GateType {
    pub const ALL: [Self; 5] = [
        Self::PlanApproval,
        Self::Escalation,
        Self::MergeConflict,
        Self::Ask,
        Self::SuccessAudit,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlanApproval => "plan_approval",
            Self::Escalation => "escalation",
            Self::MergeConflict => "merge_conflict",
            Self::Ask => "ask",
            Self::SuccessAudit => "success_audit",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|gate_type| gate_type.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Status of a Teamwork Decision Gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateStatus {
    #[default]
    Pending,
    Approved,
    Rejected,
    Resolved,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl GateStatus {
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Approved,
        Self::Rejected,
        Self::Resolved,
        Self::Cancelled,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Resolved => "resolved",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// Kind of a structured Run artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Plan,
    Spec,
    Handoff,
    AuditReport,
    SuccessAudit,
    DiffSummary,
    Note,
    #[serde(other)]
    Unknown,
}

impl ArtifactKind {
    pub const ALL: [Self; 7] = [
        Self::Plan,
        Self::Spec,
        Self::Handoff,
        Self::AuditReport,
        Self::SuccessAudit,
        Self::DiffSummary,
        Self::Note,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Spec => "spec",
            Self::Handoff => "handoff",
            Self::AuditReport => "audit_report",
            Self::SuccessAudit => "success_audit",
            Self::DiffSummary => "diff_summary",
            Self::Note => "note",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

fn default_true() -> bool {
    true
}

fn default_max_parallel() -> usize {
    DEFAULT_MAX_PARALLEL
}

fn default_stall_threshold_ms() -> i64 {
    DEFAULT_STALL_THRESHOLD_MS
}

fn default_ask_timeout_ms() -> i64 {
    DEFAULT_ASK_TIMEOUT_MS
}

fn default_quota_pause_pct() -> f64 {
    QUOTA_PAUSE_PCT
}

fn default_quota_resume_pct() -> f64 {
    QUOTA_RESUME_PCT
}

/// Per-run Teamwork configuration (`config_json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamworkConfig {
    #[serde(default = "default_max_parallel")]
    pub max_parallel: usize,
    #[serde(default = "default_stall_threshold_ms")]
    pub stall_threshold_ms: i64,
    #[serde(default = "default_ask_timeout_ms")]
    pub ask_timeout_ms: i64,
    #[serde(default = "default_quota_pause_pct")]
    pub quota_pause_pct: f64,
    #[serde(default = "default_quota_resume_pct")]
    pub quota_resume_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_command: Option<String>,
    #[serde(default = "default_true")]
    pub auto_dispatch: bool,
}

impl Default for TeamworkConfig {
    fn default() -> Self {
        Self {
            max_parallel: DEFAULT_MAX_PARALLEL,
            stall_threshold_ms: DEFAULT_STALL_THRESHOLD_MS,
            ask_timeout_ms: DEFAULT_ASK_TIMEOUT_MS,
            quota_pause_pct: QUOTA_PAUSE_PCT,
            quota_resume_pct: QUOTA_RESUME_PCT,
            verification_command: None,
            auto_dispatch: true,
        }
    }
}

impl TeamworkConfig {
    /// Clamps `max_parallel` to the supported `1..=16` bounds.
    pub fn clamped_max_parallel(&self) -> usize {
        self.max_parallel.clamp(1, 16)
    }
}

/// Where a task of a Run stands (AUTO-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTaskStatus {
    Pending,
    Ready,
    Dispatched,
    Completed,
    Failed,
    Blocked,
    /// A value from a newer peer that this build does not know; never sent by this build, and refused as a new status.
    #[serde(other)]
    Unknown,
}

impl RunTaskStatus {
    /// The six statuses, in lifecycle order.
    pub const ALL: [Self; 6] = [
        Self::Pending,
        Self::Ready,
        Self::Dispatched,
        Self::Completed,
        Self::Failed,
        Self::Blocked,
    ];

    /// The stored and wire word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Dispatched => "dispatched",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == word)
            .unwrap_or(Self::Unknown)
    }
}

/// The state scope `orchestration.reset` clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetScope {
    /// Every Run, with its tasks, milestones, dispatches, messages, gates, artifacts, and bindings. Request ids stay.
    All,
    /// Every task of every Run; Runs, bindings and request ids stay.
    Tasks,
    /// Orchestration messages. Request ids stay.
    Messages,
    /// A value from a newer peer that this build does not know; refused.
    #[serde(other)]
    Unknown,
}

/// Params of `orchestration.run_create`. `terminal` or `session_id` is the coordinator to bind.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RunCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<OrchestrationMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity_mode: Option<IntegrityMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<TeamworkConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_dispatch: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Params of `orchestration.run_use`: binds `terminal` and/or `session_id` to `run`, replacing earlier bindings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunUseParams {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunCurrentParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRef {
    pub run: String,
}

/// Params of `orchestration.run_phase` (`teamwork/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPhaseParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    pub phase: RunPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<PauseReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Params of `orchestration.run_config` (`teamwork/1`): updates Teamwork configuration on an existing Run without
/// cloning or restarting it. Supply `config` to replace the config wholesale, or individual fields to patch the
/// existing config in place; set `clear_verification_command` to clear `verification_command`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RunConfigParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<TeamworkConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_threshold_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_timeout_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pause_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_resume_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_command: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub clear_verification_command: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_dispatch: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// One Run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OrchestrationRun {
    pub id: String,
    pub title: String,
    /// Session that created the Run, independent of subsequent bindings and rotations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<OrchestrationMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<RunPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<PauseReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity_mode: Option<IntegrityMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration_workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<TeamworkConfig>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunList {
    pub runs: Vec<OrchestrationRun>,
}

/// Result of `orchestration.run_show`: the Run, its tasks oldest first, bound terminals, and Teamwork state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunDetails {
    pub run: OrchestrationRun,
    pub tasks: Vec<RunTask>,
    pub terminals: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub milestones: Vec<RunMilestone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dispatches: Vec<RunDispatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<RunGate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<RunArtifact>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub unread_messages: u64,
}

/// Result of `orchestration.run_create`, `orchestration.run_use`, and `orchestration.run_phase`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunMutation {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<OrchestrationRun>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_gone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Selects a Run: `run` by id, or else the Run `terminal` or `session_id` is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunTaskCreateParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<OrchestrationRole>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunTaskListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<RunTaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTaskUpdateParams {
    pub task: String,
    pub status: RunTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// One task of a Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTask {
    pub id: String,
    pub run_id: String,
    pub title: String,
    pub body: String,
    pub status: RunTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<OrchestrationRole>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub attempt_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub max_attempts: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub circuit_broken: bool,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub priority: i32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunTaskList {
    pub run: OrchestrationRun,
    pub tasks: Vec<RunTask>,
}

/// Result of `orchestration.task_create` and `orchestration.task_update`; `task` is the task as it is now. It is absent,
/// and `record_gone` true, when a reset has removed the task since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTaskMutation {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<RunTask>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_gone: bool,
}

/// One milestone of a Teamwork Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMilestone {
    pub id: String,
    pub run_id: String,
    pub seq: u32,
    pub title: String,
    pub goal: String,
    pub status: MilestoneStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_ref: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MilestoneCreateParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MilestoneListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<MilestoneStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MilestoneUpdateParams {
    pub milestone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<MilestoneStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneMutation {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<RunMilestone>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_gone: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MilestoneList {
    pub run: OrchestrationRun,
    pub milestones: Vec<RunMilestone>,
}

/// One flat agent dispatch belonging to a Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDispatch {
    pub id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub role: OrchestrationRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub status: DispatchStatus,
    pub attempt: u32,
    pub prompt_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at_ms: Option<i64>,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
}

/// One durable message in a Run's inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMessage {
    pub id: String,
    pub run_id: String,
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_dispatch_id: Option<String>,
    pub sender_role: String,
    pub recipient: String,
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at_ms: Option<i64>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageSendParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    pub recipient: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MessageKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_role: Option<OrchestrationRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSendResult {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RunMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub woke_orchestrator: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unread_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageList {
    pub run: OrchestrationRun,
    pub messages: Vec<RunMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageAckParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAckResult {
    pub request_id: String,
    pub repeated: bool,
    pub acked: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkerDoneParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerDoneResult {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<RunDispatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<RunTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<RunGate>,
}

/// One Teamwork Decision Gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunGate {
    pub id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub gate_type: GateType,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    pub status: GateStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AskParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskResult {
    pub request_id: String,
    pub repeated: bool,
    pub gate: RunGate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCreateParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub gate_type: GateType,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GateListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<GateStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResolveParams {
    pub gate: String,
    pub status: GateStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateMutation {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<RunGate>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_gone: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateList {
    pub run: OrchestrationRun,
    pub gates: Vec<RunGate>,
}

/// One structured Run artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunArtifact {
    pub id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    pub kind: ArtifactKind,
    pub name: String,
    pub content: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactWriteParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    pub kind: ArtifactKind,
    pub name: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ArtifactReadParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ArtifactKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ArtifactListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ArtifactKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactMutation {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<RunArtifact>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_gone: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactList {
    pub run: OrchestrationRun,
    pub artifacts: Vec<RunArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DispatchParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<OrchestrationRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preview_preamble: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchPreview {
    pub run_id: String,
    pub task_id: String,
    pub role: OrchestrationRole,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchResult {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<RunDispatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<DispatchPreview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DispatchListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<DispatchStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DispatchList {
    pub run: OrchestrationRun,
    pub dispatches: Vec<RunDispatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RotateParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_steps: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RotateResult {
    pub request_id: String,
    pub repeated: bool,
    pub run: OrchestrationRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_artifact: Option<RunArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_dispatch_id: Option<String>,
    pub new_dispatch: RunDispatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestShowParams {
    pub request_id: String,
}

/// Whether a request id took effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    /// The mutation took effect once; retrying the id changes nothing.
    Applied,
    /// The host has no record of the id: it never took effect. Retrying with the same id is safe.
    Unknown,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Other,
}

/// Result of `orchestration.request_show`. The other fields are set only for an applied request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestReceipt {
    pub request_id: String,
    pub state: RequestState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The record the mutation made or changed: a Run, a task, or the terminal/session `run_use` bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetParams {
    pub scope: ResetScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Result of `orchestration.reset`: what the reset cleared. A repeated request id answers with the first counts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResetCounts {
    pub runs: u64,
    pub tasks: u64,
    pub messages: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetResult {
    pub request_id: String,
    pub repeated: bool,
    pub scope: ResetScope,
    pub cleared: ResetCounts,
}
