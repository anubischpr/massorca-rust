//! Bot Teams Swarm Mode service bridge (capability `team-swarm/1`, decision 0250): reads
//! `TeamSwarmState` on connect, on `team.swarm_changed`, and after mutations for system roles,
//! concurrency cap, mission cancellation, and worktree bring-back.

use std::collections::BTreeMap;
use std::sync::Arc;

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::teams::{
    MissionTask, SystemRoleKind, TeamMission, TeamMissionList, TeamMissionListParams,
    TeamMissionRef, TeamRef, TeamSwarmBringBackParams, TeamSwarmConfig,
    TeamSwarmConfigUpdateParams, TeamSwarmState, TeamSwarmWorkerList, TeamSwarmWorkerListParams,
    TeamSystemRole, TeamSystemRoleList, TeamSystemRoleUpdateParams,
};
use massorca_protocol::{capabilities, codes};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::teams::{self, Sequence};
use super::update::StoreUpdate;

/// What a host without `team-swarm/1` reports when Swarm Mode state is requested.
pub const NO_SWARM: &str =
    "This host's service does not offer Swarm Mode yet. Update MassOrca on the host.";

/// One read of a team's Swarm Mode state, ordered by `number`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamSwarmRead {
    pub team: String,
    pub number: u64,
    pub state: Result<TeamSwarmState, Refusal>,
}

/// Latest Swarm Mode state per service team id.
pub type TeamSwarms = BTreeMap<String, TeamSwarmRead>;

fn no_swarm() -> Refusal {
    Refusal::Failed {
        code: codes::SERVICE_CAPABILITY_MISSING.to_owned(),
        message: NO_SWARM.to_owned(),
    }
}

/// Keeps `read` unless a newer answer for the same team is already held.
pub fn keep_newest(swarms: &mut TeamSwarms, read: TeamSwarmRead) {
    if swarms
        .get(&read.team)
        .is_some_and(|held| held.number >= read.number)
    {
        return;
    }
    swarms.insert(read.team.clone(), read);
}

/// Swarm calls the bridge runs for the shell.
#[derive(Debug)]
pub(crate) enum SwarmCommand {
    Read {
        team: String,
    },
    UpdateConfig {
        params: TeamSwarmConfigUpdateParams,
        reply: oneshot::Sender<Result<TeamSwarmConfig, Refusal>>,
    },
    ListSystemRoles {
        team: String,
        reply: oneshot::Sender<Result<TeamSystemRoleList, Refusal>>,
    },
    UpdateSystemRole {
        params: TeamSystemRoleUpdateParams,
        reply: oneshot::Sender<Result<TeamSystemRole, Refusal>>,
    },
    ListMissions {
        params: TeamMissionListParams,
        reply: oneshot::Sender<Result<TeamMissionList, Refusal>>,
    },
    CancelMission {
        team: String,
        params: TeamMissionRef,
        reply: oneshot::Sender<Result<TeamMission, Refusal>>,
    },
    ListWorkers {
        params: TeamSwarmWorkerListParams,
        reply: oneshot::Sender<Result<TeamSwarmWorkerList, Refusal>>,
    },
    BringBack {
        team: String,
        params: TeamSwarmBringBackParams,
        reply: oneshot::Sender<Result<MissionTask, Refusal>>,
    },
}

impl ServiceHandle {
    /// Requests a fresh `team.swarm_show` read for `team`.
    pub fn read_team_swarm(&self, team: String) {
        self.send(Command::Swarm(SwarmCommand::Read { team }));
    }

    /// `team.swarm_config_update`: updates per-team Swarm Mode settings such as concurrency cap.
    pub async fn update_swarm_config(
        &self,
        params: TeamSwarmConfigUpdateParams,
    ) -> Result<TeamSwarmConfig, Refusal> {
        self.ask(|reply| Command::Swarm(SwarmCommand::UpdateConfig { params, reply }))
            .await
    }

    /// `team.system_role_list`: lists fixed non-deletable system roles (`Coordinator`, `Monitor`).
    pub async fn list_system_roles(&self, team: String) -> Result<TeamSystemRoleList, Refusal> {
        self.ask(|reply| Command::Swarm(SwarmCommand::ListSystemRoles { team, reply }))
            .await
    }

    /// `team.system_role_update`: updates character, agent kind, model, effort, or enabled state.
    pub async fn update_system_role(
        &self,
        params: TeamSystemRoleUpdateParams,
    ) -> Result<TeamSystemRole, Refusal> {
        self.ask(|reply| Command::Swarm(SwarmCommand::UpdateSystemRole { params, reply }))
            .await
    }

    /// `team.mission_list`: lists Swarm missions / work groups for a team.
    pub async fn list_team_missions(
        &self,
        params: TeamMissionListParams,
    ) -> Result<TeamMissionList, Refusal> {
        self.ask(|reply| Command::Swarm(SwarmCommand::ListMissions { params, reply }))
            .await
    }

    /// `team.mission_cancel`: cancels a Swarm mission and refreshes team & swarm state.
    pub async fn cancel_team_mission(
        &self,
        team: String,
        mission: String,
    ) -> Result<TeamMission, Refusal> {
        self.ask(|reply| {
            Command::Swarm(SwarmCommand::CancelMission {
                team,
                params: TeamMissionRef { mission },
                reply,
            })
        })
        .await
    }

