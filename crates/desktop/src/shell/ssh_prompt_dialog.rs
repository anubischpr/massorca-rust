//! Modal SSH askpass dialog and non-blocking notice banner (REM-03, decision 0139).
//!
//! Secret prompts use a masked, revealable [`TextField`] whose buffer is cleared on submit or dismiss
//! and wiped on drop. Host-key and confirm prompts require an explicit button click and never
//! default to yes on accidental Enter.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, Focusable, Subscription, WeakEntity, Window, div, px,
};
use massorca_core_remote::ssh_prompt::PromptKind;
use massorca_ui::assets::FONT_MONO;
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::dialog::{Dialog, DialogVariant, DialogWidth};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{RADIUS_MD, SPACE_2, SPACE_3, TYPE_MONO_SM};
use massorca_ui::{ActiveTheme, TextStyled};
use zeroize::Zeroizing;

use super::Shell;
use super::workspace_dialog_views::flow_dialog;
use crate::model::ssh_prompt::{
    SshPromptView, can_submit_prompt, dismiss_response, notice_banner_text, submit_response,
    view_for_request,
};
use crate::model::workspace_flow::{DialogCopy, DialogKind};
use crate::service::SshPromptRequest;

/// Active SSH askpass modal state held on [`Shell`] while waiting for the user.
#[derive(Debug)]
pub(super) struct SshPromptDialog {
    pub(super) view: SshPromptView,
    pub(super) secret_field: Option<Entity<TextField>>,
    _secret_changes: Option<Subscription>,
    _secret_submit: Option<Subscription>,
}

impl Shell {
    /// Synchronizes the open SSH prompt dialog with the latest pending request.
    pub(super) fn sync_ssh_prompt(
        &mut self,
        request: Option<&SshPromptRequest>,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = request else {
            if self.ssh_prompt.take().is_some() {
                cx.notify();
            }
            return;
        };
        if self
            .ssh_prompt
            .as_ref()
            .is_some_and(|dialog| dialog.view.id == request.id)
        {
            return;
        }
        let Some(view) = view_for_request(request) else {
            self.ssh_prompt = None;
            return;
        };
        let (secret_field, secret_changes, secret_submit) = if view.needs_secret_input {
            let field = cx.new(|cx| {
                TextField::new(cx)
                    .label("Password or passphrase")
                    .masked()
                    .revealable()
                    .mono()
            });
            let changes = cx.observe(&field, |_, _, cx| cx.notify());
            let submit = cx.subscribe(&field, |shell, _, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Submitted) {
                    shell.submit_ssh_prompt(None, cx);
                }
            });
            (Some(field), Some(changes), Some(submit))
        } else {
            (None, None, None)
        };
        self.ssh_prompt = Some(SshPromptDialog {
            view,
            secret_field,
            _secret_changes: secret_changes,
            _secret_submit: secret_submit,
        });
        cx.notify();
    }

    /// Sends the user's confirmation or secret answer to the active SSH prompt broker.
    pub(super) fn submit_ssh_prompt(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.ssh_prompt.as_ref() else {
            return;
        };
        let secret_text = Zeroizing::new(
            dialog
                .secret_field
                .as_ref()
                .map(|field| field.read(cx).text().to_owned())
                .unwrap_or_default(),
        );
        if !can_submit_prompt(dialog.view.kind, secret_text.as_str()) {
            return;
        }
        let id = dialog.view.id;
        let response = submit_response(dialog.view.kind, secret_text.as_str());
        self.clear_ssh_prompt(window, cx);
        if let Some(service) = &self.service {
            service.respond_ssh_prompt(id, response);
        }
        cx.notify();
    }

    /// Cancels or rejects the active SSH prompt dialog and informs the broker.
    pub(super) fn dismiss_ssh_prompt(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.ssh_prompt.as_ref() else {
            return;
        };
        let id = dialog.view.id;
        let response = dismiss_response(dialog.view.kind);
        self.clear_ssh_prompt(window, cx);
        if let Some(service) = &self.service {
            service.respond_ssh_prompt(id, response);
        }
        cx.notify();
    }

    pub(super) fn dismiss_ssh_prompt_notice(&mut self, id: u64, cx: &mut Context<Self>) {
        self.dismissed_ssh_notice = Some(id);
        cx.notify();
    }

    fn clear_ssh_prompt(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(dialog) = self.ssh_prompt.take()
            && let (Some(field), Some(window)) = (dialog.secret_field, window)
        {
            field.update(cx, |field, cx| field.clear_text(window, cx));
        }
    }
}

