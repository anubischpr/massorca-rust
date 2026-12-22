//! Teamwork supervisor daemon (`follow_teamwork`, decision 0259):
//! - Startup reconciliation across `starting`/`running` dispatches (reattach live `terminal-host`
//!   sessions, resume `ServiceStopped`/`HostLost` ONLY when `run.phase == "running"`, settle
//!   exited/lost dispatches honestly without ever resurrecting paused/terminal runs).
//! - Live completion & failure settlement (invoking `integrate::merge_worker_branch` for writing
//!   worktree dispatches and applying the 3-strike circuit breaker on failures).
//! - Post-`merge_conflict` gate resolution handling.
//! - DAG `pending -> ready` promotion and `max_parallel` automatic dispatch.
//! - Milestone `active -> verifying -> completed` checkpointing and `strict` transition gates.
//! - Final `success_auditor` / Run `completed` lifecycle transition.
//! - PTY-activity stall watchdog (`last_output_at_ms` -> `@role:orchestrator` `alert`).
//! - Quota pause (`>= quota_pause_pct`) and hysteresis resume (`< quota_resume_pct`).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_agents::Change;
use massorca_core_store::{
    OrchestrationChange, OrchestrationDispatchRow, OrchestrationGateRow, OrchestrationMessageRow,
    OrchestrationMilestoneRow, OrchestrationRunRow, OrchestrationTaskRow, Store, new_id, now_ms,
};
use massorca_protocol::methods::agents::ActivityState;
use massorca_protocol::methods::events::TOPIC_ORCHESTRATION_CHANGED;
use massorca_protocol::methods::orchestration::{
    self, DispatchParams, DispatchStatus, GateStatus, GateType, MessageKind, MilestoneStatus,
    OrchestrationRole, PauseReason, RunPhase, RunSelector,
};
use massorca_protocol::methods::terminals::{ExitReason, TerminalExit, TerminalState};
use massorca_protocol::methods::usage::{
    AccountUsage, HOST_ACCOUNT, TOPIC_USAGE_CHANGED, UsageState, UsageWindow, WindowKind,
};
use massorca_protocol::{ErrorBody, codes};
use tokio::sync::broadcast::{Receiver, error::RecvError};
use tokio::time::MissedTickBehavior;

use crate::context::AppState;
use crate::event_bus::EventSubscription;
use crate::features::teams::{blocking_state, store_error};
use crate::permission::Principal;
use crate::shutdown::ShutdownSignal;

use super::integrate::MergeResolution;
use super::{
    dispatch, integrate, parse_config, parse_json_vec, preamble, publish_run_changed,
    purge_run_teamwork_wakeups, stop_dispatch_session, wake_orchestrator,
};

const WATCHDOG_INTERVAL: Duration = Duration::from_secs(20);
const AUTO_DISPATCH_FAILURE_BACKOFF_MS: i64 = 3_000;
const CHAT_WORKING_STALL_MULTIPLIER: i64 = 5;
const KEPT_MS: i64 = 30 * 60_000;
const KEPT_LIMITED_MS: i64 = 24 * 60 * 60_000;
const CONFLICT_TASK_PREFIX: &str = "merge_conflict_task:";

static SUPERVISOR_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static STALL_ALERT_COOLDOWN: LazyLock<Mutex<HashMap<String, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static AUTO_DISPATCH_BACKOFF: LazyLock<Mutex<HashMap<String, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn is_clean_exit_success(exit: Option<&TerminalExit>) -> bool {
    exit.is_some_and(|e| e.reason == ExitReason::Exited && e.code == Some(0))
}

fn effective_stall_threshold_ms(
    base_threshold_ms: i64,
    has_terminal: bool,
    has_live_chat: bool,
    activity_state: Option<ActivityState>,
) -> i64 {
    let base = base_threshold_ms.max(1);
    if !has_terminal && has_live_chat && activity_state == Some(ActivityState::Working) {
        base.saturating_mul(CHAT_WORKING_STALL_MULTIPLIER)
    } else {
        base
    }
}

fn lock_std<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_dispatch_merged(summary: Option<&str>) -> bool {
    let Some(s) = summary else {
        return false;
    };
    s.contains("merged:")
        || s.contains("[merged:")
        || s.contains("[conflict-resolved]")
        || s.contains("[conflict-blocked]")
        || s.starts_with("Merged commit ")
        || s.contains("(merged ")
}

fn is_terminal_run_phase(phase: &str) -> bool {
    matches!(phase, "completed" | "failed" | "cancelled")
}

/// Supervises active Teamwork runs until shutdown.
pub(crate) async fn follow_teamwork(
    state: Arc<AppState>,
    mut agent_changes: Receiver<Change>,
    mut events: EventSubscription,
    mut signal: ShutdownSignal,
) {
    let mut swept = false;
    let mut ticks = tokio::time::interval(WATCHDOG_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            biased;
            () = signal.wait() => return,
            _ = ticks.tick() => {
                run_pass(&state, &mut swept, true).await;
            }
            changed = agent_changes.recv() => {
                match changed {
                    Ok(Change::Updated(session)) => {
                        let sid = session.id.clone();
                        if session.execution.state == TerminalState::Exited {
                            let is_dispatch = blocking_state(&state, move |store, _agents| {
                                Ok(store
                                    .orchestration_dispatch_by_session(&sid)
                                    .map_err(store_error)?
                                    .is_some_and(|d| matches!(d.status.as_str(), "starting" | "running")))
                            })
                            .await
                            .unwrap_or(false);
                            if is_dispatch {
                                run_pass(&state, &mut swept, false).await;
                            }
                        } else if let Some(act_ms) = session.activity.as_ref().map(|a| a.at_ms) {
                            let _ = blocking_state(&state, move |store, _agents| {
                                if let Some(d) = store
                                    .orchestration_dispatch_by_session(&sid)
                                    .map_err(store_error)?
                                    && matches!(d.status.as_str(), "starting" | "running")
                                    && act_ms > d.last_activity_at.unwrap_or(d.started_at) + 5_000
                                {
                                    let _ = store.apply_orchestration_change(
                                        &format!("supervisor:act:{}:{act_ms}", d.id),
                                        orchestration::DISPATCH,
                                        "",
                                        OrchestrationChange::UpdateDispatch {
                                            dispatch_id: d.id,
                                            status: None,
                                            session_id: None,
                                            workspace_id: None,
                                            branch: None,
                                            prompt_path: None,
                                            summary: None,
                                            error: None,
                                            last_activity_at: Some(act_ms),
                                            finished_at: None,
                                        },
                                        act_ms,
                                    );
                                }
                                Ok(())
                            })
                            .await;
                        }
                    }
                    Ok(Change::Forgotten(session_id)) => {
                        let sid = session_id;
                        let is_dispatch = blocking_state(&state, move |store, _agents| {
                            Ok(store
                                .orchestration_dispatch_by_session(&sid)
                                .map_err(store_error)?
                                .is_some_and(|d| matches!(d.status.as_str(), "starting" | "running")))
                        })
                        .await
                        .unwrap_or(false);
                        if is_dispatch {
                            run_pass(&state, &mut swept, false).await;
                        }
                    }
                    Ok(Change::Chat(changed)) if !changed.batch.updates.is_empty() => {
                        let sid = changed.session;
                        let act_ms = changed
                            .batch
                            .activity
                            .as_ref()
                            .map(|a| a.at_ms)
                            .unwrap_or_else(now_ms);
                        let _ = blocking_state(&state, move |store, _agents| {
                            if let Some(d) = store
                                .orchestration_dispatch_by_session(&sid)
                                .map_err(store_error)?
                                && matches!(d.status.as_str(), "starting" | "running")
                                && act_ms > d.last_activity_at.unwrap_or(d.started_at) + 5_000
                            {
                                let _ = store.apply_orchestration_change(
                                    &format!("supervisor:chat-act:{}:{act_ms}", d.id),
                                    orchestration::DISPATCH,
                                    "",
                                    OrchestrationChange::UpdateDispatch {
                                        dispatch_id: d.id,
                                        status: None,
                                        session_id: None,
                                        workspace_id: None,
                                        branch: None,
                                        prompt_path: None,
                                        summary: None,
                                        error: None,
                                        last_activity_at: Some(act_ms),
                                        finished_at: None,
                                    },
                                    act_ms,
                                );
                            }
                            Ok(())
                        })
                        .await;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        run_pass(&state, &mut swept, true).await;
                    }
                    Err(RecvError::Closed) => return,
                }
            }
            event = events.next() => {
                match event {
                    Some(ev) if ev.topic == TOPIC_USAGE_CHANGED => {
                        run_usage_pass(&state, &mut swept).await;
                    }
                    Some(ev) if ev.topic == TOPIC_ORCHESTRATION_CHANGED => {
                        run_pass(&state, &mut swept, false).await;
                    }
                    Some(_) => {}
                    None => return,
                }
            }
        }
    }
}

async fn run_pass(state: &Arc<AppState>, swept: &mut bool, run_watchdog: bool) {
    let _guard = SUPERVISOR_GATE.lock().await;
    if !*swept {
        *swept = startup_reconcile(state).await;
    }
    if let Err(err) = reconcile_runs(state).await {
        tracing::warn!(code = %err.code, "teamwork supervisor reconciliation error: {}", err.message);
    }
    if let Err(err) = check_quota_all_runs(state).await {
        tracing::warn!(code = %err.code, "teamwork quota check error: {}", err.message);
    }
    if let Err(err) = advance_all_running_runs(state).await {
        tracing::warn!(code = %err.code, "teamwork DAG/milestone advance error: {}", err.message);
    }
    if run_watchdog && let Err(err) = check_stall_watchdogs(state).await {
        tracing::warn!(code = %err.code, "teamwork stall watchdog error: {}", err.message);
    }
}

async fn run_usage_pass(state: &Arc<AppState>, swept: &mut bool) {
    let _guard = SUPERVISOR_GATE.lock().await;
    if !*swept {
        *swept = startup_reconcile(state).await;
    }
    let resumed_any = match check_quota_all_runs(state).await {
        Ok(resumed) => resumed,
        Err(err) => {
            tracing::warn!(code = %err.code, "teamwork quota check error: {}", err.message);
            false
        }
    };
    if resumed_any {
        if let Err(err) = reconcile_runs(state).await {
            tracing::warn!(code = %err.code, "teamwork supervisor reconciliation error: {}", err.message);
        }
        if let Err(err) = advance_all_running_runs(state).await {
            tracing::warn!(code = %err.code, "teamwork post-quota-resume advance error: {}", err.message);
        }
    }
}

