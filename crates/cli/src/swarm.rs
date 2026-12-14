//! `massorca swarm ...`: Workspace Swarm missions, board posts, smart multi-lab worker spawning,
//! mention-aware waiting, model failover, worker termination, and mission close.

use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use massorca_client::Client;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_WORKSPACE_SWARM_CHANGED};
use massorca_protocol::methods::workspace_swarm::{
    WorkspaceSwarmAddParams, WorkspaceSwarmCloseParams, WorkspaceSwarmInitParams,
    WorkspaceSwarmKillParams, WorkspaceSwarmMember, WorkspaceSwarmMemberRole,
    WorkspaceSwarmMemberState, WorkspaceSwarmMessage, WorkspaceSwarmMission,
    WorkspaceSwarmMissionStatus, WorkspaceSwarmModelParams, WorkspaceSwarmPostParams,
    WorkspaceSwarmReadParams, WorkspaceSwarmReadResult, WorkspaceSwarmSnapshot,
    WorkspaceSwarmStatusParams, WorkspaceSwarmTask, WorkspaceSwarmTaskCreateParams,
    WorkspaceSwarmTaskListParams, WorkspaceSwarmTaskStatus, WorkspaceSwarmTaskUpdateParams,
    WorkspaceSwarmThread, WorkspaceSwarmThreadCreateParams, WorkspaceSwarmThreadListParams,
    WorkspaceSwarmThreadUpdateParams,
};
use massorca_protocol::{capabilities, codes};

