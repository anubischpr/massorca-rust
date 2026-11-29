//! Each agent kind's model listing, read with `agent.models` for the model picker (decision 0166). A read runs in the
//! background and sends its answer to the store as one update. A refused read sends nothing, so the picker keeps the
//! models it holds.

use massorca_client::Client;
use massorca_protocol::methods::agents::AgentModelsParams;
use tokio::sync::mpsc;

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
        let params = AgentModelsParams {
            kind: kind.clone(),
            account: None,
            refresh: false,
        };
        if let Ok(listing) = client.agent_models(&params).await {
            // A closed channel means the UI is gone; the session notices that and stops.
            let _ = updates.send(StoreUpdate::AgentModelsRead { kind, listing });
        }
    });
}
