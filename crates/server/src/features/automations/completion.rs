//! Ends automation runs from their agent sessions (decision 0125, AUTO-07). A run completes when its agent reports Done
//! from a run the host can see, with the agent's result text; an agent that exits without Done fails the run; a session
//! the agents domain forgot strands it, also when its event was missed. A run whose session is unverifiable stays dispatched: loss of contact is never
//! evidence that the agent ended.

use std::path::PathBuf;
use std::sync::Arc;

use massorca_core_agents::history::UsualHomes;
use massorca_core_agents::usage::{RunTokenUsage, RunUsageQuery, read_run_usage};
use massorca_core_agents::{Agents, Change};
use massorca_core_store::{AutomationRunRow, Store, TaskOutcome, now_ms, run_state};
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::{ErrorBody, codes};
use tokio::sync::broadcast::{Receiver, error::RecvError};

use crate::context::AppState;
use crate::features::teams::{blocking_state, observed_outcome, store_error};
use crate::shutdown::ShutdownSignal;

use super::runs::{capped_result, prune, publish};

const EXITED: &str = "The agent exited without reporting completion.";
const STRANDED: &str = "The run's agent session is gone, so how it ended is not known; it is not reported as completed.";

/// Follows the agents domain until shutdown. It reads every session at start and after a lag, because a Done that
/// arrived while nothing listened is gone.
pub(super) async fn follow_runs(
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
            Ok(Change::Updated(session)) => {
                let usual_homes = state.usual_homes.clone();
                let ended = blocking_state(&state, move |store, agents| {
                    settle_session(store, agents, &usual_homes, &session)
                })
                .await;
                announce(&state, ended.map(|ended| ended.into_iter().collect()));
            }
            Ok(Change::Forgotten(id)) => {
                let ended =
                    blocking_state(&state, move |store, _agents| settle_forgotten(store, &id))
                        .await;
                announce(&state, ended.map(|ended| ended.into_iter().collect()));
            }
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => resync(&state).await,
            Err(RecvError::Closed) => return,
        }
    }
}

async fn resync(state: &Arc<AppState>) {
    let usual_homes = state.usual_homes.clone();
    let ended = blocking_state(state, move |store, agents| {
        let mut ended = Vec::new();
        for session in agents.list(None).map_err(ErrorBody::from)? {
            ended.extend(settle_session(store, agents, &usual_homes, &session)?);
        }
        // A run whose session is gone missed its Forgotten event; one whose session exists, even unverifiable, stays.
        ended.extend(
            store
                .fail_automation_runs_without_session(
                    codes::AUTOMATION_RUN_STRANDED,
                    STRANDED,
                    now_ms(),
                )
                .map_err(store_error)?,
        );
        Ok(ended)
    })
    .await;
    announce(state, ended);
}

fn announce(state: &AppState, ended: Result<Vec<String>, ErrorBody>) {
    match ended {
        Ok(ended) => ended
            .iter()
            .for_each(|automation_id| publish(state, automation_id)),
        Err(error) => tracing::warn!(
            code = %error.code,
            "the automation run listener could not read or end a run: {}",
            error.message
        ),
    }
}

/// Ends the dispatched run of `session` when its turn ended, or when its agent exited before a Done after the run's
/// prompt. Returns the automation whose run ended.
pub(super) fn settle_session(
    store: &Store,
    agents: &Agents,
    usual_homes: &UsualHomes,
    session: &AgentSession,
) -> Result<Option<String>, ErrorBody> {
    settle_session_with(store, session, |run, done_at, ended_at| {
        resolve_run_usage(store, agents, usual_homes, session, run, done_at, ended_at)
    })
}

