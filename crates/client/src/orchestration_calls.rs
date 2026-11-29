//! Typed helpers over the `orchestration/1` methods: Runs, their tasks and request receipts (decision 0190).

use massorca_protocol::methods::orchestration::{
    self, OrchestrationRun, RequestReceipt, RequestShowParams, ResetParams, ResetResult,
    RunCreateParams, RunCurrentParams, RunDetails, RunList, RunMutation, RunRef,
    RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation, RunTaskUpdateParams,
    RunUseParams,
};
use serde_json::json;

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    pub async fn orchestration_run_create(
        &self,
        params: &RunCreateParams,
    ) -> Result<RunMutation, ClientError> {
        self.call(orchestration::RUN_CREATE, params).await
    }

    pub async fn orchestration_run_use(
        &self,
        params: &RunUseParams,
    ) -> Result<RunMutation, ClientError> {
        self.call(orchestration::RUN_USE, params).await
    }

    pub async fn orchestration_run_current(
        &self,
        params: &RunCurrentParams,
    ) -> Result<OrchestrationRun, ClientError> {
        self.call(orchestration::RUN_CURRENT, params).await
    }

    pub async fn orchestration_run_list(&self) -> Result<RunList, ClientError> {
        self.call(orchestration::RUN_LIST, &json!({})).await
    }

    pub async fn orchestration_run_show(&self, params: &RunRef) -> Result<RunDetails, ClientError> {
        self.call(orchestration::RUN_SHOW, params).await
    }

    pub async fn orchestration_task_create(
        &self,
        params: &RunTaskCreateParams,
    ) -> Result<RunTaskMutation, ClientError> {
        self.call(orchestration::TASK_CREATE, params).await
    }

    pub async fn orchestration_task_list(
        &self,
        params: &RunTaskListParams,
    ) -> Result<RunTaskList, ClientError> {
        self.call(orchestration::TASK_LIST, params).await
    }

    pub async fn orchestration_task_update(
        &self,
        params: &RunTaskUpdateParams,
    ) -> Result<RunTaskMutation, ClientError> {
        self.call(orchestration::TASK_UPDATE, params).await
    }

    pub async fn orchestration_request_show(
        &self,
        params: &RequestShowParams,
    ) -> Result<RequestReceipt, ClientError> {
        self.call(orchestration::REQUEST_SHOW, params).await
    }

    pub async fn orchestration_reset(
        &self,
        params: &ResetParams,
    ) -> Result<ResetResult, ClientError> {
        self.call(orchestration::RESET, params).await
    }
}
