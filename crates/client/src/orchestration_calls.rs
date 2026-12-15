//! Typed helpers over the `orchestration/1`, `orchestration/2`, and `teamwork/1` methods: Runs, milestones,
//! tasks, flat dispatches, group messaging, decision gates, artifacts, and request receipts (decisions 0190 & 0259).

use massorca_protocol::capabilities;
use massorca_protocol::methods::orchestration::{
    self, ArtifactList, ArtifactListParams, ArtifactMutation, ArtifactReadParams,
    ArtifactWriteParams, AskParams, AskResult, DispatchList, DispatchListParams, DispatchParams,
    DispatchResult, GateCreateParams, GateList, GateListParams, GateMutation, GateResolveParams,
    MessageAckParams, MessageAckResult, MessageList, MessageListParams, MessageSendParams,
    MessageSendResult, MilestoneCreateParams, MilestoneList, MilestoneListParams,
    MilestoneMutation, MilestoneUpdateParams, OrchestrationRun, RequestReceipt, RequestShowParams,
    ResetParams, ResetResult, RotateParams, RotateResult, RunArtifact, RunConfigParams,
    RunCreateParams, RunCurrentParams, RunDetails, RunList, RunMutation, RunPhaseParams, RunRef,
    RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation, RunTaskUpdateParams,
    RunUseParams, WorkerDoneParams, WorkerDoneResult,
};
use serde_json::json;

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    fn require_orchestration(&self) -> Result<(), ClientError> {
        if self.has_capability(capabilities::ORCHESTRATION) {
            return Ok(());
        }
        Err(ClientError::CapabilityMissing {
            what: "orchestration runs".to_owned(),
            capability: capabilities::ORCHESTRATION.to_owned(),
        })
    }

    pub fn require_orchestration_v2(&self) -> Result<(), ClientError> {
        if self.has_capability(capabilities::ORCHESTRATION_V2) {
            return Ok(());
        }
        Err(ClientError::CapabilityMissing {
            what: "teamwork orchestration v2".to_owned(),
            capability: capabilities::ORCHESTRATION_V2.to_owned(),
        })
    }

    pub fn require_teamwork(&self) -> Result<(), ClientError> {
        if self.has_capability(capabilities::TEAMWORK) {
            return Ok(());
        }
        Err(ClientError::CapabilityMissing {
            what: "teamwork orchestration".to_owned(),
            capability: capabilities::TEAMWORK.to_owned(),
        })
    }

    pub async fn orchestration_run_create(
        &self,
        params: &RunCreateParams,
    ) -> Result<RunMutation, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::RUN_CREATE, params).await
    }

    pub async fn orchestration_run_use(
        &self,
        params: &RunUseParams,
    ) -> Result<RunMutation, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::RUN_USE, params).await
    }

    pub async fn orchestration_run_current(
        &self,
        params: &RunCurrentParams,
    ) -> Result<OrchestrationRun, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::RUN_CURRENT, params).await
    }

    pub async fn orchestration_run_list(&self) -> Result<RunList, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::RUN_LIST, &json!({})).await
    }

    pub async fn orchestration_run_show(&self, params: &RunRef) -> Result<RunDetails, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::RUN_SHOW, params).await
    }

    pub async fn orchestration_run_phase(
        &self,
        params: &RunPhaseParams,
    ) -> Result<RunMutation, ClientError> {
        self.require_teamwork()?;
        self.call(orchestration::RUN_PHASE, params).await
    }

    pub async fn orchestration_run_config(
        &self,
        params: &RunConfigParams,
    ) -> Result<RunMutation, ClientError> {
        self.require_teamwork()?;
        self.call(orchestration::RUN_CONFIG, params).await
    }

    pub async fn orchestration_task_create(
        &self,
        params: &RunTaskCreateParams,
    ) -> Result<RunTaskMutation, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::TASK_CREATE, params).await
    }

    pub async fn orchestration_task_list(
        &self,
        params: &RunTaskListParams,
    ) -> Result<RunTaskList, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::TASK_LIST, params).await
    }

    pub async fn orchestration_task_update(
        &self,
        params: &RunTaskUpdateParams,
    ) -> Result<RunTaskMutation, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::TASK_UPDATE, params).await
    }

    pub async fn orchestration_milestone_create(
        &self,
        params: &MilestoneCreateParams,
    ) -> Result<MilestoneMutation, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::MILESTONE_CREATE, params).await
    }

    pub async fn orchestration_milestone_list(
        &self,
        params: &MilestoneListParams,
    ) -> Result<MilestoneList, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::MILESTONE_LIST, params).await
    }

    pub async fn orchestration_milestone_update(
        &self,
        params: &MilestoneUpdateParams,
    ) -> Result<MilestoneMutation, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::MILESTONE_UPDATE, params).await
    }

    pub async fn orchestration_message_send(
        &self,
        params: &MessageSendParams,
    ) -> Result<MessageSendResult, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::MESSAGE_SEND, params).await
    }

    pub async fn orchestration_message_list(
        &self,
        params: &MessageListParams,
    ) -> Result<MessageList, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::MESSAGE_LIST, params).await
    }

    pub async fn orchestration_message_ack(
        &self,
        params: &MessageAckParams,
    ) -> Result<MessageAckResult, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::MESSAGE_ACK, params).await
    }

    pub async fn orchestration_worker_done(
        &self,
        params: &WorkerDoneParams,
    ) -> Result<WorkerDoneResult, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::WORKER_DONE, params).await
    }

    pub async fn orchestration_ask(&self, params: &AskParams) -> Result<AskResult, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::ASK, params).await
    }

    pub async fn orchestration_gate_create(
        &self,
        params: &GateCreateParams,
    ) -> Result<GateMutation, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::GATE_CREATE, params).await
    }

    pub async fn orchestration_gate_list(
        &self,
        params: &GateListParams,
    ) -> Result<GateList, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::GATE_LIST, params).await
    }

    pub async fn orchestration_gate_resolve(
        &self,
        params: &GateResolveParams,
    ) -> Result<GateMutation, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::GATE_RESOLVE, params).await
    }

    pub async fn orchestration_artifact_write(
        &self,
        params: &ArtifactWriteParams,
    ) -> Result<ArtifactMutation, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::ARTIFACT_WRITE, params).await
    }

    pub async fn orchestration_artifact_read(
        &self,
        params: &ArtifactReadParams,
    ) -> Result<RunArtifact, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::ARTIFACT_READ, params).await
    }

    pub async fn orchestration_artifact_list(
        &self,
        params: &ArtifactListParams,
    ) -> Result<ArtifactList, ClientError> {
        self.require_orchestration_v2()?;
        self.call(orchestration::ARTIFACT_LIST, params).await
    }

    pub async fn orchestration_dispatch(
        &self,
        params: &DispatchParams,
    ) -> Result<DispatchResult, ClientError> {
        self.require_teamwork()?;
        self.call(orchestration::DISPATCH, params).await
    }

    pub async fn orchestration_dispatch_list(
        &self,
        params: &DispatchListParams,
    ) -> Result<DispatchList, ClientError> {
        self.require_teamwork()?;
        self.call(orchestration::DISPATCH_LIST, params).await
    }

    pub async fn orchestration_rotate(
        &self,
        params: &RotateParams,
    ) -> Result<RotateResult, ClientError> {
        self.require_teamwork()?;
        self.call(orchestration::ROTATE, params).await
    }

    pub async fn orchestration_request_show(
        &self,
        params: &RequestShowParams,
    ) -> Result<RequestReceipt, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::REQUEST_SHOW, params).await
    }

    pub async fn orchestration_reset(
        &self,
        params: &ResetParams,
    ) -> Result<ResetResult, ClientError> {
        self.require_orchestration()?;
        self.call(orchestration::RESET, params).await
    }
}
