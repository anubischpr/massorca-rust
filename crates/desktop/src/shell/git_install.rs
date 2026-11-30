//! Install Git on this computer from the Settings Git row (GIT-31). The service reviews the catalogue package that
//! installs Git first; Install then runs that review's vendor installer with its consent. The Git tool is detected
//! again after the install, so the row follows what the service finds (PLAT-08).

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Styled, WeakEntity,
    div, px,
};
use massorca_protocol::methods::extensions::{
    ExtensionInstallParams, ExtensionInstalled, ExtensionReview,
};
use massorca_ui::components::checkbox::Checkbox;
use massorca_ui::components::dialog::Dialog;
use massorca_ui::tokens::{SPACE_1, TYPE_BODY, TYPE_MONO_SM};
use massorca_ui::{ActiveTheme, TextStyled};

use super::Shell;
use super::marketplace::details;
use crate::model::marketplace::{
    ReviewOutcome, extension_refusal_text, review_details, review_outcome,
};
use crate::service::Refusal;

/// The catalogue package that installs Git.
const GIT_SOURCE: &str = "catalogue:massorca.git";

/// The Git install on screen: the package's review, and what the person has done with it.
#[derive(Debug)]
pub(super) struct GitInstall {
    /// The service's review of the package; `None` while the service reads it.
    pub(super) review: Option<ExtensionReview>,
    /// Whether Show details is open; it starts closed.
    pub(super) details_open: bool,
    /// The install is on its way; Install waits for it.
    pub(super) sending: bool,
    /// The person's tick for the vendor installer the review lists; Install waits for it (owner ruling 2026-11-24).
    pub(super) run_installer: bool,
    /// Why the review or the install failed, in words for the person.
    pub(super) error: Option<String>,
}

impl Shell {
    /// Opens the Git install and asks the service what installing the package does. Nothing is installed by that answer.
    pub(super) fn open_git_install(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        self.git_install = Some(GitInstall {
            review: None,
            details_open: false,
            sending: false,
            run_installer: false,
            error: None,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.inspect_extension(GIT_SOURCE.to_owned()).await;
            let _ = this.update(cx, |shell, cx| shell.finish_git_inspect(result, cx));
        })
        .detach();
    }

    fn finish_git_inspect(
        &mut self,
        result: Result<ExtensionReview, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if let Some(install) = self.git_install.as_mut() {
            match result {
                Ok(review) => install.review = Some(review),
                Err(refusal) => {
                    install.error =
                        Some(extension_refusal_text(refusal.code(), &refusal.sentence()));
                }
            }
        }
        cx.notify();
    }

    /// The person's tick for the vendor installer the review lists. Install stays off until it is ticked.
    pub(super) fn set_git_install_run_installer(&mut self, run: bool, cx: &mut Context<Self>) {
        if let Some(install) = self.git_install.as_mut() {
            install.run_installer = run;
        }
        cx.notify();
    }

    pub(super) fn set_git_install_details(&mut self, open: bool, cx: &mut Context<Self>) {
        if let Some(install) = self.git_install.as_mut() {
            install.details_open = open;
        }
        cx.notify();
    }

    /// Install, pressed on the review that was read. It sends the review's consent and runs its vendor installer.
    pub(super) fn confirm_git_install(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(install) = self.git_install.as_mut() else {
            return;
        };
        let Some(review) = install.review.as_ref() else {
            return;
        };
        if !may_install(install) {
            return;
        }
        let params = ExtensionInstallParams {
            source: GIT_SOURCE.to_owned(),
            consent: Some(review.consent.clone()),
            // The vendor installer runs only when the person ticked it; a review that runs none sends no tick.
            run_installer: review.runs_installer && install.run_installer,
            sha256: None,
            agent_token: None,
        };
        install.sending = true;
        install.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.install_extension(params).await;
            if result.is_ok() {
                // The Git row follows the tool the service detects again after an install (PLAT-08).
                let _ = service.service_tools(true).await;
            }
            let _ = this.update(cx, |shell, cx| shell.finish_git_install(result, cx));
        })
        .detach();
    }

    /// An install that worked closes the dialog; the Git row follows the tools the service reads after it.
    fn finish_git_install(
        &mut self,
        result: Result<ExtensionInstalled, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(_) => self.git_install = None,
            Err(refusal) => {
                if let Some(install) = self.git_install.as_mut() {
                    install.sending = false;
                    install.error =
                        Some(extension_refusal_text(refusal.code(), &refusal.sentence()));
                }
            }
        }
        cx.notify();
    }

    /// Closes the Git install. An install already sent still finishes; its answer finds no dialog to show.
    pub(super) fn cancel_git_install(&mut self, cx: &mut Context<Self>) {
        self.git_install = None;
        cx.notify();
    }
}

