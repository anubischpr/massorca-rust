//! Fork of a session (decision 0168): a new session that continues a copy of an exited session's conversation, started
//! with the kind's fork form in the source's workspace. The source keeps its own conversation and record.

use std::collections::BTreeMap;

use massorca_protocol::codes;
use massorca_protocol::methods::agents::{AgentForkParams, AgentSession, AgentStartParams};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::terminals::TerminalState;

use super::{AgentError, Agents, RunStart, SecretGrant};
use crate::modes;
use crate::resume_state::{self, ResumeInputs};

/// The source of a fork, as the start that makes the new session needs it.
pub(crate) struct ForkFrom {
    pub source_id: String,
    /// The source's agent ref, in place of `{ref}` in the fork form.
    pub source_ref: String,
    /// The source holds vault secrets (decision 0071), so the copy of its conversation may too.
    pub holds_secrets: bool,
    /// The notes of the stored options the fork left out, which its run records (decision 0168).
    pub notes: Vec<String>,
}

impl Agents {
    /// Forks `params.session` (decision 0168) into a new session in the same workspace: a new id, the kind's fork form
    /// with the source's ref, and a new ref learned from the run's reports as a first start learns it. The new session
    /// keeps the source's read-only mark and the model and effort its kind still takes: a stored one the kind no longer
    /// takes is left out and noted, as on a resume. It takes `params.title` or the source's title, and records
    /// `forked_from`. Its first prompt and permission mode are those of a start.
    ///
    /// Refused with `agent.busy` while the source runs: its transcript may be mid-turn, and the fork would write in the
    /// same workspace. `agent.fork_unavailable` when the source's kind declares no fork form, its agent ref is not known,
    /// or its CLI keeps no conversation for the ref; `agent.chat_unsupported` for a chat session. Every check of a start
    /// follows, the one-writer rule among them.
    pub fn fork(
        &self,
        params: AgentForkParams,
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        let source = self.resolve(&params.session)?;
        if self.run_type_of(&source.id)? == RunType::Chat {
            return Err(AgentError::new(
                codes::AGENT_CHAT_UNSUPPORTED,
                format!(
                    "session {} is a chat, and chat sessions cannot be forked",
                    source.id
                ),
            ));
        }
        if self.view(source.clone())?.execution.state != TerminalState::Exited {
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!("session {} is still running; stop it first", source.id),
            ));
        }
        let source = self.reload(&source.id)?;
        let (decl, _) = self.startable_kind(&source.kind)?;
        if !decl.forkable() {
            return Err(fork_unavailable(
                &source.id,
                &format!("kind {} declares no fork form", source.kind),
            ));
        }
        let source_ref = source
            .agent_ref
            .clone()
            .ok_or_else(|| fork_unavailable(&source.id, "its agent ref is not known"))?;
        // A CLI that saved no conversation for the ref has nothing to copy (decision 0160).
        let state = resume_state::resume_state(&ResumeInputs {
            decl: Ok(&decl),
            agent_ref: Some(&source_ref),
            exited: true,
            profile_dir: self.profile_dir(),
            session_id: &source.id,
            vendor_env: self.inner.config.vendor_env.as_ref(),
            found: Some(&self.inner.found_transcripts),
        });
        if state.code.as_deref() == Some(codes::AGENT_RESUME_NOT_FOUND) {
            return Err(fork_unavailable(
                &source.id,
                state
                    .reason
                    .as_deref()
                    .unwrap_or(resume_state::NOT_FOUND_REASON),
            ));
        }
        let origin = self
            .store()
            .agent_session_origin(&source.id)?
            .unwrap_or_default();
        // The model and effort the source's kind still takes, as a resume passes them (decision 0168).
        let kept = super::kept_options(&decl, &origin);
        let permission_mode = if source.read_only && params.permission_mode.is_none() {
            source
                .mode
                .permission_mode
                .as_deref()
                .filter(|mode| modes::is_read_only_mode(&decl.id, mode, Some(&decl)))
                .map(str::to_owned)
                .or_else(|| modes::preferred_read_only_mode(&decl))
        } else {
            params.permission_mode
        };
        let start = AgentStartParams {
            account: None,
            workspace: Some(source.workspace_id.clone()),
            kind: source.kind.clone(),
            prompt: params.prompt,
            args: Vec::new(),
            env: BTreeMap::new(),
            read_only: source.read_only,
            title: params.title.or_else(|| source.title.clone()),
            cols: None,
            rows: None,
            request_id: None,
            permission_mode,
            model: kept.model,
            effort: kept.effort,
            // A fork takes no fast mode, as a resume does: the start's choice is not kept with the session (decision 0165).
            fast: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        };
        let from = ForkFrom {
            source_id: source.id.clone(),
            source_ref,
            holds_secrets: source.holds_secrets,
            notes: kept.notes,
        };
        self.start_session_as(start, None, grant, RunStart::Terminal, Some(&from))
    }
}

