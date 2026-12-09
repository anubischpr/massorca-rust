//! Reinstall of a host program MassOrca installed (decision 0155). It reuses the install review dialog: the service
//! reports the commands, and Reinstall sends exactly that review's consent.

use super::InstallReview;
use crate::model::marketplace::{MarketplaceItemId, extension_refusal_text, reinstallable_program};
use crate::service::Refusal;
use crate::shell::Shell;
use gpui::{App, Context};
use massorca_protocol::methods::extensions::{
    ProgramReinstallParams, ProgramReinstallReview, ProgramReinstalled,
};

impl Shell {
    /// The host program Reinstall acts on for `item`, when the service offers it and MassOrca installed the program.
    pub(super) fn reinstallable_program(
        &self,
        item: MarketplaceItemId,
        cx: &App,
    ) -> Option<String> {
        let offered = self.store.read(cx).state().program_reinstall;
        let found = self.model.marketplace().item(item)?;
        reinstallable_program(found, offered, std::env::consts::OS)
    }

    /// Opens the reinstall review and asks the service what the reinstall would run. Nothing runs until Reinstall.
    pub(super) fn open_program_reinstall(
        &mut self,
        item: MarketplaceItemId,
        cx: &mut Context<Self>,
    ) {
        let Some(program) = self.reinstallable_program(item, cx) else {
            return;
        };
        let (Some(service), Some(package)) = (
            self.service.clone(),
            self.model
                .marketplace()
                .item(item)
                .and_then(|found| found.extension.as_deref())
                .map(|entry| entry.id.clone()),
        ) else {
            return;
        };
        self.marketplace_review = Some(InstallReview {
            item: Some(item),
            source: format!("catalogue:{package}"),
            review: None,
            run_installer: false,
            details_open: false,
            sending: false,
            error: None,
            program: Some(program.clone()),
            update: None,
            reinstall: None,
            reinstalling: true,
            staging_id: None,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.review_program_reinstall(package, program).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_reinstall_review(item, result, cx)
            });
        })
        .detach();
    }

    fn finish_reinstall_review(
        &mut self,
        item: MarketplaceItemId,
        result: Result<ProgramReinstallReview, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = self
            .marketplace_review
            .as_mut()
            .filter(|dialog| dialog.item == Some(item) && dialog.reinstalling)
        {
            match result {
                Ok(review) => dialog.reinstall = Some(review),
                Err(refusal) => {
                    dialog.error =
                        Some(extension_refusal_text(refusal.code(), &refusal.sentence()));
                }
            }
        }
        cx.notify();
    }

    /// Reinstall, pressed on a review that was read: sends that review's consent.
    pub(super) fn confirm_program_reinstall(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(dialog) = self.marketplace_review.as_mut() else {
            return;
        };
        let (Some(item), Some(review)) = (dialog.item, dialog.reinstall.as_ref()) else {
            return;
        };
        if dialog.sending {
            return;
        }
        let params = ProgramReinstallParams {
            id: review.id.clone(),
            program: review.program.clone(),
            consent: Some(review.consent.clone()),
            agent_token: None,
        };
        dialog.sending = true;
        dialog.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.reinstall_program(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_program_reinstall(item, result, cx)
            });
        })
        .detach();
    }

    fn finish_program_reinstall(
        &mut self,
        item: MarketplaceItemId,
        result: Result<ProgramReinstalled, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let open = |shell: &Shell| {
            shell
                .marketplace_review
                .as_ref()
                .is_some_and(|dialog| dialog.item == Some(item) && dialog.reinstalling)
        };
        match result {
            Ok(_) if open(self) => self.marketplace_review = None,
            Ok(_) => {}
            Err(refusal) => {
                if let Some(dialog) = self
                    .marketplace_review
                    .as_mut()
                    .filter(|dialog| dialog.item == Some(item) && dialog.reinstalling)
                {
                    dialog.sending = false;
                    dialog.error =
                        Some(extension_refusal_text(refusal.code(), &refusal.sentence()));
                }
            }
        }
        cx.notify();
    }
}
