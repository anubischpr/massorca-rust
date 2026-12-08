//! `massorca task ...`: the tasks on a team's Board (decision 0072).

mod text;

use crate::target::Target;
use clap::{Args, Subcommand, ValueEnum};
use massorca_protocol::codes;
use massorca_protocol::methods::tasks::{
    Column, DispatchTargetKind, Task, TaskCreateParams, TaskDispatchParams, TaskDispatchResult,
    TaskListParams, TaskRef, TaskStopParams, TaskUpdateParams,
};
use massorca_protocol::methods::teams::{TeamAccess, TeamRef};

use crate::connect::connect;
use crate::error::CliError;
use crate::output::Output;
use massorca_client::Client;

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// Creates a task on a team's Board, in the To do column.
    Create(TaskCreateArgs),
    /// Lists tasks, oldest first, filtered by team or Board column.
    List(TaskListArgs),
    /// Shows one task.
    Show {
        /// Task id.
        task: String,
    },
    /// Changes a task: its title, body, bot or project. An empty bot or project clears it.
    Update(TaskUpdateArgs),
    /// Starts the task's bot on it, in the team's folder workspace. A failed start keeps the task in To do with the reason.
    Start {
        /// Task id.
        task: String,
    },
    /// Dispatches a Board task to an existing supervised terminal or spawns a new worker terminal.
    Dispatch(TaskDispatchArgs),
    /// Marks a task done by hand, for work that finished outside an agent.
    Done {
        /// Task id.
        task: String,
    },
    /// Clears a task's outcome and error. Refused while its agent session runs.
    Reopen {
        /// Task id.
        task: String,
    },
    /// Stops the agent a task runs in. The task keeps its session and shows Stopped.
    Stop {
        /// Task id.
        task: String,
        /// Skip the grace period and end the agent's processes at once.
        #[arg(long)]
        force: bool,
    },
    /// Removes a task. Refused while its agent session runs.
    Rm {
        /// Task id.
        task: String,
    },
}

#[derive(Debug, Args)]
pub struct TaskCreateArgs {
    /// Team id or name.
    pub team: String,
    /// What the task is.
    pub title: String,
    /// Bot of the team that owns the task: id or name.
    #[arg(long, value_name = "BOT")]
    pub bot: Option<String>,
    /// Project of the team the task belongs to: id or name.
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
    /// More detail for the agent.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
}

#[derive(Debug, Args)]
pub struct TaskListArgs {
    /// Only the tasks of this team: id or name.
    #[arg(long, value_name = "TEAM")]
    pub team: Option<String>,
    /// Only the tasks in this Board column.
    #[arg(long, value_enum, value_name = "COLUMN")]
    pub column: Option<ColumnArg>,
}

/// The Board columns a task list can be filtered by.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ColumnArg {
    Open,
    Running,
    Waiting,
    Done,
}

impl From<ColumnArg> for Column {
    fn from(column: ColumnArg) -> Self {
        match column {
            ColumnArg::Open => Self::Open,
            ColumnArg::Running => Self::Running,
            ColumnArg::Waiting => Self::Waiting,
            ColumnArg::Done => Self::Done,
        }
    }
}

#[derive(Debug, Args)]
pub struct TaskUpdateArgs {
    /// Task id.
    pub task: String,
    /// New title of the task.
    #[arg(long, value_name = "TEXT")]
    pub title: Option<String>,
    /// New body of the task. An empty value clears it.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
    /// Bot of the team that owns the task: id or name. An empty value clears it.
    #[arg(long, value_name = "BOT")]
    pub bot: Option<String>,
    /// Project of the team the task belongs to: id or name. An empty value clears it.
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
}

#[derive(Debug, Args)]
pub struct TaskDispatchArgs {
    /// Task id.
    pub task: String,
    /// Existing live supervised terminal id to dispatch into.
    #[arg(
        long,
        alias = "to",
        value_name = "TERMINAL",
        conflicts_with = "session"
    )]
    pub terminal: Option<String>,
    /// Existing live agent session id to dispatch into.
    #[arg(long, value_name = "SESSION", conflicts_with = "terminal")]
    pub session: Option<String>,
    /// Agent kind override when spawning a new supervised terminal.
    #[arg(long = "agent", value_name = "KIND")]
    pub kind: Option<String>,
    /// Model override when spawning a new supervised terminal.
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Effort level override when spawning a new supervised terminal.
    #[arg(long, value_name = "LEVEL")]
    pub effort: Option<String>,
    /// Permission mode override when spawning a new supervised terminal.
    #[arg(long = "mode", value_name = "MODE")]
    pub permission_mode: Option<String>,
    /// Extra preamble instructions prepended to the dispatch prompt.
    #[arg(long, value_name = "TEXT")]
    pub preamble: Option<String>,
    /// Force prompt delivery when the target supervised terminal is busy or waiting.
    #[arg(long)]
    pub force: bool,
    /// Preview the dispatch target and rendered preamble without mutating state or sending input.
    #[arg(long, alias = "preview")]
    pub dry_run: bool,
    /// Idempotency key for safe retries.
    #[arg(long, value_name = "ID")]
    pub request_id: Option<String>,
}

