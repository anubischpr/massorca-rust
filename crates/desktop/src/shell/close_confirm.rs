//! The confirm before the main window closes (PLAT-10). A close asks first while a session runs or waits for the
//! person, because only the window goes: the service keeps every session running. Closing sends no call to the
//! service. `massorca agent list` shows what keeps running.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Styled, WeakEntity, Window, div, px,
};
use massorca_ui::components::dialog::{Dialog, DialogVariant};
use massorca_ui::tokens::{SPACE_2, TYPE_BODY_SM};
use massorca_ui::{ActiveTheme, TextStyled};

use super::Shell;
use crate::model::close_confirm::{CloseDecision, CloseTrigger, plan_close_for_state};
use crate::ui_state;

/// Says what happens to the sessions when the window goes.
const KEEP_RUNNING: &str = "The service keeps running; sessions continue.";

/// The confirm on screen, if a close is waiting for it.
pub(in crate::shell) fn dialog(
    shell: &Shell,
    weak: &WeakEntity<Shell>,
    cx: &App,
) -> Option<AnyElement> {
    let risk = shell.close_confirm?;
    let theme = *cx.theme();
    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child(sessions_line(risk.running_sessions))
        .child(KEEP_RUNNING);
    let (close, cancel) = (weak.clone(), weak.clone());
    Some(
        Dialog::new("close-window", "Close window?")
            .open(true)
            .variant(DialogVariant::Destructive)
            .child(body)
            .action("Close window")
            .cancel_label("Cancel")
            .on_action(move |window, cx| {
                let _ = close.update(cx, |shell, cx| shell.confirm_close(window, cx));
            })
            .on_dismiss(move |_, cx| {
                let _ = cancel.update(cx, |shell, cx| shell.cancel_close(cx));
            })
            .into_any_element(),
    )
}

/// What the confirm says first: how many sessions are running or waiting for the person.
pub(super) fn sessions_line(count: usize) -> String {
    match count {
        1 => "1 session is running or waiting for you.".to_owned(),
        _ => format!("{count} sessions are running or waiting for you."),
    }
}