/// Renders the active SSH askpass modal dialog when one is pending.
pub(super) fn dialog(shell: &Shell, weak: &WeakEntity<Shell>, cx: &App) -> Option<AnyElement> {
    let prompt = shell.ssh_prompt.as_ref()?;
    let view = &prompt.view;
    let theme = *cx.theme();
    let secret_text = prompt
        .secret_field
        .as_ref()
        .map(|field| field.read(cx).text().to_owned())
        .unwrap_or_default();
    let can_submit = can_submit_prompt(view.kind, &secret_text);

    let prompt_box = div()
        .debug_selector(|| "ssh-prompt-text".to_owned())
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(theme.palette.border.subtle)
        .bg(theme.palette.surface.canvas)
        .font_family(FONT_MONO)
        .text_style(TYPE_MONO_SM)
        .text_color(theme.palette.text.primary)
        .child(view.prompt_text.clone());

    let mut extra = div().flex().flex_col().gap(px(SPACE_3)).child(prompt_box);
    if let Some(field) = &prompt.secret_field {
        extra = extra.child(
            div()
                .debug_selector(|| "ssh-prompt-secret".to_owned())
                .child(field.clone()),
        );
    }

    let copy = DialogCopy {
        kind: match view.kind {
            PromptKind::HostKey => DialogKind::Destructive,
            PromptKind::Secret | PromptKind::Confirm | PromptKind::Notice => DialogKind::Confirm,
        },
        title: view.title.clone(),
        body: view.subtitle.clone(),
        loss: view.loss.clone(),
        action: view.action_label,
    };

    let (on_action, on_dismiss) = (weak.clone(), weak.clone());
    let mut modal: Dialog = flow_dialog(
        "ssh-prompt",
        copy,
        false,
        None,
        cx,
        (
            move |window: &mut Window, cx: &mut App| {
                let _ = on_action.update(cx, |shell, cx| {
                    shell.submit_ssh_prompt(Some(window), cx);
                });
            },
            move |window: &mut Window, cx: &mut App| {
                let _ = on_dismiss.update(cx, |shell, cx| {
                    shell.dismiss_ssh_prompt(Some(window), cx);
                });
            },
        ),
        Some(extra.into_any_element()),
    )
    .width(DialogWidth::Medium)
    .cancel_label(view.cancel_label)
    .action_disabled(!can_submit);

    if let Some(field) = &prompt.secret_field {
        modal = modal
            .variant(DialogVariant::OneField)
            .field(field.read(cx).focus_handle(cx));
    }

    Some(modal.into_any_element())
}

/// Renders the non-blocking SSH notice banner (e.g. security-key touch prompt), if active and not dismissed.
pub(super) fn notice_banner(
    shell: &Shell,
    weak: &WeakEntity<Shell>,
    cx: &App,
) -> Option<AnyElement> {
    let notice = shell.store.read(cx).state().ssh_prompt_notice.as_ref()?;
    if shell.dismissed_ssh_notice == Some(notice.id) {
        return None;
    }
    let id = notice.id;
    let dismiss = weak.clone();
    let banner = Banner::new(
        "ssh-prompt-notice",
        BannerVariant::Info,
        notice_banner_text(notice),
    )
    .on_dismiss(move |_, cx| {
        let _ = dismiss.update(cx, |shell, cx| {
            shell.dismiss_ssh_prompt_notice(id, cx);
        });
    });
    Some(
        div()
            .debug_selector(|| "ssh-prompt-notice-banner".to_owned())
            .px(px(SPACE_3))
            .pt(px(SPACE_2))
            .child(banner)
            .into_any_element(),
    )
}
