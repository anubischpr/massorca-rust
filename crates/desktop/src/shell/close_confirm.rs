//! The confirm before the main window closes (PLAT-10). A close asks first while a session runs or waits for the
//! person, or while files have unsaved changes, because only the window goes: the service keeps every session running,
//! while unsaved editor changes in the window would be lost. Closing sends no call to the service.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Styled, WeakEntity, Window, div, px,
};
use massorca_ui::components::dialog::{Dialog, DialogVariant};
use massorca_ui::tokens::{SPACE_2, TYPE_BODY_SM};
use massorca_ui::{ActiveTheme, TextStyled};

use super::Shell;
use crate::model::close_confirm::{CloseRisk, close_check};

/// Says what happens to the sessions when the window goes.
const KEEP_RUNNING: &str = "The service keeps running; sessions continue.";

/// Says what happens to unsaved files when the window goes.
const DISCARD_UNSAVED: &str = "Unsaved changes will be lost if you close without saving.";

/// The confirm on screen, if a close is waiting for it.
pub(in crate::shell) fn dialog(
    shell: &Shell,
    weak: &WeakEntity<Shell>,
    cx: &App,
) -> Option<AnyElement> {
    let risk = shell.close_confirm?;
    let theme = *cx.theme();
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary);
    if risk.running_sessions > 0 {
        body = body
            .child(sessions_line(risk.running_sessions))
            .child(KEEP_RUNNING);
    }
    if risk.unsaved_files > 0 {
        body = body
            .child(unsaved_files_line(risk.unsaved_files))
            .child(DISCARD_UNSAVED);
    }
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

/// What the confirm says first for sessions: how many sessions are running or waiting for the person.
pub(super) fn sessions_line(count: usize) -> String {
    match count {
        1 => "1 session is running or waiting for you.".to_owned(),
        _ => format!("{count} sessions are running or waiting for you."),
    }
}

/// What the confirm says for unsaved files: how many open files have unsaved changes.
pub(super) fn unsaved_files_line(count: usize) -> String {
    match count {
        1 => "1 file has unsaved changes.".to_owned(),
        _ => format!("{count} files have unsaved changes."),
    }
}

impl Shell {
    /// The title bar's close: closes now when nothing is at stake, otherwise opens the confirm.
    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.window_may_close(window, cx) {
            window.remove_window();
        }
    }

    /// Whether the window may close for a close the window itself asked for, such as the OS close. With nothing
    /// at stake the secret a dialog holds is cleared and the close goes ahead; otherwise the confirm opens.
    pub(super) fn window_may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.close_risk(cx) {
            Some(risk) => {
                self.close_confirm = Some(risk);
                cx.notify();
                false
            }
            None => {
                self.close_secret_dialog(window, cx);
                true
            }
        }
    }

    /// "Close window": clears the secret a dialog holds, then removes the window. Removing it does not ask again.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_confirm = None;
        self.close_secret_dialog(window, cx);
        window.remove_window();
    }

    fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.close_confirm = None;
        cx.notify();
    }

    fn close_risk(&self, cx: &App) -> Option<CloseRisk> {
        close_check(
            &self.store.read(cx).state().agents,
            self.model.unsaved_files_count(),
        )
    }
}
