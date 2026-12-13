//! The agent sessions of a host, read once: the list a workspace shows and one session by its id (screens M-SE-02 and
//! M-SE-03). The verdict of a session is `live`, `unverifiable` or `exited`, as the host reports it.

use massorca_protocol::capabilities;
use massorca_protocol::methods::agents::AgentListParams;

use crate::agent_watch::AgentSessionSummary;
use crate::error::FfiError;
use crate::massorca::{Host, run_on};

#[uniffi::export]
impl Host {
    /// The agent sessions of the host, newest first, or only those of `workspace` (its id). A host without agents needs a
    /// newer MassOrca.
    pub async fn agent_sessions(
        &self,
        workspace: Option<String>,
    ) -> Result<Vec<AgentSessionSummary>, FfiError> {
        let client = self.client.clone();
        let name = self.name.clone();
        run_on(&self.runtime, async move {
            require_agents(client.has_capability(capabilities::AGENTS), &name)?;
            let params = AgentListParams {
                workspace,
                include_archived: false,
                include_unlisted: false,
            };
            let list = client
                .agent_list_with(&params)
                .await
                .map_err(|error| FfiError::from_client(error, &name))?;
            Ok(list
                .sessions
                .into_iter()
                .map(AgentSessionSummary::from)
                .collect())
        })
        .await
    }

    /// One agent session, by its id or by a unique id prefix of at least 8 characters.
    pub async fn agent_session(&self, session: String) -> Result<AgentSessionSummary, FfiError> {
        let client = self.client.clone();
        let name = self.name.clone();
        run_on(&self.runtime, async move {
            require_agents(client.has_capability(capabilities::AGENTS), &name)?;
            let shown = client
                .agent_show(&session)
                .await
                .map_err(|error| FfiError::from_client(error, &name))?;
            Ok(AgentSessionSummary::from(shown))
        })
        .await
    }
}

/// Refuses a host that does not offer `agents/1`: its `agent.*` methods are unknown to it, so nothing is sent.
fn require_agents(offered: bool, host: &str) -> Result<(), FfiError> {
    if offered {
        return Ok(());
    }
    Err(FfiError::CapabilityMissing {
        message: format!("{host} needs a newer MassOrca to show agent sessions."),
        capability: capabilities::AGENTS.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::require_agents;
    use crate::error::FfiError;

    #[test]
    fn a_host_that_offers_agents_is_read() {
        assert_eq!(require_agents(true, "VPS"), Ok(()));
    }

    #[test]
    fn a_host_without_agents_is_refused_as_needing_a_newer_massorca() {
        let refused = require_agents(false, "VPS").expect_err("refused");
        assert_eq!(
            refused,
            FfiError::CapabilityMissing {
                message: "VPS needs a newer MassOrca to show agent sessions.".into(),
                capability: "agents/1".into(),
            }
        );
    }
}