/// Startup reconciliation across all dispatches left in `starting` or `running`.
async fn startup_reconcile(state: &Arc<AppState>) -> bool {
    enum StartupAction {
        Reattached(String),
        Resumed(String),
        ResumeFailed {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
            lost: bool,
            error: String,
        },
        SettleInterruptedNonRunning {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
            error: String,
        },
        SettleSucceeded {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
        },
        SettleFailed {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
            lost: bool,
            error: String,
        },
        SettleTerminalPhase {
            run_id: String,
            dispatch_id: String,
            status: &'static str,
        },
    }

    let plan = blocking_state(state, |store, agents| {
        let runs = store.orchestration_runs().map_err(store_error)?;
        let mut actions = Vec::new();
        for run in runs {
            let live = store
                .orchestration_live_dispatches(&run.id)
                .map_err(store_error)?;
            for dispatch in live {
                let Some(ref sid) = dispatch.session_id else {
                    if is_terminal_run_phase(&run.phase) {
                        actions.push(StartupAction::SettleTerminalPhase {
                            run_id: run.id.clone(),
                            dispatch_id: dispatch.id,
                            status: "lost",
                        });
                    } else if run.phase != RunPhase::Running.as_str() {
                        actions.push(StartupAction::SettleInterruptedNonRunning {
                            run: run.clone(),
                            dispatch,
                            error: format!(
                                "service stopped before agent session was bound while run `{}` was in phase `{}`",
                                run.id, run.phase
                            ),
                        });
                    } else {
                        actions.push(StartupAction::SettleFailed {
                            run: run.clone(),
                            dispatch,
                            lost: true,
                            error: "service restarted before agent session was bound".to_owned(),
                        });
                    }
                    continue;
                };

                match agents.show(sid) {
                    Ok(session) if session.execution.state != TerminalState::Exited => {
                        let now = now_ms();
                        let _ = store.apply_orchestration_change(
                            &format!("supervisor:reattach:{}:{}", dispatch.id, new_id()),
                            orchestration::DISPATCH,
                            "",
                            OrchestrationChange::UpdateDispatch {
                                dispatch_id: dispatch.id.clone(),
                                status: Some(DispatchStatus::Running.as_str().to_owned()),
                                session_id: None,
                                workspace_id: None,
                                branch: None,
                                prompt_path: None,
                                summary: None,
                                error: None,
                                last_activity_at: Some(now),
                                finished_at: None,
                            },
                            now,
                        );
                        actions.push(StartupAction::Reattached(run.id.clone()));
                    }
                    Ok(session) => {
                        let exit = session.execution.exit.as_ref();
                        let interrupted_by_restart = exit.is_some_and(|e| {
                            matches!(e.reason, ExitReason::ServiceStopped | ExitReason::HostLost)
                        });
                        if interrupted_by_restart {
                            if is_terminal_run_phase(&run.phase) {
                                actions.push(StartupAction::SettleTerminalPhase {
                                    run_id: run.id.clone(),
                                    dispatch_id: dispatch.id,
                                    status: "lost",
                                });
                                continue;
                            }
                            if run.phase != RunPhase::Running.as_str() {
                                // Never resurrect dispatches whose run is paused, awaiting_plan_approval, etc.
                                actions.push(StartupAction::SettleInterruptedNonRunning {
                                    run: run.clone(),
                                    dispatch,
                                    error: format!(
                                        "service stopped while run `{}` was in phase `{}`",
                                        run.id, run.phase
                                    ),
                                });
                                continue;
                            }
                            let task_broken = dispatch
                                .task_id
                                .as_deref()
                                .and_then(|tid| store.orchestration_task(tid).ok().flatten())
                                .is_some_and(|t| t.circuit_broken);
                            if task_broken {
                                actions.push(StartupAction::SettleFailed {
                                    run: run.clone(),
                                    dispatch,
                                    lost: false,
                                    error: "task is already circuit-broken".to_owned(),
                                });
                                continue;
                            }
                            match agents.resume_after_restart(sid) {
                                Ok(_) => {
                                    let now = now_ms();
                                    let _ = store.apply_orchestration_change(
                                        &format!("supervisor:resume:{}:{}", dispatch.id, new_id()),
                                        orchestration::DISPATCH,
                                        "",
                                        OrchestrationChange::UpdateDispatch {
                                            dispatch_id: dispatch.id.clone(),
                                            status: Some(
                                                DispatchStatus::Running.as_str().to_owned(),
                                            ),
                                            session_id: None,
                                            workspace_id: None,
                                            branch: None,
                                            prompt_path: None,
                                            summary: None,
                                            error: None,
                                            last_activity_at: Some(now),
                                            finished_at: None,
                                        },
                                        now,
                                    );
                                    actions.push(StartupAction::Resumed(run.id.clone()));
                                }
                                Err(err) => {
                                    let lost = matches!(
                                        err.code,
                                        codes::AGENT_NOT_FOUND | codes::AGENT_RESUME_NOT_FOUND
                                    );
                                    actions.push(StartupAction::ResumeFailed {
                                        run: run.clone(),
                                        dispatch,
                                        lost,
                                        error: err.message,
                                    });
                                }
                            }
                        } else if is_terminal_run_phase(&run.phase) {
                            let status = if is_clean_exit_success(exit) {
                                "completed"
                            } else {
                                "cancelled"
                            };
                            actions.push(StartupAction::SettleTerminalPhase {
                                run_id: run.id.clone(),
                                dispatch_id: dispatch.id,
                                status,
                            });
                        } else if is_clean_exit_success(exit) {
                            actions.push(StartupAction::SettleSucceeded {
                                run: run.clone(),
                                dispatch,
                            });
                        } else {
                            let reason = exit.map_or_else(
                                || "worker session exited without exit record".to_owned(),
                                |e| format_exit_error(e.code, e.signal.as_deref(), e.reason),
                            );
                            actions.push(StartupAction::SettleFailed {
                                run: run.clone(),
                                dispatch,
                                lost: false,
                                error: reason,
                            });
                        }
                    }
                    Err(err) if err.code == codes::AGENT_NOT_FOUND => {
                        if is_terminal_run_phase(&run.phase) {
                            actions.push(StartupAction::SettleTerminalPhase {
                                run_id: run.id.clone(),
                                dispatch_id: dispatch.id,
                                status: "lost",
                            });
                        } else {
                            actions.push(StartupAction::SettleFailed {
                                run: run.clone(),
                                dispatch,
                                lost: true,
                                error: "agent session not found after restart".to_owned(),
                            });
                        }
                    }
                    Err(err) => return Err(ErrorBody::from(err)),
                }
            }
        }
        Ok(actions)
    })
    .await;

    let actions = match plan {
        Ok(actions) => actions,
        Err(err) => {
            tracing::warn!(code = %err.code, "teamwork startup reconciliation failed: {}", err.message);
            return false;
        }
    };

    for action in actions {
        match action {
            StartupAction::Reattached(run_id) | StartupAction::Resumed(run_id) => {
                publish_run_changed(state, &run_id);
            }
            StartupAction::SettleTerminalPhase {
                run_id,
                dispatch_id,
                status,
            } => {
                let status_owned = status.to_owned();
                let run_id_ack = run_id.clone();
                let _ = blocking_state(state, move |store, _agents| {
                    let now = now_ms();
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:term-settle:{dispatch_id}:{}", new_id()),
                        orchestration::DISPATCH,
                        "",
                        OrchestrationChange::UpdateDispatch {
                            dispatch_id: dispatch_id.clone(),
                            status: Some(status_owned),
                            session_id: None,
                            workspace_id: None,
                            branch: None,
                            prompt_path: None,
                            summary: None,
                            error: None,
                            last_activity_at: Some(now),
                            finished_at: Some(now),
                        },
                        now,
                    );
                    let _ = store.orchestration_ack_recipient_messages(&run_id_ack, &dispatch_id);
                    Ok(())
                })
                .await;
                publish_run_changed(state, &run_id);
            }
            StartupAction::SettleInterruptedNonRunning {
                run,
                dispatch,
                error,
            } => {
                let disp_id = dispatch.id.clone();
                let task_id = dispatch.task_id.clone();
                let run_id = run.id.clone();
                let _ = blocking_state(state, move |store, _agents| {
                    let now = now_ms();
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:paused-lost:{disp_id}:{}", new_id()),
                        orchestration::DISPATCH,
                        "",
                        OrchestrationChange::UpdateDispatch {
                            dispatch_id: disp_id,
                            status: Some(DispatchStatus::Lost.as_str().to_owned()),
                            session_id: None,
                            workspace_id: None,
                            branch: None,
                            prompt_path: None,
                            summary: None,
                            error: Some(error),
                            last_activity_at: Some(now),
                            finished_at: Some(now),
                        },
                        now,
                    );
                    if let Some(ref tid) = task_id
                        && let Ok(Some(task)) = store.orchestration_task(tid)
                        && task.status == "dispatched"
                        && !task.circuit_broken
                    {
                        let _ = store.apply_orchestration_change(
                            &format!("supervisor:paused-ready:{tid}:{}", new_id()),
                            orchestration::TASK_UPDATE,
                            "",
                            OrchestrationChange::UpdateTaskStatus {
                                task_id: tid.clone(),
                                status: "ready".to_owned(),
                            },
                            now,
                        );
                    }
                    Ok(())
                })
                .await;
                publish_run_changed(state, &run_id);
            }
            StartupAction::ResumeFailed {
                run,
                dispatch,
                lost,
                error,
            }
            | StartupAction::SettleFailed {
                run,
                dispatch,
                lost,
                error,
            } => {
                let _ = settle_failed_dispatch(state, &run, &dispatch, lost, error).await;
            }
            StartupAction::SettleSucceeded { run, dispatch } => {
                let _ = settle_succeeded_dispatch(state, &run, &dispatch).await;
            }
        }
    }

    true
}

fn format_exit_error(code: Option<i64>, signal: Option<&str>, reason: ExitReason) -> String {
    match (reason, code, signal) {
        (ExitReason::Killed, _, _) => "worker session was killed".to_owned(),
        (_, Some(c), _) => format!("worker exited with non-zero code {c}"),
        (_, None, Some(sig)) => format!("worker exited on signal {sig}"),
        (_, None, None) => "worker exited unexpectedly without status code".to_owned(),
    }
}

