//! Typed helpers over the `orchestration/1` methods: Runs, their tasks and request receipts (decision 0190). A host that
//! does not offer `orchestration/1` gets no request: each call is refused with `CapabilityMissing` (CLI-03).

use massorca_protocol::capabilities;
use massorca_protocol::methods::orchestration::{
    self, MessageCheck, MessageCheckParams, MessageInbox, MessageInboxParams, MessageReplyParams,
    MessageSendParams, MessageSent, OrchestrationRun, RequestReceipt, RequestShowParams,
    ResetParams, ResetResult, RunCreateParams, RunCurrentParams, RunDetails, RunList, RunMutation,
    RunRef, RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation,
    RunTaskUpdateParams, RunUseParams,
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

    /// The message calls need `orchestration-messages/1` too: a host with runs but without messages is refused (0194).
    fn require_orchestration_messages(&self) -> Result<(), ClientError> {
        self.require_orchestration()?;
        if self.has_capability(capabilities::ORCHESTRATION_MESSAGES) {
            return Ok(());
        }
        Err(ClientError::CapabilityMissing {
            what: "orchestration messages".to_owned(),
            capability: capabilities::ORCHESTRATION_MESSAGES.to_owned(),
        })
    }

    pub async fn orchestration_message_send(
        &self,
        params: &MessageSendParams,
    ) -> Result<MessageSent, ClientError> {
        self.require_orchestration_messages()?;
        self.call(orchestration::MESSAGE_SEND, params).await
    }

    pub async fn orchestration_message_check(
        &self,
        params: &MessageCheckParams,
    ) -> Result<MessageCheck, ClientError> {
        self.require_orchestration_messages()?;
        self.call(orchestration::MESSAGE_CHECK, params).await
    }

    pub async fn orchestration_message_reply(
        &self,
        params: &MessageReplyParams,
    ) -> Result<MessageSent, ClientError> {
        self.require_orchestration_messages()?;
        self.call(orchestration::MESSAGE_REPLY, params).await
    }

    pub async fn orchestration_message_inbox(
        &self,
        params: &MessageInboxParams,
    ) -> Result<MessageInbox, ClientError> {
        self.require_orchestration_messages()?;
        self.call(orchestration::MESSAGE_INBOX, params).await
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

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::orchestration::{
        MessageSendParams, OrchestrationMessageKind, OrchestrationPriority,
    };
    use massorca_protocol::{Frame, MAX_FRAME_LEN_LOCAL, PROTOCOL_VERSION, PeerInfo, capabilities};
    use tokio::sync::mpsc;

    use crate::client::Client;
    use crate::error::ClientError;
    use crate::handshake::Welcome;
    use crate::transport::{FrameIo, FrameQueues};

    /// A client over an in-process transport whose sent frames the test can read, offering `offered`.
    fn client_offering(offered: &[&str]) -> (Client, mpsc::UnboundedReceiver<Frame>) {
        let (sent_tx, sent_rx) = mpsc::unbounded_channel();
        let io = FrameIo::spawn_with(MAX_FRAME_LEN_LOCAL, move |queues: FrameQueues| {
            let FrameQueues {
                inbound,
                mut outbound,
            } = queues;
            let reader = tokio::spawn(async move {
                let _keep_open = inbound;
                std::future::pending::<()>().await;
            });
            let writer = tokio::spawn(async move {
                while let Some(frame) = outbound.recv().await {
                    let _ = sent_tx.send(frame);
                }
            });
            (reader, writer)
        });
        let welcome = Welcome {
            protocol: PROTOCOL_VERSION,
            server: PeerInfo {
                name: "old-host".to_owned(),
                version: "0.0.0-test".to_owned(),
            },
            capabilities: offered.iter().map(|name| (*name).to_owned()).collect(),
            connection_id: "connection-1".to_owned(),
            max_frame_len: MAX_FRAME_LEN_LOCAL,
        };
        (Client::open(io, welcome), sent_rx)
    }

    #[tokio::test]
    async fn a_host_without_messages_is_refused_by_the_client_before_anything_is_sent() {
        // A host with runs but without messages (decision 0194) names the messages capability; a host with neither names runs.
        let cases = [
            (
                &[capabilities::SERVICE, capabilities::ORCHESTRATION][..],
                capabilities::ORCHESTRATION_MESSAGES,
            ),
            (&[capabilities::SERVICE][..], capabilities::ORCHESTRATION),
        ];
        for (offered, missing) in cases {
            let (client, mut sent) = client_offering(offered);
            let params = MessageSendParams {
                run: None,
                terminal: None,
                to: "coordinator".to_owned(),
                kind: OrchestrationMessageKind::Status,
                subject: "lexer".to_owned(),
                body: "tokens are next".to_owned(),
                priority: OrchestrationPriority::Normal,
                thread: None,
                payload: None,
                from: None,
                request_id: Some("req-1".to_owned()),
            };
            let refused = client
                .orchestration_message_send(&params)
                .await
                .unwrap_err();
            match refused {
                ClientError::CapabilityMissing { capability, .. } => {
                    assert_eq!(capability, missing);
                }
                other => panic!("expected a capability refusal, got {other:?}"),
            }
            assert!(sent.try_recv().is_err(), "no frame reached the host");
        }
    }
}
