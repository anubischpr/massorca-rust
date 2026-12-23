//! Teamwork Mode service bridge (capabilities `orchestration/2` + `teamwork/1`): loads
//! Teamwork Runs on connect, refreshes on `orchestration.changed`, and dispatches gate,
//! message, lifecycle, and rotation mutations.

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::orchestration::{
    GateMutation, GateResolveParams, GateStatus, MessageListParams, MessageSendParams,
    MessageSendResult, OrchestrationMode, OrchestrationRole, OrchestrationRun, RotateParams,
    RotateResult, RunArtifact, RunDispatch, RunGate, RunMessage, RunMilestone, RunMutation,
    RunPhase, RunPhaseParams, RunRef, RunSelector, RunTask,
};
use massorca_protocol::{capabilities, codes};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::{StoreState, StoreUpdate};

/// What a host without `teamwork/1` reports when Teamwork operations are requested.
pub const NO_TEAMWORK: &str =
    "This host's service does not offer Teamwork mode yet. Update MassOrca on the host.";

/// Full hydrated snapshot for one Teamwork Run (`mode == teamwork`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamworkSnapshot {
    pub run: OrchestrationRun,
    pub milestones: Vec<RunMilestone>,
    pub tasks: Vec<RunTask>,
    pub dispatches: Vec<RunDispatch>,
    pub messages: Vec<RunMessage>,
    pub gates: Vec<RunGate>,
    pub artifacts: Vec<RunArtifact>,
    pub unread_messages: u64,
}

impl StoreState {
    /// Returns the prioritized Teamwork Run belonging to `session_id` (matching either
    /// `origin_session_id` or an orchestrator dispatch for rotated orchestrators):
    /// 1. Runs with pending Decision Gates (newest `created_at_ms`, then `id`)
    /// 2. Active runs (newest `created_at_ms`, then `id`)
    /// 3. Newest run overall (`created_at_ms`, then `id`)
    pub(crate) fn newest_teamwork_for_session(
        &self,
        session_id: &str,
    ) -> Option<&TeamworkSnapshot> {
        self.teamwork_runs
            .values()
            .filter(|snapshot| snapshot.belongs_to_session(session_id))
            .max_by_key(|snapshot| {
                let tier = if snapshot.pending_gates_count() > 0 {
                    2u8
                } else if snapshot.is_active() {
                    1u8
                } else {
                    0u8
                };
                (tier, snapshot.run.created_at_ms, &snapshot.run.id)
            })
    }
}

impl TeamworkSnapshot {
    /// True when this Teamwork Run belongs to `session_id` as its origin session or via an
    /// orchestrator dispatch (including rotated orchestrators).
    pub fn belongs_to_session(&self, session_id: &str) -> bool {
        self.run.origin_session_id.as_deref() == Some(session_id)
            || self.dispatches.iter().any(|dispatch| {
                dispatch.role == OrchestrationRole::Orchestrator
                    && dispatch.session_id.as_deref() == Some(session_id)
            })
    }

    /// All Decision Gates on this Run currently awaiting a decision.
    pub fn pending_gates(&self) -> Vec<&RunGate> {
        self.gates
            .iter()
            .filter(|gate| gate.status == GateStatus::Pending)
            .collect()
    }

    /// Count of pending Decision Gates on this Run.
    pub fn pending_gates_count(&self) -> usize {
        self.gates
            .iter()
            .filter(|gate| gate.status == GateStatus::Pending)
            .count()
    }

    /// True while the Run has not reached a terminal phase.
    pub fn is_active(&self) -> bool {
        matches!(
            self.run.phase.unwrap_or_default(),
            RunPhase::Planning
                | RunPhase::AwaitingPlanApproval
                | RunPhase::Running
                | RunPhase::Paused
        )
    }
}

/// Teamwork calls the bridge executes for the shell.
#[derive(Debug)]
pub(crate) enum TeamworkCommand {
    RefreshAll,
    RefreshRun {
        run_id: String,
    },
    SetPhase {
        params: RunPhaseParams,
        reply: oneshot::Sender<Result<RunMutation, Refusal>>,
    },
    ResolveGate {
        params: GateResolveParams,
        reply: oneshot::Sender<Result<GateMutation, Refusal>>,
    },
    SendMessage {
        params: MessageSendParams,
        reply: oneshot::Sender<Result<MessageSendResult, Refusal>>,
    },
    Rotate {
        params: RotateParams,
        reply: oneshot::Sender<Result<RotateResult, Refusal>>,
    },
}

fn no_teamwork() -> Refusal {
    Refusal::Failed {
        code: codes::SERVICE_CAPABILITY_MISSING.to_owned(),
        message: NO_TEAMWORK.to_owned(),
    }
}

