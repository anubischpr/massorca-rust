//! `massorca orchestration ...`: Runs, their tasks and request receipts for coordinator agents (CLI-12, decision 0190).
//! Apart from `massorca task`, the Bot Teams Board.
//!
//! A command run inside a MassOrca terminal reads the terminal's id from `MASSORCA_TERMINAL_ID`, which the service sets
//! in every terminal it starts with its `MASSORCA_HOME` and `MASSORCA_PROFILE`. The id is sent only to that service:
//! not with `--host`, and not to another home or profile. Elsewhere `--run` names the Run.

mod text;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand, ValueEnum};
use massorca_client::ClientError;
use massorca_protocol::methods::orchestration::{
    ArtifactKind, ArtifactListParams, ArtifactReadParams, ArtifactWriteParams, AskParams,
    DispatchListParams, DispatchParams, DispatchStatus, GateCreateParams, GateListParams,
    GateResolveParams, GateStatus, GateType, IntegrityMode, MessageAckParams, MessageKind,
    MessageListParams, MessageSendParams, MilestoneCreateParams, MilestoneListParams,
    MilestoneStatus, MilestoneUpdateParams, OrchestrationMode, OrchestrationRole, PauseReason,
    RequestShowParams, ResetParams, ResetScope, RotateParams, RunCreateParams, RunCurrentParams,
    RunPhase, RunPhaseParams, RunRef, RunSelector, RunTaskCreateParams, RunTaskListParams,
    RunTaskStatus, RunTaskUpdateParams, RunUseParams, WorkerDoneParams,
};
use massorca_protocol::{capabilities, codes};
use serde_json::{Value, json};

use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

/// The variable the service sets to a terminal's id in every terminal it starts.
pub const TERMINAL_ENV: &str = "MASSORCA_TERMINAL_ID";
/// The variable the service sets to an agent session's id in every agent run it starts.
pub const SESSION_ENV: &str = "MASSORCA_AGENT_SESSION";

/// What the retired coordinator commands print instead of acting.
pub const RETIRED_MESSAGE: &str = "this command is retired and does nothing; the orchestration skill is now the section Starting a child session of the massorca skill: load it and drive the run with `massorca orchestration run-create`, `task-create` and `task-update`";

#[derive(Debug, Subcommand)]
pub enum OrchestrationCommand {
    /// Creates a Run and binds the calling coordinator terminal to it.
    RunCreate(RunCreateArgs),
    /// Binds the calling coordinator terminal to an existing Run.
    RunUse(RunUseArgs),
    /// Shows the Run the calling terminal is bound to.
    RunCurrent,
    /// Lists Runs, oldest first.
    RunList,
    /// Shows a Run with its tasks and the terminals bound to it.
    RunShow {
        /// Run id.
        run: String,
    },
    /// Transitions a Teamwork Run's lifecycle phase.
    RunPhase(RunPhaseArgs),
    /// Creates a milestone in the bound Run, or the Run `--run` names.
    MilestoneCreate(MilestoneCreateArgs),
    /// Lists the milestones of the bound Run, or the Run `--run` names.
    MilestoneList(MilestoneListArgs),
    /// Updates a milestone's status or checkpoint ref.
    MilestoneUpdate(MilestoneUpdateArgs),
    /// Creates a pending task in the bound Run, or the Run `--run` names.
    TaskCreate(TaskCreateArgs),
    /// Lists the tasks of the bound Run, or the Run `--run` names, oldest first.
    TaskList(TaskListArgs),
    /// Changes the status of a task.
    TaskUpdate(TaskUpdateArgs),
    /// Sends a message to a dispatch, role, or group selector (`@all`, `@idle`, `@role:...`, `@kind:...`, `@worktree:...`).
    MessageSend(MessageSendArgs),
    /// Lists inbox messages for a Run.
    MessageList(MessageListArgs),
    /// Marks inbox messages as read.
    MessageAck(MessageAckArgs),
    /// Reports that a dispatched worker finished or failed.
    WorkerDone(WorkerDoneArgs),
    /// Opens an interactive `ask` decision gate and blocks until resolved or timed out.
    Ask(AskArgs),
    /// Creates a Teamwork decision gate.
    GateCreate(GateCreateArgs),
    /// Lists decision gates for a Run.
    GateList(GateListArgs),
    /// Resolves a pending decision gate.
    GateResolve(GateResolveArgs),
    /// Writes or updates a structured Run artifact.
    ArtifactWrite(ArtifactWriteArgs),
    /// Reads a structured Run artifact by id or by kind + name.
    ArtifactRead(ArtifactReadArgs),
    /// Lists structured Run artifacts.
    ArtifactList(ArtifactListArgs),
    /// Dispatches a Teamwork agent for a task with file-backed PROMPT.md and worktree/path isolation.
    Dispatch(DispatchArgs),
    /// Lists dispatches of a Run.
    DispatchList(DispatchListArgs),
    /// Rotates the Teamwork orchestrator with a durable handoff artifact while active workers keep running.
    Rotate(RotateArgs),
    /// Shows whether an earlier mutation, by its request id, took effect.
    RequestShow {
        /// The request id the mutation carried.
        request_id: String,
    },
    /// Clears one orchestration state scope.
    Reset(ResetArgs),
    /// Retired: prints where coordination moved and does nothing.
    CoordinatorStart(RetiredArgs),
    /// Retired: prints where coordination moved and does nothing.
    CoordinatorStop(RetiredArgs),
}

#[derive(Debug, Args)]
pub struct RequestArgs {
    /// Request id of this mutation; one is generated when absent. Reusing it after a lost response takes effect once.
    #[arg(long, value_name = "ID")]
    pub request_id: Option<String>,
}