    /// `team.swarm_worker_list`: lists ephemeral dynamic workers for a team or mission.
    pub async fn list_swarm_workers(
        &self,
        params: TeamSwarmWorkerListParams,
    ) -> Result<TeamSwarmWorkerList, Refusal> {
        self.ask(|reply| Command::Swarm(SwarmCommand::ListWorkers { params, reply }))
            .await
    }

    /// `team.swarm_bring_back`: merges or retries bring-back of a mission task's isolated worktree.
    pub async fn bring_back_mission_task(
        &self,
        team: String,
        mission_task: String,
    ) -> Result<MissionTask, Refusal> {
        self.ask(|reply| {
            Command::Swarm(SwarmCommand::BringBack {
                team,
                params: TeamSwarmBringBackParams { mission_task },
                reply,
            })
        })
        .await
    }
}

/// Reads a team's full Swarm snapshot (`team.swarm_show`).
pub(super) async fn read(
    client: &Client,
    sequence: &Sequence,
    team: String,
) -> Result<TeamSwarmRead, ClientError> {
    let number = sequence.next();
    if !client.has_capability(capabilities::TEAM_SWARM) {
        return Ok(TeamSwarmRead {
            team,
            number,
            state: Err(no_swarm()),
        });
    }
    let params = TeamRef { team: team.clone() };
    match client.team_swarm_show(&params).await {
        Ok(state) => Ok(TeamSwarmRead {
            team,
            number,
            state: Ok(state),
        }),
        Err(error @ (ClientError::Remote(_) | ClientError::Protocol(_))) => Ok(TeamSwarmRead {
            team,
            number,
            state: Err(Refusal::from(&error)),
        }),
        Err(error) => Err(error),
    }
}

/// Runs one Swarm call in the background and pushes updated Swarm/Team snapshots to the store.
pub(super) fn spawn_call(
    client: &Client,
    command: SwarmCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    swarm_reads: &Arc<Sequence>,
    team_reads: &Arc<Sequence>,
) {
    let (client, updates, swarm_reads, team_reads) = (
        client.clone(),
        updates.clone(),
        swarm_reads.clone(),
        team_reads.clone(),
    );
    tokio::spawn(async move {
        let mut refresh_teams = false;
        let team = match command {
            SwarmCommand::Read { team } => Some(team),
            SwarmCommand::UpdateConfig { params, reply } => {
                let team = params.team.clone();
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_swarm_config_update(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                let _ = reply.send(answer);
                Some(team)
            }
            SwarmCommand::ListSystemRoles { team, reply } => {
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_system_role_list(&TeamRef { team })
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                let _ = reply.send(answer);
                None
            }
            SwarmCommand::UpdateSystemRole { params, reply } => {
                let team = params.team.clone();
                let sync_team =
                    params.role == SystemRoleKind::Coordinator && params.character.is_some();
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_system_role_update(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                refresh_teams = sync_team && answer.is_ok();
                let _ = reply.send(answer);
                Some(team)
            }
            SwarmCommand::ListMissions { params, reply } => {
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_mission_list(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                let _ = reply.send(answer);
                None
            }
            SwarmCommand::CancelMission {
                team,
                params,
                reply,
            } => {
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_mission_cancel(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                refresh_teams = answer.is_ok();
                let _ = reply.send(answer);
                Some(team)
            }
            SwarmCommand::ListWorkers { params, reply } => {
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_swarm_worker_list(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                let _ = reply.send(answer);
                None
            }
            SwarmCommand::BringBack {
                team,
                params,
                reply,
            } => {
                let answer = if client.has_capability(capabilities::TEAM_SWARM) {
                    client
                        .team_swarm_bring_back(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_swarm())
                };
                refresh_teams = true;
                let _ = reply.send(answer);
                Some(team)
            }
        };
        if let Some(team) = team
            && let Ok(read) = read(&client, &swarm_reads, team).await
        {
            let _ = updates.send(StoreUpdate::TeamSwarm(read));
        }
        if refresh_teams && let Ok(read) = teams::read(&client, &team_reads).await {
            let _ = updates.send(StoreUpdate::Teams(read));
        }
    });
}

/// Refuses a Swarm call while no service is connected.
pub(super) fn refuse(command: SwarmCommand, refusal: Refusal) {
    match command {
        SwarmCommand::Read { .. } => {}
        SwarmCommand::UpdateConfig { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        SwarmCommand::ListSystemRoles { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        SwarmCommand::UpdateSystemRole { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        SwarmCommand::ListMissions { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        SwarmCommand::CancelMission { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        SwarmCommand::ListWorkers { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        SwarmCommand::BringBack { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_of(team: &str, number: u64, msg: &str) -> TeamSwarmRead {
        TeamSwarmRead {
            team: team.to_owned(),
            number,
            state: Err(Refusal::Failed {
                code: "test".to_owned(),
                message: msg.to_owned(),
            }),
        }
    }

    #[test]
    fn newer_swarm_read_wins_and_older_read_is_dropped() {
        let mut swarms = TeamSwarms::new();
        keep_newest(&mut swarms, read_of("t1", 2, "newer"));
        keep_newest(&mut swarms, read_of("t1", 1, "older"));
        assert_eq!(swarms["t1"].number, 2);
    }
}