/// Whether Install may be sent: a review was read, no install is on its way, and the vendor installer (when the review
/// runs one) is ticked.
pub(super) fn may_install(install: &GitInstall) -> bool {
    install
        .review
        .as_ref()
        .is_some_and(|review| !install.sending && (!review.runs_installer || install.run_installer))
}

/// The Git install dialog on screen, if any: one sentence on what Install does, the command and the technical
/// lines under Show details, and Install only when the review runs a vendor installer (`ReviewOutcome::Install`).
pub(super) fn dialog(shell: &Shell, weak: &WeakEntity<Shell>, cx: &App) -> Option<AnyElement> {
    let install = shell.git_install.as_ref()?;
    let theme = *cx.theme();
    let p = &theme.palette;
    let outcome = install
        .review
        .as_ref()
        .map(|review| review_outcome(review, &review.name));
    let runs_installer = matches!(outcome, Some(ReviewOutcome::Install { .. }));
    let title = outcome.as_ref().map_or_else(
        || "Install Git".to_owned(),
        |outcome| outcome.title().to_owned(),
    );
    let sentence = |text: &String| {
        div()
            .debug_selector(|| "git-install-sentence".to_owned())
            .text_style(TYPE_BODY)
            .text_color(p.text.primary)
            .child(text.clone())
    };
    let mut body = div().flex().flex_col().gap(px(SPACE_1));
    match &outcome {
        None if install.error.is_none() => {
            body = body.child(
                div()
                    .text_style(TYPE_BODY)
                    .text_color(p.text.secondary)
                    .child("Reading what installing Git does."),
            );
        }
        None => {}
        Some(ReviewOutcome::Install {
            sentence: text,
            command,
            ..
        }) => {
            body = body.child(sentence(text)).child(
                div()
                    .text_style(TYPE_MONO_SM)
                    .text_color(p.text.primary)
                    .child(command.clone()),
            );
        }
        Some(ReviewOutcome::Manual {
            sentence: text,
            commands,
            ..
        }) => {
            body = body.child(sentence(text));
            for command in commands {
                body = body.child(
                    div()
                        .text_style(TYPE_MONO_SM)
                        .text_color(p.text.primary)
                        .child(command.clone()),
                );
            }
        }
        Some(ReviewOutcome::Add { body: text, .. })
        | Some(ReviewOutcome::Update { sentence: text, .. })
        | Some(ReviewOutcome::Reinstall { sentence: text, .. }) => {
            body = body.child(sentence(text));
        }
    }
    if let Some(review) = &install.review {
        let (toggle, open) = (weak.clone(), install.details_open);
        body = body.child(details(
            "git-install-details",
            open,
            review_details(review),
            move |cx| {
                let _ = toggle.update(cx, |shell, cx| shell.set_git_install_details(!open, cx));
            },
            cx,
        ));
    }
    let mut dialog = Dialog::new("git-install", title)
        .open(true)
        .child(body)
        .busy(install.sending);
    dialog = if runs_installer {
        let ok = weak.clone();
        dialog
            .action("Install")
            .action_disabled(!may_install(install))
            .on_action(move |_, cx| {
                let _ = ok.update(cx, |shell, cx| shell.confirm_git_install(cx));
            })
    } else {
        let close = weak.clone();
        dialog.action("Close").on_action(move |_, cx| {
            let _ = close.update(cx, |shell, cx| shell.cancel_git_install(cx));
        })
    };
    let dismiss = weak.clone();
    dialog = dialog.on_dismiss(move |_, cx| {
        let _ = dismiss.update(cx, |shell, cx| shell.cancel_git_install(cx));
    });
    if install
        .review
        .as_ref()
        .is_some_and(|review| review.runs_installer)
    {
        let tick = weak.clone();
        let tick_box = Checkbox::new("git-install-run-installer", install.run_installer)
            .label("Run the vendor installer listed above")
            .on_change(move |checked, _, cx| {
                let _ = tick.update(cx, |shell, cx| {
                    shell.set_git_install_run_installer(checked, cx);
                });
            });
        dialog = dialog.child(
            div()
                .debug_selector(|| "git-install-run-installer".to_owned())
                .child(tick_box),
        );
    }
    if let Some(error) = &install.error {
        dialog = dialog.error(error.clone());
    }
    Some(dialog.into_any_element())
}