#[derive(Debug, Args)]
pub struct RunCreateArgs {
    /// What the Run is for.
    #[arg(long, value_name = "TEXT")]
    pub title: Option<String>,
    /// Project id, name, or path for scoping the Run.
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
    /// Workspace id, name, or path for scoping the Run.
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
    /// Orchestration mode (`manual` or `teamwork`).
    #[arg(long, value_enum, value_name = "MODE")]
    pub mode: Option<ModeArg>,
    /// Integrity mode (`fast`, `balanced`, or `strict`).
    #[arg(long, value_enum, value_name = "INTEGRITY")]
    pub integrity_mode: Option<IntegrityArg>,
    /// Disable automatic supervisor task dispatch for this Run.
    #[arg(long)]
    pub no_auto_dispatch: bool,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct RunPhaseArgs {
    /// Target Run phase.
    #[arg(long, value_enum, value_name = "PHASE")]
    pub phase: PhaseArg,
    /// Optional pause reason when transitioning to `paused`.
    #[arg(long, value_enum, value_name = "REASON")]
    pub pause_reason: Option<PauseReasonArg>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct MilestoneCreateArgs {
    /// Milestone title.
    pub title: String,
    /// Milestone goal description.
    #[arg(long, value_name = "TEXT")]
    pub goal: Option<String>,
    /// Optional milestone sequence number.
    #[arg(long, value_name = "N")]
    pub seq: Option<u32>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct MilestoneListArgs {
    /// Filter by milestone status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: Option<MilestoneStatusArg>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct MilestoneUpdateArgs {
    /// Milestone id.
    pub milestone: String,
    /// New milestone status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: Option<MilestoneStatusArg>,
    /// Optional git checkpoint ref.
    #[arg(long, value_name = "REF")]
    pub checkpoint_ref: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct RunUseArgs {
    /// Run id.
    pub run: String,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct RunArg {
    /// Run id; defaults to the Run the calling terminal is bound to.
    #[arg(long, value_name = "RUN")]
    pub run: Option<String>,
}

#[derive(Debug, Args)]
pub struct TaskCreateArgs {
    /// What the task is.
    pub title: String,
    /// More detail for whoever works on it.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
    /// Milestone id.
    #[arg(long, value_name = "MILESTONE")]
    pub milestone: Option<String>,
    /// Role assigned to this task.
    #[arg(long, value_enum, value_name = "ROLE")]
    pub role: Option<RoleArg>,
    /// Task id this task depends on (repeatable).
    #[arg(long = "depends-on", value_name = "TASK_ID")]
    pub depends_on: Vec<String>,
    /// File path or glob owned by this task (repeatable).
    #[arg(long = "owned-path", value_name = "PATH")]
    pub owned_path: Vec<String>,
    /// Maximum automatic retry attempts before circuit-breaking.
    #[arg(long, value_name = "N")]
    pub max_attempts: Option<u32>,
    /// Scheduling priority (higher runs sooner).
    #[arg(long, value_name = "N")]
    pub priority: Option<i32>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct TaskListArgs {
    /// Only the tasks in this status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: Option<StatusArg>,
    /// Only the tasks in this milestone.
    #[arg(long, value_name = "MILESTONE")]
    pub milestone: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct TaskUpdateArgs {
    /// Task id.
    pub task: String,
    /// The new status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: StatusArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct MessageSendArgs {
    /// Recipient (`<dispatch_id>`, `orchestrator`, `user`, `@all`, `@idle`, `@role:<role>`, `@kind:<kind>`, `@worktree:<id>`).
    #[arg(long, value_name = "RECIPIENT")]
    pub to: String,
    /// Message body.
    #[arg(long, value_name = "TEXT")]
    pub body: String,
    /// Message kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<MessageKindArg>,
    /// Sender role.
    #[arg(long, value_enum, value_name = "ROLE")]
    pub sender_role: Option<RoleArg>,
    /// Optional sender dispatch id.
    #[arg(long, value_name = "DISPATCH_ID")]
    pub sender_dispatch: Option<String>,
    /// Optional linked task id.
    #[arg(long, value_name = "TASK_ID")]
    pub task: Option<String>,
    /// Optional linked dispatch id.
    #[arg(long, value_name = "DISPATCH_ID")]
    pub dispatch: Option<String>,
    /// Optional parent message id.
    #[arg(long, value_name = "MESSAGE_ID")]
    pub reply_to: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct MessageListArgs {
    /// Filter by recipient.
    #[arg(long, value_name = "RECIPIENT")]
    pub recipient: Option<String>,
    /// Only messages with `seq > since_seq`.
    #[arg(long, value_name = "SEQ")]
    pub since_seq: Option<i64>,
    /// Only unread messages.
    #[arg(long)]
    pub unread_only: bool,
    /// Maximum messages to return.
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct MessageAckArgs {
    /// Recipient whose messages should be acknowledged (when using `--up-to-seq`).
    #[arg(long, value_name = "RECIPIENT")]
    pub recipient: Option<String>,
    /// Specific message ids to acknowledge (repeatable).
    #[arg(long = "message-id", value_name = "ID")]
    pub message_ids: Vec<String>,
    /// Acknowledge messages with `seq <= up_to_seq`.
    #[arg(long, value_name = "SEQ")]
    pub up_to_seq: Option<i64>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct WorkerDoneArgs {
    /// Dispatch id (optional when bound via `MASSORCA_AGENT_SESSION`).
    #[arg(long, value_name = "DISPATCH_ID")]
    pub dispatch: Option<String>,
    /// Mark completion as failed instead of succeeded.
    #[arg(long)]
    pub failed: bool,
    /// Completion summary.
    #[arg(long, value_name = "TEXT")]
    pub summary: Option<String>,
    /// Error message when `--failed` is set.
    #[arg(long, value_name = "TEXT")]
    pub error: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct AskArgs {
    /// Question title.
    pub title: String,
    /// Optional detailed question body.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
    /// Allowed answer option (repeatable).
    #[arg(long = "option", value_name = "OPTION")]
    pub options: Vec<String>,
    /// Optional milestone id.
    #[arg(long, value_name = "MILESTONE")]
    pub milestone: Option<String>,
    /// Optional task id.
    #[arg(long, value_name = "TASK_ID")]
    pub task: Option<String>,
    /// Timeout in milliseconds.
    #[arg(long, value_name = "MS")]
    pub timeout_ms: Option<i64>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct GateCreateArgs {
    /// Gate type.
    #[arg(long = "type", value_enum, value_name = "TYPE")]
    pub gate_type: GateTypeArg,
    /// Gate title.
    pub title: String,
    /// Optional gate body.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
    /// Allowed decision option (repeatable).
    #[arg(long = "option", value_name = "OPTION")]
    pub options: Vec<String>,
    /// Optional milestone id.
    #[arg(long, value_name = "MILESTONE")]
    pub milestone: Option<String>,
    /// Optional task id.
    #[arg(long, value_name = "TASK_ID")]
    pub task: Option<String>,
    /// Whether creating this gate should pause the Run.
    #[arg(long)]
    pub pause_run: Option<bool>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct GateListArgs {
    /// Filter by gate status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: Option<GateStatusArg>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct GateResolveArgs {
    /// Gate id.
    pub gate: String,
    /// Resolution status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: GateStatusArg,
    /// Optional chosen decision text.
    #[arg(long, value_name = "TEXT")]
    pub decision: Option<String>,
    /// Optional resolver label (e.g. `user` or `orchestrator`).
    #[arg(long, value_name = "WHO")]
    pub resolved_by: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct ArtifactWriteArgs {
    /// Artifact kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: ArtifactKindArg,
    /// Artifact name.
    #[arg(long, value_name = "NAME")]
    pub name: String,
    /// Artifact content.
    #[arg(long, value_name = "TEXT")]
    pub content: String,
    /// Optional milestone id.
    #[arg(long, value_name = "MILESTONE")]
    pub milestone: Option<String>,
    /// Optional task id.
    #[arg(long, value_name = "TASK_ID")]
    pub task: Option<String>,
    /// Optional dispatch id.
    #[arg(long, value_name = "DISPATCH_ID")]
    pub dispatch: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct ArtifactReadArgs {
    /// Artifact id (optional when `--kind` and `--name` are passed).
    #[arg(long, visible_alias = "id", value_name = "ID")]
    pub artifact: Option<String>,
    /// Artifact kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<ArtifactKindArg>,
    /// Artifact name.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct ArtifactListArgs {
    /// Filter by artifact kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<ArtifactKindArg>,
    /// Filter by milestone id.
    #[arg(long, value_name = "MILESTONE")]
    pub milestone: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct DispatchArgs {
    /// Task id to dispatch.
    #[arg(long, value_name = "TASK_ID")]
    pub task: String,
    /// Role override (defaults to the task's role).
    #[arg(long, value_enum, value_name = "ROLE")]
    pub role: Option<RoleArg>,
    /// Agent kind id, or `auto` to route automatically.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
    /// Model id override.
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Reasoning effort override.
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    /// Owned file path or glob override (repeatable).
    #[arg(long = "owned-path", value_name = "PATH")]
    pub owned_path: Vec<String>,
    /// Validate task, owned paths, and routing without starting an agent or mutating state.
    #[arg(long)]
    pub dry_run: bool,
    /// Print the full rendered PROMPT.md and compact pointer prompt without starting an agent.
    #[arg(long)]
    pub preview_preamble: bool,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct DispatchListArgs {
    /// Filter by task id.
    #[arg(long, value_name = "TASK_ID")]
    pub task: Option<String>,
    /// Filter by dispatch status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: Option<DispatchStatusArg>,
    #[command(flatten)]
    pub run: RunArg,
}

#[derive(Debug, Args)]
pub struct RotateArgs {
    /// Handoff summary for the incoming orchestrator.
    #[arg(long, value_name = "TEXT")]
    pub summary: Option<String>,
    /// Recommended next steps for the incoming orchestrator.
    #[arg(long, value_name = "TEXT")]
    pub next_steps: Option<String>,
    /// Agent kind id for the new orchestrator, or `auto`.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
    /// Model id override for the new orchestrator.
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Reasoning effort override for the new orchestrator.
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct ResetArgs {
    /// The one scope to clear: `all` (Runs with their tasks, milestones, dispatches, messages, gates, artifacts, and bindings), `tasks`, or `messages`.
    #[arg(long, value_enum, value_name = "SCOPE")]
    pub scope: ScopeArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

/// Accepts and ignores the arguments the retired commands took.
#[derive(Debug, Args)]
pub struct RetiredArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StatusArg {
    Pending,
    Ready,
    Dispatched,
    Completed,
    Failed,
    Blocked,
}

impl From<StatusArg> for RunTaskStatus {
    fn from(status: StatusArg) -> Self {
        match status {
            StatusArg::Pending => Self::Pending,
            StatusArg::Ready => Self::Ready,
            StatusArg::Dispatched => Self::Dispatched,
            StatusArg::Completed => Self::Completed,
            StatusArg::Failed => Self::Failed,
            StatusArg::Blocked => Self::Blocked,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ScopeArg {
    All,
    Tasks,
    Messages,
}

impl From<ScopeArg> for ResetScope {
    fn from(scope: ScopeArg) -> Self {
        match scope {
            ScopeArg::All => Self::All,
            ScopeArg::Tasks => Self::Tasks,
            ScopeArg::Messages => Self::Messages,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ModeArg {
    Manual,
    Teamwork,
}

impl From<ModeArg> for OrchestrationMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Manual => Self::Manual,
            ModeArg::Teamwork => Self::Teamwork,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum IntegrityArg {
    Fast,
    Balanced,
    Strict,
}

impl From<IntegrityArg> for IntegrityMode {
    fn from(mode: IntegrityArg) -> Self {
        match mode {
            IntegrityArg::Fast => Self::Fast,
            IntegrityArg::Balanced => Self::Balanced,
            IntegrityArg::Strict => Self::Strict,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum PhaseArg {
    Planning,
    #[value(alias = "awaiting_plan_approval")]
    AwaitingPlanApproval,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl From<PhaseArg> for RunPhase {
    fn from(phase: PhaseArg) -> Self {
        match phase {
            PhaseArg::Planning => Self::Planning,
            PhaseArg::AwaitingPlanApproval => Self::AwaitingPlanApproval,
            PhaseArg::Running => Self::Running,
            PhaseArg::Paused => Self::Paused,
            PhaseArg::Completed => Self::Completed,
            PhaseArg::Failed => Self::Failed,
            PhaseArg::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum PauseReasonArg {
    User,
    Quota,
    Gate,
    #[value(alias = "circuit_breaker")]
    CircuitBreaker,
}

impl From<PauseReasonArg> for PauseReason {
    fn from(reason: PauseReasonArg) -> Self {
        match reason {
            PauseReasonArg::User => Self::User,
            PauseReasonArg::Quota => Self::Quota,
            PauseReasonArg::Gate => Self::Gate,
            PauseReasonArg::CircuitBreaker => Self::CircuitBreaker,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum MilestoneStatusArg {
    Pending,
    Active,
    Verifying,
    Completed,
    Failed,
    Blocked,
}

impl From<MilestoneStatusArg> for MilestoneStatus {
    fn from(status: MilestoneStatusArg) -> Self {
        match status {
            MilestoneStatusArg::Pending => Self::Pending,
            MilestoneStatusArg::Active => Self::Active,
            MilestoneStatusArg::Verifying => Self::Verifying,
            MilestoneStatusArg::Completed => Self::Completed,
            MilestoneStatusArg::Failed => Self::Failed,
            MilestoneStatusArg::Blocked => Self::Blocked,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RoleArg {
    Orchestrator,
    Explorer,
    Worker,
    Critic,
    Challenger,
    Auditor,
    #[value(alias = "success_auditor")]
    SuccessAuditor,
}

impl From<RoleArg> for OrchestrationRole {
    fn from(role: RoleArg) -> Self {
        match role {
            RoleArg::Orchestrator => Self::Orchestrator,
            RoleArg::Explorer => Self::Explorer,
            RoleArg::Worker => Self::Worker,
            RoleArg::Critic => Self::Critic,
            RoleArg::Challenger => Self::Challenger,
            RoleArg::Auditor => Self::Auditor,
            RoleArg::SuccessAuditor => Self::SuccessAuditor,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum MessageKindArg {
    Chat,
    #[value(alias = "worker_done")]
    WorkerDone,
    Question,
    Answer,
    Handoff,
    System,
    Alert,
}

impl From<MessageKindArg> for MessageKind {
    fn from(kind: MessageKindArg) -> Self {
        match kind {
            MessageKindArg::Chat => Self::Chat,
            MessageKindArg::WorkerDone => Self::WorkerDone,
            MessageKindArg::Question => Self::Question,
            MessageKindArg::Answer => Self::Answer,
            MessageKindArg::Handoff => Self::Handoff,
            MessageKindArg::System => Self::System,
            MessageKindArg::Alert => Self::Alert,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum GateTypeArg {
    #[value(alias = "plan_approval")]
    PlanApproval,
    Escalation,
    #[value(alias = "merge_conflict")]
    MergeConflict,
    Ask,
    #[value(alias = "success_audit")]
    SuccessAudit,
}

impl From<GateTypeArg> for GateType {
    fn from(gate_type: GateTypeArg) -> Self {
        match gate_type {
            GateTypeArg::PlanApproval => Self::PlanApproval,
            GateTypeArg::Escalation => Self::Escalation,
            GateTypeArg::MergeConflict => Self::MergeConflict,
            GateTypeArg::Ask => Self::Ask,
            GateTypeArg::SuccessAudit => Self::SuccessAudit,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum GateStatusArg {
    Pending,
    Approved,
    Rejected,
    Resolved,
    Cancelled,
}

impl From<GateStatusArg> for GateStatus {
    fn from(status: GateStatusArg) -> Self {
        match status {
            GateStatusArg::Pending => Self::Pending,
            GateStatusArg::Approved => Self::Approved,
            GateStatusArg::Rejected => Self::Rejected,
            GateStatusArg::Resolved => Self::Resolved,
            GateStatusArg::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ArtifactKindArg {
    Plan,
    Spec,
    Handoff,
    #[value(alias = "audit_report")]
    AuditReport,
    #[value(alias = "success_audit")]
    SuccessAudit,
    #[value(alias = "diff_summary")]
    DiffSummary,
    Note,
}

impl From<ArtifactKindArg> for ArtifactKind {
    fn from(kind: ArtifactKindArg) -> Self {
        match kind {
            ArtifactKindArg::Plan => Self::Plan,
            ArtifactKindArg::Spec => Self::Spec,
            ArtifactKindArg::Handoff => Self::Handoff,
            ArtifactKindArg::AuditReport => Self::AuditReport,
            ArtifactKindArg::SuccessAudit => Self::SuccessAudit,
            ArtifactKindArg::DiffSummary => Self::DiffSummary,
            ArtifactKindArg::Note => Self::Note,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DispatchStatusArg {
    Starting,
    Running,
    Completed,
    Failed,
    Cancelled,
    Lost,
}

impl From<DispatchStatusArg> for DispatchStatus {
    fn from(status: DispatchStatusArg) -> Self {
        match status {
            DispatchStatusArg::Starting => Self::Starting,
            DispatchStatusArg::Running => Self::Running,
            DispatchStatusArg::Completed => Self::Completed,
            DispatchStatusArg::Failed => Self::Failed,
            DispatchStatusArg::Cancelled => Self::Cancelled,
            DispatchStatusArg::Lost => Self::Lost,
        }
    }
}

/// The calling terminal's id when `target` is the service that started the terminal: the local service of the home and
/// profile that service exported with the id. `None` outside a MassOrca terminal or for another service.
pub fn terminal_for(
    target: &Target,
    terminal: Option<String>,
    terminal_home: Option<String>,
    terminal_profile: Option<String>,
) -> Option<String> {
    let terminal = terminal.filter(|id| !id.trim().is_empty())?;
    let same_profile = terminal_profile.as_deref() == Some(target.profile.name());
    let same_home =
        terminal_home.is_none_or(|home| same_folder(Path::new(&home), target.profile.home()));
    (target.is_local() && same_profile && same_home).then_some(terminal)
}

/// Whether two spellings name one folder: equal, or equal once canonicalised, which settles case on Windows and
/// macOS and `.` or `..` parts anywhere. A folder that cannot be read is equal only to its own spelling.
fn same_folder(left: &Path, right: &Path) -> bool {
    left == right
        || matches!(
            (std::fs::canonicalize(left), std::fs::canonicalize(right)),
            (Ok(left), Ok(right)) if left == right
        )
}

fn calling_terminal(target: &Target) -> Option<String> {
    terminal_for(
        target,
        std::env::var(TERMINAL_ENV).ok(),
        std::env::var("MASSORCA_HOME").ok(),
        std::env::var("MASSORCA_PROFILE").ok(),
    )
}

fn calling_session(target: &Target) -> Option<String> {
    terminal_for(
        target,
        std::env::var(SESSION_ENV).ok(),
        std::env::var("MASSORCA_HOME").ok(),
        std::env::var("MASSORCA_PROFILE").ok(),
    )
}

fn calling_place(target: &Target) -> (Option<String>, Option<String>) {
    let terminal = calling_terminal(target);
    let session_id = if terminal.is_none() {
        calling_session(target)
    } else {
        None
    };
    (terminal, session_id)
}

fn selector(target: &Target, run: RunArg) -> RunSelector {
    match run.run {
        Some(run) => RunSelector {
            run: Some(run),
            terminal: None,
            session_id: None,
        },
        None => {
            let (terminal, session_id) = calling_place(target);
            RunSelector {
                run: None,
                terminal,
                session_id,
            }
        }
    }
}

fn not_in_terminal(what: &str) -> CliError {
    CliError::new(
        codes::ORCHESTRATION_NOT_BOUND,
        format!(
            "{what} needs a terminal or agent session of this service ({TERMINAL_ENV} and {SESSION_ENV} are not set, or name another service); pass the run id instead"
        ),
        exit::ERROR,
    )
}

/// A request id unique to this call: the clock, the process and a counter.
fn generated_request_id() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("cli-{nanos:x}-{:x}-{count}", std::process::id())
}

fn request_id(args: RequestArgs) -> String {
    args.request_id.unwrap_or_else(generated_request_id)
}

/// Adds the command that tells whether a failed mutation took effect anyway, as message text and as `data.recovery`.
pub fn with_recovery(error: CliError, request: &str) -> CliError {
    let recovery = format!("massorca orchestration request-show {request}");
    let mut data = match error.data.map(|data| *data) {
        Some(Value::Object(map)) => map,
        Some(other) => serde_json::Map::from_iter([("detail".to_owned(), other)]),
        None => serde_json::Map::new(),
    };
    data.insert("request_id".to_owned(), json!(request));
    data.insert("recovery".to_owned(), json!(recovery));
    CliError {
        message: format!(
            "{}; to check whether it took effect, run `{recovery}`",
            error.message
        ),
        data: Some(Box::new(Value::Object(data))),
        ..error
    }
}

/// The error of an orchestration call. A host without `orchestration/1` got no request, so nothing changed on it
/// (CLI-03).
pub fn call_error(error: ClientError) -> CliError {
    if let ClientError::CapabilityMissing { capability, .. } = &error
        && capability == capabilities::ORCHESTRATION
    {
        return CliError::new(
            codes::ORCHESTRATION_MIGRATION_REQUIRED,
            "this host has no orchestration runs; update it, then retry",
            exit::ERROR,
        );
    }
    error.into()
}

/// The error of a failed mutation, with its recovery command unless the request was never sent.
fn mutation_error(error: ClientError, request: &str) -> CliError {
    let error = call_error(error);
    if error.code == codes::ORCHESTRATION_MIGRATION_REQUIRED {
        return error;
    }
    with_recovery(error, request)
}

/// Runs one `orchestration` subcommand against the service of `profile`.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: OrchestrationCommand,
    output: Output,
) -> Result<(), CliError> {
    if let OrchestrationCommand::CoordinatorStart(_) | OrchestrationCommand::CoordinatorStop(_) =
        command
    {
        output.success(
            &json!({ "retired": true, "message": RETIRED_MESSAGE }),
            &[RETIRED_MESSAGE.to_owned()],
        );
        return Ok(());
    }
    let client = connect(target, autostart).await?;
    match command {
        OrchestrationCommand::RunCreate(args) => {
            let request = request_id(args.request);
            let (terminal, session_id) = calling_place(target);
            let params = RunCreateParams {
                title: args.title,
                terminal,
                session_id,
                project: args.project,
                workspace: args.workspace,
                mode: args.mode.map(OrchestrationMode::from),
                integrity_mode: args.integrity_mode.map(IntegrityMode::from),
                config: None,
                auto_dispatch: args.no_auto_dispatch.then_some(false),
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_run_create(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&created, &text::run_mutation(&created, "created"));
        }
        OrchestrationCommand::RunUse(args) => {
            let (terminal, session_id) = calling_place(target);
            if terminal.is_none() && session_id.is_none() {
                return Err(not_in_terminal("run-use"));
            }
            let request = request_id(args.request);
            let params = RunUseParams {
                run: args.run,
                terminal,
                session_id,
                request_id: Some(request.clone()),
            };
            let used = client
                .orchestration_run_use(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&used, &text::run_mutation(&used, "bound to"));
        }
        OrchestrationCommand::RunCurrent => {
            let (terminal, session_id) = calling_place(target);
            if terminal.is_none() && session_id.is_none() {
                return Err(not_in_terminal("run-current"));
            }
            let run = client
                .orchestration_run_current(&RunCurrentParams {
                    terminal,
                    session_id,
                })
                .await
                .map_err(call_error)?;
            output.success(&run, &[text::run_line(&run)]);
        }
        OrchestrationCommand::RunList => {
            let list = client.orchestration_run_list().await.map_err(call_error)?;
            let lines = if list.runs.is_empty() {
                vec!["no runs".to_owned()]
            } else {
                list.runs.iter().map(text::run_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::RunShow { run } => {
            let details = client
                .orchestration_run_show(&RunRef { run })
                .await
                .map_err(call_error)?;
            output.success(&details, &text::run_details(&details));
        }
        OrchestrationCommand::RunPhase(args) => {
            let request = request_id(args.request);
            let params = RunPhaseParams {
                selector: selector(target, args.run),
                phase: args.phase.into(),
                pause_reason: args.pause_reason.map(PauseReason::from),
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_run_phase(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &text::run_mutation(&updated, "updated phase of"));
        }
        OrchestrationCommand::MilestoneCreate(args) => {
            let request = request_id(args.request);
            let params = MilestoneCreateParams {
                selector: selector(target, args.run),
                title: args.title,
                goal: args.goal,
                seq: args.seq,
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_milestone_create(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&created, &[text::milestone_mutation(&created, "created")]);
        }
        OrchestrationCommand::MilestoneList(args) => {
            let params = MilestoneListParams {
                selector: selector(target, args.run),
                status: args.status.map(MilestoneStatus::from),
            };
            let list = client
                .orchestration_milestone_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.milestones.is_empty() {
                vec!["no milestones".to_owned()]
            } else {
                list.milestones.iter().map(text::milestone_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::MilestoneUpdate(args) => {
            let request = request_id(args.request);
            let params = MilestoneUpdateParams {
                milestone: args.milestone,
                status: args.status.map(MilestoneStatus::from),
                checkpoint_ref: args.checkpoint_ref,
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_milestone_update(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &[text::milestone_mutation(&updated, "updated")]);
        }
        OrchestrationCommand::TaskCreate(args) => {
            let request = request_id(args.request);
            let params = RunTaskCreateParams {
                selector: selector(target, args.run),
                title: args.title,
                body: args.body,
                milestone_id: args.milestone,
                role: args.role.map(OrchestrationRole::from),
                depends_on: args.depends_on,
                owned_paths: args.owned_path,
                max_attempts: args.max_attempts,
                priority: args.priority,
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_task_create(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&created, &[text::task_mutation(&created, "created")]);
        }
        OrchestrationCommand::TaskList(args) => {
            let params = RunTaskListParams {
                selector: selector(target, args.run),
                status: args.status.map(RunTaskStatus::from),
                milestone_id: args.milestone,
            };
            let list = client
                .orchestration_task_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.tasks.is_empty() {
                vec!["no tasks".to_owned()]
            } else {
                list.tasks.iter().map(text::task_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::TaskUpdate(args) => {
            let request = request_id(args.request);
            let params = RunTaskUpdateParams {
                task: args.task,
                status: args.status.into(),
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_task_update(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &[text::task_mutation(&updated, "updated")]);
        }
        OrchestrationCommand::MessageSend(args) => {
            let request = request_id(args.request);
            let params = MessageSendParams {
                selector: selector(target, args.run),
                recipient: args.to,
                kind: args.kind.map(MessageKind::from),
                sender_role: args.sender_role.map(OrchestrationRole::from),
                sender_dispatch_id: args.sender_dispatch,
                task_id: args.task,
                dispatch_id: args.dispatch,
                reply_to_id: args.reply_to,
                body: args.body,
                request_id: Some(request.clone()),
            };
            let sent = client
                .orchestration_message_send(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&sent, &text::message_send_lines(&sent));
        }
        OrchestrationCommand::MessageList(args) => {
            let params = MessageListParams {
                selector: selector(target, args.run),
                recipient: args.recipient,
                since_seq: args.since_seq,
                unread_only: args.unread_only,
                limit: args.limit,
            };
            let list = client
                .orchestration_message_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.messages.is_empty() {
                vec!["no messages".to_owned()]
            } else {
                list.messages.iter().map(text::message_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::MessageAck(args) => {
            let request = request_id(args.request);
            let params = MessageAckParams {
                selector: selector(target, args.run),
                recipient: args.recipient,
                message_ids: args.message_ids,
                up_to_seq: args.up_to_seq,
                request_id: Some(request.clone()),
            };
            let acked = client
                .orchestration_message_ack(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&acked, &text::message_ack_lines(&acked));
        }
        OrchestrationCommand::WorkerDone(args) => {
            let request = request_id(args.request);
            let session_id = calling_session(target);
            let params = WorkerDoneParams {
                dispatch_id: args.dispatch,
                session_id,
                success: !args.failed,
                summary: args.summary,
                error: args.error,
                request_id: Some(request.clone()),
            };
            let done = client
                .orchestration_worker_done(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&done, &text::worker_done_lines(&done));
        }
        OrchestrationCommand::Ask(args) => {
            let request = request_id(args.request);
            let params = AskParams {
                selector: selector(target, args.run),
                milestone_id: args.milestone,
                task_id: args.task,
                title: args.title,
                body: args.body,
                options: args.options,
                timeout_ms: args.timeout_ms,
                request_id: Some(request.clone()),
            };
            let answered = client
                .orchestration_ask(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&answered, &text::ask_lines(&answered));
        }
        OrchestrationCommand::GateCreate(args) => {
            let request = request_id(args.request);
            let params = GateCreateParams {
                selector: selector(target, args.run),
                milestone_id: args.milestone,
                task_id: args.task,
                gate_type: args.gate_type.into(),
                title: args.title,
                body: args.body,
                options: args.options,
                pause_run: args.pause_run,
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_gate_create(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&created, &[text::gate_mutation(&created, "created")]);
        }
        OrchestrationCommand::GateList(args) => {
            let params = GateListParams {
                selector: selector(target, args.run),
                status: args.status.map(GateStatus::from),
            };
            let list = client
                .orchestration_gate_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.gates.is_empty() {
                vec!["no gates".to_owned()]
            } else {
                list.gates.iter().map(text::gate_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::GateResolve(args) => {
            let request = request_id(args.request);
            let params = GateResolveParams {
                gate: args.gate,
                status: args.status.into(),
                decision: args.decision,
                resolved_by: args.resolved_by,
                request_id: Some(request.clone()),
            };
            let resolved = client
                .orchestration_gate_resolve(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&resolved, &[text::gate_mutation(&resolved, "resolved")]);
        }
        OrchestrationCommand::ArtifactWrite(args) => {
            let request = request_id(args.request);
            let params = ArtifactWriteParams {
                selector: selector(target, args.run),
                milestone_id: args.milestone,
                task_id: args.task,
                dispatch_id: args.dispatch,
                kind: args.kind.into(),
                name: args.name,
                content: args.content,
                request_id: Some(request.clone()),
            };
            let written = client
                .orchestration_artifact_write(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&written, &[text::artifact_mutation(&written, "wrote")]);
        }
        OrchestrationCommand::ArtifactRead(args) => {
            let params = ArtifactReadParams {
                selector: selector(target, args.run),
                artifact: args.artifact,
                kind: args.kind.map(ArtifactKind::from),
                name: args.name,
            };
            let artifact = client
                .orchestration_artifact_read(&params)
                .await
                .map_err(call_error)?;
            output.success(&artifact, &text::artifact_read_lines(&artifact));
        }
        OrchestrationCommand::ArtifactList(args) => {
            let params = ArtifactListParams {
                selector: selector(target, args.run),
                kind: args.kind.map(ArtifactKind::from),
                milestone_id: args.milestone,
            };
            let list = client
                .orchestration_artifact_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.artifacts.is_empty() {
                vec!["no artifacts".to_owned()]
            } else {
                list.artifacts.iter().map(text::artifact_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::Dispatch(args) => {
            let is_dry = args.dry_run || args.preview_preamble;
            let request = request_id(args.request);
            let params = DispatchParams {
                selector: selector(target, args.run),
                task: args.task,
                role: args.role.map(OrchestrationRole::from),
                kind: args.kind,
                model: args.model,
                effort: args.effort,
                owned_paths: args.owned_path,
                dry_run: args.dry_run,
                preview_preamble: args.preview_preamble,
                request_id: Some(request.clone()),
            };
            let result = client
                .orchestration_dispatch(&params)
                .await
                .map_err(|error| {
                    if is_dry {
                        call_error(error)
                    } else {
                        mutation_error(error, &request)
                    }
                })?;
            output.success(&result, &text::dispatch_result_lines(&result));
        }
        OrchestrationCommand::DispatchList(args) => {
            let params = DispatchListParams {
                selector: selector(target, args.run),
                task_id: args.task,
                status: args.status.map(DispatchStatus::from),
            };
            let list = client
                .orchestration_dispatch_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.dispatches.is_empty() {
                vec!["no dispatches".to_owned()]
            } else {
                list.dispatches.iter().map(text::dispatch_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::Rotate(args) => {
            let request = request_id(args.request);
            let params = RotateParams {
                selector: selector(target, args.run),
                summary: args.summary,
                next_steps: args.next_steps,
                kind: args.kind,
                model: args.model,
                effort: args.effort,
                request_id: Some(request.clone()),
            };
            let rotated = client
                .orchestration_rotate(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&rotated, &text::rotate_lines(&rotated));
        }
        OrchestrationCommand::RequestShow { request_id } => {
            let receipt = client
                .orchestration_request_show(&RequestShowParams { request_id })
                .await
                .map_err(call_error)?;
            output.success(&receipt, &text::receipt_lines(&receipt));
        }
        OrchestrationCommand::Reset(args) => {
            let request = request_id(args.request);
            let params = ResetParams {
                scope: args.scope.into(),
                request_id: Some(request.clone()),
            };
            let reset = client
                .orchestration_reset(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&reset, &text::reset_lines(&reset));
        }
        OrchestrationCommand::CoordinatorStart(_) | OrchestrationCommand::CoordinatorStop(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovery_hint_names_request_show_and_keeps_the_error_data() {
        let failed = CliError {
            data: Some(Box::new(json!({ "method": "orchestration.reset" }))),
            ..CliError::new(
                "service.disconnected",
                "the service went away",
                exit::UNAVAILABLE,
            )
        };
        let hinted = with_recovery(failed, "req-1");
        assert_eq!(hinted.code, "service.disconnected");
        assert_eq!(hinted.exit_code, exit::UNAVAILABLE);
        assert!(
            hinted
                .message
                .contains("massorca orchestration request-show req-1"),
            "{}",
            hinted.message
        );
        let data = hinted.data.expect("data");
        assert_eq!(
            data["recovery"],
            "massorca orchestration request-show req-1"
        );
        assert_eq!(data["method"], "orchestration.reset");
    }

    fn target(home: &str, profile: &str, host: Option<&str>) -> Target {
        let profile = massorca_profile::Profile::resolve_with(
            Some(std::path::PathBuf::from(home)),
            Some(profile.to_owned()),
            |_| None,
        )
        .expect("the profile resolves");
        Target::new(profile, host.map(str::to_owned))
    }

    #[test]
    fn the_terminal_goes_only_to_the_service_that_started_it() {
        let home = std::env::temp_dir().join("orchestration-home");
        let home_text = home.to_string_lossy().into_owned();
        let id = || Some("term-1".to_owned());
        let same = || Some(home_text.clone());
        let work = || Some("work".to_owned());

        let local = target(&home_text, "work", None);
        assert_eq!(terminal_for(&local, id(), same(), work()), id());
        assert_eq!(terminal_for(&local, None, same(), work()), None);
        assert_eq!(
            terminal_for(&local, id(), same(), Some("default".to_owned())),
            None
        );
        assert_eq!(terminal_for(&local, id(), same(), None), None);
        let other_home = std::env::temp_dir()
            .join("elsewhere")
            .to_string_lossy()
            .into_owned();
        assert_eq!(terminal_for(&local, id(), Some(other_home), work()), None);
        let remote = target(&home_text, "work", Some("server"));
        assert_eq!(terminal_for(&remote, id(), same(), work()), None);
    }

    #[test]
    fn a_home_spelled_another_way_is_the_same_service() {
        let home = tempfile::tempdir().expect("a home");
        let home_text = home.path().to_string_lossy().into_owned();
        let local = target(&home_text, "work", None);
        let id = || Some("term-1".to_owned());
        let work = || Some("work".to_owned());

        let dotted = home.path().join(".").to_string_lossy().into_owned();
        assert_eq!(terminal_for(&local, id(), Some(dotted), work()), id());
        if cfg!(windows) {
            let shouted = home_text.to_uppercase();
            assert_eq!(terminal_for(&local, id(), Some(shouted), work()), id());
        }
        let missing = home.path().join("missing").to_string_lossy().into_owned();
        assert_eq!(terminal_for(&local, id(), Some(missing), work()), None);
    }

    #[test]
    fn a_host_without_orchestration_is_reported_as_migration_required_without_a_hint() {
        let missing = || ClientError::CapabilityMissing {
            what: "orchestration runs".to_owned(),
            capability: capabilities::ORCHESTRATION.to_owned(),
        };
        let error = call_error(missing());
        assert_eq!(error.code, codes::ORCHESTRATION_MIGRATION_REQUIRED);
        assert_eq!(error.exit_code, exit::ERROR);
        let mutation = mutation_error(missing(), "req-1");
        assert_eq!(mutation.code, codes::ORCHESTRATION_MIGRATION_REQUIRED);
        assert!(
            mutation.data.is_none(),
            "nothing was sent, so there is nothing to recover"
        );
    }

    #[test]
    fn the_retired_message_points_to_the_child_session_section_of_the_massorca_skill() {
        assert!(
            RETIRED_MESSAGE.contains("section Starting a child session of the massorca skill"),
            "{RETIRED_MESSAGE}"
        );
        assert!(
            !RETIRED_MESSAGE.contains("load the current orchestration skill"),
            "{RETIRED_MESSAGE}"
        );
        for command in ["run-create", "task-create", "task-update"] {
            assert!(RETIRED_MESSAGE.contains(command), "{command}");
        }
    }

    #[test]
    fn generated_request_ids_differ_within_one_process() {
        assert_ne!(generated_request_id(), generated_request_id());
    }

    #[test]
    fn dispatch_and_rotate_text_formatters_cover_preview_dispatch_and_handoff() {
        use massorca_protocol::methods::orchestration::{
            DispatchPreview, DispatchResult, DispatchStatus, OrchestrationRun, RotateResult,
            RunArtifact, RunDispatch,
        };

        let preview = DispatchResult {
            request_id: "req-prev".to_owned(),
            repeated: false,
            dry_run: true,
            dispatch: None,
            preview: Some(DispatchPreview {
                run_id: "run-1".to_owned(),
                task_id: "task-1".to_owned(),
                role: OrchestrationRole::Worker,
                kind: "fake".to_owned(),
                model: Some("m-1".to_owned()),
                effort: Some("high".to_owned()),
                read_only: false,
                owned_paths: vec!["src/a.rs".to_owned()],
                prompt_path: Some("/tmp/PROMPT.md".to_owned()),
                pointer_prompt: Some("Read \"/tmp/PROMPT.md\" and execute task.".to_owned()),
                full_prompt: Some("# Teamwork Dispatch Prompt\nBody".to_owned()),
            }),
        };
        let preview_lines = text::dispatch_result_lines(&preview).join("\n");
        assert!(preview_lines.contains("dry-run dispatch for task task-1"));
        assert!(preview_lines.contains("owned paths: src/a.rs"));
        assert!(preview_lines.contains("pointer prompt ("));
        assert!(preview_lines.contains("--- PROMPT.md ---"));

        let dispatch = RunDispatch {
            id: "disp-1".to_owned(),
            run_id: "run-1".to_owned(),
            task_id: Some("task-1".to_owned()),
            role: OrchestrationRole::Worker,
            session_id: Some("sess-1".to_owned()),
            workspace_id: Some("ws-1".to_owned()),
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            branch: Some("teamwork/run1-disp1".to_owned()),
            status: DispatchStatus::Running,
            attempt: 1,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at_ms: None,
            started_at_ms: 1,
            finished_at_ms: None,
        };
        assert!(text::dispatch_line(&dispatch).contains("disp-1\tworker\trunning\tfake"));
        let disp_lines = text::dispatch_result_lines(&DispatchResult {
            request_id: "req-d".to_owned(),
            repeated: true,
            dry_run: false,
            dispatch: Some(dispatch.clone()),
            preview: None,
        })
        .join("\n");
        assert!(disp_lines.contains("dispatched disp-1"));
        assert!(disp_lines.contains("already taken effect"));

        let rot_lines = text::rotate_lines(&RotateResult {
            request_id: "req-rot".to_owned(),
            repeated: false,
            run: OrchestrationRun {
                id: "run-1".to_owned(),
                origin_session_id: None,
                title: "demo".to_owned(),
                project_id: None,
                base_workspace_id: None,
                mode: Some(OrchestrationMode::Teamwork),
                phase: Some(RunPhase::Running),
                pause_reason: None,
                integrity_mode: Some(IntegrityMode::Balanced),
                integration_branch: None,
                integration_workspace_id: None,
                config: None,
                created_at_ms: 1,
            },
            handoff_artifact: Some(RunArtifact {
                id: "art-1".to_owned(),
                run_id: "run-1".to_owned(),
                milestone_id: None,
                task_id: None,
                dispatch_id: None,
                kind: ArtifactKind::Handoff,
                name: "rotation-1".to_owned(),
                content: "# Handoff".to_owned(),
                created_at_ms: 1,
                updated_at_ms: 1,
            }),
            previous_dispatch_id: Some("disp-old".to_owned()),
            new_dispatch: RunDispatch {
                id: "disp-new".to_owned(),
                role: OrchestrationRole::Orchestrator,
                ..dispatch
            },
        })
        .join("\n");
        assert!(rot_lines.contains("rotated orchestrator in run run-1"));
        assert!(rot_lines.contains("retired previous orchestrator dispatch disp-old"));
        assert!(rot_lines.contains("wrote handoff artifact art-1 (rotation-1)"));
    }

    #[test]
    fn artifact_read_accepts_id_alias_and_artifact_flag() {
        use clap::Parser;

        #[derive(Debug, Parser)]
        struct TestCli {
            #[command(subcommand)]
            cmd: OrchestrationCommand,
        }

        let by_id = TestCli::try_parse_from([
            "orchestration",
            "artifact-read",
            "--run",
            "run-1",
            "--id",
            "art-123",
        ])
        .expect("artifact-read --id parses");
        match by_id.cmd {
            OrchestrationCommand::ArtifactRead(args) => {
                assert_eq!(args.artifact.as_deref(), Some("art-123"));
                assert_eq!(args.run.run.as_deref(), Some("run-1"));
            }
            other => panic!("expected ArtifactRead, got {other:?}"),
        }

        let by_artifact = TestCli::try_parse_from([
            "orchestration",
            "artifact-read",
            "--run",
            "run-1",
            "--artifact",
            "art-456",
        ])
        .expect("artifact-read --artifact parses");
        match by_artifact.cmd {
            OrchestrationCommand::ArtifactRead(args) => {
                assert_eq!(args.artifact.as_deref(), Some("art-456"));
            }
            other => panic!("expected ArtifactRead, got {other:?}"),
        }
    }
}
