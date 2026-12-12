//! Workspace `/massorca:swarm` service bridge (capability `workspace-swarm/1`): reads
//! `WorkspaceSwarmSnapshot` on connect, on `workspace.swarm_changed`, and after mutations
//! (`workspace.swarm.close`, `workspace.swarm.kill`, `workspace.swarm.model`).

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::workspace_swarm::{
    WorkspaceSwarmCloseParams, WorkspaceSwarmGetParams, WorkspaceSwarmKillParams,
    WorkspaceSwarmMember, WorkspaceSwarmMission, WorkspaceSwarmModelParams, WorkspaceSwarmSnapshot,
};
use massorca_protocol::{capabilities, codes};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// What a host without `workspace-swarm/1` reports when Workspace Swarm state is requested.
pub const NO_WORKSPACE_SWARM: &str =
    "This host's service does not offer Workspace Swarm yet. Update MassOrca on the host.";

/// Workspace Swarm calls the bridge runs for the shell.
#[derive(Debug)]
pub(crate) enum WorkspaceSwarmCommand {
    Get {
        params: WorkspaceSwarmGetParams,
        reply: oneshot::Sender<Result<Option<WorkspaceSwarmSnapshot>, Refusal>>,
    },
    RefreshSession {
        coordinator_session_id: String,
    },
    Close {
        params: WorkspaceSwarmCloseParams,
        reply: oneshot::Sender<Result<WorkspaceSwarmMission, Refusal>>,
    },
    Kill {
        params: WorkspaceSwarmKillParams,
        reply: oneshot::Sender<Result<WorkspaceSwarmMember, Refusal>>,
    },
    Model {
        params: WorkspaceSwarmModelParams,
        reply: oneshot::Sender<Result<WorkspaceSwarmMember, Refusal>>,
    },
}

fn no_workspace_swarm() -> Refusal {
    Refusal::Failed {
        code: codes::SERVICE_CAPABILITY_MISSING.to_owned(),
        message: NO_WORKSPACE_SWARM.to_owned(),
    }
}

impl ServiceHandle {
    /// `workspace.swarm.get`: fetches the snapshot for a session, mission, or workspace.
    pub async fn workspace_swarm_get(
        &self,
        params: WorkspaceSwarmGetParams,
    ) -> Result<Option<WorkspaceSwarmSnapshot>, Refusal> {
        self.ask(|reply| Command::WorkspaceSwarm(WorkspaceSwarmCommand::Get { params, reply }))
            .await
    }

    /// Requests a background refresh of `coordinator_session_id`'s Workspace Swarm snapshot.
    pub fn refresh_workspace_swarm(&self, coordinator_session_id: String) {
        self.send(Command::WorkspaceSwarm(
            WorkspaceSwarmCommand::RefreshSession {
                coordinator_session_id,
            },
        ));
    }

    /// `workspace.swarm.close`: closes an active Workspace Swarm mission and updates the store.
    pub async fn workspace_swarm_close(
        &self,
        params: WorkspaceSwarmCloseParams,
    ) -> Result<WorkspaceSwarmMission, Refusal> {
        self.ask(|reply| Command::WorkspaceSwarm(WorkspaceSwarmCommand::Close { params, reply }))
            .await
    }

    /// `workspace.swarm.kill`: kills a Workspace Swarm member and updates the store.
    pub async fn workspace_swarm_kill(
        &self,
        params: WorkspaceSwarmKillParams,
    ) -> Result<WorkspaceSwarmMember, Refusal> {
        self.ask(|reply| Command::WorkspaceSwarm(WorkspaceSwarmCommand::Kill { params, reply }))
            .await
    }

    /// `workspace.swarm.model`: switches a Workspace Swarm member's model/effort and updates the store.
    pub async fn workspace_swarm_model(
        &self,
        params: WorkspaceSwarmModelParams,
    ) -> Result<WorkspaceSwarmMember, Refusal> {
        self.ask(|reply| Command::WorkspaceSwarm(WorkspaceSwarmCommand::Model { params, reply }))
            .await
    }
}