impl Shell {
    /// The title bar's close: hides to the system tray when enabled, closes immediately when
    /// nothing is at stake, otherwise opens the close confirm.
    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.window_may_close(window, cx) {
            window.remove_window();
        }
    }

    /// Whether the window may close for a close the window itself asked for, such as the OS close.
    /// When `window.close_to_tray` is enabled and no explicit quit was triggered, hides the native
    /// window to the tray and returns `false`. Otherwise clears any secret dialog if safe to close,
    /// or opens the close confirm while sessions are running or waiting.
    pub(super) fn window_may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let trigger = if self.force_quit_requested {
            CloseTrigger::ForceQuit
        } else {
            CloseTrigger::WindowClose
        };
        match plan_close_for_state(
            ui_state::saved_close_to_tray(cx),
            crate::tray::is_installed(cx),
            trigger,
            self.store.read(cx).state(),
        ) {
            CloseDecision::HideToTray => {
                self.hide_browser_webviews_for_overlay();
                crate::tray::hide_window_to_tray(window, cx);
                false
            }
            CloseDecision::Confirm(risk) => {
                self.close_confirm = Some(risk);
                cx.notify();
                false
            }
            CloseDecision::CloseNow => {
                self.close_secret_dialog(window, cx);
                crate::tray::remove_tray_icon(cx);
                true
            }
        }
    }

    /// Explicit quit (`Quit MassOrca` tray item or `Mod+Q`): bypasses close-to-tray, runs
    /// `close_risk` / `confirm_close`, and exits cleanly.
    pub(crate) fn force_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.force_quit_requested = true;
        let may_close = self.window_may_close(window, cx);
        self.force_quit_requested = false;
        if may_close {
            window.remove_window();
        } else if self.close_confirm.is_some() {
            // Surface a hidden window so the user sees the running-session close confirmation.
            crate::tray::restore_window_handle(window, cx);
        }
    }

    /// "Close window": clears the secret a dialog holds, removes the tray icon, then removes the
    /// window. Removing it does not ask again.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_confirm = None;
        self.close_secret_dialog(window, cx);
        crate::tray::remove_tray_icon(cx);
        window.remove_window();
    }

    fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.close_confirm = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualContext};
    use massorca_protocol::methods::agents::{Activity, ActivityState, AgentSession, Outcome};
    use massorca_protocol::methods::config::ConfigValue;
    use massorca_protocol::methods::orchestration::{
        OrchestrationMode, OrchestrationRun, RunPhase,
    };
    use serde_json::json;

    use crate::model::close_confirm::CloseRisk;
    use crate::service::fixtures::agent;
    use crate::service::{StoreUpdate, TeamworkSnapshot};
    use crate::shell::service_tests::{click, draw, rig};
    use crate::tray;
    use crate::ui_state;

    fn working(id: &str) -> AgentSession {
        let mut session = agent(id, "w1", 10);
        session.activity = Some(Activity {
            at_ms: 5,
            ..crate::service::fixtures::base_activity()
        });
        session
    }

    #[gpui::test]
    fn close_to_tray_hides_window_instead_of_closing_when_enabled(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let tray_handle = cx.update(|_, cx| tray::install_test_controller(cx));
        let window = cx.window_handle();

        rig.shell
            .update_in(cx, |shell, window, cx| shell.request_close(window, cx));
        cx.run_until_parked();

        assert!(
            cx.windows().contains(&window),
            "window stays alive when hidden to tray"
        );
        assert!(tray_handle.snapshot().visibility.hidden);
        assert_eq!(tray_handle.snapshot().visibility.hide_count, 1);
        assert!(!cx.simulate_close(), "OS close also hides to tray");
        assert_eq!(tray_handle.snapshot().visibility.hide_count, 2);
        assert!(!tray_handle.snapshot().removed);
    }

    #[gpui::test]
    fn toggling_close_to_tray_off_via_config_syncs_ui_state_and_closes_normally(
        cx: &mut TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let profile = massorca_profile::Profile::resolve_with(
            Some(temp.path().to_path_buf()),
            Some("main".to_owned()),
            |_| None,
        )
        .expect("profile");
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let tray_handle = cx.update(|_, cx| {
            ui_state::install(cx, profile.clone(), ui_state::UiState::default());
            tray::install_test_controller(cx)
        });
        let window = cx.window_handle();

        rig.updates
            .send(StoreUpdate::ConfigChanged(ConfigValue {
                owner: "core".into(),
                key: "window.close_to_tray".into(),
                value: json!(false),
                default: json!(true),
                is_default: false,
                ..Default::default()
            }))
            .expect("store listens");
        cx.run_until_parked();

        cx.update(|_, cx| {
            assert!(!ui_state::saved_close_to_tray(cx));
        });
        assert_eq!(ui_state::load(&profile).close_to_tray, Some(false));

        rig.shell
            .update_in(cx, |shell, window, cx| shell.request_close(window, cx));
        assert!(!cx.windows().contains(&window), "window closes when off");
        assert!(tray_handle.snapshot().removed, "tray icon is removed");
    }

    #[gpui::test]
    fn force_quit_bypasses_tray_and_asks_confirm_when_session_runs(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let tray_handle = cx.update(|_, cx| tray::install_test_controller(cx));
        let window = cx.window_handle();

        // Hide to tray first, then trigger force quit while a session is running.
        rig.shell
            .update_in(cx, |shell, window, cx| shell.request_close(window, cx));
        assert!(tray_handle.snapshot().visibility.hidden);

        rig.updates
            .send(StoreUpdate::AgentsResync(vec![working("s1")]))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell
            .update_in(cx, |shell, window, cx| shell.force_quit(window, cx));
        draw(cx);
        assert!(
            !tray_handle.snapshot().visibility.hidden,
            "hidden window restores so user sees close confirm"
        );
        assert!(cx.debug_bounds("dialog-panel").is_some());

        click(cx, "dialog-action");
        assert!(!cx.windows().contains(&window));
        assert!(tray_handle.snapshot().removed);
    }

    #[gpui::test]
    fn mod_q_forces_quit_and_removes_tray_when_nothing_runs(cx: &mut TestAppContext) {
        let (_rig, cx) = rig(cx, &[("p1", "alpha")]);
        let tray_handle = cx.update(|_, cx| tray::install_test_controller(cx));
        let window = cx.window_handle();
        draw(cx);

        let quit_keys = if cfg!(target_os = "macos") {
            "cmd-q"
        } else {
            "ctrl-q"
        };
        cx.simulate_keystrokes(quit_keys);
        cx.run_until_parked();

        assert!(!cx.windows().contains(&window));
        assert!(tray_handle.snapshot().removed);
    }

    #[gpui::test]
    fn window_may_close_confirms_when_orchestrator_turn_done_but_teamwork_run_active(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut orch = agent("s-orch", "w1", 10);
        orch.activity = Some(Activity {
            state: ActivityState::Done,
            outcome: Some(Outcome::Success),
            at_ms: 5,
            ..crate::service::fixtures::base_activity()
        });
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

        rig.updates
            .send(StoreUpdate::AgentsResync(vec![orch]))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamworkRunsResync(vec![run.clone()]))
            .expect("store listens");
        cx.run_until_parked();

        let may_close = rig
            .shell
            .update_in(cx, |shell, window, cx| shell.window_may_close(window, cx));
        assert!(
            !may_close,
            "active Teamwork run should block immediate close"
        );
        assert_eq!(
            rig.shell.read_with(cx, |shell, _| shell.close_confirm),
            Some(CloseRisk {
                running_sessions: 1
            })
        );
        draw(cx);
        assert!(cx.debug_bounds("dialog-panel").is_some());

        // Once the Teamwork run finishes, closing is allowed again.
        rig.shell.update(cx, |shell, cx| shell.cancel_close(cx));
        run.run.phase = Some(RunPhase::Completed);
        rig.updates
            .send(StoreUpdate::TeamworkRunsResync(vec![run]))
            .expect("store listens");
        cx.run_until_parked();

        let may_close_after = rig
            .shell
            .update_in(cx, |shell, window, cx| shell.window_may_close(window, cx));
        assert!(
            may_close_after,
            "completed Teamwork run should allow closing"
        );
        assert_eq!(
            rig.shell.read_with(cx, |shell, _| shell.close_confirm),
            None
        );
    }
}
