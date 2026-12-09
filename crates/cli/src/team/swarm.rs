//! `massorca team swarm ...`: Swarm Mode state, system roles, concurrency cap, missions, ephemeral workers,
//! escalation, and bring-back (decision 0250).

use clap::{Args, Subcommand, ValueEnum};
use massorca_client::Client;
use massorca_protocol::codes;
use massorca_protocol::methods::teams::{
    MissionStatus, MissionTask, MonitorState, SwarmCharacter, SystemRoleKind, TeamMission,
    TeamMissionListParams, TeamMissionRef, TeamRef, TeamSwarmBringBackParams,
    TeamSwarmConfigUpdateParams, TeamSwarmEscalateParams, TeamSwarmState,
    TeamSwarmWorkerListParams, TeamSystemRole, TeamSystemRoleUpdateParams,
};

use crate::agent_hook::{ENV_SESSION, ENV_TOKEN};
use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum SwarmCommand {
    /// Shows a team's Swarm state: system roles, concurrency cap, active missions, ephemeral workers, and lane queue.
    Show {
        /// Team id or name.
        team: String,
    },
    /// Updates a team's Swarm concurrency cap (default: 5).
    Config {
        /// Team id or name.
        team: String,
        /// Maximum concurrent worker lanes (1-64).
        #[arg(long, value_name = "N")]
        max_workers: u32,
    },
    /// Lists a team's fixed system roles (Coordinator and Monitor).
    Roles {
        /// Team id or name.
        team: String,
    },
    /// Updates a team's fixed system role (Coordinator or Monitor).
    RoleUpdate(RoleUpdateArgs),
    /// Lists Swarm missions for a team.
    Missions {
        /// Team id or name.
        team: String,
        /// Include completed, failed, and cancelled missions.
        #[arg(long)]
        all: bool,
    },
    /// Shows one Swarm mission with its tasks and ephemeral workers.
    Mission {
        /// Mission id.
        mission: String,
    },
    /// Cancels an active Swarm mission and archives its ephemeral workers.
    Cancel {
        /// Mission id.
        mission: String,
    },
    /// Lists ephemeral dynamic workers of a team.
    Workers {
        /// Team id or name.
        team: String,
        /// Filter by mission id.
        #[arg(long, value_name = "MISSION")]
        mission: Option<String>,
        /// Include archived workers from closed missions.
        #[arg(long)]
        all: bool,
    },
    /// Escalates a bot run's task to Coordinator for Swarm decomposition (runs only inside a bot's agent run).
    Escalate {
        /// Escalation goal / description.
        #[arg(long, value_name = "TEXT")]
        text: String,
    },
    /// Merges or retries bring-back of a finished mission task's isolated git worktree.
    BringBack {
        /// Mission task id.
        mission_task: String,
    },
}

#[derive(Debug, Args)]
pub struct RoleUpdateArgs {
    /// Team id or name.
    pub team: String,
    /// Which fixed system role to update.
    #[arg(value_enum)]
    pub role: SystemRoleArg,
    /// Character icon key (`square`, `circle`, `triangle`, `hexagon`, `diamond`, `blob`).
    #[arg(long, value_enum, value_name = "SHAPE")]
    pub character: Option<SwarmCharacterArg>,
    /// Agent kind, such as `claude` or `codex`.
    #[arg(long, value_name = "KIND")]
    pub agent: Option<String>,
    /// Model id; empty string clears to kind default.
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Effort level; empty string clears it.
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    /// Enable or disable the system role.
    #[arg(long, value_name = "BOOL", value_parser = clap::value_parser!(bool))]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SystemRoleArg {
    Coordinator,
    Monitor,
}

