//! The startup agent of a `workspace.create` (decision 0175): the agent the create starts in the workspace it makes, in the
//! same call. A start that fails never fails the create: the workspace stays, and the outcome says why.

use std::collections::BTreeMap;

use massorca_core_agents::{AgentError, launch};
use massorca_protocol::ErrorBody;
use massorca_protocol::codes;
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::workspaces::{
    StartupAgentOutcome, Workspace, WorkspaceStartupAgent,
};

use super::agent_redaction::for_caller;
use super::agents::{on_agents, secret_grant};
use crate::context::RequestCtx;

/// Refuses what `agent.start` would refuse before anything starts, so a refused request creates no workspace: a blank
/// kind, or a prompt that is too long or holds a NUL or a control character (`agent.prompt_invalid`).
pub(super) fn check(agent: &WorkspaceStartupAgent) -> Result<(), ErrorBody> {
    if agent.kind.trim().is_empty() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "startup_agent.kind must not be empty",
        ));
    }
    if let Some(prompt) = &agent.prompt {
        launch::check_prompt(prompt).map_err(|error| ErrorBody::from(AgentError::from(error)))?;
    }
    Ok(())
}

/// Starts the agent in `workspace`, the workspace the create made, with the options the create named. `request_id` is the
/// create's own: the start's request id is derived from it, so a repeated create finds the session its first call started.
pub(super) async fn start(
    ctx: &RequestCtx,
    workspace: &Workspace,
    agent: WorkspaceStartupAgent,
    request_id: Option<&str>,
) -> StartupAgentOutcome {
    let chat = agent.chat;
    let params = AgentStartParams {
        workspace: Some(workspace.id.clone()),
        kind: agent.kind,
        prompt: agent.prompt,
        args: Vec::new(),
        env: BTreeMap::new(),
        read_only: false,
        title: None,
        cols: None,
        rows: None,
        request_id: request_id.map(startup_request_id),
        permission_mode: agent.permission_mode,
        model: agent.model,
        effort: agent.effort,
        fast: agent.fast,
        account: agent.account,
        trust_vendor_home: None,
        unlisted: false,
        side_question_of: None,
        wire_prompt: None,
    };
    let grant = secret_grant(ctx);
    let started = on_agents(ctx, move |agents| {
        if chat {
            agents.start_chat_session(params, grant)
        } else {
            agents.start(params, grant)
        }
    })
    .await;
    match started {
        Ok(session) => StartupAgentOutcome::Started {
            session: Box::new(for_caller(ctx, session)),
        },
        Err(refusal) => StartupAgentOutcome::NotStarted {
            code: refusal.code,
            message: refusal.message,
        },
    }
}

/// The start's request id: the create's, marked as the startup agent's, so the two never name the same request.
fn startup_request_id(request: &str) -> String {
    format!("workspace.create:{request}:startup-agent")
}