/// Reconciles live exited dispatches, unmerged completed writing dispatches, and resolved `merge_conflict` gates.
async fn reconcile_runs(state: &Arc<AppState>) -> Result<(), ErrorBody> {
    reconcile_conflict_task_parents(state).await?;

    enum LiveItem {
        Succeeded {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
        },
        Failed {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
            lost: bool,
            error: String,
        },
        TerminalPhase {
            run_id: String,
            dispatch_id: String,
            status: &'static str,
        },
        NeedsMerge {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
        },
        ConflictGateBlockTask {
            run_id: String,
            task_id: String,
            gate_id: String,
        },
        ConflictGateRetryMerge {
            run: OrchestrationRunRow,
            dispatch: OrchestrationDispatchRow,
        },
    }

    let items = blocking_state(state, |store, agents| {
        let mut out = Vec::new();
        for run in store.orchestration_runs().map_err(store_error)? {
            let live = store
                .orchestration_live_dispatches(&run.id)
                .map_err(store_error)?;
            for dispatch in live {
                let Some(ref sid) = dispatch.session_id else {
                    continue;
                };
                match agents.show(sid) {
                    Ok(session) if session.execution.state != TerminalState::Exited => {}
                    Ok(session) => {
                        let exit = session.execution.exit.as_ref();
                        if is_terminal_run_phase(&run.phase) {
                            let status = if is_clean_exit_success(exit) {
                                "completed"
                            } else {
                                "cancelled"
                            };
                            out.push(LiveItem::TerminalPhase {
                                run_id: run.id.clone(),
                                dispatch_id: dispatch.id,
                                status,
                            });
                        } else if is_clean_exit_success(exit) {
                            out.push(LiveItem::Succeeded {
                                run: run.clone(),
                                dispatch,
                            });
                        } else {
                            let error = exit.map_or_else(
                                || "worker session exited without exit record".to_owned(),
                                |e| format_exit_error(e.code, e.signal.as_deref(), e.reason),
                            );
                            out.push(LiveItem::Failed {
                                run: run.clone(),
                                dispatch,
                                lost: false,
                                error,
                            });
                        }
                    }
                    Err(err) if err.code == codes::AGENT_NOT_FOUND => {
                        if is_terminal_run_phase(&run.phase) {
                            out.push(LiveItem::TerminalPhase {
                                run_id: run.id.clone(),
                                dispatch_id: dispatch.id,
                                status: "lost",
                            });
                        } else {
                            out.push(LiveItem::Failed {
                                run: run.clone(),
                                dispatch,
                                lost: true,
                                error: "worker agent session was forgotten".to_owned(),
                            });
                        }
                    }
                    Err(err) => return Err(ErrorBody::from(err)),
                }
            }

            if run.mode != "teamwork" {
                continue;
            }

            let gates = store
                .orchestration_gates(&run.id, None)
                .map_err(store_error)?;
            let mut conflict_gates_by_task: HashMap<String, OrchestrationGateRow> = HashMap::new();
            for gate in &gates {
                if gate.gate_type == GateType::MergeConflict.as_str()
                    && let Some(ref tid) = gate.task_id
                {
                    conflict_gates_by_task
                        .entry(tid.clone())
                        .and_modify(|existing| {
                            if (gate.created_at, &gate.id) > (existing.created_at, &existing.id) {
                                *existing = gate.clone();
                            }
                        })
                        .or_insert_with(|| gate.clone());
                }
            }

            // Reconcile completed writing dispatches (e.g. settled via `worker_done` RPC) that still have unmerged branches.
            let completed = store
                .orchestration_dispatches(&run.id, None, Some("completed"))
                .map_err(store_error)?;
            for dispatch in completed {
                let role = OrchestrationRole::parse(&dispatch.role);
                if role == OrchestrationRole::Orchestrator
                    || role.is_read_only()
                    || dispatch.branch.is_none()
                    || is_dispatch_merged(dispatch.summary.as_deref())
                    || dispatch
                        .error
                        .as_deref()
                        .is_some_and(|e| e.starts_with(CONFLICT_TASK_PREFIX))
                {
                    continue;
                }
                let ws_still_exists = dispatch
                    .workspace_id
                    .as_deref()
                    .and_then(|ws| store.get_workspace(ws).ok().flatten())
                    .is_some();
                if !ws_still_exists {
                    continue;
                }
                let has_conflict_gate = dispatch
                    .task_id
                    .as_deref()
                    .is_some_and(|tid| conflict_gates_by_task.contains_key(tid));
                if !has_conflict_gate {
                    out.push(LiveItem::NeedsMerge {
                        run: run.clone(),
                        dispatch,
                    });
                }
            }

            // Reconcile resolved/rejected latest `merge_conflict` gate per task.
            for (tid, gate) in conflict_gates_by_task {
                if matches!(gate.status.as_str(), "pending" | "cancelled") {
                    continue;
                }
                let Some(task) = store.orchestration_task(&tid).map_err(store_error)? else {
                    continue;
                };
                if matches!(task.status.as_str(), "completed" | "blocked") {
                    continue;
                }
                let is_skip = gate.decision.as_deref().is_some_and(|d| {
                    let trimmed = d.trim();
                    trimmed.eq_ignore_ascii_case("skip")
                        || trimmed
                            .get(..5)
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("skip:"))
                });
                if gate.status == GateStatus::Rejected.as_str() || is_skip {
                    out.push(LiveItem::ConflictGateBlockTask {
                        run_id: run.id.clone(),
                        task_id: tid,
                        gate_id: gate.id,
                    });
                } else if matches!(gate.status.as_str(), "approved" | "resolved") {
                    let latest_branch_dispatch = store
                        .orchestration_dispatches(&run.id, Some(&tid), None)
                        .map_err(store_error)?
                        .into_iter()
                        .rev()
                        .find(|d| d.branch.is_some());
                    if let Some(dispatch) = latest_branch_dispatch
                        && dispatch.status == "completed"
                        && !is_dispatch_merged(dispatch.summary.as_deref())
                        && !dispatch
                            .error
                            .as_deref()
                            .is_some_and(|e| e.starts_with(CONFLICT_TASK_PREFIX))
                    {
                        out.push(LiveItem::ConflictGateRetryMerge {
                            run: run.clone(),
                            dispatch,
                        });
                    }
                }
            }
        }
        Ok(out)
    })
    .await?;

    for item in items {
        match item {
            LiveItem::TerminalPhase {
                run_id,
                dispatch_id,
                status,
            } => {
                let status_owned = status.to_owned();
                let run_id_ack = run_id.clone();
                let _ = blocking_state(state, move |store, _agents| {
                    let now = now_ms();
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:term-exit:{dispatch_id}:{}", new_id()),
                        orchestration::DISPATCH,
                        "",
                        OrchestrationChange::UpdateDispatch {
                            dispatch_id: dispatch_id.clone(),
                            status: Some(status_owned),
                            session_id: None,
                            workspace_id: None,
                            branch: None,
                            prompt_path: None,
                            summary: None,
                            error: None,
                            last_activity_at: Some(now),
                            finished_at: Some(now),
                        },
                        now,
                    );
                    let _ = store.orchestration_ack_recipient_messages(&run_id_ack, &dispatch_id);
                    Ok(())
                })
                .await;
                publish_run_changed(state, &run_id);
            }
            LiveItem::Succeeded { run, dispatch } => {
                settle_succeeded_dispatch(state, &run, &dispatch).await?;
            }
            LiveItem::Failed {
                run,
                dispatch,
                lost,
                error,
            } => {
                settle_failed_dispatch(state, &run, &dispatch, lost, error).await?;
            }
            LiveItem::NeedsMerge { run, dispatch } => {
                integrate_dispatch_branch(state, &run, &dispatch).await?;
            }
            LiveItem::ConflictGateBlockTask {
                run_id,
                task_id,
                gate_id,
            } => {
                blocking_state(state, move |store, _agents| {
                    let now = now_ms();
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:conflict-block:{gate_id}:{}", new_id()),
                        orchestration::TASK_UPDATE,
                        "",
                        OrchestrationChange::UpdateTask {
                            task_id,
                            status: Some("blocked".to_owned()),
                            attempt_count: None,
                            circuit_broken: None,
                            priority: None,
                        },
                        now,
                    );
                    Ok(())
                })
                .await?;
                publish_run_changed(state, &run_id);
            }
            LiveItem::ConflictGateRetryMerge { run, dispatch } => {
                integrate_dispatch_branch(state, &run, &dispatch).await?;
            }
        }
    }

    Ok(())
}

async fn reconcile_conflict_task_parents(state: &Arc<AppState>) -> Result<(), ErrorBody> {
    let changed_runs = blocking_state(state, move |store, _agents| {
        let mut changed_runs = Vec::new();
        let now = now_ms();
        for run in store
            .orchestration_runs_by_mode_and_phase("teamwork", None)
            .map_err(store_error)?
        {
            let dispatches = store
                .orchestration_dispatches(&run.id, None, None)
                .map_err(store_error)?;
            for disp in dispatches {
                let Some(ref err) = disp.error else {
                    continue;
                };
                let Some(conflict_tid) = err.strip_prefix(CONFLICT_TASK_PREFIX).map(str::trim)
                else {
                    continue;
                };
                if conflict_tid.is_empty() {
                    continue;
                }
                let conflict_task = store
                    .orchestration_task(conflict_tid)
                    .map_err(store_error)?;
                let resolved_tag = match conflict_task.as_ref().map(|t| t.status.as_str()) {
                    Some("completed") => {
                        if let Some(ref orig_tid) = disp.task_id
                            && let Some(orig) =
                                store.orchestration_task(orig_tid).map_err(store_error)?
                            && orig.status != "completed"
                        {
                            let _ = store.apply_orchestration_change(
                                &format!("supervisor:conflict-parent:{orig_tid}:{}", new_id()),
                                orchestration::TASK_UPDATE,
                                "",
                                OrchestrationChange::UpdateTaskStatus {
                                    task_id: orig_tid.clone(),
                                    status: "completed".to_owned(),
                                },
                                now,
                            );
                        }
                        Some("[conflict-resolved]")
                    }
                    Some("blocked") => {
                        if let Some(ref orig_tid) = disp.task_id
                            && let Some(orig) =
                                store.orchestration_task(orig_tid).map_err(store_error)?
                            && orig.status != "blocked"
                        {
                            let _ = store.apply_orchestration_change(
                                &format!("supervisor:conflict-parent:{orig_tid}:{}", new_id()),
                                orchestration::TASK_UPDATE,
                                "",
                                OrchestrationChange::UpdateTaskStatus {
                                    task_id: orig_tid.clone(),
                                    status: "blocked".to_owned(),
                                },
                                now,
                            );
                        }
                        Some("[conflict-blocked]")
                    }
                    None => Some("[conflict-resolved]"),
                    Some(_) => None,
                };
                if let Some(tag) = resolved_tag {
                    let next_summary = match disp.summary.as_deref().map(str::trim) {
                        Some(prev) if !prev.is_empty() && !prev.contains(tag) => {
                            format!("{prev} {tag}")
                        }
                        Some(prev) if !prev.is_empty() => prev.to_owned(),
                        _ => tag.to_owned(),
                    };
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:conflict-disp:{}:{}", disp.id, new_id()),
                        orchestration::DISPATCH,
                        "",
                        OrchestrationChange::UpdateDispatch {
                            dispatch_id: disp.id.clone(),
                            status: None,
                            session_id: None,
                            workspace_id: None,
                            branch: None,
                            prompt_path: None,
                            summary: Some(next_summary),
                            error: Some(String::new()),
                            last_activity_at: Some(now),
                            finished_at: None,
                        },
                        now,
                    );
                    if !changed_runs.contains(&run.id) {
                        changed_runs.push(run.id.clone());
                    }
                }
            }
        }
        Ok(changed_runs)
    })
    .await?;

    for run_id in changed_runs {
        publish_run_changed(state, &run_id);
    }
    Ok(())
}