impl From<SystemRoleArg> for SystemRoleKind {
    fn from(arg: SystemRoleArg) -> Self {
        match arg {
            SystemRoleArg::Coordinator => Self::Coordinator,
            SystemRoleArg::Monitor => Self::Monitor,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SwarmCharacterArg {
    Square,
    Circle,
    Triangle,
    Hexagon,
    Diamond,
    Blob,
}

impl From<SwarmCharacterArg> for SwarmCharacter {
    fn from(arg: SwarmCharacterArg) -> Self {
        match arg {
            SwarmCharacterArg::Square => Self::Square,
            SwarmCharacterArg::Circle => Self::Circle,
            SwarmCharacterArg::Triangle => Self::Triangle,
            SwarmCharacterArg::Hexagon => Self::Hexagon,
            SwarmCharacterArg::Diamond => Self::Diamond,
            SwarmCharacterArg::Blob => Self::Blob,
        }
    }
}

pub async fn run(
    target: &Target,
    autostart: bool,
    command: SwarmCommand,
    output: Output,
) -> Result<(), CliError> {
    if let SwarmCommand::Escalate { text } = command {
        let (Some(session), Some(agent_token)) = (env_value(ENV_SESSION), env_value(ENV_TOKEN))
        else {
            return Err(CliError::new(
                codes::TEAM_SWARM_ESCALATE_NOT_A_BOT,
                "team swarm escalate runs only inside a bot's agent run",
                exit::ERROR,
            ));
        };
        let client = connect(target, autostart).await?;
        let mission = client
            .team_swarm_escalate(&TeamSwarmEscalateParams {
                text,
                session: Some(session),
                agent_token: Some(agent_token),
                request_id: None,
            })
            .await?;
        output.success(&mission, &mission_lines(&mission));
        return Ok(());
    }

    let client = connect(target, autostart).await?;
    run_connected(&client, command, output).await
}

async fn run_connected(
    client: &Client,
    command: SwarmCommand,
    output: Output,
) -> Result<(), CliError> {
    match command {
        SwarmCommand::Show { team } => {
            let state = client.team_swarm_show(&TeamRef { team }).await?;
            output.success(&state, &state_lines(&state));
        }
        SwarmCommand::Config { team, max_workers } => {
            let cfg = client
                .team_swarm_config_update(&TeamSwarmConfigUpdateParams {
                    team,
                    max_concurrent_workers: max_workers,
                })
                .await?;
            output.success(
                &cfg,
                &[format!(
                    "team {} max_concurrent_workers = {}",
                    cfg.team_id, cfg.max_concurrent_workers
                )],
            );
        }
        SwarmCommand::Roles { team } => {
            let list = client.team_system_role_list(&TeamRef { team }).await?;
            let lines: Vec<String> = list.roles.iter().map(role_line).collect();
            output.success(&list, &lines);
        }
        SwarmCommand::RoleUpdate(args) => {
            let updated = client
                .team_system_role_update(&TeamSystemRoleUpdateParams {
                    team: args.team,
                    role: args.role.into(),
                    character: args.character.map(SwarmCharacter::from),
                    kind: args.agent,
                    model: args.model,
                    effort: args.effort,
                    enabled: args.enabled,
                })
                .await?;
            output.success(&updated, &[role_line(&updated)]);
        }
        SwarmCommand::Missions { team, all } => {
            let list = client
                .team_mission_list(&TeamMissionListParams {
                    team,
                    include_closed: all,
                })
                .await?;
            let lines = if list.missions.is_empty() {
                vec!["no missions".to_owned()]
            } else {
                list.missions.iter().map(mission_summary).collect()
            };
            output.success(&list, &lines);
        }
        SwarmCommand::Mission { mission } => {
            let shown = client
                .team_mission_show(&TeamMissionRef { mission })
                .await?;
            output.success(&shown, &mission_lines(&shown));
        }
        SwarmCommand::Cancel { mission } => {
            let cancelled = client
                .team_mission_cancel(&TeamMissionRef { mission })
                .await?;
            output.success(&cancelled, &mission_lines(&cancelled));
        }
        SwarmCommand::Workers { team, mission, all } => {
            let list = client
                .team_swarm_worker_list(&TeamSwarmWorkerListParams {
                    team,
                    mission,
                    include_archived: all,
                })
                .await?;
            let lines = if list.workers.is_empty() {
                vec!["no swarm workers".to_owned()]
            } else {
                list.workers
                    .iter()
                    .map(|w| {
                        format!(
                            "{}\t{}\t{:?}\t{}\t{}",
                            w.name,
                            w.role,
                            w.status,
                            w.character.as_str(),
                            w.id
                        )
                    })
                    .collect()
            };
            output.success(&list, &lines);
        }
        SwarmCommand::BringBack { mission_task } => {
            let updated = client
                .team_swarm_bring_back(&TeamSwarmBringBackParams { mission_task })
                .await?;
            output.success(&updated, &[mission_task_line(&updated)]);
        }
        SwarmCommand::Escalate { .. } => unreachable!("handled before connect"),
    }
    Ok(())
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn role_line(role: &TeamSystemRole) -> String {
    format!(
        "{}\t{}\t{}\t{}\tenabled={}",
        role.role.as_str(),
        role.character.as_str(),
        role.kind,
        role.model.as_deref().unwrap_or("-"),
        role.enabled
    )
}

fn mission_summary(mission: &TeamMission) -> String {
    format!(
        "{}\t{:?}\tmonitor={:?}\t{} task(s)\t{}",
        mission.title,
        mission.status,
        mission.monitor_state,
        mission.tasks.len(),
        mission.id
    )
}

fn mission_lines(mission: &TeamMission) -> Vec<String> {
    let mut lines = vec![format!(
        "Mission {} ({}) status={:?} monitor={:?}",
        mission.title, mission.id, mission.status, mission.monitor_state
    )];
    for task in &mission.tasks {
        lines.push(mission_task_line(task));
    }
    lines
}

fn mission_task_line(task: &MissionTask) -> String {
    let assignee = task
        .bot_name
        .as_deref()
        .or(task.worker_name.as_deref())
        .unwrap_or("unassigned");
    format!(
        "  - {} [{}] {:?} ({})",
        task.role, assignee, task.queue_state, task.id
    )
}

fn state_lines(state: &TeamSwarmState) -> Vec<String> {
    let mut lines = vec![format!(
        "Team {} Swarm: cap={}, running={}, queued={}, monitor={:?}",
        state.team_id,
        state.config.max_concurrent_workers,
        state.queue.running_count,
        state.queue.queued_count,
        state.monitor_state
    )];
    for role in &state.system_roles {
        lines.push(format!("  role: {}", role_line(role)));
    }
    let active_missions = state
        .missions
        .iter()
        .filter(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
        .count();
    lines.push(format!(
        "  missions: {} active / {} total, active_workers: {}",
        active_missions,
        state.missions.len(),
        state.active_workers.len()
    ));
    if matches!(state.monitor_state, MonitorState::Awake) {
        lines.push("  monitor: awake".to_owned());
    }
    lines
}