fn fork_unavailable(session: &str, reason: &str) -> AgentError {
    AgentError::new(
        codes::AGENT_FORK_UNAVAILABLE,
        format!("session {session} cannot be forked: {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{AgentSessionRow, RunExit, RunExitReason, RunMode, new_id, now_ms};
    use massorca_protocol::codes;
    use massorca_protocol::methods::agents::AgentForkParams;
    use serde_json::json;

    use super::super::tests::service_searching;
    use crate::packages::KindPackages;
    use crate::provided_env::SecretGrant;
    use crate::resolve::{SearchEnv, VendorSearch};

    struct ProfileOnlyKinds;
    impl KindPackages for ProfileOnlyKinds {
        fn kinds(&self) -> Vec<crate::PackageKind> {
            Vec::new()
        }
    }

    #[test]
    fn fork_preserves_read_only_inherits_or_forces_read_only_mode_and_refuses_writing_mode() {
        let (agents, workspace_id, profile) = service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            VendorSearch::fixed(SearchEnv::default()),
        );

        #[cfg(windows)]
        let prog = {
            let ps_path = profile.path().join("fork-ro.ps1");
            std::fs::write(&ps_path, "Start-Sleep -Seconds 30").unwrap();
            let cmd = profile.path().join("fork-ro.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let prog = {
            let sh_path = profile.path().join("fork-ro.sh");
            std::fs::write(&sh_path, "#!/bin/sh\nsleep 30\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };

        let transcripts = profile.path().join("transcripts");
        std::fs::create_dir_all(&transcripts).unwrap();
        let kinds_dir = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        std::fs::write(
            kinds_dir.join("codex.json"),
            json!({
                "id": "codex",
                "name": "Codex",
                "program": [prog.to_string_lossy()],
                "prompt": { "mode": "argv" },
                "status": { "mechanism": "none" },
                "session_ref": { "learn": "session_id" },
                "fork": ["--fork", "{ref}"],
                "resume": ["--resume", "{ref}"],
                "resume_transcript": {
                    "dir": transcripts.to_string_lossy(),
                    "glob": "{ref}.jsonl"
                },
                "permission_modes": [
                    { "id": "auto", "label": "Auto", "args": ["--sandbox", "workspace-write"] },
                    { "id": "read-only", "label": "Read-only", "args": ["--sandbox", "read-only"] },
                    { "id": "read-only-never", "label": "Read-only never", "args": ["--sandbox", "read-only", "--ask-for-approval", "never"] },
                    { "id": "full-access", "label": "Full access", "args": ["--dangerously-bypass-approvals-and-sandbox"], "bypass": true }
                ],
                "default_permission_mode": "auto"
            })
            .to_string(),
        )
        .unwrap();

        let make_exited = |id: &str, mode: RunMode| {
            let agent_ref = format!("ref-{id}");
            std::fs::write(transcripts.join(format!("{agent_ref}.jsonl")), "{}\n").unwrap();
            agents
                .store()
                .insert_agent_session(&AgentSessionRow {
                    id: id.to_owned(),
                    kind: "codex".to_owned(),
                    workspace_id: workspace_id.clone(),
                    parent_id: None,
                    title: None,
                    read_only: true,
                    agent_ref: Some(agent_ref),
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
                    exit: Some(RunExit {
                        code: Some(0),
                        signal: None,
                        reason: RunExitReason::Exited,
                        at: now_ms(),
                    }),
                    activity: None,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode,
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                    unlisted: false,
                    side_question_of: None,
                })
                .unwrap();
        };

        // 1. Source in read-only-never inherits read-only-never and read_only: true.
        let src_ro = new_id();
        make_exited(
            &src_ro,
            RunMode {
                permission_mode: Some("read-only-never".to_owned()),
                source: Some(crate::modes::SOURCE_CHOSEN.to_owned()),
                confirmed: true,
            },
        );
        let forked_ro = agents
            .fork(
                AgentForkParams {
                    session: src_ro.clone(),
                    prompt: None,
                    title: None,
                    permission_mode: None,
                },
                SecretGrant::Withhold("test"),
            )
            .expect("fork read-only-never");
        assert!(forked_ro.read_only);
        assert_eq!(
            forked_ro.permission_mode.as_deref(),
            Some("read-only-never")
        );
        agents.stop(&forked_ro.id, true).unwrap();

        // 2. Writing permission_mode on a read-only fork is refused with AGENT_MODE_UNAVAILABLE.
        let refused = agents
            .fork(
                AgentForkParams {
                    session: src_ro,
                    prompt: None,
                    title: None,
                    permission_mode: Some("auto".to_owned()),
                },
                SecretGrant::Withhold("test"),
            )
            .unwrap_err();
        assert_eq!(refused.code, codes::AGENT_MODE_UNAVAILABLE);

        // 3. Source with a non-read-only stored mode (e.g. from legacy/bypass delegation) falls back to preferred read-only mode.
        let src_legacy = new_id();
        make_exited(
            &src_legacy,
            RunMode {
                permission_mode: Some("full-access".to_owned()),
                source: Some(crate::modes::SOURCE_CHOSEN.to_owned()),
                confirmed: true,
            },
        );
        let forked_fallback = agents
            .fork(
                AgentForkParams {
                    session: src_legacy,
                    prompt: None,
                    title: None,
                    permission_mode: None,
                },
                SecretGrant::Withhold("test"),
            )
            .expect("fork falls back to preferred read-only mode");
        assert!(forked_fallback.read_only);
        assert_eq!(
            forked_fallback.permission_mode.as_deref(),
            Some("read-only")
        );
        agents.stop(&forked_fallback.id, true).unwrap();
    }
}
