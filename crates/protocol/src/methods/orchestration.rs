//! Orchestration Runs (`orchestration.*`, capability `orchestration/1`, decision 0190): a lightweight container for a
//! coordinator's work, its tasks, and the request ids that let a caller resolve a lost mutation response. Apart from the
//! Bot Teams Board (`task.*`, decision 0072).
//!
//! Every mutation takes an optional `request_id`. A repeated id takes effect once and answers with the record the first
//! call touched, as `workspace.create` does; `orchestration.request_show` says whether an id took effect. An id is never
//! forgotten, and reusing one with other parameters is refused with `orchestration.request_reused`.

use serde::{Deserialize, Serialize};

/// Params: [`RunCreateParams`]. Result: [`RunMutation`].
pub const RUN_CREATE: &str = "orchestration.run_create";
/// Params: [`RunUseParams`]. Result: [`RunMutation`].
pub const RUN_USE: &str = "orchestration.run_use";
/// Params: [`RunCurrentParams`]. Result: [`OrchestrationRun`]. Refused with `orchestration.not_bound`.
pub const RUN_CURRENT: &str = "orchestration.run_current";
/// Params: none. Result: [`RunList`], oldest first.
pub const RUN_LIST: &str = "orchestration.run_list";
/// Params: [`RunRef`]. Result: [`RunDetails`].
pub const RUN_SHOW: &str = "orchestration.run_show";
/// Params: [`RunTaskCreateParams`]. Result: [`RunTaskMutation`].
pub const TASK_CREATE: &str = "orchestration.task_create";
/// Params: [`RunTaskListParams`]. Result: [`RunTaskList`], oldest first.
pub const TASK_LIST: &str = "orchestration.task_list";
/// Params: [`RunTaskUpdateParams`]. Result: [`RunTaskMutation`].
pub const TASK_UPDATE: &str = "orchestration.task_update";
/// Params: [`RequestShowParams`]. Result: [`RequestReceipt`].
pub const REQUEST_SHOW: &str = "orchestration.request_show";
/// Params: [`ResetParams`]. Result: [`ResetResult`].
pub const RESET: &str = "orchestration.reset";

/// The longest `request_id` a mutation may carry, in characters.
pub const MAX_REQUEST_ID_LEN: usize = 128;
/// The longest Run or task title, in characters.
pub const MAX_TITLE_LEN: usize = 512;
/// The longest task body, in characters.
pub const MAX_BODY_LEN: usize = 65_536;

/// Where a task of a Run stands (AUTO-16). Dispatch, which moves a task to `dispatched`, is not built yet (CLI-14).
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
    /// Every Run, with its tasks and bindings. Request ids stay.
    All,
    /// Every task of every Run; Runs, bindings and request ids stay.
    Tasks,
    /// Orchestration messages. Clears nothing until messages exist (CLI-13).
    Messages,
    /// A value from a newer peer that this build does not know; refused.
    #[serde(other)]
    Unknown,
}

/// Params of `orchestration.run_create`. `terminal` or `session_id` is the coordinator to bind.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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

/// One Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestrationRun {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_workspace_id: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunList {
    pub runs: Vec<OrchestrationRun>,
}

/// Result of `orchestration.run_show`: the Run, its tasks oldest first, and the terminals bound to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDetails {
    pub run: OrchestrationRun,
    pub tasks: Vec<RunTask>,
    pub terminals: Vec<String>,
}

/// Result of `orchestration.run_create` and `orchestration.run_use`. `repeated` is true when the request id had taken
/// effect before and this call changed nothing; `terminal` is then the one the first call bound. `run` is absent, and
/// `record_gone` true, when a reset has removed the Run since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

fn is_false(value: &bool) -> bool {
    !*value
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTaskCreateParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunTaskListParams {
    #[serde(flatten)]
    pub selector: RunSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<RunTaskStatus>,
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
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The record the mutation made or changed: a Run, a task, or the terminal `run_use` bound.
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