fn settle_session_with(
    store: &Store,
    session: &AgentSession,
    resolve_usage: impl FnOnce(&AutomationRunRow, i64, i64) -> Option<RunTokenUsage>,
) -> Result<Option<String>, ErrorBody> {
    let ended_at = now_ms();
    let completed = match observed_outcome(session).map(TaskOutcome::as_str) {
        Some(outcome) => {
            let result = session.result.as_deref().map(capped_result);
            // A Done from before the run's prompt was recorded never completes it (AUTO-06).
            let done_at = session
                .activity
                .as_ref()
                .map_or(0, |activity| activity.at_ms);
            let usage = store
                .find_completable_automation_run(&session.id, done_at)
                .map_err(store_error)?
                .and_then(|run| resolve_usage(&run, done_at, ended_at));
            let (input_tokens, output_tokens) = match usage {
                Some(usage) => (Some(usage.input_tokens), Some(usage.output_tokens)),
                None => (None, None),
            };
            store
                .complete_automation_run_by_session(
                    &session.id,
                    outcome,
                    result.as_deref(),
                    input_tokens,
                    output_tokens,
                    done_at,
                    ended_at,
                )
                .map_err(store_error)?
        }
        None => None,
    };
    let ended = match completed {
        Some(run) => Some(run),
        None if session.execution.state == TerminalState::Exited => store
            .end_automation_run_by_session(
                &session.id,
                run_state::DISPATCH_FAILED,
                None,
                None,
                Some((codes::AUTOMATION_RUN_EXITED, EXITED)),
                ended_at,
            )
            .map_err(store_error)?,
        None => None,
    };
    Ok(ended.map(|run| {
        prune(store, &run.automation_id);
        run.automation_id
    }))
}

fn resolve_run_usage(
    store: &Store,
    agents: &Agents,
    usual_homes: &UsualHomes,
    session: &AgentSession,
    run: &AutomationRunRow,
    done_at: i64,
    ended_at: i64,
) -> Option<RunTokenUsage> {
    let home = agents.run_usage_home(&session.id, &session.kind, usual_homes)?;
    let workspace_path = store
        .get_workspace(&session.workspace_id)
        .ok()
        .flatten()
        .map(|ws| PathBuf::from(ws.path));
    let since_ms = run.reuse_baseline_ms.unwrap_or_else(|| {
        run.started_at
            .map_or(run.created_at, |s| s.min(run.created_at))
    });
    let until_ms = ended_at.max(done_at);
    match read_run_usage(&RunUsageQuery {
        kind: &session.kind,
        home: &home,
        agent_ref: session.agent_ref.as_deref(),
        workspace_path: workspace_path.as_deref(),
        since_ms,
        until_ms,
    }) {
        Ok(usage) => usage,
        Err(error) => {
            tracing::warn!(
                kind = %session.kind,
                session = %session.id,
                "automation run token usage could not be read: {error}"
            );
            None
        }
    }
}

/// Whether the agent reported activity after `recorded_at`, when a reusing run recorded its prompt: that activity shows the
/// prompt reached the agent (AUTO-06).
pub(super) fn reported_since(session: &AgentSession, recorded_at: i64) -> bool {
    session
        .activity
        .as_ref()
        .is_some_and(|activity| activity.at_ms > recorded_at)
}

