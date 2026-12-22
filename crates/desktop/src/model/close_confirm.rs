//! What closing the main window would leave running (PLAT-10). The service keeps running after the window closes,
//! so a close asks first only when sessions are running or waiting for the person. Plain functions over the store's
//! sessions, so tests call them without GPUI (decision 0028).

use massorca_protocol::methods::agents::AgentSession;

use super::agent_sessions::{is_teamwork_dispatch_session, resolved_session_state, session_state};
use super::shell::AgentState;
use crate::service::StoreState;

/// What a close would leave running in the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseRisk {
    /// Sessions running or waiting for the person, children included.
    pub running_sessions: usize,
}

/// Why a window close was requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseTrigger {
    /// Title-bar close button or OS window close (`Alt+F4` / `WM_CLOSE`).
    WindowClose,
    /// Explicit quit (`Quit MassOrca` tray action or `Mod+Q`).
    ForceQuit,
}

/// What the shell should do in response to a close request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    /// Hide the native window to the system tray and keep the app running.
    HideToTray,
    /// Ask before closing because running or waiting sessions are at stake.
    Confirm(CloseRisk),
    /// Close the window and exit cleanly.
    CloseNow,
}

/// Evaluates the close transition for `close_to_tray`, `tray_available`, `trigger`, and active
/// `sessions`.
pub fn plan_close(
    close_to_tray: bool,
    tray_available: bool,
    trigger: CloseTrigger,
    sessions: &[AgentSession],
) -> CloseDecision {
    if close_to_tray && tray_available && trigger == CloseTrigger::WindowClose {
        return CloseDecision::HideToTray;
    }
    match close_check(sessions) {
        Some(risk) => CloseDecision::Confirm(risk),
        None => CloseDecision::CloseNow,
    }
}

/// Evaluates the close transition for `close_to_tray`, `tray_available`, `trigger`, and full
/// `StoreState` (treating active Teamwork Runs as running sessions).
pub fn plan_close_for_state(
    close_to_tray: bool,
    tray_available: bool,
    trigger: CloseTrigger,
    state: &StoreState,
) -> CloseDecision {
    if close_to_tray && tray_available && trigger == CloseTrigger::WindowClose {
        return CloseDecision::HideToTray;
    }
    match close_check_for_state(state) {
        Some(risk) => CloseDecision::Confirm(risk),
        None => CloseDecision::CloseNow,
    }
}

/// What closing now would put at stake using full `StoreState`, treating sessions with active
/// Teamwork Runs as running and excluding hidden Teamwork dispatch sessions.
pub fn close_check_for_state(state: &StoreState) -> Option<CloseRisk> {
    let running_sessions = state
        .agents
        .iter()
        .filter(|session| {
            !session.unlisted
                && !is_teamwork_dispatch_session(Some(&state.teamwork_runs), &session.id)
        })
        .filter(|session| {
            matches!(
                resolved_session_state(state, session),
                AgentState::Running | AgentState::Waiting
            )
        })
        .count();
    (running_sessions > 0).then_some(CloseRisk { running_sessions })
}