/// Settles a dispatch that exited cleanly with exit code 0 (and wasn't already settled by `worker_done`).
async fn settle_succeeded_dispatch(
    state: &Arc<AppState>,
    run: &OrchestrationRunRow,
    dispatch: &OrchestrationDispatchRow,
) -> Result<(), ErrorBody> {
    let role = OrchestrationRole::parse(&dispatch.role);
    if role == OrchestrationRole::Orchestrator {
        let disp_id = dispatch.id.clone();
        blocking_state(state, move |store, _agents| {
            let now = now_ms();
            let _ = store.apply_orchestration_change(
                &format!("supervisor:orch-done:{disp_id}:{}", new_id()),
                orchestration::DISPATCH,
                "",
                OrchestrationChange::UpdateDispatch {
                    dispatch_id: disp_id,
                    status: Some(DispatchStatus::Completed.as_str().to_owned()),
                    session_id: None,
                    workspace_id: None,
                    branch: None,
                    prompt_path: None,
                    summary: Some("orchestrator exited cleanly".to_owned()),
                    error: None,
                    last_activity_at: Some(now),
                    finished_at: Some(now),
                },
                now,
            );
            Ok(())
        })
        .await?;
        publish_run_changed(state, &run.id);
        return Ok(());
    }

    if !role.is_read_only() && dispatch.branch.is_some() {
        return integrate_dispatch_branch(state, run, dispatch).await;
    }

    // Read-only role or non-branch workspace: settle via WorkerDone cleanly.
    let disp_id = dispatch.id.clone();
    let run_id = run.id.clone();
    let task_id = dispatch.task_id.clone();
    let role_str = dispatch.role.clone();
    let settled = blocking_state(state, move |store, _agents| {
        let now = now_ms();
        let msg = OrchestrationMessageRow {
            id: new_id(),
            run_id: run_id.clone(),
            seq: 0,
            sender_dispatch_id: Some(disp_id.clone()),
            sender_role: role_str,
            recipient: "orchestrator".to_owned(),
            kind: MessageKind::WorkerDone.as_str().to_owned(),
            task_id,
            dispatch_id: Some(disp_id.clone()),
            reply_to_id: None,
            body: format!("dispatch `{disp_id}` completed (exit code 0)"),
            delivered_at: Some(now),
            read_at: None,
            created_at: now,
        };
        let _ = store.apply_orchestration_change(
            &format!("supervisor:wd-ok:{disp_id}:{}", new_id()),
            orchestration::WORKER_DONE,
            "",
            OrchestrationChange::WorkerDone {
                dispatch_id: disp_id.clone(),
                expected_session_id: None,
                success: true,
                summary: Some("exited with code 0".to_owned()),
                error: None,
                escalation_gate: None,
                message: Some(msg),
            },
            now,
        );
        let _ = store.orchestration_ack_recipient_messages(&run_id, &disp_id);
        Ok(())
    })
    .await;
    settled?;
    if dispatch.role != "orchestrator"
        && let Some(ref sid) = dispatch.session_id
    {
        stop_dispatch_session(state, sid.clone(), None).await;
    }
    publish_run_changed(state, &run.id);
    let _ = wake_orchestrator(
        state,
        &run.id,
        &format!(
            "[Teamwork worker_done (completed) for run {}]: dispatch `{}` exited cleanly",
            run.id, dispatch.id
        ),
        &format!("sup-wd-ok:{}", dispatch.id),
    )
    .await;
    Ok(())
}

/// Integrates a writing worker's branch via `integrate::merge_worker_branch` and settles dispatch/task status.
async fn integrate_dispatch_branch(
    state: &Arc<AppState>,
    run: &OrchestrationRunRow,
    dispatch: &OrchestrationDispatchRow,
) -> Result<(), ErrorBody> {
    let resolution = integrate::merge_worker_branch(state, &run.id, &dispatch.id).await?;
    let disp_id = dispatch.id.clone();
    let run_id = run.id.clone();
    let task_id = dispatch.task_id.clone();
    let role_str = dispatch.role.clone();

    match resolution {
        MergeResolution::NotApplicable | MergeResolution::Merged { .. } => {
            let summary = match &resolution {
                MergeResolution::Merged { commit } => Some(format!("merged:{commit}")),
                _ => Some("[merged:none]".to_owned()),
            };
            let profile_dir = state.profile.dir().to_path_buf();
            blocking_state(state, move |store, _agents| {
                let now = now_ms();
                let current = store
                    .orchestration_dispatch(&disp_id)
                    .map_err(store_error)?;
                let still_live = current
                    .as_ref()
                    .is_some_and(|d| matches!(d.status.as_str(), "starting" | "running"));
                if still_live {
                    let msg = OrchestrationMessageRow {
                        id: new_id(),
                        run_id: run_id.clone(),
                        seq: 0,
                        sender_dispatch_id: Some(disp_id.clone()),
                        sender_role: role_str,
                        recipient: "orchestrator".to_owned(),
                        kind: MessageKind::WorkerDone.as_str().to_owned(),
                        task_id: task_id.clone(),
                        dispatch_id: Some(disp_id.clone()),
                        reply_to_id: None,
                        body: summary.clone().unwrap_or_else(|| "merged".to_owned()),
                        delivered_at: Some(now),
                        read_at: None,
                        created_at: now,
                    };
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:wd-merged:{disp_id}:{}", new_id()),
                        orchestration::WORKER_DONE,
                        "",
                        OrchestrationChange::WorkerDone {
                            dispatch_id: disp_id.clone(),
                            expected_session_id: None,
                            success: true,
                            summary,
                            error: None,
                            escalation_gate: None,
                            message: Some(msg),
                        },
                        now,
                    );
                } else {
                    let already_tagged = current
                        .as_ref()
                        .is_some_and(|d| is_dispatch_merged(d.summary.as_deref()));
                    if !already_tagged {
                        let _ = store.apply_orchestration_change(
                            &format!("supervisor:disp-merged-tag:{disp_id}:{}", new_id()),
                            orchestration::DISPATCH,
                            "",
                            OrchestrationChange::UpdateDispatch {
                                dispatch_id: disp_id.clone(),
                                status: None,
                                session_id: None,
                                workspace_id: None,
                                branch: None,
                                prompt_path: None,
                                summary,
                                error: None,
                                last_activity_at: Some(now),
                                finished_at: None,
                            },
                            now,
                        );
                    }
                    if let Some(ref tid) = task_id {
                        let _ = store.apply_orchestration_change(
                            &format!("supervisor:task-merged:{tid}:{}", new_id()),
                            orchestration::TASK_UPDATE,
                            "",
                            OrchestrationChange::UpdateTaskStatus {
                                task_id: tid.clone(),
                                status: "completed".to_owned(),
                            },
                            now,
                        );
                    }
                }
                let _ = store.orchestration_ack_recipient_messages(&run_id, &disp_id);
                if let Some(ref tid) = task_id {
                    preamble::clear_task_retry_context(&profile_dir, &run_id, tid);
                }
                Ok(())
            })
            .await?;
            publish_run_changed(state, &run.id);
            let wake_detail = match &resolution {
                MergeResolution::Merged { commit } => {
                    let short = &commit[..commit.len().min(12)];
                    match dispatch
                        .summary
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(prev) => format!("{prev} (merged:{short})"),
                        None => format!("dispatch `{}` merged:{short}", dispatch.id),
                    }
                }
                _ => dispatch
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("dispatch `{}` completed", dispatch.id)),
            };
            let _ = wake_orchestrator(
                state,
                &run.id,
                &format!(
                    "[Teamwork worker_done (completed) for run {}]: {wake_detail}",
                    run.id
                ),
                &format!("sup-wd-merged:{}", dispatch.id),
            )
            .await;
        }
        MergeResolution::ConflictGateOpened { gate_id, paths } => {
            let gate_id_wake = gate_id.clone();
            let paths_wake = paths.join(", ");
            blocking_state(state, move |store, _agents| {
                let now = now_ms();
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:disp-conflict-gate:{disp_id}:{}", new_id()),
                    orchestration::DISPATCH,
                    "",
                    OrchestrationChange::UpdateDispatch {
                        dispatch_id: disp_id,
                        status: Some(DispatchStatus::Completed.as_str().to_owned()),
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        prompt_path: None,
                        summary: Some(format!(
                            "merge conflict gate `{gate_id}` opened on: {}",
                            paths.join(", ")
                        )),
                        error: None,
                        last_activity_at: Some(now),
                        finished_at: Some(now),
                    },
                    now,
                );
                if let Some(ref tid) = task_id
                    && let Ok(Some(task)) = store.orchestration_task(tid)
                    && task.status == "completed"
                {
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:task-wait-conflict:{tid}:{}", new_id()),
                        orchestration::TASK_UPDATE,
                        "",
                        OrchestrationChange::UpdateTaskStatus {
                            task_id: tid.clone(),
                            status: "dispatched".to_owned(),
                        },
                        now,
                    );
                }
                Ok(())
            })
            .await?;
            publish_run_changed(state, &run.id);
            let _ = wake_orchestrator(
                state,
                &run.id,
                &format!(
                    "[Teamwork merge_conflict gate {gate_id_wake} for run {}]: dispatch `{}` has merge conflicts on: {paths_wake}",
                    run.id, dispatch.id
                ),
                &format!("sup-conflict-gate:{gate_id_wake}"),
            )
            .await;
        }
        MergeResolution::ConflictWorkerSpawned {
            task_id: conflict_tid,
            paths,
        } => {
            let conflict_tid_wake = conflict_tid.clone();
            let paths_wake = paths.join(", ");
            blocking_state(state, move |store, _agents| {
                let now = now_ms();
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:disp-conflict-worker:{disp_id}:{}", new_id()),
                    orchestration::DISPATCH,
                    "",
                    OrchestrationChange::UpdateDispatch {
                        dispatch_id: disp_id,
                        status: Some(DispatchStatus::Completed.as_str().to_owned()),
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        prompt_path: None,
                        summary: Some(format!(
                            "merge conflict worker `{conflict_tid}` spawned on: {}",
                            paths.join(", ")
                        )),
                        error: Some(format!("{CONFLICT_TASK_PREFIX}{conflict_tid}")),
                        last_activity_at: Some(now),
                        finished_at: Some(now),
                    },
                    now,
                );
                if let Some(ref tid) = task_id
                    && let Ok(Some(task)) = store.orchestration_task(tid)
                    && task.status == "completed"
                {
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:task-wait-cw:{tid}:{}", new_id()),
                        orchestration::TASK_UPDATE,
                        "",
                        OrchestrationChange::UpdateTaskStatus {
                            task_id: tid.clone(),
                            status: "dispatched".to_owned(),
                        },
                        now,
                    );
                }
                Ok(())
            })
            .await?;
            publish_run_changed(state, &run.id);
            let _ = wake_orchestrator(
                state,
                &run.id,
                &format!(
                    "[Teamwork merge_conflict worker {conflict_tid_wake} for run {}]: spawned conflict resolution for dispatch `{}` on: {paths_wake}",
                    run.id, dispatch.id
                ),
                &format!("sup-conflict-worker:{conflict_tid_wake}"),
            )
            .await;
        }
        MergeResolution::VerificationFailed { error } => {
            settle_failed_dispatch(state, run, dispatch, false, error).await?;
        }
    }

    Ok(())
}

