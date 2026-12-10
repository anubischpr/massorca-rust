//! A session row's title, edited in place (A97, Rename). The row becomes a field that opens with the current title:
//! Enter sends `agent.rename` with the new title, and Escape closes the editor and keeps the title.

use std::fmt;

use gpui::{
    AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, Styled,
    Subscription, WeakEntity, Window, div, px,
};
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::workspaces::Workspace;
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{SPACE_2, SPACE_3};

use super::Shell;

/// The session row whose title is being edited.
pub(super) struct SessionRename {
    /// The session whose row is the editor.
    pub(super) session: String,
    pub(super) field: Entity<TextField>,
    /// The trimmed title shown when editing opened, so an untouched blur does not persist a no-op rename.
    pub(super) initial_title: String,
    /// Whether the field still needs the focus; the first draw after the editor opens gives it.
    pub(super) autofocus: bool,
    _submitted: Subscription,
    _blur: Option<Subscription>,
}

impl fmt::Debug for SessionRename {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionRename")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

fn session_display_title(agent: &AgentSession, workspace: Option<&Workspace>) -> String {
    agent
        .title
        .clone()
        .or_else(|| workspace.map(crate::model::agent_sessions::workspace_title))
        .unwrap_or_else(|| "Untitled session".to_owned())
}

impl Shell {
    /// Turns a session's row into a title editor that holds the session's current title.
    pub(super) fn start_session_rename(&mut self, session: &str, cx: &mut Context<Self>) {
        self.rename_notice = None;
        let title = {
            let state = self.store.read(cx).state();
            state
                .agents
                .iter()
                .find(|agent| agent.id == session)
                .map(|agent| {
                    let workspace = state.workspace(&agent.workspace_id);
                    session_display_title(agent, workspace)
                })
                .unwrap_or_default()
        };
        let initial_title = title.trim().to_owned();
        let field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Session title")
                .with_text(&title)
        });
        let submitted = cx.subscribe(&field, |shell, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Submitted) {
                shell.finish_session_rename(true, cx);
            }
        });
        self.session_rename = Some(SessionRename {
            session: session.to_owned(),
            field,
            initial_title,
            autofocus: true,
            _submitted: submitted,
            _blur: None,
        });
        cx.notify();
    }

    /// Gives a new title editor the focus, once, on the draw after it opened.
    pub(super) fn focus_session_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.session_rename.as_mut() else {
            return;
        };
        if !std::mem::take(&mut rename.autofocus) {
            return;
        }
        rename.field.update(cx, |input, cx| {
            input.select_all_text(cx);
        });
        let focus = rename.field.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        rename._blur = Some(cx.on_blur(&focus, window, |shell, _, cx| {
            shell.finish_session_rename(true, cx);
        }));
    }

    /// Ends the title edit. `commit` sends the typed title when it is not empty and differs from the session's
    /// current one; otherwise the title stays as it was.
    pub(super) fn finish_session_rename(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.session_rename.take() else {
            return;
        };
        if commit {
            let title = rename.field.read(cx).text().trim().to_owned();
            let current = self
                .store
                .read(cx)
                .state()
                .agents
                .iter()
                .find(|agent| agent.id == rename.session)
                .and_then(|agent| agent.title.as_deref().map(str::trim).map(str::to_owned));
            let unchanged_from_initial = title == rename.initial_title;
            if let Some(service) = self.service.clone()
                && !title.is_empty()
                && !unchanged_from_initial
                && current.as_deref() != Some(title.as_str())
            {
                let session = rename.session;
                let shell = cx.entity().downgrade();
                let attempted = title.clone();
                cx.spawn(async move |_, cx| {
                    if let Err(refusal) = service.agent_rename(&session, &title).await {
                        tracing::warn!(
                            session = %session,
                            title = %attempted,
                            error = %refusal.message(),
                            "failed to rename session"
                        );
                        let _ = shell.update(cx, |shell, cx| {
                            let notice =
                                format!("Could not rename the session: {}", refusal.sentence());
                            shell.rename_notice = Some(notice.clone());
                            shell.session_notices.insert(session, notice);
                            cx.notify();
                        });
                    } else {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.rename_notice = None;
                            shell.session_notices.remove(&session);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
        cx.notify();
    }
}

/// Banner shown above the Canvas when a session rename fails, until dismissed or retried.
pub(super) fn rename_notice_banner(notice: &str, shell: &WeakEntity<Shell>) -> impl IntoElement {
    let shell = shell.clone();
    let banner = Banner::new(
        "session-rename-notice",
        BannerVariant::Danger,
        notice.to_owned(),
    )
    .on_dismiss(move |_, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.rename_notice = None;
            cx.notify();
        });
    });
    div()
        .debug_selector(|| "session-rename-notice".to_owned())
        .px(px(SPACE_3))
        .pt(px(SPACE_2))
        .child(banner)
}
