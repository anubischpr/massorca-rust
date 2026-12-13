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
    WorkspaceSwarmStatusParams,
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
    #[arg(long)]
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
                })
                .await?;
            output.success(&closed, &mission_lines(&closed));
        }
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
            while let Some(item) = events.next_as::<ChangeEvent>().await {
                let event = item?;
                if event.topic == TOPIC_WORKSPACE_SWARM_CHANGED && event.id == coord_id {
                    break;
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
    }
}