/// Settles a failed or lost dispatch and applies the 3-strike circuit breaker atomically.
async fn settle_failed_dispatch(
    state: &Arc<AppState>,
    run: &OrchestrationRunRow,
    dispatch: &OrchestrationDispatchRow,
    lost: bool,
    error: String,
) -> Result<(), ErrorBody> {
    let disp_id = dispatch.id.clone();
    let run_id = run.id.clone();
    let task_id = dispatch.task_id.clone();
    let role_str = dispatch.role.clone();
    let err_for_wake = error.clone();
    let profile_dir = state.profile.dir().to_path_buf();

    let (tripped, attempt_count) = blocking_state(state, move |store, _agents| {
        let now = now_ms();
        let current = store
            .orchestration_dispatch(&disp_id)
            .map_err(store_error)?;
        let still_live = current
            .as_ref()
            .is_some_and(|d| matches!(d.status.as_str(), "starting" | "running"));

        let gate_id = new_id();
        let escalation_gate = OrchestrationGateRow {
            id: gate_id.clone(),
            run_id: run_id.clone(),
            milestone_id: None,
            task_id: task_id.clone(),
            gate_type: GateType::Escalation.as_str().to_owned(),
            title: String::new(),
            body: error.clone(),
            options_json: serde_json::to_string(&["retry", "skip", "abort"])
                .unwrap_or_else(|_| "[]".to_owned()),
            status: GateStatus::Pending.as_str().to_owned(),
            decision: None,
            resolved_by: None,
            created_at: now,
            resolved_at: None,
        };
        let message = OrchestrationMessageRow {
            id: new_id(),
            run_id: run_id.clone(),
            seq: 0,
            sender_dispatch_id: Some(disp_id.clone()),
            sender_role: role_str,
            recipient: "orchestrator".to_owned(),
            kind: MessageKind::WorkerDone.as_str().to_owned(),
            task_id: task_id.clone(),
            dispatch_id: Some(disp_id.clone()),
            reply_to_id: None,
            body: error.clone(),
            delivered_at: Some(now),
            read_at: None,
            created_at: now,
        };

        if still_live {
            let outcome = store
                .apply_orchestration_change(
                    &format!("supervisor:wd-fail:{disp_id}:{}", new_id()),
                    orchestration::WORKER_DONE,
                    "",
                    OrchestrationChange::WorkerDone {
                        dispatch_id: disp_id.clone(),
                        expected_session_id: None,
                        success: false,
                        summary: None,
                        error: Some(error.clone()),
                        escalation_gate: Some(escalation_gate),
                        message: Some(message),
                    },
                    now,
                )
                .map_err(store_error)?;
            if lost {
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:mark-lost:{disp_id}:{}", new_id()),
                    orchestration::DISPATCH,
                    "",
                    OrchestrationChange::UpdateDispatch {
                        dispatch_id: disp_id.clone(),
                        status: Some(DispatchStatus::Lost.as_str().to_owned()),
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        prompt_path: None,
                        summary: None,
                        error: Some(error),
                        last_activity_at: Some(now),
                        finished_at: Some(now),
                    },
                    now,
                );
            }
            let _ = store.orchestration_ack_recipient_messages(&run_id, &disp_id);
            if let Some(ref tid) = task_id {
                preamble::record_task_retry_context(&profile_dir, store, &run_id, tid);
            }
            if let massorca_core_store::OrchestrationOutcome::Applied(receipt) = outcome {
                let detail: serde_json::Value =
                    serde_json::from_str(&receipt.detail).unwrap_or(serde_json::Value::Null);
                let tripped = detail["gate_id"].as_str().is_some();
                let attempts = detail["attempt_count"].as_i64();
                return Ok((tripped, attempts));
            }
            return Ok((false, None));
        }

        // Dispatch was already settled (e.g., `VerificationFailed` after `worker_done`):
        // update dispatch error and apply 3-strike circuit breaker directly on the task.
        let target_status = if lost {
            DispatchStatus::Lost.as_str()
        } else {
            DispatchStatus::Failed.as_str()
        };
        let _ = store.apply_orchestration_change(
            &format!("supervisor:post-fail-disp:{disp_id}:{}", new_id()),
            orchestration::DISPATCH,
            "",
            OrchestrationChange::UpdateDispatch {
                dispatch_id: disp_id.clone(),
                status: Some(target_status.to_owned()),
                session_id: None,
                workspace_id: None,
                branch: None,
                prompt_path: None,
                summary: None,
                error: Some(error.clone()),
                last_activity_at: Some(now),
                finished_at: Some(now),
            },
            now,
        );
        let mut tripped = false;
        let mut next_attempt = None;
        if let Some(ref tid) = task_id
            && let Some(task) = store.orchestration_task(tid).map_err(store_error)?
        {
            let attempt = task.attempt_count + 1;
            next_attempt = Some(attempt);
            tripped = attempt >= task.max_attempts.max(1);
            let next_status = if tripped { "blocked" } else { "ready" };
            let _ = store.apply_orchestration_change(
                &format!("supervisor:post-fail-task:{tid}:{}", new_id()),
                orchestration::TASK_UPDATE,
                "",
                OrchestrationChange::UpdateTask {
                    task_id: tid.clone(),
                    status: Some(next_status.to_owned()),
                    attempt_count: Some(attempt),
                    circuit_broken: Some(tripped),
                    priority: None,
                },
                now,
            );
            if tripped {
                let mut gate = escalation_gate;
                gate.title = format!("Task failed {attempt} consecutive attempts");
                let run_row = store.orchestration_run(&run_id).map_err(store_error)?;
                let tasks = store
                    .orchestration_tasks(&run_id, None)
                    .map_err(store_error)?;
                let live = store
                    .orchestration_live_dispatches(&run_id)
                    .map_err(store_error)?;
                let has_other_ready = tasks.iter().any(|t| {
                    t.id != *tid
                        && !t.circuit_broken
                        && matches!(t.status.as_str(), "ready" | "dispatched")
                });
                let has_other_live = live
                    .iter()
                    .any(|d| d.id != disp_id && d.role != "orchestrator");
                let should_pause = run_row.as_ref().is_some_and(|r| {
                    r.phase == "running"
                        && (r.integrity_mode == "strict" || (!has_other_ready && !has_other_live))
                });
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:post-fail-gate:{gate_id}:{}", new_id()),
                    orchestration::GATE_CREATE,
                    "",
                    OrchestrationChange::CreateGate {
                        gate,
                        pause_run: false,
                    },
                    now,
                );
                if should_pause {
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:post-fail-pause:{run_id}:{}", new_id()),
                        orchestration::RUN_PHASE,
                        "",
                        OrchestrationChange::UpdateRunPhase {
                            run_id: run_id.clone(),
                            phase: RunPhase::Paused.as_str().to_owned(),
                            pause_reason: Some(PauseReason::CircuitBreaker.as_str().to_owned()),
                            clear_pause_reason: false,
                            integration_branch: None,
                            integration_workspace_id: None,
                        },
                        now,
                    );
                }
            }
            let _ = store.apply_orchestration_change(
                &format!("supervisor:post-fail-msg:{disp_id}:{}", new_id()),
                orchestration::MESSAGE_SEND,
                "",
                OrchestrationChange::SendMessage(message),
                now,
            );
            preamble::record_task_retry_context(&profile_dir, store, &run_id, tid);
        }
        let _ = store.orchestration_ack_recipient_messages(&run_id, &disp_id);
        Ok((tripped, next_attempt))
    })
    .await?;

    if dispatch.role != "orchestrator"
        && let Some(ref sid) = dispatch.session_id
    {
        stop_dispatch_session(state, sid.clone(), None).await;
    }
    publish_run_changed(state, &run.id);
    let attempt_suffix = attempt_count.map_or_else(String::new, |n| format!(" (attempt {n})"));
    let escalation_note = if tripped { " [CIRCUIT BREAKER]" } else { "" };
    let wake_text = format!(
        "[Teamwork worker_done (failed{attempt_suffix}){escalation_note} for run {}]: {err_for_wake}",
        run.id
    );
    let _ = wake_orchestrator(
        state,
        &run.id,
        &wake_text,
        &format!("sup-wd-fail:{}:{}", dispatch.id, now_ms()),
    )
    .await;
    Ok(())
}

/// Evaluates quota pause & hysteresis resume across all active/quota-paused Teamwork runs.
/// Returns `true` if at least one run was resumed from quota pause.
async fn check_quota_all_runs(state: &Arc<AppState>) -> Result<bool, ErrorBody> {
    let now = now_ms();
    let snapshots = state.usage.cached_snapshots(now);
    let transitions = blocking_state(state, move |store, agents| {
        let mut changed = Vec::new();
        let mut resumed_any = false;
        let runs = store
            .orchestration_runs_by_mode_and_phase("teamwork", None)
            .map_err(store_error)?;
        for run in runs {
            let is_running = run.phase == RunPhase::Running.as_str();
            let is_quota_paused = run.phase == RunPhase::Paused.as_str()
                && run.pause_reason.as_deref() == Some(PauseReason::Quota.as_str());
            if !is_running && !is_quota_paused {
                continue;
            }
            let Ok(candidates) = agents.routable_kinds(run.project_id.as_deref()) else {
                continue;
            };
            if candidates.is_empty() {
                continue;
            }
            let config = parse_config(&run.config_json).unwrap_or_default();
            let pcts: Vec<Option<f64>> = candidates
                .iter()
                .map(|c| known_utilization_pct(&snapshots, &c.kind, c.account.as_deref(), now))
                .collect();

            if is_running {
                // Only pause when ALL eligible startable kinds have fresh/known readings >= quota_pause_pct.
                let all_exhausted = pcts
                    .iter()
                    .all(|pct| pct.is_some_and(|v| v >= config.quota_pause_pct));
                if all_exhausted {
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:quota-pause:{}:{}", run.id, new_id()),
                        orchestration::RUN_PHASE,
                        "",
                        OrchestrationChange::UpdateRunPhase {
                            run_id: run.id.clone(),
                            phase: RunPhase::Paused.as_str().to_owned(),
                            pause_reason: Some(PauseReason::Quota.as_str().to_owned()),
                            clear_pause_reason: false,
                            integration_branch: None,
                            integration_workspace_id: None,
                        },
                        now,
                    );
                    changed.push((run.id, true));
                }
            } else if is_quota_paused {
                let any_recovered = pcts
                    .iter()
                    .any(|pct| pct.is_some_and(|v| v < config.quota_resume_pct));
                if any_recovered {
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:quota-resume:{}:{}", run.id, new_id()),
                        orchestration::RUN_PHASE,
                        "",
                        OrchestrationChange::UpdateRunPhase {
                            run_id: run.id.clone(),
                            phase: RunPhase::Running.as_str().to_owned(),
                            pause_reason: None,
                            clear_pause_reason: true,
                            integration_branch: None,
                            integration_workspace_id: None,
                        },
                        now,
                    );
                    changed.push((run.id, false));
                    resumed_any = true;
                }
            }
        }
        Ok((changed, resumed_any))
    })
    .await?;

    let (changed, resumed_any) = transitions;
    for (run_id, paused) in changed {
        if paused {
            let _ = purge_run_teamwork_wakeups(state, &run_id).await;
        }
        publish_run_changed(state, &run_id);
    }
    Ok(resumed_any)
}

