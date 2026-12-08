//! Background runner for automatic bring-back policies (`auto` and `full`, decision 0251).
//!
//! Subscribes to `agent_changes`:
//! - When a delegated child finishes cleanly under `auto` or `full` (`bring_back_state == Pending`),
//!   acquires the parent workspace's git lock and runs `Agents::run_auto_bring_back` (dry-run conflict
//!   pre-check + `--no-ff` merge + parent prompt).
//! - Under `full`, if the parent or its workspace is busy (`WaitForParent`), leaves `Pending` and
//!   retries as soon as the parent or workspace writer becomes ready/exited.

use std::sync::Arc;

use massorca_core_agents::Change;
use massorca_protocol::methods::agents::{
    ActivityState, AgentSession, BringBackPolicy, BringBackState,
};
use massorca_protocol::methods::terminals::TerminalState;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use super::WorktreeGit;
use crate::context::{AppState, RequestCtx};
use crate::permission::Principal;
use crate::shutdown::ShutdownSignal;

/// Follows agent changes until shutdown, triggering automatic bring-backs for `auto` and `full` children.
pub(crate) async fn follow_bring_back(
    state: Arc<AppState>,
    mut changes: Receiver<Change>,
    mut signal: ShutdownSignal,
) {
    resync(&state).await;
    loop {
        let received = tokio::select! {
            () = signal.wait() => return,
            received = changes.recv() => received,
        };
        match received {
            Ok(Change::Updated(session)) => react(&state, &session).await,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => resync(&state).await,
            Err(RecvError::Closed) => return,
        }
    }
}

fn is_pending_auto_child(session: &AgentSession) -> bool {
    session.parent_id.is_some()
        && session.brought_back_at_ms.is_none()
        && session.meta.bring_back_state == Some(BringBackState::Pending)
        && matches!(
            session.meta.bring_back_policy,
            Some(BringBackPolicy::Auto | BringBackPolicy::Full)
        )
}

fn session_became_ready(session: &AgentSession) -> bool {
    session.execution.state == TerminalState::Exited
        || session.activity.as_ref().is_some_and(|activity| {
            matches!(activity.state, ActivityState::Done | ActivityState::Idle)
        })
}

async fn react(state: &Arc<AppState>, session: &AgentSession) {
    if is_pending_auto_child(session) {
        process_pending(state, session).await;
        return;
    }
    if session_became_ready(session) {
        let agents = state.agents.clone();
        let workspace_id = session.workspace_id.clone();
        let session_id = session.id.clone();
        let pending_full = tokio::task::spawn_blocking(move || {
            let Ok(sessions) = agents.list(None) else {
                return Vec::new();
            };
            sessions
                .into_iter()
                .filter(|candidate| {
                    candidate.brought_back_at_ms.is_none()
                        && candidate.meta.bring_back_state == Some(BringBackState::Pending)
                        && candidate.meta.bring_back_policy == Some(BringBackPolicy::Full)
                        && (candidate.parent_id.as_deref() == Some(session_id.as_str())
                            || candidate.workspace_id == workspace_id
                            || candidate.parent_id.as_ref().is_some_and(|pid| {
                                agents
                                    .show(pid)
                                    .is_ok_and(|parent| parent.workspace_id == workspace_id)
                            }))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for child in pending_full {
            process_pending(state, &child).await;
        }
    }
}

async fn resync(state: &Arc<AppState>) {
    let agents = state.agents.clone();
    let pending = tokio::task::spawn_blocking(move || {
        let Ok(mut sessions) = agents.list(None) else {
            return Vec::new();
        };
        sessions.retain(is_pending_auto_child);
        sessions.sort_by_key(|session| session.created_at_ms);
        sessions
    })
    .await
    .unwrap_or_default();
    for child in pending {
        process_pending(state, &child).await;
    }
}

async fn process_pending(state: &Arc<AppState>, child: &AgentSession) {
    let Some(parent_id) = child.parent_id.clone() else {
        return;
    };
    let agents = state.agents.clone();
    let child_ws = child.workspace_id.clone();
    let merge_into = tokio::task::spawn_blocking(move || {
        let parent = agents.show(&parent_id).ok()?;
        (parent.workspace_id != child_ws).then_some(parent.workspace_id)
    })
    .await
    .ok()
    .flatten();

    let owner_ctx = RequestCtx {
        principal: Principal::Owner,
        state: Arc::clone(state),
        connection_id: "auto-bring-back".to_owned(),
        client_capabilities: Arc::default(),
    };
    let _guard = match merge_into {
        Some(workspace) => match super::super::git::repository(&owner_ctx, workspace).await {
            Ok(repo) => Some(repo.lock().await),
            Err(error) => {
                tracing::warn!(child = %child.id, code = %error.code, "automatic bring-back could not lock parent workspace: {}", error.message);
                None
            }
        },
        None => None,
    };

    let agents = state.agents.clone();
    let git = WorktreeGit(state.workspaces.git().clone());
    let child_id = child.id.clone();
    let result =
        tokio::task::spawn_blocking(move || agents.run_auto_bring_back(&child_id, &git)).await;
    match result {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            tracing::warn!(child = %child.id, code = %error.code, "automatic bring-back failed: {}", error.message);
        }
        Err(error) => {
            tracing::warn!(child = %child.id, %error, "automatic bring-back task panicked");
        }
    }
}