/// What closing now would put at stake, or None when no session is running or waiting and the window closes at once.
/// Unlisted sessions (hidden workers, side questions) are not counted: the confirm names the sessions the person sees.
pub fn close_check(sessions: &[AgentSession]) -> Option<CloseRisk> {
    let running_sessions = sessions
        .iter()
        .filter(|session| !session.unlisted)
        .filter(|session| {
            matches!(
                session_state(session),
                AgentState::Running | AgentState::Waiting
            )
        })
        .count();
    (running_sessions > 0).then_some(CloseRisk { running_sessions })
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::agents::{Activity, ActivityState, AgentSession, Outcome};
    use massorca_protocol::methods::terminals::TerminalState;

    use super::{CloseDecision, CloseRisk, CloseTrigger, close_check, plan_close};
    use crate::service::fixtures::agent;

    /// A live session whose agent reports `state`, with `outcome` once it is done.
    fn reporting(id: &str, state: ActivityState, outcome: Option<Outcome>) -> AgentSession {
        let mut session = agent(id, "w1", 10);
        session.activity = Some(Activity {
            state,
            outcome,
            at_ms: 5,
            ..crate::service::fixtures::base_activity()
        });
        session
    }

    #[test]
    fn nothing_is_at_stake_when_no_session_is_running_or_waiting() {
        let mut exited_while_working = reporting("x", ActivityState::Working, None);
        exited_while_working.execution.state = TerminalState::Exited;
        let mut unreachable = agent("u", "w1", 10);
        unreachable.execution.state = TerminalState::Unverifiable;
        let sessions = [
            agent("not-started", "w1", 5),
            reporting("idle", ActivityState::Idle, None),
            reporting("failed", ActivityState::Done, Some(Outcome::Failure)),
            exited_while_working,
            unreachable,
        ];
        assert_eq!(close_check(&sessions), None);
        assert_eq!(close_check(&[]), None);
    }

    #[test]
    fn unlisted_running_sessions_are_not_counted() {
        let mut worker = reporting("worker", ActivityState::Working, None);
        worker.parent_id = Some("a".into());
        worker.unlisted = true;
        let mut side_question = reporting("sq", ActivityState::Waiting, None);
        side_question.unlisted = true;
        side_question.side_question_of = Some("a".into());
        assert_eq!(close_check(&[worker.clone(), side_question.clone()]), None);
        assert_eq!(
            close_check(&[
                reporting("a", ActivityState::Working, None),
                worker,
                side_question
            ]),
            Some(CloseRisk {
                running_sessions: 1
            })
        );
    }

    #[test]
    fn running_and_waiting_sessions_are_counted_children_included() {
        let mut child = reporting("child", ActivityState::Working, None);
        child.parent_id = Some("parent".into());
        let sessions = [
            reporting("a", ActivityState::Working, None),
            reporting("b", ActivityState::Waiting, None),
            child,
            reporting("idle", ActivityState::Idle, None),
        ];
        assert_eq!(
            close_check(&sessions),
            Some(CloseRisk {
                running_sessions: 3
            })
        );
    }

    #[test]
    fn plan_close_hides_to_tray_only_on_window_close_when_enabled_and_tray_available() {
        let running = [reporting("a", ActivityState::Working, None)];
        assert_eq!(
            plan_close(true, true, CloseTrigger::WindowClose, &running),
            CloseDecision::HideToTray
        );
        assert_eq!(
            plan_close(true, true, CloseTrigger::WindowClose, &[]),
            CloseDecision::HideToTray
        );
        assert_eq!(
            plan_close(true, false, CloseTrigger::WindowClose, &[]),
            CloseDecision::CloseNow
        );
        assert_eq!(
            plan_close(false, true, CloseTrigger::WindowClose, &[]),
            CloseDecision::CloseNow
        );
        assert_eq!(
            plan_close(false, true, CloseTrigger::WindowClose, &running),
            CloseDecision::Confirm(CloseRisk {
                running_sessions: 1
            })
        );
    }

    #[test]
    fn plan_close_on_force_quit_bypasses_tray_and_checks_running_sessions() {
        let running = [reporting("a", ActivityState::Working, None)];
        assert_eq!(
            plan_close(true, true, CloseTrigger::ForceQuit, &[]),
            CloseDecision::CloseNow
        );
        assert_eq!(
            plan_close(true, true, CloseTrigger::ForceQuit, &running),
            CloseDecision::Confirm(CloseRisk {
                running_sessions: 1
            })
        );
    }

    #[test]
    fn close_check_for_state_treats_active_teamwork_run_as_running_and_clears_when_completed() {
        use std::time::Instant;

        use massorca_protocol::methods::orchestration::{
            OrchestrationMode, OrchestrationRun, RunPhase,
        };

        use super::{close_check_for_state, plan_close_for_state};
        use crate::service::{StoreState, StoreUpdate, TeamworkSnapshot};

        let now = Instant::now();
        let mut state = StoreState::default();
        let mut orch = reporting("s-orch", ActivityState::Done, Some(Outcome::Success));
        orch.result = Some("```massorca-checklist\n- [~] Phase 1\n```".to_owned());
        state.apply(StoreUpdate::AgentsResync(vec![orch]), now);

        let mut run = TeamworkSnapshot {
            run: OrchestrationRun {
                id: "run-1".to_owned(),
                origin_session_id: Some("s-orch".to_owned()),
                title: "Active Run".to_owned(),
                base_workspace_id: Some("w1".to_owned()),
                mode: Some(OrchestrationMode::Teamwork),
                phase: Some(RunPhase::Running),
                created_at_ms: 10,
                ..Default::default()
            },
            ..Default::default()
        };
        state.apply(StoreUpdate::TeamworkRunsResync(vec![run.clone()]), now);
        assert_eq!(
            close_check_for_state(&state),
            Some(CloseRisk {
                running_sessions: 1
            })
        );
        assert_eq!(
            plan_close_for_state(false, false, CloseTrigger::WindowClose, &state),
            CloseDecision::Confirm(CloseRisk {
                running_sessions: 1
            })
        );

        run.run.phase = Some(RunPhase::Completed);
        state.apply(StoreUpdate::TeamworkRunsResync(vec![run]), now);
        assert_eq!(close_check_for_state(&state), None);
        assert_eq!(
            plan_close_for_state(false, false, CloseTrigger::WindowClose, &state),
            CloseDecision::CloseNow
        );
    }
}