use crate::agent_hook::{ENV_SESSION, ENV_TOKEN};
use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum SwarmCommand {
    /// Initializes (or returns) the active Workspace Swarm mission for a coordinator session.
    Init(SwarmInitArgs),
    /// Spawns an unlisted ephemeral worker or read-only verifier, using smart quota routing when `--kind` is omitted.
    Add(SwarmAddArgs),
    /// Posts a message or `@mention` handoff to the persisted Swarm Board.
    Post(SwarmPostArgs),
    /// Reads messages from the persisted Swarm Board.
    Read(SwarmReadArgs),
    /// Shows the Workspace Swarm mission, members, and recent board messages.
    Status(SwarmTargetArgs),
    /// Waits until a new Swarm Board message arrives (mentioning this member/`@all`, or any post with `--all`).
    Wait(SwarmWaitArgs),
    /// Switches a Swarm member's model (and optional effort) live or for its next resume.
    Model(SwarmModelArgs),
    /// Stops a Swarm worker or verifier and marks it killed.
    Kill(SwarmKillArgs),
    /// Closes the active Workspace Swarm mission and puts its Monitor to sleep.
    Close(SwarmCloseArgs),
    /// Manages execution threads (waves) for a Workspace Swarm mission.
    #[command(subcommand)]
    Thread(SwarmThreadCommand),
    /// Manages tasks for a Workspace Swarm mission.
    #[command(subcommand)]
    Task(SwarmTaskCommand),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SwarmTaskStatusArg {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl From<SwarmTaskStatusArg> for WorkspaceSwarmTaskStatus {
    fn from(status: SwarmTaskStatusArg) -> Self {
        match status {
            SwarmTaskStatusArg::Pending => Self::Pending,
            SwarmTaskStatusArg::Running => Self::Running,
            SwarmTaskStatusArg::Done => Self::Done,
            SwarmTaskStatusArg::Failed => Self::Failed,
            SwarmTaskStatusArg::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum SwarmThreadCommand {
    /// Creates an execution thread (wave) in the Swarm mission.
    Create(SwarmThreadCreateArgs),
    /// Updates an execution thread (wave) in the Swarm mission.
    Update(SwarmThreadUpdateArgs),
    /// Lists execution threads (waves) in the Swarm mission.
    List(SwarmTargetArgs),
}

#[derive(Debug, Args)]
pub struct SwarmThreadCreateArgs {
    /// Thread/wave title.
    pub title: String,
    /// Zero-based wave index (defaults to 0).
    #[arg(long, value_name = "INDEX")]
    pub wave: Option<i64>,
    /// Initial thread status.
    #[arg(long, value_enum)]
    pub status: Option<SwarmTaskStatusArg>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmThreadUpdateArgs {
    /// Thread id to update.
    pub id: String,
    /// Updated thread/wave title.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// Updated wave index.
    #[arg(long, value_name = "INDEX")]
    pub wave: Option<i64>,
    /// Updated thread status.
    #[arg(long, value_enum)]
    pub status: Option<SwarmTaskStatusArg>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Subcommand)]
pub enum SwarmTaskCommand {
    /// Creates a task in the Swarm mission.
    Create(SwarmTaskCreateArgs),
    /// Updates a task in the Swarm mission.
    Update(SwarmTaskUpdateArgs),
    /// Lists tasks in the Swarm mission.
    List(SwarmTaskListArgs),
}

#[derive(Debug, Args)]
pub struct SwarmTaskCreateArgs {
    /// Task title.
    pub title: String,
    /// Optional thread id this task belongs to.
    #[arg(long, value_name = "THREAD")]
    pub thread: Option<String>,
    /// Optional member name assigned to this task.
    #[arg(long, value_name = "MEMBER")]
    pub member: Option<String>,
    /// Initial task status (defaults to pending).
    #[arg(long, value_enum)]
    pub status: Option<SwarmTaskStatusArg>,
    /// Ordering index within the mission/thread.
    #[arg(long, value_name = "N")]
    pub ordinal: Option<i64>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmTaskUpdateArgs {
    /// Task id to update.
    pub id: String,
    /// Reassign to a different thread id.
    #[arg(long, value_name = "THREAD")]
    pub thread: Option<String>,
    /// Assign or reassign member name.
    #[arg(long, value_name = "MEMBER")]
    pub member: Option<String>,
    /// Updated task title.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// Updated task status.
    #[arg(long, value_enum)]
    pub status: Option<SwarmTaskStatusArg>,
    /// Updated ordering index.
    #[arg(long, value_name = "N")]
    pub ordinal: Option<i64>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmTaskListArgs {
    /// Filter tasks by thread id.
    #[arg(long, value_name = "THREAD")]
    pub thread: Option<String>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmTargetArgs {
    /// Swarm mission id. Defaults to the active mission of `--coordinator` or the current agent run.
    #[arg(long, value_name = "MISSION")]
    pub mission: Option<String>,
    /// Coordinator session id (or unique prefix). Defaults to `MASSORCA_AGENT_SESSION` inside a run.
    #[arg(long, value_name = "SESSION")]
    pub coordinator: Option<String>,
}

#[derive(Debug, Args)]
pub struct SwarmInitArgs {
    /// Coordinator session id (or unique prefix). Defaults to `MASSORCA_AGENT_SESSION` inside a run.
    #[arg(long, value_name = "SESSION")]
    pub coordinator: Option<String>,
    /// Short mission title shown in the Swarm Work panel.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// Mission goal statement.
    #[arg(long, value_name = "TEXT")]
    pub goal: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum SwarmRoleArg {
    #[default]
    Worker,
    Verifier,
}

impl From<SwarmRoleArg> for WorkspaceSwarmMemberRole {
    fn from(role: SwarmRoleArg) -> Self {
        match role {
            SwarmRoleArg::Worker => Self::Worker,
            SwarmRoleArg::Verifier => Self::Verifier,
        }
    }
}

#[derive(Debug, Args)]
pub struct SwarmAddArgs {
    /// Unique lowercase member name (for example `backend`, `lane-a`, or `verifier`).
    pub name: String,
    /// Assignment brief describing ownership and completion criteria.
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    pub brief: String,
    /// Member role (`worker` or `verifier`). `verifier` implies `--read-only`.
    #[arg(long, value_enum, default_value_t = SwarmRoleArg::Worker)]
    pub role: SwarmRoleArg,
    /// Agent kind (`claude`, `codex`, ...). Omit or pass `auto` to route across healthy labs by quota, reset horizon, and load.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
    /// Explicit model id; omit or pass `auto` to select automatically by task complexity (lightweight for read/explore, balanced for coding/review, heavy for architecture).
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Explicit reasoning effort level; omit or pass `auto` to select automatically (`low` for simple read/explore, `medium` for coding/review, `high` for deep architecture).
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    /// Run the worker read-only in the coordinator's workspace.
    #[arg(long)]
    pub read_only: bool,
    /// Short task title shown in the Swarm Overview & Members tabs.
    #[arg(long, value_name = "TITLE")]
    pub task_title: Option<String>,
    /// Optional execution thread id to attach this worker's task to.
    #[arg(long, value_name = "THREAD")]
    pub thread: Option<String>,
    /// Optional wave index (defaults to 0 when creating a thread automatically).
    #[arg(long, value_name = "INDEX")]
    pub wave: Option<i64>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmPostArgs {
    /// Message text to post on the Swarm Board (supports `@member`, `@all`, and `[done]` / `[blocked]` / `[ready-for-review]` / `[changes-requested]`).
    #[arg(allow_hyphen_values = true)]
    pub text: String,
    /// Sender member name (defaults to the caller's Swarm member name inside a run, or `coordinator`).
    #[arg(long = "as", value_name = "NAME")]
    pub sender: Option<String>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmReadArgs {
    /// Only return messages with `seq > SINCE`.
    #[arg(long, value_name = "SEQ")]
    pub since: Option<i64>,
    /// Maximum number of messages to return.
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmWaitArgs {
    /// Wait for messages strictly newer than this sequence number. Defaults to the current board head.
    #[arg(long, value_name = "SEQ")]
    pub since: Option<i64>,
    /// Wake on any new board message instead of only `@<member>` / `@all` mentions.
    #[arg(long, short = 'a')]
    pub all: bool,
    /// Member name used for mention filtering (defaults to caller member or `coordinator`).
    #[arg(long = "as", value_name = "NAME")]
    pub member: Option<String>,
    /// Give up waiting after this many seconds and exit non-zero.
    #[arg(long, value_name = "SECS")]
    pub timeout: Option<u64>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmModelArgs {
    /// Target Swarm member name.
    pub member: String,
    /// New model id.
    pub model: String,
    /// Optional reasoning effort level.
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmKillArgs {
    /// Target Swarm worker or verifier name.
    pub member: String,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

#[derive(Debug, Args)]
pub struct SwarmCloseArgs {
    /// Optional closing synthesis summary posted to the board.
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    pub summary: Option<String>,
    /// Force close even if unresolved verifier `[changes-requested]` or open tasks remain.
    #[arg(long)]
    pub force: bool,
    #[command(flatten)]
    pub target: SwarmTargetArgs,
}

pub async fn execute(
    target: &Target,
    autostart: bool,
    command: SwarmCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    require_capability(&client)?;
    let inside = run_identity();
    let default_session = inside.as_ref().map(|(s, _)| s.clone());
    let run_token = inside.as_ref().map(|(_, t)| t.clone());

    match command {
        SwarmCommand::Init(args) => {
            let coordinator_session_id = args.coordinator.or(default_session).ok_or_else(|| {
                CliError::new(
                    "usage.invalid_arguments",
                    "pass --coordinator <SESSION> (or run inside an agent session)",
                    exit::USAGE,
                )
            })?;
            let mission = client
                .workspace_swarm_init(&WorkspaceSwarmInitParams {
                    coordinator_session_id,
                    title: args.title.unwrap_or_default(),
                    goal: args.goal.unwrap_or_default(),
                })
                .await?;
            output.success(&mission, &mission_lines(&mission));
        }
        SwarmCommand::Add(args) => {
            let member = client
                .workspace_swarm_add(&WorkspaceSwarmAddParams {
                    mission_id: args.target.mission,
                    coordinator_session_id: args.target.coordinator.or(default_session),
                    name: args.name,
                    role: args.role.into(),
                    brief: args.brief,
                    kind: args.kind,
                    model: args.model,
                    effort: args.effort,
                    read_only: args.read_only,
                    task_title: args.task_title,
                    thread_id: args.thread,
                    wave_index: args.wave,
                    token: run_token,
                })
                .await?;
            output.success(&member, &[member_line(&member)]);
        }
        SwarmCommand::Post(args) => {
            let message = client
                .workspace_swarm_post(&WorkspaceSwarmPostParams {
                    mission_id: args.target.mission,
                    coordinator_session_id: args.target.coordinator.or(default_session),
                    sender: args.sender.unwrap_or_default(),
                    text: args.text,
                    token: run_token,
                })
                .await?;
            output.success(&message, &[message_line(&message)]);
        }
        SwarmCommand::Read(args) => {
            let read = client
                .workspace_swarm_read(&WorkspaceSwarmReadParams {
                    mission_id: args.target.mission,
                    coordinator_session_id: args.target.coordinator.or(default_session),
                    since: args.since,
                    limit: args.limit,
                })
                .await?;
            output.success(&read, &read_lines(&read));
        }
        SwarmCommand::Status(args) => {
            let snapshot = client
                .workspace_swarm_status(&WorkspaceSwarmStatusParams {
                    mission_id: args.mission,
                    coordinator_session_id: args.coordinator.or(default_session),
                })
                .await?;
            output.success(&snapshot, &snapshot_lines(&snapshot));
        }
        SwarmCommand::Wait(args) => {
            let result = wait_for_board(&client, args, default_session).await?;
            output.success(&result, &read_lines(&result));
        }
        SwarmCommand::Model(args) => {
            let updated = client
                .workspace_swarm_model(&WorkspaceSwarmModelParams {
                    mission_id: args.target.mission,
                    coordinator_session_id: args.target.coordinator.or(default_session),
                    member: args.member,
                    model: args.model,
                    effort: args.effort,
                })
                .await?;
            output.success(&updated, &[member_line(&updated)]);
        }
        SwarmCommand::Kill(args) => {
            let killed = client
                .workspace_swarm_kill(&WorkspaceSwarmKillParams {
                    mission_id: args.target.mission,
                    coordinator_session_id: args.target.coordinator.or(default_session),
                    member: args.member,
                })
                .await?;
            output.success(&killed, &[member_line(&killed)]);
        }
        SwarmCommand::Close(args) => {
            let closed = client
                .workspace_swarm_close(&WorkspaceSwarmCloseParams {
                    mission_id: args.target.mission,
                    coordinator_session_id: args.target.coordinator.or(default_session),
                    summary: args.summary,
                    force: args.force,
                })
                .await?;
            output.success(&closed, &mission_lines(&closed));
        }
        SwarmCommand::Thread(sub) => match sub {
            SwarmThreadCommand::Create(args) => {
                let thread = client
                    .workspace_swarm_thread_create(&WorkspaceSwarmThreadCreateParams {
                        mission_id: args.target.mission,
                        coordinator_session_id: args.target.coordinator.or(default_session),
                        title: args.title,
                        wave_index: args.wave,
                        status: args.status.map(Into::into),
                    })
                    .await?;
                output.success(&thread, &[thread_line(&thread)]);
            }
            SwarmThreadCommand::Update(args) => {
                let thread = client
                    .workspace_swarm_thread_update(&WorkspaceSwarmThreadUpdateParams {
                        mission_id: args.target.mission,
                        coordinator_session_id: args.target.coordinator.or(default_session),
                        id: args.id,
                        title: args.title,
                        wave_index: args.wave,
                        status: args.status.map(Into::into),
                    })
                    .await?;
                output.success(&thread, &[thread_line(&thread)]);
            }
            SwarmThreadCommand::List(args) => {
                let list = client
                    .workspace_swarm_thread_list(&WorkspaceSwarmThreadListParams {
                        mission_id: args.mission,
                        coordinator_session_id: args.coordinator.or(default_session),
                    })
                    .await?;
                let lines: Vec<String> = list.threads.iter().map(thread_line).collect();
                output.success(&list, &lines);
            }
        },
        SwarmCommand::Task(sub) => match sub {
            SwarmTaskCommand::Create(args) => {
                let task = client
                    .workspace_swarm_task_create(&WorkspaceSwarmTaskCreateParams {
                        mission_id: args.target.mission,
                        coordinator_session_id: args.target.coordinator.or(default_session),
                        thread_id: args.thread,
                        member_name: args.member,
                        title: args.title,
                        status: args.status.map(Into::into),
                        ordinal: args.ordinal,
                    })
                    .await?;
                output.success(&task, &[task_line(&task)]);
            }
            SwarmTaskCommand::Update(args) => {
                let task = client
                    .workspace_swarm_task_update(&WorkspaceSwarmTaskUpdateParams {
                        mission_id: args.target.mission,
                        coordinator_session_id: args.target.coordinator.or(default_session),
                        id: args.id,
                        thread_id: args.thread,
                        member_name: args.member,
                        title: args.title,
                        status: args.status.map(Into::into),
                        ordinal: args.ordinal,
                    })
                    .await?;
                output.success(&task, &[task_line(&task)]);
            }
            SwarmTaskCommand::List(args) => {
                let list = client
                    .workspace_swarm_task_list(&WorkspaceSwarmTaskListParams {
                        mission_id: args.target.mission,
                        coordinator_session_id: args.target.coordinator.or(default_session),
                        thread_id: args.thread,
                    })
                    .await?;
                let lines: Vec<String> = list.tasks.iter().map(task_line).collect();
                output.success(&list, &lines);
            }
        },
    }
    Ok(())
}

async fn wait_for_board(
    client: &Client,
    args: SwarmWaitArgs,
    default_session: Option<String>,
) -> Result<WorkspaceSwarmReadResult, CliError> {
    let coordinator_session_id = args.target.coordinator.or(default_session.clone());
    let snapshot = client
        .workspace_swarm_status(&WorkspaceSwarmStatusParams {
            mission_id: args.target.mission.clone(),
            coordinator_session_id: coordinator_session_id.clone(),
        })
        .await?;
    let coord_id = snapshot.mission.coordinator_session_id.clone();
    let mission_id = snapshot.mission.id.clone();
    let since = args.since.unwrap_or(snapshot.head_seq);
    let my_name = args.member.unwrap_or_else(|| {
        if let Some(session_id) = default_session.as_deref()
            && let Some(member) = snapshot
                .members
                .iter()
                .find(|m| m.session_id.as_deref() == Some(session_id))
        {
            return member.name.clone();
        }
        "coordinator".to_owned()
    });
    let mentions_only = !args.all;

    let mut events = client.subscribe_events().await?;
    if args.since.is_none() && snapshot.mission.status != WorkspaceSwarmMissionStatus::Active {
        return Ok(WorkspaceSwarmReadResult {
            mission_id,
            head_seq: snapshot.head_seq,
            messages: Vec::new(),
        });
    }
    let wait_fut = async {
        loop {
            let read = client
                .workspace_swarm_read(&WorkspaceSwarmReadParams {
                    mission_id: Some(mission_id.clone()),
                    coordinator_session_id: Some(coord_id.clone()),
                    since: Some(since),
                    limit: None,
                })
                .await?;
            let matched: Vec<WorkspaceSwarmMessage> = read
                .messages
                .into_iter()
                .filter(|msg| message_matches_wait(msg, &my_name, mentions_only))
                .collect();
            if !matched.is_empty() {
                return Ok(WorkspaceSwarmReadResult {
                    mission_id: read.mission_id,
                    head_seq: read.head_seq,
                    messages: matched,
                });
            }
            let status_now = client
                .workspace_swarm_status(&WorkspaceSwarmStatusParams {
                    mission_id: Some(mission_id.clone()),
                    coordinator_session_id: Some(coord_id.clone()),
                })
                .await?;
            if status_now.mission.status != WorkspaceSwarmMissionStatus::Active {
                return Ok(WorkspaceSwarmReadResult {
                    mission_id: read.mission_id,
                    head_seq: read.head_seq,
                    messages: Vec::new(),
                });
            }
            loop {
                match events.next_as::<ChangeEvent>().await {
                    Some(Ok(event)) => {
                        if event.topic == TOPIC_WORKSPACE_SWARM_CHANGED && event.id == coord_id {
                            break;
                        }
                    }
                    Some(Err(err)) => return Err(err.into()),
                    None => {
                        return Err(CliError::new(
                            "swarm.wait_disconnected",
                            "event stream closed while waiting for swarm board update",
                            exit::ERROR,
                        ));
                    }
                }
            }
        }
    };

    match args.timeout {
        None => wait_fut.await,
        Some(secs) => tokio::time::timeout(Duration::from_secs(secs), wait_fut)
            .await
            .unwrap_or_else(|_| {
                Err(CliError::new(
                    "swarm.wait_timeout",
                    format!("no matching swarm board update arrived within {secs} s"),
                    exit::ERROR,
                ))
            }),
    }
}

fn message_matches_wait(msg: &WorkspaceSwarmMessage, member: &str, mentions_only: bool) -> bool {
    if !mentions_only {
        return true;
    }
    msg.mentions
        .iter()
        .any(|m| m.eq_ignore_ascii_case("all") || m.eq_ignore_ascii_case(member))
}

fn require_capability(client: &Client) -> Result<(), CliError> {
    if client.has_capability(capabilities::WORKSPACE_SWARM) {
        return Ok(());
    }
    Err(CliError::new(
        codes::SERVICE_CAPABILITY_MISSING,
        format!(
            "the service does not offer {}; restart it to use `massorca swarm`",
            capabilities::WORKSPACE_SWARM
        ),
        exit::ERROR,
    ))
}

fn run_identity() -> Option<(String, String)> {
    let session = std::env::var(ENV_SESSION)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    let token = std::env::var(ENV_TOKEN).unwrap_or_default();
    Some((session, token))
}

fn mission_lines(mission: &WorkspaceSwarmMission) -> Vec<String> {
    vec![
        format!(
            "{}\t{}\t{}\t{}",
            mission.id,
            mission_status_label(mission.status),
            mission.title,
            mission.coordinator_session_id
        ),
        format!("goal: {}", mission.goal),
    ]
}

fn member_line(member: &WorkspaceSwarmMember) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}",
        member.name,
        member_role_label(member.role),
        member_state_label(member.state),
        member.kind.as_deref().unwrap_or("-"),
        member.model.as_deref().unwrap_or("-"),
        member.session_id.as_deref().unwrap_or("-")
    )
}

fn message_line(msg: &WorkspaceSwarmMessage) -> String {
    let sig = msg
        .signal
        .as_deref()
        .map(|s| format!(" [{s}]"))
        .unwrap_or_default();
    format!("#{}\t{}{sig}\t{}", msg.seq, msg.sender, msg.text)
}

fn read_lines(read: &WorkspaceSwarmReadResult) -> Vec<String> {
    if read.messages.is_empty() {
        return vec![format!(
            "no messages after head_seq {} (mission {})",
            read.head_seq, read.mission_id
        )];
    }
    read.messages.iter().map(message_line).collect()
}

fn snapshot_lines(snapshot: &WorkspaceSwarmSnapshot) -> Vec<String> {
    let mut lines = mission_lines(&snapshot.mission);
    lines.push(format!("members ({}):", snapshot.members.len()));
    for member in &snapshot.members {
        lines.push(format!("  {}", member_line(member)));
    }
    if !snapshot.threads.is_empty() {
        lines.push(format!("threads ({}):", snapshot.threads.len()));
        for thread in &snapshot.threads {
            lines.push(format!("  {}", thread_line(thread)));
        }
    }
    if !snapshot.tasks.is_empty() {
        lines.push(format!("tasks ({}):", snapshot.tasks.len()));
        for task in &snapshot.tasks {
            lines.push(format!("  {}", task_line(task)));
        }
    }
    lines.push(format!(
        "board ({} messages, head #{}):",
        snapshot.messages.len(),
        snapshot.head_seq
    ));
    for msg in &snapshot.messages {
        lines.push(format!("  {}", message_line(msg)));
    }
    lines
}

fn thread_line(thread: &WorkspaceSwarmThread) -> String {
    format!(
        "{}\twave {}\t{}\t{}",
        thread.id,
        thread.wave_index,
        task_status_label(thread.status),
        thread.title
    )
}

fn task_line(task: &WorkspaceSwarmTask) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}",
        task.id,
        task_status_label(task.status),
        task.member_name.as_deref().unwrap_or("-"),
        task.thread_id.as_deref().unwrap_or("-"),
        task.title
    )
}

fn task_status_label(status: WorkspaceSwarmTaskStatus) -> &'static str {
    match status {
        WorkspaceSwarmTaskStatus::Pending => "pending",
        WorkspaceSwarmTaskStatus::Running => "running",
        WorkspaceSwarmTaskStatus::Done => "done",
        WorkspaceSwarmTaskStatus::Failed => "failed",
        WorkspaceSwarmTaskStatus::Cancelled => "cancelled",
        WorkspaceSwarmTaskStatus::Unknown => "unknown",
    }
}

fn mission_status_label(status: WorkspaceSwarmMissionStatus) -> &'static str {
    match status {
        WorkspaceSwarmMissionStatus::Active => "active",
        WorkspaceSwarmMissionStatus::Completed => "completed",
        WorkspaceSwarmMissionStatus::Closed => "closed",
        WorkspaceSwarmMissionStatus::Unknown => "unknown",
    }
}

fn member_role_label(role: WorkspaceSwarmMemberRole) -> &'static str {
    match role {
        WorkspaceSwarmMemberRole::Coordinator => "coordinator",
        WorkspaceSwarmMemberRole::Monitor => "monitor",
        WorkspaceSwarmMemberRole::Worker => "worker",
        WorkspaceSwarmMemberRole::Verifier => "verifier",
        WorkspaceSwarmMemberRole::Unknown => "unknown",
    }
}

fn member_state_label(state: WorkspaceSwarmMemberState) -> &'static str {
    match state {
        WorkspaceSwarmMemberState::Working => "working",
        WorkspaceSwarmMemberState::Waiting => "waiting",
        WorkspaceSwarmMemberState::Done => "done",
        WorkspaceSwarmMemberState::Stopped => "stopped",
        WorkspaceSwarmMemberState::Killed => "killed",
        WorkspaceSwarmMemberState::Awake => "awake",
        WorkspaceSwarmMemberState::Sleeping => "sleeping",
        WorkspaceSwarmMemberState::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_matching_and_formatting_lines() {
        let msg_peer = WorkspaceSwarmMessage {
            seq: 3,
            mission_id: "m1".to_owned(),
            sender: "backend".to_owned(),
            text: "@Verifier [ready-for-review] diff ready".to_owned(),
            signal: Some("ready-for-review".to_owned()),
            mentions: vec!["verifier".to_owned()],
            created_at_ms: 1_000,
        };
        assert!(message_matches_wait(&msg_peer, "verifier", true));
        assert!(!message_matches_wait(&msg_peer, "frontend", true));
        assert!(message_matches_wait(&msg_peer, "frontend", false));

        let msg_all = WorkspaceSwarmMessage {
            seq: 4,
            mission_id: "m1".to_owned(),
            sender: "coordinator".to_owned(),
            text: "@all [done] shipped".to_owned(),
            signal: Some("done".to_owned()),
            mentions: vec!["all".to_owned()],
            created_at_ms: 2_000,
        };
        assert!(message_matches_wait(&msg_all, "frontend", true));
        assert_eq!(
            message_line(&msg_peer),
            "#3\tbackend [ready-for-review]\t@Verifier [ready-for-review] diff ready"
        );

        let empty_read = WorkspaceSwarmReadResult {
            mission_id: "m1".to_owned(),
            head_seq: 4,
            messages: Vec::new(),
        };
        assert_eq!(
            read_lines(&empty_read),
            vec!["no messages after head_seq 4 (mission m1)".to_owned()]
        );

        let snap = WorkspaceSwarmSnapshot {
            mission: WorkspaceSwarmMission {
                id: "m1".to_owned(),
                workspace_id: "w1".to_owned(),
                coordinator_session_id: "s1".to_owned(),
                title: "Wave 16".to_owned(),
                goal: "Parity".to_owned(),
                status: WorkspaceSwarmMissionStatus::Active,
                created_at_ms: 1_000,
                updated_at_ms: 2_000,
                closed_at_ms: None,
            },
            members: Vec::new(),
            messages: Vec::new(),
            head_seq: 0,
            threads: vec![WorkspaceSwarmThread {
                id: "th-1".to_owned(),
                mission_id: "m1".to_owned(),
                title: "Wave 1".to_owned(),
                wave_index: 0,
                status: WorkspaceSwarmTaskStatus::Running,
                created_at_ms: 1_000,
                updated_at_ms: 1_500,
            }],
            tasks: vec![WorkspaceSwarmTask {
                id: "tk-1".to_owned(),
                mission_id: "m1".to_owned(),
                thread_id: Some("th-1".to_owned()),
                member_name: Some("backend".to_owned()),
                title: "Implement threads/tasks".to_owned(),
                status: WorkspaceSwarmTaskStatus::Done,
                ordinal: 0,
                created_at_ms: 1_000,
                updated_at_ms: 1_600,
            }],
        };
        let rendered = snapshot_lines(&snap).join("\n");
        assert!(rendered.contains("threads (1):"));
        assert!(rendered.contains("Wave 1"));
        assert!(rendered.contains("tasks (1):"));
        assert!(rendered.contains("Implement threads/tasks"));
    }

    #[test]
    fn parses_swarm_wait_all_close_force_and_thread_task_subcommands() {
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            cmd: SwarmCommand,
        }

        let wait_all =
            TestCli::try_parse_from(["swarm", "wait", "--all", "--since", "10"]).unwrap();
        match wait_all.cmd {
            SwarmCommand::Wait(args) => {
                assert!(args.all);
                assert_eq!(args.since, Some(10));
            }
            other => panic!("expected Wait, got {other:?}"),
        }

        let close_force =
            TestCli::try_parse_from(["swarm", "close", "--force", "--summary", "done"]).unwrap();
        match close_force.cmd {
            SwarmCommand::Close(args) => {
                assert!(args.force);
                assert_eq!(args.summary.as_deref(), Some("done"));
            }
            other => panic!("expected Close, got {other:?}"),
        }

        let thread_create =
            TestCli::try_parse_from(["swarm", "thread", "create", "Wave 2", "--wave", "1"])
                .unwrap();
        assert!(matches!(
            thread_create.cmd,
            SwarmCommand::Thread(SwarmThreadCommand::Create(SwarmThreadCreateArgs {
                wave: Some(1),
                ..
            }))
        ));

        let task_update = TestCli::try_parse_from([
            "swarm", "task", "update", "tk-1", "--status", "done", "--member", "backend",
        ])
        .unwrap();
        assert!(matches!(
            task_update.cmd,
            SwarmCommand::Task(SwarmTaskCommand::Update(SwarmTaskUpdateArgs {
                status: Some(SwarmTaskStatusArg::Done),
                ..
            }))
        ));
    }
}