fn known_utilization_pct(
    snapshots: &[AccountUsage],
    kind: &str,
    account: Option<&str>,
    now_ms: i64,
) -> Option<f64> {
    let target = account.unwrap_or(HOST_ACCOUNT);
    let usage = snapshots
        .iter()
        .find(|u| u.kind == kind && u.account == target)?;
    match usage.state {
        UsageState::Ok => {
            if is_stale(usage, now_ms) {
                return None;
            }
            extract_window_pct(&usage.windows)
        }
        UsageState::Error | UsageState::Refreshing => {
            let recent = usage
                .windows_read_at_ms
                .is_some_and(|read| now_ms - read <= kept_limit_ms(usage));
            if recent {
                extract_window_pct(&usage.windows)
            } else {
                None
            }
        }
        UsageState::Pending
        | UsageState::NoData
        | UsageState::SignedOut
        | UsageState::UpdateRequired
        | UsageState::KeyRefused
        | UsageState::Unknown => None,
    }
}

fn kept_limit_ms(usage: &AccountUsage) -> i64 {
    if usage.windows.iter().any(|w| w.limited) {
        KEPT_LIMITED_MS
    } else {
        KEPT_MS
    }
}

fn is_stale(usage: &AccountUsage, now_ms: i64) -> bool {
    let Some(read_at) = usage.windows_read_at_ms.or(usage.fetched_at_ms) else {
        return true;
    };
    now_ms - read_at > kept_limit_ms(usage)
}

fn extract_window_pct(windows: &[UsageWindow]) -> Option<f64> {
    let short_or_weekly = windows
        .iter()
        .filter_map(|w| match w.window {
            WindowKind::Session | WindowKind::Weekly => window_pct(w),
            WindowKind::Monthly | WindowKind::Unknown => None,
        })
        .max_by(f64::total_cmp);
    if short_or_weekly.is_some() {
        return short_or_weekly;
    }
    windows
        .iter()
        .filter_map(|w| {
            (w.window == WindowKind::Monthly)
                .then(|| window_pct(w))
                .flatten()
        })
        .max_by(f64::total_cmp)
}

fn window_pct(window: &UsageWindow) -> Option<f64> {
    let finite = window
        .used_percent
        .filter(|pct| pct.is_finite())
        .map(|pct| pct.max(0.0));
    if window.limited {
        Some(finite.unwrap_or(100.0).max(100.0))
    } else {
        finite
    }
}

fn should_emit_missing_auditor_alert(
    store: &Store,
    run_id: &str,
    marker: &str,
    now: i64,
    cooldown_ms: i64,
) -> Result<bool, ErrorBody> {
    let msgs = store
        .orchestration_messages(run_id, Some("orchestrator"), None, false, None)
        .map_err(store_error)?;
    let recent = msgs
        .iter()
        .rev()
        .find(|m| m.kind == MessageKind::Alert.as_str() && m.body.contains(marker));
    Ok(!recent.is_some_and(|m| now.saturating_sub(m.created_at) < cooldown_ms))
}

/// Promotes DAG tasks, advances milestones + checkpoints, completes finished runs, and dispatches ready tasks.
async fn advance_all_running_runs(state: &Arc<AppState>) -> Result<(), ErrorBody> {
    let run_ids = blocking_state(state, |store, _agents| {
        let runs = store
            .orchestration_runs_by_mode_and_phase("teamwork", Some("running"))
            .map_err(store_error)?;
        Ok(runs.into_iter().map(|r| r.id).collect::<Vec<_>>())
    })
    .await?;

    for run_id in run_ids {
        advance_single_run(state, &run_id).await?;
    }
    Ok(())
}

