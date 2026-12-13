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
    /// Project id, name, or path for scoping the Run.
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
    /// Workspace id, name, or path for scoping the Run.
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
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
    /// The one scope to clear: `all` (Runs with their tasks and bindings), `tasks`, or `messages` (nothing yet).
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
        OrchestrationCommand::TaskCreate(args) => {
            let request = request_id(args.request);
            let params = RunTaskCreateParams {
                selector: selector(target, args.run),
                title: args.title,
                body: args.body,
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
}
