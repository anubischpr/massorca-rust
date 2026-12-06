//! Each agent kind's model listing, read with `agent.models` for the model picker (decision 0166). A read runs in the
//! background: it marks the kind as being read, then sends its answer to the store as one update. A refused read sends
//! no listing, so the picker keeps the models it holds. The picker's refresh asks for a listing again, past the cache.

use massorca_client::Client;
use massorca_protocol::methods::agents::AgentModelsParams;
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// Reads a kind's models for its active account, or the vendor's usual home when it has none, and delivers the listing.
pub(super) fn refresh_in_background(
    client: &Client,
    kind: &str,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
) {
    let (client, updates) = (client.clone(), updates.clone());
    let kind = kind.to_owned();
    tokio::spawn(async move {
        let _ = updates.send(StoreUpdate::AgentModelsReading { kind: kind.clone() });
        let params = AgentModelsParams {
            kind: kind.clone(),
            account: None,
            refresh: false,
        };
        let update = match client.agent_models(&params).await {
            Ok(listing) => StoreUpdate::AgentModelsRead { kind, listing },
            Err(_) => StoreUpdate::AgentModelsReadFailed { kind },
        };
        // A closed channel means the UI is gone; the session notices that and stops.
        let _ = updates.send(update);
    });
}

/// A model listing the UI asks for.
#[derive(Debug)]
pub(crate) enum ModelListingCommand {
    /// Asks the service for a kind's models again, past its cache; the answer reports whether the listing was read.
    Refresh {
        kind: String,
        reply: oneshot::Sender<Result<(), Refusal>>,
    },
}

/// Runs a model listing command on the connected service.
pub(super) fn spawn_call(
    client: &Client,
    command: ModelListingCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
) {
    match command {
        ModelListingCommand::Refresh { kind, reply } => {
            let (client, updates) = (client.clone(), updates.clone());
            tokio::spawn(async move {
                let _ = updates.send(StoreUpdate::AgentModelsReading { kind: kind.clone() });
                let params = AgentModelsParams {
                    kind: kind.clone(),
                    account: None,
                    refresh: true,
                };
                let answer = match client.agent_models(&params).await {
                    Ok(listing) => {
                        let _ = updates.send(StoreUpdate::AgentModelsRead { kind, listing });
                        Ok(())
                    }
                    Err(error) => {
                        let _ = updates.send(StoreUpdate::AgentModelsReadFailed { kind });
                        Err(Refusal::from(&error))
                    }
                };
                let _ = reply.send(answer);
            });
        }
    }
}

/// A listing asked for while the service is down is refused with the reason the bridge gives.
pub(super) fn refuse_while_down(command: ModelListingCommand, refusal: Refusal) {
    match command {
        ModelListingCommand::Refresh { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

impl ServiceHandle {
    /// Asks the service for a kind's models again. The store takes the listing the service answers with.
    pub async fn refresh_agent_models(&self, kind: String) -> Result<(), Refusal> {
        self.ask(|reply| Command::AgentModels(ModelListingCommand::Refresh { kind, reply }))
            .await
    }
}