/// Reads all active/stored Workspace Swarm snapshots for visible sessions on connect.
pub(super) async fn read_all(
    client: &Client,
    sessions: &[AgentSession],
) -> Result<Vec<StoreUpdate>, ClientError> {
    if !client.has_capability(capabilities::WORKSPACE_SWARM) {
        return Ok(Vec::new());
    }
    let mut updates = Vec::new();
    for session in sessions.iter().filter(|session| !session.unlisted) {
        let params = WorkspaceSwarmGetParams {
            session: Some(session.id.clone()),
            mission_id: None,
            workspace_id: None,
        };
        match client.workspace_swarm_get(&params).await {
            Ok(result) if result.swarm.is_some() => {
                updates.push(StoreUpdate::WorkspaceSwarmRead {
                    coordinator_session_id: session.id.clone(),
                    swarm: result.swarm,
                });
            }
            Ok(_) | Err(ClientError::Remote(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(updates)
}

/// Reads one coordinator session's Workspace Swarm snapshot after `workspace.swarm_changed`.
pub(super) async fn read_for_session(
    client: &Client,
    coordinator_session_id: &str,
) -> Result<StoreUpdate, ClientError> {
    if !client.has_capability(capabilities::WORKSPACE_SWARM) {
        return Ok(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: coordinator_session_id.to_owned(),
            swarm: None,
        });
    }
    let params = WorkspaceSwarmGetParams {
        session: Some(coordinator_session_id.to_owned()),
        mission_id: None,
        workspace_id: None,
    };
    match client.workspace_swarm_get(&params).await {
        Ok(result) => Ok(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: coordinator_session_id.to_owned(),
            swarm: result.swarm,
        }),
        Err(ClientError::Remote(body)) if body.code == codes::AGENT_NOT_FOUND => {
            Ok(StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: coordinator_session_id.to_owned(),
                swarm: None,
            })
        }
        Err(error) => Err(error),
    }
}

/// Runs one Workspace Swarm call in the background and pushes updated snapshots to the store.
pub(super) fn spawn_call(
    client: &Client,
    command: WorkspaceSwarmCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
) {
    let (client, updates) = (client.clone(), updates.clone());
    tokio::spawn(async move {
        let refresh_session = match command {
            WorkspaceSwarmCommand::Get { params, reply } => {
                let session_hint = params.session.clone();
                let answer = if client.has_capability(capabilities::WORKSPACE_SWARM) {
                    client
                        .workspace_swarm_get(&params)
                        .await
                        .map(|result| result.swarm)
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_workspace_swarm())
                };
                if let Ok(swarm) = &answer {
                    let key = swarm
                        .as_ref()
                        .map(|snapshot| snapshot.mission.coordinator_session_id.clone())
                        .or(session_hint);
                    if let Some(coordinator_session_id) = key {
                        let _ = updates.send(StoreUpdate::WorkspaceSwarmRead {
                            coordinator_session_id,
                            swarm: swarm.clone(),
                        });
                    }
                }
                let _ = reply.send(answer);
                None
            }
            WorkspaceSwarmCommand::RefreshSession {
                coordinator_session_id,
            } => Some(coordinator_session_id),
            WorkspaceSwarmCommand::Close { params, reply } => {
                let session_hint = params.coordinator_session_id.clone();
                let answer = if client.has_capability(capabilities::WORKSPACE_SWARM) {
                    client
                        .workspace_swarm_close(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_workspace_swarm())
                };
                let refresh = answer
                    .as_ref()
                    .ok()
                    .map(|mission| mission.coordinator_session_id.clone())
                    .or(session_hint);
                let _ = reply.send(answer);
                refresh
            }
            WorkspaceSwarmCommand::Kill { params, reply } => {
                let refresh = params.coordinator_session_id.clone();
                let answer = if client.has_capability(capabilities::WORKSPACE_SWARM) {
                    client
                        .workspace_swarm_kill(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_workspace_swarm())
                };
                let ok = answer.is_ok();
                let _ = reply.send(answer);
                ok.then_some(refresh).flatten()
            }
            WorkspaceSwarmCommand::Model { params, reply } => {
                let refresh = params.coordinator_session_id.clone();
                let answer = if client.has_capability(capabilities::WORKSPACE_SWARM) {
                    client
                        .workspace_swarm_model(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_workspace_swarm())
                };
                let ok = answer.is_ok();
                let _ = reply.send(answer);
                ok.then_some(refresh).flatten()
            }
        };
        if let Some(coordinator_session_id) = refresh_session
            && let Ok(update) = read_for_session(&client, &coordinator_session_id).await
        {
            let _ = updates.send(update);
        }
    });
}

/// Refuses a Workspace Swarm call while no service is connected.
pub(super) fn refuse(command: WorkspaceSwarmCommand, refusal: Refusal) {
    match command {
        WorkspaceSwarmCommand::Get { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        WorkspaceSwarmCommand::RefreshSession { .. } => {}
        WorkspaceSwarmCommand::Close { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        WorkspaceSwarmCommand::Kill { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        WorkspaceSwarmCommand::Model { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuse_sends_unavailable_error_to_all_oneshot_commands() {
        let (get_tx, mut get_rx) = oneshot::channel();
        refuse(
            WorkspaceSwarmCommand::Get {
                params: WorkspaceSwarmGetParams::default(),
                reply: get_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            get_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        let (close_tx, mut close_rx) = oneshot::channel();
        refuse(
            WorkspaceSwarmCommand::Close {
                params: WorkspaceSwarmCloseParams::default(),
                reply: close_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            close_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        let (kill_tx, mut kill_rx) = oneshot::channel();
        refuse(
            WorkspaceSwarmCommand::Kill {
                params: WorkspaceSwarmKillParams::default(),
                reply: kill_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            kill_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        let (model_tx, mut model_rx) = oneshot::channel();
        refuse(
            WorkspaceSwarmCommand::Model {
                params: WorkspaceSwarmModelParams::default(),
                reply: model_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            model_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        // RefreshSession has no reply channel and must not panic.
        refuse(
            WorkspaceSwarmCommand::RefreshSession {
                coordinator_session_id: "s1".to_owned(),
            },
            Refusal::unavailable("offline"),
        );
    }

    #[test]
    fn service_handle_enqueues_workspace_swarm_commands() {
        let (handle, mut script) = ServiceHandle::scripted();
        handle.refresh_workspace_swarm("s-coord".to_owned());
        assert!(matches!(
            script.next(),
            Some(Command::WorkspaceSwarm(
                crate::service::WorkspaceSwarmCommand::RefreshSession {
                    coordinator_session_id
                }
            )) if coordinator_session_id == "s-coord"
        ));
    }
}