impl ServiceHandle {
    /// Requests a full refresh of all Teamwork Runs from the connected service.
    pub fn refresh_teamwork_runs(&self) {
        self.send(Command::Teamwork(TeamworkCommand::RefreshAll));
    }

    /// Requests a background refresh of one Teamwork Run.
    pub fn refresh_teamwork_run(&self, run_id: String) {
        self.send(Command::Teamwork(TeamworkCommand::RefreshRun { run_id }));
    }

    /// `orchestration.run_phase`: transitions a Teamwork Run's phase (`running`, `paused`, `cancelled`).
    pub async fn teamwork_set_phase(&self, params: RunPhaseParams) -> Result<RunMutation, Refusal> {
        self.ask(|reply| Command::Teamwork(TeamworkCommand::SetPhase { params, reply }))
            .await
    }

    /// `orchestration.gate_resolve`: approves, rejects, or answers a pending Decision Gate.
    pub async fn teamwork_resolve_gate(
        &self,
        params: GateResolveParams,
    ) -> Result<GateMutation, Refusal> {
        self.ask(|reply| Command::Teamwork(TeamworkCommand::ResolveGate { params, reply }))
            .await
    }

    /// `orchestration.message_send`: posts a message to a Teamwork Run's Board/inbox.
    pub async fn teamwork_send_message(
        &self,
        params: MessageSendParams,
    ) -> Result<MessageSendResult, Refusal> {
        self.ask(|reply| Command::Teamwork(TeamworkCommand::SendMessage { params, reply }))
            .await
    }

    /// `orchestration.rotate`: rotates the Orchestrator with a durable handoff artifact.
    pub async fn teamwork_rotate(&self, params: RotateParams) -> Result<RotateResult, Refusal> {
        self.ask(|reply| Command::Teamwork(TeamworkCommand::Rotate { params, reply }))
            .await
    }
}

/// Reads all Teamwork Runs on connect or resync.
pub(super) async fn read_all(client: &Client) -> Result<Vec<TeamworkSnapshot>, ClientError> {
    if !client.has_capability(capabilities::TEAMWORK) {
        return Ok(Vec::new());
    }
    let list = client.orchestration_run_list().await?;
    let mut snapshots = Vec::new();
    for run in list
        .runs
        .into_iter()
        .filter(|run| run.mode == Some(OrchestrationMode::Teamwork))
    {
        if let Some(snapshot) = read_run_snapshot(client, &run.id).await? {
            snapshots.push(snapshot);
        }
    }
    Ok(snapshots)
}