async fn advance_single_run(state: &Arc<AppState>, run_id: &str) -> Result<(), ErrorBody> {
    let rid = run_id.to_owned();
    let prep = blocking_state(state, move |store, _agents| {
        let Some(run) = store.orchestration_run(&rid).map_err(store_error)? else {
            return Ok(None);
        };
        if run.mode != "teamwork" || run.phase != RunPhase::Running.as_str() {
            return Ok(None);
        }
        let tasks = store.orchestration_tasks(&rid, None).map_err(store_error)?;
        let mut milestones = store
            .orchestration_milestones(&rid, None)
            .map_err(store_error)?;

        let mut changed = false;
        let now = now_ms();

        // 1. Promote `pending` tasks whose `depends_on_json` are all `completed` -> `ready`.
        let completed_ids: HashSet<&str> = tasks
            .iter()
            .filter(|t| t.status == "completed")
            .map(|t| t.id.as_str())
            .collect();
        for task in &tasks {
            if task.status != "pending" {
                continue;
            }
            let deps = parse_json_vec(&task.depends_on_json);
            if deps.iter().all(|dep| completed_ids.contains(dep.as_str())) {
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:promote-ready:{}:{}", task.id, new_id()),
                    orchestration::TASK_UPDATE,
                    "",
                    OrchestrationChange::UpdateTaskStatus {
                        task_id: task.id.clone(),
                        status: "ready".to_owned(),
                    },
                    now,
                );
                changed = true;
            }
        }

        // 2. Activate first `pending` milestone if none is `active` or `verifying`.
        let has_active_or_verifying = milestones
            .iter()
            .any(|m| matches!(m.status.as_str(), "active" | "verifying"));
        let has_blocking_ms = milestones
            .iter()
            .any(|m| matches!(m.status.as_str(), "failed" | "blocked"));
        if !has_active_or_verifying
            && !has_blocking_ms
            && let Some(first_pending) = milestones.iter().find(|m| m.status == "pending")
        {
            let _ = store.apply_orchestration_change(
                &format!("supervisor:ms-activate:{}:{}", first_pending.id, new_id()),
                orchestration::MILESTONE_UPDATE,
                "",
                OrchestrationChange::UpdateMilestoneStatus {
                    milestone_id: first_pending.id.clone(),
                    status: Some(MilestoneStatus::Active.as_str().to_owned()),
                    checkpoint_ref: None,
                },
                now,
            );
            changed = true;
            milestones = store
                .orchestration_milestones(&rid, None)
                .map_err(store_error)?;
        }

        // 3. Check if an `active` or `verifying` milestone is ready to checkpoint & advance.
        let tasks_latest = store.orchestration_tasks(&rid, None).map_err(store_error)?;
        let config = parse_config(&run.config_json).unwrap_or_default();
        let cooldown_ms = config.stall_threshold_ms.max(1);
        let mut alert_to_wake: Option<(String, String)> = None;
        let milestone_to_verify: Option<(OrchestrationMilestoneRow, bool)> = milestones
            .iter()
            .find(|m| m.status == "verifying")
            .cloned()
            .map(|m| (m, false))
            .or_else(|| {
                let active_ms = milestones.iter().find(|m| m.status == "active")?;
                let ms_tasks: Vec<&OrchestrationTaskRow> = tasks_latest
                    .iter()
                    .filter(|t| t.milestone_id.as_deref() == Some(active_ms.id.as_str()))
                    .collect();
                let all_done =
                    !ms_tasks.is_empty() && ms_tasks.iter().all(|t| t.status == "completed");
                let auditor_ok = match run.integrity_mode.as_str() {
                    "balanced" | "strict" => ms_tasks.iter().any(|t| {
                        matches!(t.role.as_str(), "auditor" | "success_auditor")
                            && t.status == "completed"
                    }),
                    _ => true,
                };
                if all_done && auditor_ok {
                    Some((active_ms.clone(), true))
                } else {
                    if all_done
                        && matches!(run.integrity_mode.as_str(), "balanced" | "strict")
                        && !ms_tasks
                            .iter()
                            .any(|t| matches!(t.role.as_str(), "auditor" | "success_auditor"))
                    {
                        let marker = format!("missing `auditor` task for milestone `{}`", active_ms.id);
                        if should_emit_missing_auditor_alert(
                            store,
                            &rid,
                            &marker,
                            now,
                            cooldown_ms,
                        )
                        .unwrap_or(false)
                        {
                            let body = format!(
                                "Milestone #{} (`{}`) has {marker} in `{}` mode; create an `auditor` task to verify and advance.",
                                active_ms.seq, active_ms.title, run.integrity_mode
                            );
                            let msg_id = new_id();
                            let msg = OrchestrationMessageRow {
                                id: msg_id.clone(),
                                run_id: rid.clone(),
                                seq: 0,
                                sender_dispatch_id: None,
                                sender_role: "system".to_owned(),
                                recipient: "orchestrator".to_owned(),
                                kind: MessageKind::Alert.as_str().to_owned(),
                                task_id: None,
                                dispatch_id: None,
                                reply_to_id: None,
                                body: body.clone(),
                                delivered_at: Some(now),
                                read_at: None,
                                created_at: now,
                            };
                            let _ = store.apply_orchestration_change(
                                &format!("supervisor:missing-auditor:{}:{}", active_ms.id, new_id()),
                                orchestration::MESSAGE_SEND,
                                "",
                                OrchestrationChange::SendMessage(msg),
                                now,
                            );
                            alert_to_wake = Some((msg_id, body));
                        }
                    }
                    None
                }
            });

        if alert_to_wake.is_some() {
            changed = true;
        }

        if let Some((ref ms, needs_verifying_transition)) = milestone_to_verify
            && needs_verifying_transition
        {
            let _ = store.apply_orchestration_change(
                &format!("supervisor:ms-verify:{}:{}", ms.id, new_id()),
                orchestration::MILESTONE_UPDATE,
                "",
                OrchestrationChange::UpdateMilestoneStatus {
                    milestone_id: ms.id.clone(),
                    status: Some(MilestoneStatus::Verifying.as_str().to_owned()),
                    checkpoint_ref: None,
                },
                now,
            );
            changed = true;
        }

        Ok(Some((
            run,
            changed,
            milestone_to_verify.map(|(m, _)| m),
            alert_to_wake,
        )))
    })
    .await?;

    let Some((run, mut changed, milestone_to_verify, missing_auditor_alert)) = prep else {
        return Ok(());
    };

    if changed {
        publish_run_changed(state, &run.id);
        changed = false;
    }
    if let Some((msg_id, body)) = missing_auditor_alert {
        let _ = wake_orchestrator(
            state,
            &run.id,
            &format!(
                "[Teamwork missing auditor alert for run {}]: {body}",
                run.id
            ),
            &format!("sup-missing-auditor:{msg_id}"),
        )
        .await;
    }

    // Perform async checkpointing + milestone promotion if a milestone is ready.
    if let Some(ms) = milestone_to_verify {
        if let Err(err) = integrate::ensure_integration_branch(state, &run.id).await {
            tracing::warn!(
                run_id = %run.id,
                milestone_id = %ms.id,
                code = %err.code,
                "failed ensuring integration branch before milestone checkpoint: {}",
                err.message
            );
        }
        match integrate::create_milestone_checkpoint(state, &run.id, &ms.id, ms.seq).await {
            Ok(checkpoint_ref) => {
                let ms_id = ms.id.clone();
                let rid = run.id.clone();
                let integrity = run.integrity_mode.clone();
                let strict_gate_info = blocking_state(state, move |store, _agents| {
                    let now = now_ms();
                    let _ = store.apply_orchestration_change(
                        &format!("supervisor:ms-complete:{ms_id}:{}", new_id()),
                        orchestration::MILESTONE_UPDATE,
                        "",
                        OrchestrationChange::UpdateMilestoneStatus {
                            milestone_id: ms_id,
                            status: Some(MilestoneStatus::Completed.as_str().to_owned()),
                            checkpoint_ref,
                        },
                        now,
                    );
                    let milestones = store
                        .orchestration_milestones(&rid, None)
                        .map_err(store_error)?;
                    if let Some(next_ms) = milestones.iter().find(|m| m.status == "pending") {
                        if integrity == "strict" {
                            // Leave `next_ms` as `"pending"` while awaiting plan_approval gate.
                            let gate_id = new_id();
                            let title = format!(
                                "Approve transition to milestone #{}: {}",
                                next_ms.seq, next_ms.title
                            );
                            let gate = OrchestrationGateRow {
                                id: gate_id.clone(),
                                run_id: rid.clone(),
                                milestone_id: Some(next_ms.id.clone()),
                                task_id: None,
                                gate_type: GateType::PlanApproval.as_str().to_owned(),
                                title: title.clone(),
                                body: next_ms.goal.clone(),
                                options_json: serde_json::to_string(&["approve", "reject"])
                                    .unwrap_or_else(|_| "[]".to_owned()),
                                status: GateStatus::Pending.as_str().to_owned(),
                                decision: None,
                                resolved_by: None,
                                created_at: now,
                                resolved_at: None,
                            };
                            let _ = store.apply_orchestration_change(
                                &format!("supervisor:ms-strict-gate:{gate_id}:{}", new_id()),
                                orchestration::GATE_CREATE,
                                "",
                                OrchestrationChange::CreateGate {
                                    gate,
                                    pause_run: true,
                                },
                                now,
                            );
                            return Ok(Some((gate_id, title)));
                        }
                        let _ = store.apply_orchestration_change(
                            &format!("supervisor:ms-next-active:{}:{}", next_ms.id, new_id()),
                            orchestration::MILESTONE_UPDATE,
                            "",
                            OrchestrationChange::UpdateMilestoneStatus {
                                milestone_id: next_ms.id.clone(),
                                status: Some(MilestoneStatus::Active.as_str().to_owned()),
                                checkpoint_ref: None,
                            },
                            now,
                        );
                    }
                    Ok(None)
                })
                .await?;
                publish_run_changed(state, &run.id);
                if let Some((gate_id, title)) = strict_gate_info {
                    let _ = purge_run_teamwork_wakeups(state, &run.id).await;
                    let _ = wake_orchestrator(
                        state,
                        &run.id,
                        &format!("[Teamwork strict gate {gate_id}]: {title}"),
                        &format!("sup-strict-gate:{gate_id}"),
                    )
                    .await;
                    return Ok(());
                }
            }
            Err(err) => {
                tracing::warn!(
                    run_id = %run.id,
                    milestone_id = %ms.id,
                    code = %err.code,
                    "milestone checkpoint failed; will retry: {}",
                    err.message
                );
            }
        }
    }

    // 4. Check run completion OR select ready tasks to dispatch up to `max_parallel`.
    let rid = run.id.clone();
    let profile_dir = state.profile.dir().to_path_buf();
    let step = blocking_state(state, move |store, _agents| {
        let Some(run) = store.orchestration_run(&rid).map_err(store_error)? else {
            return Ok(None);
        };
        if run.phase != RunPhase::Running.as_str() {
            return Ok(None);
        }
        let milestones = store
            .orchestration_milestones(&rid, None)
            .map_err(store_error)?;
        let tasks = store.orchestration_tasks(&rid, None).map_err(store_error)?;
        let live_dispatches = store
            .orchestration_live_dispatches(&rid)
            .map_err(store_error)?;
        let open_gates = store
            .orchestration_gates(&rid, Some("pending"))
            .map_err(store_error)?;

        let completed_dispatches = store
            .orchestration_dispatches(&rid, None, Some("completed"))
            .map_err(store_error)?;
        let has_unmerged_writers = completed_dispatches.iter().any(|d| {
            let role = OrchestrationRole::parse(&d.role);
            role != OrchestrationRole::Orchestrator
                && !role.is_read_only()
                && d.branch.is_some()
                && !is_dispatch_merged(d.summary.as_deref())
                && !d
                    .error
                    .as_deref()
                    .is_some_and(|e| e.starts_with(CONFLICT_TASK_PREFIX))
                && d.workspace_id
                    .as_deref()
                    .and_then(|ws| store.get_workspace(ws).ok().flatten())
                    .is_some()
        });

        let all_milestones_done = milestones.iter().all(|m| m.status == "completed");
        let all_tasks_done = !tasks.is_empty() && tasks.iter().all(|t| t.status == "completed");
        let no_live_workers = live_dispatches.iter().all(|d| d.role == "orchestrator");
        let success_auditor_ok = match run.integrity_mode.as_str() {
            "balanced" | "strict" => tasks
                .iter()
                .any(|t| t.role == "success_auditor" && t.status == "completed"),
            _ => true,
        };

        let config = parse_config(&run.config_json).unwrap_or_default();
        let cooldown_ms = config.stall_threshold_ms.max(1);

        if all_milestones_done
            && all_tasks_done
            && no_live_workers
            && !has_unmerged_writers
            && open_gates.is_empty()
            && success_auditor_ok
        {
            let now = now_ms();
            let _ = store.apply_orchestration_change(
                &format!("supervisor:run-complete:{rid}:{}", new_id()),
                orchestration::RUN_PHASE,
                "",
                OrchestrationChange::UpdateRunPhase {
                    run_id: rid.clone(),
                    phase: RunPhase::Completed.as_str().to_owned(),
                    pause_reason: None,
                    clear_pause_reason: true,
                    integration_branch: None,
                    integration_workspace_id: None,
                },
                now,
            );
            let _ = store.orchestration_ack_all_run_messages(&rid);
            return Ok(Some((true, Vec::new(), None)));
        }

        let mut missing_success_alert = None;
        if all_milestones_done
            && all_tasks_done
            && no_live_workers
            && open_gates.is_empty()
            && matches!(run.integrity_mode.as_str(), "balanced" | "strict")
            && !tasks.iter().any(|t| t.role == "success_auditor")
        {
            let now = now_ms();
            let marker = format!("missing `success_auditor` task for run `{rid}`");
            if should_emit_missing_auditor_alert(store, &rid, &marker, now, cooldown_ms)
                .unwrap_or(false)
            {
                let body = format!(
                    "All milestones and tasks are completed on run `{rid}`, but {marker} in `{}` mode; create a `success_auditor` task to complete the run.",
                    run.integrity_mode
                );
                let msg_id = new_id();
                let msg = OrchestrationMessageRow {
                    id: msg_id.clone(),
                    run_id: rid.clone(),
                    seq: 0,
                    sender_dispatch_id: None,
                    sender_role: "system".to_owned(),
                    recipient: "orchestrator".to_owned(),
                    kind: MessageKind::Alert.as_str().to_owned(),
                    task_id: None,
                    dispatch_id: None,
                    reply_to_id: None,
                    body: body.clone(),
                    delivered_at: Some(now),
                    read_at: None,
                    created_at: now,
                };
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:missing-success-auditor:{rid}:{}", new_id()),
                    orchestration::MESSAGE_SEND,
                    "",
                    OrchestrationChange::SendMessage(msg),
                    now,
                );
                missing_success_alert = Some((msg_id, body));
            }
        }

        if !config.auto_dispatch {
            return Ok(Some((false, Vec::new(), missing_success_alert)));
        }

        let max_parallel = config.clamped_max_parallel();
        let live_worker_count = live_dispatches
            .iter()
            .filter(|d| d.role != "orchestrator")
            .count();
        if live_worker_count >= max_parallel {
            return Ok(Some((false, Vec::new(), missing_success_alert)));
        }

        let active_milestones: HashSet<&str> = milestones
            .iter()
            .filter(|m| m.status == "active")
            .map(|m| m.id.as_str())
            .collect();
        let project_kind = match &run.project_id {
            Some(pid) => store.get_project(pid).map_err(store_error)?.map(|p| p.kind),
            None => None,
        };

        let now_backoff = now_ms();
        let backed_off_ids: HashSet<String> = {
            let mut backoff = lock_std(&AUTO_DISPATCH_BACKOFF);
            backoff.retain(|_, until| *until > now_backoff);
            backoff.keys().cloned().collect()
        };

        let mut candidates: Vec<OrchestrationTaskRow> = tasks
            .into_iter()
            .filter(|t| {
                t.status == "ready"
                    && !t.circuit_broken
                    && !backed_off_ids.contains(&t.id)
                    && t.role != OrchestrationRole::Orchestrator.as_str()
                    && t.milestone_id
                        .as_deref()
                        .is_none_or(|mid| active_milestones.contains(mid))
            })
            .collect();
        candidates.sort_by_key(|t| (Reverse(t.priority), t.created_at, t.id.clone()));

        let mut to_dispatch = Vec::new();
        for task in candidates {
            if live_worker_count + to_dispatch.len() >= max_parallel {
                break;
            }
            let role = OrchestrationRole::parse(&task.role);
            if role == OrchestrationRole::Unknown || role == OrchestrationRole::Orchestrator {
                continue;
            }
            if !role.is_read_only() {
                let effective =
                    dispatch::normalize_owned_paths(&parse_json_vec(&task.owned_paths_json))
                        .unwrap_or_default();
                if dispatch::check_writer_conflicts(
                    &profile_dir,
                    store,
                    &rid,
                    project_kind,
                    role,
                    &effective,
                )
                .is_err()
                {
                    continue;
                }
            }
            if task.attempt_count > 0 {
                preamble::record_task_retry_context(&profile_dir, store, &rid, &task.id);
            }
            to_dispatch.push(task.id);
        }

        Ok(Some((false, to_dispatch, missing_success_alert)))
    })
    .await?;

    let Some((completed, to_dispatch, missing_success_alert)) = step else {
        return Ok(());
    };
    if let Some((msg_id, body)) = missing_success_alert {
        publish_run_changed(state, &run.id);
        let _ = wake_orchestrator(
            state,
            &run.id,
            &format!(
                "[Teamwork missing success_auditor alert for run {}]: {body}",
                run.id
            ),
            &format!("sup-missing-success-auditor:{msg_id}"),
        )
        .await;
    }
    if completed {
        let _ = purge_run_teamwork_wakeups(state, &run.id).await;
        integrate::sweep_run_worker_worktrees(state, &run.id).await;
        publish_run_changed(state, &run.id);
        return Ok(());
    }

    let config = parse_config(&run.config_json).unwrap_or_default();
    let max_parallel = config.clamped_max_parallel();
    for task_id in to_dispatch {
        let current_live = blocking_state(state, {
            let rid = run.id.clone();
            move |store, _agents| {
                let live = store
                    .orchestration_live_dispatches(&rid)
                    .map_err(store_error)?;
                Ok(live.iter().filter(|d| d.role != "orchestrator").count())
            }
        })
        .await?;
        if current_live >= max_parallel {
            break;
        }
        let params = DispatchParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                ..Default::default()
            },
            task: task_id.clone(),
            ..Default::default()
        };
        match dispatch::dispatch_with_state(state, &Principal::Owner, params).await {
            Ok(_) => {
                lock_std(&AUTO_DISPATCH_BACKOFF).remove(&task_id);
                changed = true;
            }
            Err(err) if err.code == codes::ORCHESTRATION_PATH_OVERLAP => {
                // Gracefully leave `ready` until the conflicting writer finishes.
                tracing::debug!(
                    run_id = %run.id,
                    task_id = %task_id,
                    "deferring dispatch due to owned_paths overlap with live writer"
                );
            }
            Err(err) if err.code == codes::AGENT_NO_ELIGIBLE_AGENT => {
                tracing::debug!(
                    run_id = %run.id,
                    task_id = %task_id,
                    "no eligible agent available for teamwork auto-dispatch"
                );
                break;
            }
            Err(err) => {
                lock_std(&AUTO_DISPATCH_BACKOFF)
                    .insert(task_id.clone(), now_ms() + AUTO_DISPATCH_FAILURE_BACKOFF_MS);
                tracing::warn!(
                    run_id = %run.id,
                    task_id = %task_id,
                    code = %err.code,
                    "supervisor auto-dispatch failed: {}",
                    err.message
                );
            }
        }
    }

    if changed {
        publish_run_changed(state, &run.id);
    }
    Ok(())
}

