//! `massorca orchestration ...`: Runs, their tasks and request receipts for coordinator agents (CLI-12, decision 0190).
//! Apart from `massorca task`, the Bot Teams Board.
//!
//! A command run inside a MassOrca terminal reads the terminal's id from `MASSORCA_TERMINAL_ID`, which the service sets
//! in every terminal it starts; outside one, `--run` names the Run.

mod text;

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand, ValueEnum};
use massorca_client::Client;
use massorca_protocol::methods::orchestration::{
    RequestShowParams, ResetParams, ResetScope, RunCreateParams, RunCurrentParams, RunRef,
    RunSelector, RunTaskCreateParams, RunTaskListParams, RunTaskStatus, RunTaskUpdateParams,
    RunUseParams,
};
use massorca_protocol::{capabilities, codes};
use serde_json::{Value, json};

use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

/// The variable the service sets to a terminal's id in every terminal it starts.
pub const TERMINAL_ENV: &str = "MASSORCA_TERMINAL_ID";

/// What the retired coordinator commands print instead of acting.
pub const RETIRED_MESSAGE: &str = "this command is retired and does nothing; load the current orchestration skill and drive the run with `massorca orchestration run-create`, `task-create` and `task-update`";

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
    /// Creates a pending task in the bound Run, or the Run `--run` names.
    TaskCreate(TaskCreateArgs),
    /// Lists the tasks of the bound Run, or the Run `--run` names, oldest first.
    TaskList(TaskListArgs),
    /// Changes the status of a task.
    TaskUpdate(TaskUpdateArgs),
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
pub struct ResetArgs {
    /// The one scope to clear: `all` (Runs, tasks, bindings, request ids), `tasks`, or `messages` (nothing yet).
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

/// The calling terminal's id, from the variable its service set; `None` outside a MassOrca terminal.
fn calling_terminal() -> Option<String> {
    std::env::var(TERMINAL_ENV)
        .ok()
        .filter(|id| !id.trim().is_empty())
}

fn selector(run: RunArg) -> RunSelector {
    match run.run {
        Some(run) => RunSelector {
            run: Some(run),
            terminal: None,
        },
        None => RunSelector {
            run: None,
            terminal: calling_terminal(),
        },
    }
}

fn not_in_terminal(what: &str) -> CliError {
    CliError::new(
        codes::ORCHESTRATION_NOT_BOUND,
        format!(
            "{what} needs a MassOrca terminal ({TERMINAL_ENV} is not set); pass the run id instead"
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

/// An older host without `orchestration/1` gets no request, so nothing changes on it (CLI-03).
fn require_contract(client: &Client) -> Result<(), CliError> {
    if client.has_capability(capabilities::ORCHESTRATION) {
        return Ok(());
    }
    Err(CliError::new(
        codes::ORCHESTRATION_MIGRATION_REQUIRED,
        "this host has no orchestration runs; update it, then retry",
        exit::ERROR,
    ))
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
    require_contract(&client)?;
    match command {
        OrchestrationCommand::RunCreate(args) => {
            let request = request_id(args.request);
            let params = RunCreateParams {
                title: args.title,
                terminal: calling_terminal(),
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_run_create(&params)
                .await
                .map_err(|error| with_recovery(error.into(), &request))?;
            output.success(&created, &text::run_mutation(&created, "created"));
        }
        OrchestrationCommand::RunUse(args) => {
            let terminal = calling_terminal().ok_or_else(|| not_in_terminal("run-use"))?;
            let request = request_id(args.request);
            let params = RunUseParams {
                run: args.run,
                terminal,
                request_id: Some(request.clone()),
            };
            let used = client
                .orchestration_run_use(&params)
                .await
                .map_err(|error| with_recovery(error.into(), &request))?;
            output.success(&used, &text::run_mutation(&used, "bound to"));
        }
        OrchestrationCommand::RunCurrent => {
            let terminal = calling_terminal().ok_or_else(|| not_in_terminal("run-current"))?;
            let run = client
                .orchestration_run_current(&RunCurrentParams { terminal })
                .await?;
            output.success(&run, &[text::run_line(&run)]);
        }
        OrchestrationCommand::RunList => {
            let list = client.orchestration_run_list().await?;
            let lines = if list.runs.is_empty() {
                vec!["no runs".to_owned()]
            } else {
                list.runs.iter().map(text::run_line).collect()
            };
            output.success(&list, &lines);
        }
        OrchestrationCommand::RunShow { run } => {
            let details = client.orchestration_run_show(&RunRef { run }).await?;
            output.success(&details, &text::run_details(&details));
        }
        OrchestrationCommand::TaskCreate(args) => {
            let request = request_id(args.request);
            let params = RunTaskCreateParams {
                selector: selector(args.run),
                title: args.title,
                body: args.body,
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_task_create(&params)
                .await
                .map_err(|error| with_recovery(error.into(), &request))?;
            output.success(&created, &[text::task_mutation(&created, "created")]);
        }
        OrchestrationCommand::TaskList(args) => {
            let params = RunTaskListParams {
                selector: selector(args.run),
                status: args.status.map(RunTaskStatus::from),
            };
            let list = client.orchestration_task_list(&params).await?;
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
                .map_err(|error| with_recovery(error.into(), &request))?;
            output.success(&updated, &[text::task_mutation(&updated, "updated")]);
        }
        OrchestrationCommand::RequestShow { request_id } => {
            let receipt = client
                .orchestration_request_show(&RequestShowParams { request_id })
                .await?;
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
                .map_err(|error| with_recovery(error.into(), &request))?;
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

    #[test]
    fn generated_request_ids_differ_within_one_process() {
        assert_ne!(generated_request_id(), generated_request_id());
    }
}