async fn read_run_snapshot(
    client: &Client,
    run_id: &str,
) -> Result<Option<TeamworkSnapshot>, ClientError> {
    let details = match client
        .orchestration_run_show(&RunRef {
            run: run_id.to_owned(),
        })
        .await
    {
        Ok(details) => details,
        Err(ClientError::Remote(body)) if body.code == codes::ORCHESTRATION_RUN_NOT_FOUND => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if details.run.mode != Some(OrchestrationMode::Teamwork) {
        return Ok(None);
    }
    let messages = match client
        .orchestration_message_list(&MessageListParams {
            selector: RunSelector {
                run: Some(run_id.to_owned()),
                ..Default::default()
            },
            ..Default::default()
        })
        .await
    {
        Ok(list) => list.messages,
        Err(ClientError::Remote(_)) => Vec::new(),
        Err(error) => return Err(error),
    };
    Ok(Some(TeamworkSnapshot {
        run: details.run,
        milestones: details.milestones,
        tasks: details.tasks,
        dispatches: details.dispatches,
        messages,
        gates: details.gates,
        artifacts: details.artifacts,
        unread_messages: details.unread_messages,
    }))
}

/// Reads one Teamwork Run snapshot after `orchestration.changed`.
pub(super) async fn read_run(client: &Client, run_id: &str) -> Result<StoreUpdate, ClientError> {
    if !client.has_capability(capabilities::TEAMWORK) {
        return Ok(StoreUpdate::TeamworkSnapshotRead {
            run_id: run_id.to_owned(),
            snapshot: None,
        });
    }
    let snapshot = read_run_snapshot(client, run_id).await?;
    Ok(StoreUpdate::TeamworkSnapshotRead {
        run_id: run_id.to_owned(),
        snapshot,
    })
}

/// Runs one Teamwork call in the background and pushes updated snapshots to the store.
pub(super) fn spawn_call(
    client: &Client,
    command: TeamworkCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
) {
    let (client, updates) = (client.clone(), updates.clone());
    tokio::spawn(async move {
        let refresh_run_id = match command {
            TeamworkCommand::RefreshAll => {
                if let Ok(runs) = read_all(&client).await {
                    let _ = updates.send(StoreUpdate::TeamworkRunsResync(runs));
                }
                None
            }
            TeamworkCommand::RefreshRun { run_id } => Some(run_id),
            TeamworkCommand::SetPhase { params, reply } => {
                let run_hint = params.selector.run.clone();
                let answer = if client.has_capability(capabilities::TEAMWORK) {
                    client
                        .orchestration_run_phase(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_teamwork())
                };
                let refresh = answer
                    .as_ref()
                    .ok()
                    .and_then(|mutation| mutation.run.as_ref().map(|run| run.id.clone()))
                    .or(run_hint);
                let _ = reply.send(answer);
                refresh
            }
            TeamworkCommand::ResolveGate { params, reply } => {
                let answer = if client.has_capability(capabilities::TEAMWORK) {
                    client
                        .orchestration_gate_resolve(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_teamwork())
                };
                let refresh = answer
                    .as_ref()
                    .ok()
                    .and_then(|mutation| mutation.gate.as_ref().map(|gate| gate.run_id.clone()));
                let _ = reply.send(answer);
                refresh
            }
            TeamworkCommand::SendMessage { params, reply } => {
                let run_hint = params.selector.run.clone();
                let answer = if client.has_capability(capabilities::TEAMWORK) {
                    client
                        .orchestration_message_send(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_teamwork())
                };
                let refresh = answer
                    .as_ref()
                    .ok()
                    .and_then(|res| res.messages.first().map(|msg| msg.run_id.clone()))
                    .or(run_hint);
                let _ = reply.send(answer);
                refresh
            }
            TeamworkCommand::Rotate { params, reply } => {
                let run_hint = params.selector.run.clone();
                let answer = if client.has_capability(capabilities::TEAMWORK) {
                    client
                        .orchestration_rotate(&params)
                        .await
                        .map_err(|error| Refusal::from(&error))
                } else {
                    Err(no_teamwork())
                };
                let refresh = answer
                    .as_ref()
                    .ok()
                    .map(|res| res.run.id.clone())
                    .or(run_hint);
                let _ = reply.send(answer);
                refresh
            }
        };
        if let Some(run_id) = refresh_run_id
            && let Ok(update) = read_run(&client, &run_id).await
        {
            let _ = updates.send(update);
        }
    });
}

/// Refuses a Teamwork call while no service is connected.
pub(super) fn refuse(command: TeamworkCommand, refusal: Refusal) {
    match command {
        TeamworkCommand::RefreshAll | TeamworkCommand::RefreshRun { .. } => {}
        TeamworkCommand::SetPhase { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        TeamworkCommand::ResolveGate { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        TeamworkCommand::SendMessage { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        TeamworkCommand::Rotate { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::orchestration::{GateType, IntegrityMode};

    fn sample_run(phase: RunPhase) -> OrchestrationRun {
        OrchestrationRun {
            id: "run-1".to_owned(),
            origin_session_id: None,
            title: "Ship Desktop M4".to_owned(),
            project_id: Some("proj-1".to_owned()),
            base_workspace_id: Some("ws-1".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(phase),
            pause_reason: None,
            integrity_mode: Some(IntegrityMode::Balanced),
            integration_branch: Some("teamwork/run-1".to_owned()),
            integration_workspace_id: None,
            config: None,
            created_at_ms: 1_000,
        }
    }

    fn sample_gate(id: &str, status: GateStatus) -> RunGate {
        RunGate {
            id: id.to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve plan".to_owned(),
            body: "Proceed with execution?".to_owned(),
            options: Vec::new(),
            status,
            decision: None,
            resolved_by: None,
            created_at_ms: 1_001,
            resolved_at_ms: None,
        }
    }

    #[test]
    fn snapshot_counts_pending_gates_and_active_phases() {
        let mut snapshot = TeamworkSnapshot {
            run: sample_run(RunPhase::AwaitingPlanApproval),
            milestones: Vec::new(),
            tasks: Vec::new(),
            dispatches: Vec::new(),
            messages: Vec::new(),
            gates: vec![
                sample_gate("g1", GateStatus::Pending),
                sample_gate("g2", GateStatus::Approved),
            ],
            artifacts: Vec::new(),
            unread_messages: 0,
        };
        assert_eq!(snapshot.pending_gates_count(), 1);
        assert_eq!(snapshot.pending_gates()[0].id, "g1");
        assert!(snapshot.is_active());

        snapshot.run.phase = Some(RunPhase::Completed);
        assert!(!snapshot.is_active());
    }

    #[test]
    fn refuse_sends_unavailable_to_oneshot_commands() {
        let (phase_tx, mut phase_rx) = oneshot::channel();
        refuse(
            TeamworkCommand::SetPhase {
                params: RunPhaseParams {
                    selector: RunSelector {
                        run: Some("run-1".to_owned()),
                        ..Default::default()
                    },
                    phase: RunPhase::Paused,
                    pause_reason: None,
                    request_id: None,
                },
                reply: phase_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            phase_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        let (gate_tx, mut gate_rx) = oneshot::channel();
        refuse(
            TeamworkCommand::ResolveGate {
                params: GateResolveParams {
                    gate: "g1".to_owned(),
                    status: GateStatus::Approved,
                    decision: None,
                    resolved_by: None,
                    request_id: None,
                },
                reply: gate_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            gate_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        let (msg_tx, mut msg_rx) = oneshot::channel();
        refuse(
            TeamworkCommand::SendMessage {
                params: MessageSendParams {
                    selector: RunSelector::default(),
                    recipient: "@all".to_owned(),
                    body: "hi".to_owned(),
                    ..Default::default()
                },
                reply: msg_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            msg_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        let (rot_tx, mut rot_rx) = oneshot::channel();
        refuse(
            TeamworkCommand::Rotate {
                params: RotateParams::default(),
                reply: rot_tx,
            },
            Refusal::unavailable("offline"),
        );
        assert!(matches!(
            rot_rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));

        // Fire-and-forget refreshes must not panic.
        refuse(TeamworkCommand::RefreshAll, Refusal::unavailable("offline"));
        refuse(
            TeamworkCommand::RefreshRun {
                run_id: "run-1".to_owned(),
            },
            Refusal::unavailable("offline"),
        );
    }

    #[test]
    fn service_handle_enqueues_teamwork_commands() {
        let (handle, mut script) = ServiceHandle::scripted();
        handle.refresh_teamwork_run("run-42".to_owned());
        assert!(matches!(
            script.next(),
            Some(Command::Teamwork(TeamworkCommand::RefreshRun { run_id })) if run_id == "run-42"
        ));
        handle.refresh_teamwork_runs();
        assert!(matches!(
            script.next(),
            Some(Command::Teamwork(TeamworkCommand::RefreshAll))
        ));
    }

    #[test]
    fn newest_teamwork_for_session_matches_rotated_orchestrator_and_prioritizes_gates_then_active()
    {
        use massorca_protocol::methods::orchestration::DispatchStatus;

        let make_snap = |id: &str, phase: RunPhase, created_at_ms: i64, origin: Option<&str>| {
            let mut run = sample_run(phase);
            run.id = id.to_owned();
            run.created_at_ms = created_at_ms;
            run.origin_session_id = origin.map(str::to_owned);
            TeamworkSnapshot {
                run,
                ..Default::default()
            }
        };

        let mut state = StoreState::default();
        // Completed newer run (created_at_ms = 300)
        state.teamwork_runs.insert(
            "run-completed".to_owned(),
            make_snap("run-completed", RunPhase::Completed, 300, Some("s1")),
        );
        // Active run matched via rotated orchestrator dispatch (origin_session_id differs)
        let mut rotated = make_snap("run-rotated", RunPhase::Running, 200, Some("s-old"));
        rotated.dispatches.push(RunDispatch {
            id: "d-orch".to_owned(),
            run_id: "run-rotated".to_owned(),
            task_id: None,
            role: OrchestrationRole::Orchestrator,
            session_id: Some("s1".to_owned()),
            workspace_id: Some("w2".to_owned()),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: DispatchStatus::Running,
            attempt: 1,
            prompt_path: "PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at_ms: None,
            started_at_ms: 200,
            finished_at_ms: None,
        });
        state
            .teamwork_runs
            .insert("run-rotated".to_owned(), rotated);

        // Active run beats newer completed run.
        assert_eq!(
            state
                .newest_teamwork_for_session("s1")
                .map(|snap| snap.run.id.as_str()),
            Some("run-rotated")
        );

        // Pending gate beats active run without pending gates even if older.
        let mut gated = make_snap("run-gated", RunPhase::AwaitingPlanApproval, 100, Some("s1"));
        gated
            .gates
            .push(sample_gate("g-pending", GateStatus::Pending));
        state.teamwork_runs.insert("run-gated".to_owned(), gated);
        assert_eq!(
            state
                .newest_teamwork_for_session("s1")
                .map(|snap| snap.run.id.as_str()),
            Some("run-gated")
        );

        // Among runs with pending gates, newest created_at_ms wins.
        let mut newer_gated = make_snap(
            "run-gated-2",
            RunPhase::AwaitingPlanApproval,
            250,
            Some("s1"),
        );
        newer_gated
            .gates
            .push(sample_gate("g-pending-2", GateStatus::Pending));
        state
            .teamwork_runs
            .insert("run-gated-2".to_owned(), newer_gated);
        assert_eq!(
            state
                .newest_teamwork_for_session("s1")
                .map(|snap| snap.run.id.as_str()),
            Some("run-gated-2")
        );
    }
}