/// Inspects live worker dispatches on `running` Teamwork runs and posts `@role:orchestrator` alerts on PTY stalls.
async fn check_stall_watchdogs(state: &Arc<AppState>) -> Result<(), ErrorBody> {
    let snapshots = blocking_state(state, |store, agents| {
        let mut items = Vec::new();
        let mut active_dispatch_ids = HashSet::new();
        for run in store
            .orchestration_runs_by_mode_and_phase("teamwork", Some("running"))
            .map_err(store_error)?
        {
            let config = parse_config(&run.config_json).unwrap_or_default();
            let live = store
                .orchestration_live_dispatches(&run.id)
                .map_err(store_error)?;
            for d in live {
                if d.role == "orchestrator" {
                    continue;
                }
                active_dispatch_ids.insert(d.id.clone());
                let session = d
                    .session_id
                    .as_deref()
                    .and_then(|sid| agents.show(sid).ok());
                let chat_last_ms = d
                    .session_id
                    .as_deref()
                    .and_then(|sid| agents.chat_last_output_at_ms(sid));
                items.push((
                    run.id.clone(),
                    config.stall_threshold_ms,
                    d,
                    session,
                    chat_last_ms,
                ));
            }
        }
        Ok((items, active_dispatch_ids))
    })
    .await?;

    let (items, active_dispatch_ids) = snapshots;
    lock_std(&STALL_ALERT_COOLDOWN).retain(|id, _| active_dispatch_ids.contains(id));

    for (run_id, stall_threshold_ms, d, session, chat_last_ms) in items {
        let has_terminal = session
            .as_ref()
            .and_then(|s| s.terminal_id.as_deref())
            .is_some();
        let activity_state = session
            .as_ref()
            .and_then(|s| s.activity.as_ref().map(|a| a.state));
        let threshold_ms = effective_stall_threshold_ms(
            stall_threshold_ms,
            has_terminal,
            chat_last_ms.is_some(),
            activity_state,
        );
        let pty_last_ms = match session.as_ref().and_then(|s| s.terminal_id.as_deref()) {
            Some(tid) => state
                .terminals
                .get_async(tid)
                .await
                .ok()
                .and_then(|info| info.last_output_at_ms),
            None => None,
        };
        let last_activity_ms = pty_last_ms
            .into_iter()
            .chain(chat_last_ms)
            .chain(
                session
                    .as_ref()
                    .and_then(|s| s.activity.as_ref().map(|a| a.at_ms)),
            )
            .chain(d.last_activity_at)
            .max()
            .unwrap_or(d.started_at);
        if last_activity_ms > d.last_activity_at.unwrap_or(d.started_at) {
            let disp_id_act = d.id.clone();
            let _ = blocking_state(state, move |store, _agents| {
                let _ = store.apply_orchestration_change(
                    &format!("supervisor:watchdog-act:{disp_id_act}:{last_activity_ms}"),
                    orchestration::DISPATCH,
                    "",
                    OrchestrationChange::UpdateDispatch {
                        dispatch_id: disp_id_act,
                        status: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        prompt_path: None,
                        summary: None,
                        error: None,
                        last_activity_at: Some(last_activity_ms),
                        finished_at: None,
                    },
                    last_activity_ms,
                );
                Ok(())
            })
            .await;
        }
        let now = now_ms();
        let silent_ms = now.saturating_sub(last_activity_ms);
        if silent_ms < threshold_ms {
            continue;
        }
        let in_cooldown = lock_std(&STALL_ALERT_COOLDOWN)
            .get(&d.id)
            .is_some_and(|last| now.saturating_sub(*last) < threshold_ms);
        if in_cooldown {
            continue;
        }

        let secs = silent_ms / 1000;
        let activity_note = activity_state.map_or_else(String::new, |state| {
            let label = match state {
                ActivityState::Working => "working",
                ActivityState::Waiting => "waiting",
                ActivityState::Idle => "idle",
                ActivityState::Done => "done",
                ActivityState::Unknown => "unknown",
            };
            format!(", activity `{label}`")
        });
        let body = format!(
            "Worker dispatch `{}` (role `{}`{}{activity_note}) has produced no PTY or agent activity for {secs}s. Inspect session or rotate if needed.",
            d.id,
            d.role,
            d.task_id
                .as_deref()
                .map_or_else(String::new, |tid| format!(", task `{tid}`")),
        );
        let disp_id = d.id.clone();
        let disp_id_for_store = disp_id.clone();
        let rid = run_id.clone();
        let tid = d.task_id.clone();
        let body_for_msg = body.clone();
        blocking_state(state, move |store, _agents| {
            let msg = OrchestrationMessageRow {
                id: new_id(),
                run_id: rid,
                seq: 0,
                sender_dispatch_id: Some(disp_id_for_store.clone()),
                sender_role: "system".to_owned(),
                recipient: "orchestrator".to_owned(),
                kind: MessageKind::Alert.as_str().to_owned(),
                task_id: tid,
                dispatch_id: Some(disp_id_for_store.clone()),
                reply_to_id: None,
                body: body_for_msg,
                delivered_at: Some(now),
                read_at: None,
                created_at: now,
            };
            store
                .apply_orchestration_change(
                    &format!("supervisor:stall:{disp_id_for_store}:{now}"),
                    orchestration::MESSAGE_SEND,
                    "",
                    OrchestrationChange::SendMessage(msg),
                    now,
                )
                .map_err(store_error)?;
            Ok(())
        })
        .await?;

        lock_std(&STALL_ALERT_COOLDOWN).insert(disp_id.clone(), now);
        publish_run_changed(state, &run_id);
        let _ = wake_orchestrator(
            state,
            &run_id,
            &format!("[Teamwork stall alert for run {run_id}]: {body}"),
            &format!("sup-stall:{disp_id}:{now}"),
        )
        .await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::usage::UsageSource;

    fn usage_row(kind: &str, pct: f64, limited: bool, read_at: i64) -> AccountUsage {
        AccountUsage {
            kind: kind.to_owned(),
            account: HOST_ACCOUNT.to_owned(),
            label: kind.to_owned(),
            state: UsageState::Ok,
            plan: None,
            windows: vec![UsageWindow {
                window_minutes: Some(300),
                used_percent: Some(pct),
                limited,
                ..UsageWindow::new(WindowKind::Session)
            }],
            windows_read_at_ms: Some(read_at),
            reset_credits_available: None,
            extra_usage: None,
            fetched_at_ms: Some(read_at),
            observed_at_ms: Some(read_at),
            next_fetch_at_ms: None,
            error: None,
            source: UsageSource::LocalLogs,
        }
    }

    #[test]
    fn known_utilization_pct_ignores_missing_and_stale_readings() {
        let now = 1_000_000_000;
        assert_eq!(known_utilization_pct(&[], "claude", None, now), None);

        let stale = usage_row("claude", 95.0, false, now - KEPT_MS - 1);
        assert_eq!(known_utilization_pct(&[stale], "claude", None, now), None);

        let fresh = usage_row("claude", 92.5, false, now - 1_000);
        assert_eq!(
            known_utilization_pct(&[fresh], "claude", None, now),
            Some(92.5)
        );
    }

    #[test]
    fn is_clean_exit_success_requires_exited_reason_and_zero_code() {
        let exit = |reason, code| TerminalExit {
            code,
            signal: None,
            reason,
            at_ms: 1_000,
        };
        assert!(is_clean_exit_success(Some(&exit(
            ExitReason::Exited,
            Some(0)
        ))));
        assert!(!is_clean_exit_success(Some(&exit(
            ExitReason::Killed,
            Some(0)
        ))));
        assert!(!is_clean_exit_success(Some(&exit(
            ExitReason::Exited,
            Some(1)
        ))));
        assert!(!is_clean_exit_success(Some(&exit(
            ExitReason::ServiceStopped,
            Some(0)
        ))));
        assert!(!is_clean_exit_success(Some(&exit(
            ExitReason::HostLost,
            Some(0)
        ))));
        assert!(!is_clean_exit_success(None));
    }

    #[test]
    fn effective_stall_threshold_extends_only_for_live_working_chat() {
        let base = 180_000;
        assert_eq!(
            effective_stall_threshold_ms(base, false, true, Some(ActivityState::Working)),
            base * CHAT_WORKING_STALL_MULTIPLIER
        );
        assert_eq!(
            effective_stall_threshold_ms(base, true, true, Some(ActivityState::Working)),
            base
        );
        assert_eq!(
            effective_stall_threshold_ms(base, false, false, Some(ActivityState::Working)),
            base
        );
        for state in [
            Some(ActivityState::Done),
            Some(ActivityState::Idle),
            Some(ActivityState::Waiting),
            None,
        ] {
            assert_eq!(effective_stall_threshold_ms(base, false, true, state), base);
        }
    }
}
