//! Agent sessions the previous service stopped start again when this service starts (decision 0054, amended). Each is
//! tried once, in the order the core lists them; a shutdown request stops the list before the next one starts.

use std::sync::Arc;

use tokio::task;

use crate::context::AppState;
use crate::shutdown::ShutdownSignal;

/// Starts again each session the previous service stopped and that can resume now, one attempt each.
pub(crate) async fn resume_after_restart(state: Arc<AppState>, signal: ShutdownSignal) {
    let agents = state.agents.clone();
    let listed = task::spawn_blocking(move || agents.sessions_to_resume_after_restart()).await;
    let ids = match listed {
        Ok(Ok(ids)) => ids,
        Ok(Err(error)) => {
            tracing::warn!(%error, "the agent sessions to resume after a restart cannot be listed");
            return;
        }
        Err(error) => {
            tracing::warn!(%error, "the agent sessions to resume after a restart cannot be listed");
            return;
        }
    };
    if ids.is_empty() {
        return;
    }
    let agents = state.agents.clone();
    let finished = task::spawn_blocking(move || {
        for id in ids {
            if signal.requested() {
                break;
            }
            match agents.resume_after_restart(&id) {
                Ok(_) => tracing::info!(session = %id, "agent session resumed after the service restarted"),
                Err(error) => tracing::warn!(
                    session = %id,
                    %error,
                    "agent session not resumed after the service restarted"
                ),
            }
        }
    })
    .await;
    if let Err(error) = finished {
        tracing::warn!(%error, "the agent sessions resume after a restart did not finish");
    }
}