pub(super) fn settle_forgotten(
    store: &Store,
    session_id: &str,
) -> Result<Option<String>, ErrorBody> {
    let ended = store
        .end_automation_run_by_session(
            session_id,
            run_state::DISPATCH_FAILED,
            None,
            None,
            Some((codes::AUTOMATION_RUN_STRANDED, STRANDED)),
            now_ms(),
        )
        .map_err(store_error)?;
    Ok(ended.map(|run| {
        prune(store, &run.automation_id);
        run.automation_id
    }))
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{AutomationRow, AutomationRunRow, Store, new_id, run_state};
    use massorca_protocol::codes;
    use massorca_protocol::methods::agents::{
        Activity, ActivitySource, ActivityState, AgentSession, Execution, Outcome,
    };
    use massorca_protocol::methods::terminals::TerminalState;

    use super::{reported_since, settle_session_with};

    /// A store with one automation and one run that reuses `session`, its prompt recorded at `prompted_at`; returns the
    /// store and the run.
    fn reused_run(session: &str, prompted_at: i64) -> (Store, String) {
        let store = Store::open_in_memory().expect("in-memory store opens");
        let automation = AutomationRow {
            id: new_id(),
            name: "Morning PRs".to_owned(),
            prompt: "Summarise the open pull requests".to_owned(),
            agent_kind: "claude".to_owned(),
            cadence: "daily".to_owned(),
            time: "09:00".to_owned(),
            enabled: true,
            destination: massorca_core_store::destination::PROJECT_DEFAULT.to_owned(),
            created_at: 1,
            updated_at: 1,
            ..AutomationRow::default()
        };
        store.insert_automation(&automation).unwrap();
        let mut run = AutomationRunRow {
            id: new_id(),
            automation_id: automation.id.clone(),
            trigger: "manual".to_owned(),
            scheduled_for: 1,
            occurrences: 1,
            state: run_state::DISPATCHING.to_owned(),
            created_at: 1,
            ..AutomationRunRow::default()
        };
        store.insert_automation_run(&mut run, None).unwrap();
        assert!(
            store
                .claim_automation_run(&run.id, Some(session), "w1", Some(prompted_at), None)
                .unwrap()
        );
        assert!(
            store
                .mark_automation_run_dispatched(&run.id, session, "w1", prompted_at + 1)
                .unwrap()
        );
        (store, run.id)
    }

    /// A live session whose last activity is a Done reported at `done_at`.
    fn session_done_at(id: &str, done_at: i64) -> AgentSession {
        AgentSession {
            id: id.to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "w1".to_owned(),
            created_at_ms: 1,
            execution: Execution {
                state: TerminalState::Live,
                ..Execution::default()
            },
            activity: Some(Activity {
                state: ActivityState::Done,
                outcome: Some(Outcome::Success),
                source: ActivitySource::Hook,
                at_ms: done_at,
                seen_at_ms: None,
            }),
            result: Some("done".to_owned()),
            ..AgentSession::default()
        }
    }

    #[test]
    fn a_done_from_before_the_prompt_does_not_complete_a_reused_run() {
        let (store, run) = reused_run("s1", 1_000);
        assert_eq!(
            settle_session_with(&store, &session_done_at("s1", 500), |_, _, _| None).unwrap(),
            None
        );
        let stored = store.get_automation_run(&run).unwrap().unwrap();
        assert_eq!(stored.state, run_state::DISPATCHED);
    }

    #[test]
    fn a_done_after_the_prompt_completes_a_reused_run_with_its_result() {
        let (store, run) = reused_run("s1", 1_000);
        assert!(
            settle_session_with(&store, &session_done_at("s1", 1_500), |_, _, _| None)
                .unwrap()
                .is_some()
        );
        let stored = store.get_automation_run(&run).unwrap().unwrap();
        assert_eq!(stored.state, run_state::COMPLETED);
        assert_eq!(stored.result.as_deref(), Some("done"));
    }

    #[test]
    fn an_exit_after_a_stale_done_fails_the_run() {
        let (store, run) = reused_run("s1", 1_000);
        let mut view = session_done_at("s1", 500);
        view.execution.state = TerminalState::Exited;
        assert!(
            settle_session_with(&store, &view, |_, _, _| None)
                .unwrap()
                .is_some()
        );
        let stored = store.get_automation_run(&run).unwrap().unwrap();
        assert_eq!(stored.state, run_state::DISPATCH_FAILED);
        assert_eq!(
            stored.reason_code.as_deref(),
            Some(codes::AUTOMATION_RUN_EXITED)
        );
    }

    #[test]
    fn activity_after_the_recorded_prompt_shows_that_the_prompt_reached_the_agent() {
        assert!(reported_since(&session_done_at("s1", 1_500), 1_000));
        assert!(!reported_since(&session_done_at("s1", 500), 1_000));
        assert!(!reported_since(&AgentSession::default(), 1_000));
    }

    #[test]
    fn an_unverifiable_session_never_completes_its_run() {
        let (store, run) = reused_run("s1", 1_000);
        let mut view = session_done_at("s1", 1_500);
        view.execution.state = TerminalState::Unverifiable;
        assert_eq!(
            settle_session_with(&store, &view, |_, _, _| None).unwrap(),
            None
        );
        let stored = store.get_automation_run(&run).unwrap().unwrap();
        assert_eq!(stored.state, run_state::DISPATCHED);
    }

    #[test]
    fn a_completed_run_persists_and_exposes_resolved_token_usage() {
        let (store, run) = reused_run("s1", 1_000);
        let view = session_done_at("s1", 1_500);
        assert!(
            settle_session_with(&store, &view, |_, _, _| {
                Some(super::RunTokenUsage {
                    input_tokens: 340,
                    output_tokens: 85,
                })
            })
            .unwrap()
            .is_some()
        );
        let stored = store.get_automation_run(&run).unwrap().unwrap();
        assert_eq!(stored.state, run_state::COMPLETED);
        assert_eq!(stored.input_tokens, Some(340));
        assert_eq!(stored.output_tokens, Some(85));

        let exposed = super::super::runs::run_view(&stored);
        assert_eq!(
            exposed.usage.status,
            massorca_protocol::methods::automations::AutomationUsageStatus::Known
        );
        assert_eq!(exposed.usage.reason, None);
        assert_eq!(exposed.usage.input_tokens, Some(340));
        assert_eq!(exposed.usage.output_tokens, Some(85));
    }
}
