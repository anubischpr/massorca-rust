//! Starting again the sessions a stopped service left (decision 0054, amended). When a service starts, a session whose
//! last run the previous service stopped, and that a new run can resume, starts once more through the resume that
//! `agent resume` uses. A session the user stopped, one that exited on its own, an archived or a released one, and one
//! whose resume is refused stay exited with their reason.

use massorca_core_store::RunExitReason;
use massorca_protocol::methods::agents::AgentSession;

use super::{AgentError, Agents, SecretGrant};
use crate::catalog::Catalog;
use crate::paths;
use crate::run_notes;

/// The note a run carries once the service started it again.
pub(crate) const RESUMED_AFTER_RESTART: &str = "Resumed automatically after the service restarted.";

/// Why the automatic resume gets no vault variables: no caller is there to grant them, as for an automation run.
const WITHHELD_AFTER_RESTART: &str = "an automatic resume after a restart gets no vault variables";

impl Agents {
    /// The sessions a starting service resumes (decision 0054, amended), oldest first: the last run of each ended with
    /// `service_stopped`, the session is neither archived nor released, and a new run can resume it now.
    ///
    /// # Errors
    /// The store cannot be read.
    pub fn sessions_to_resume_after_restart(&self) -> Result<Vec<String>, AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let mut ids = Vec::new();
        for row in self.store().list_agent_sessions(None)?.into_iter().rev() {
            let stopped = row
                .exit
                .as_ref()
                .is_some_and(|exit| exit.reason == RunExitReason::ServiceStopped);
            if !stopped || row.released_at.is_some() {
                continue;
            }
            if self.store().agent_session_archived_at(&row.id)?.is_some() {
                continue;
            }
            if self.resume_of(&row, true, Some(&catalog)).available {
                ids.push(row.id);
            }
        }
        Ok(ids)
    }

    /// Starts one of those sessions again, through the resume `agent resume` uses with no permission mode asked: the mode
    /// the run had unless it was a bypass, else the kind's default (decision 0083). The run's notes say so. One attempt:
    /// a refusal, or a run that fails, leaves the session exited with its reason.
    ///
    /// # Errors
    /// The resume is refused, as `agent resume` would refuse it.
    pub fn resume_after_restart(&self, id: &str) -> Result<AgentSession, AgentError> {
        let session = self.resume(id, None, SecretGrant::Withhold(WITHHELD_AFTER_RESTART))?;
        run_notes::append(
            &paths::run_dir(self.profile_dir(), id),
            RESUMED_AFTER_RESTART,
        );
        Ok(session)
    }
}