/// Runs one `task` subcommand against the service of `profile`.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: TaskCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    match command {
        TaskCommand::Create(args) => {
            let task = client
                .task_create(&TaskCreateParams {
                    team: args.team,
                    title: args.title,
                    body: args.body,
                    bot: args.bot,
                    project: args.project,
                    origin: None,
                })
                .await?;
            output.success(&task, &[text::task_line(&task, "created")]);
        }
        TaskCommand::List(args) => {
            let list = client
                .task_list(&TaskListParams {
                    team: args.team,
                    project: None,
                    bot: None,
                    column: args.column.map(Column::from),
                })
                .await?;
            let lines = if list.tasks.is_empty() {
                vec!["no tasks".to_owned()]
            } else {
                text::task_table(&list.tasks)
            };
            output.success(&list, &lines);
        }
        TaskCommand::Show { task } => {
            let shown = client.task_show(&TaskRef { task: task.clone() }).await?;
            let tree = client.team_delegation_tree(&TaskRef { task }).await?;
            let mut lines = text::task_details(&shown);
            lines.extend(text::delegation_lines(&tree.children));
            output.success(&shown, &lines);
        }
        TaskCommand::Update(args) => {
            let task = client
                .task_update(&TaskUpdateParams {
                    task: args.task,
                    title: args.title,
                    body: args.body,
                    bot: args.bot,
                    project: args.project,
                })
                .await?;
            output.success(&task, &[text::task_line(&task, "updated")]);
        }
        TaskCommand::Start { task } => {
            let started = client
                .task_start(&TaskRef { task })
                .await
                .map_err(|error| too_old_to_start(error.into()))?;
            let mut lines = vec![text::task_line(&started, "started")];
            lines.extend(no_bypass_notice(&client, &started).await);
            output.success(&started, &lines);
        }
        TaskCommand::Dispatch(args) => {
            let dispatched = client
                .task_dispatch(&TaskDispatchParams {
                    task: args.task,
                    terminal: args.terminal,
                    session: args.session,
                    kind: args.kind,
                    model: args.model,
                    effort: args.effort,
                    permission_mode: args.permission_mode,
                    preamble: args.preamble,
                    force: args.force,
                    dry_run: args.dry_run,
                    request_id: args.request_id,
                })
                .await
                .map_err(|error| too_old_to_start(error.into()))?;
            let mut lines = dispatch_lines(&dispatched);
            if !dispatched.dry_run && dispatched.target == DispatchTargetKind::SpawnedTerminal {
                lines.extend(no_bypass_notice(&client, &dispatched.task).await);
            }
            output.success(&dispatched, &lines);
        }
        TaskCommand::Done { task } => {
            let done = client.task_done(&TaskRef { task }).await?;
            output.success(&done, &[text::task_line(&done, "done")]);
        }
        TaskCommand::Reopen { task } => {
            let reopened = client.task_reopen(&TaskRef { task }).await?;
            output.success(&reopened, &[text::task_line(&reopened, "reopened")]);
        }
        TaskCommand::Stop { task, force } => {
            let stopped = client.task_stop(&TaskStopParams { task, force }).await?;
            output.success(&stopped, &[text::task_line(&stopped, "stopped")]);
        }
        TaskCommand::Rm { task } => {
            let removed = client.task_remove(&TaskRef { task }).await?;
            output.success(&removed, &[text::task_line(&removed, "removed")]);
        }
    }
    Ok(())
}

/// A full-access team's bot whose agent declares no bypass mode runs in the agent's own default; the start says so.
/// Best effort: a failed read only drops the sentence.
async fn no_bypass_notice(client: &Client, task: &Task) -> Option<String> {
    let session = task.session_id.as_deref()?;
    let team = client
        .team_show(&TeamRef {
            team: task.team_id.clone(),
        })
        .await
        .ok()?;
    if team.access != TeamAccess::Full {
        return None;
    }
    let run = client.agent_show(session).await.ok()?;
    run.permission_mode.is_none().then(|| {
        format!(
            "Full access: the {} agent has no mode that skips permission prompts, so it runs in its own default mode",
            run.kind
        )
    })
}

/// `task.start` came after the rest of `teams/1`, so an older host answers it as an unknown method.
fn too_old_to_start(error: CliError) -> CliError {
    if error.code == codes::METHOD_NOT_FOUND {
        return CliError {
            message: "this host is too old to run tasks; update it".to_owned(),
            ..error
        };
    }
    error
}

fn dispatch_lines(result: &TaskDispatchResult) -> Vec<String> {
    let verb = if result.dry_run {
        "dry-run dispatch for"
    } else if result.replayed {
        "replayed dispatch for"
    } else {
        "dispatched"
    };
    let target = match result.target {
        DispatchTargetKind::ExistingTerminal => "existing_terminal",
        DispatchTargetKind::SpawnedTerminal => "spawned_terminal",
        DispatchTargetKind::Unknown => "unknown",
    };
    let mut lines = vec![
        text::task_line(&result.task, verb),
        format!("target: {target}"),
    ];
    if let Some(terminal_id) = &result.terminal_id {
        lines.push(format!("terminal: {terminal_id}"));
    }
    if let Some(session_id) = &result.session_id {
        lines.push(format!("session: {session_id}"));
    }
    if let Some(workspace_id) = &result.workspace_id {
        lines.push(format!("workspace: {workspace_id}"));
    }
    for warning in &result.warnings {
        lines.push(format!("warning: {warning}"));
    }
    if result.dry_run {
        lines.push(format!("prompt: {}", result.prompt));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::exit;

    #[test]
    fn an_unknown_task_start_method_says_the_host_is_too_old() {
        let old = too_old_to_start(CliError::new(
            codes::METHOD_NOT_FOUND,
            "unknown method task.start",
            exit::ERROR,
        ));
        assert_eq!(old.code, codes::METHOD_NOT_FOUND);
        assert_eq!(old.message, "this host is too old to run tasks; update it");

        let other = too_old_to_start(CliError::new(codes::BOT_BUSY, "mara is busy", exit::ERROR));
        assert_eq!(other.message, "mara is busy");
    }
}
