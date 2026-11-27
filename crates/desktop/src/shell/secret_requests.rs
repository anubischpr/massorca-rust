//! Answers to the secret requests the vault page lists and the cards of agent transcripts draw (decision 0071). A request is
//! answered by storing a value in the Add dialog, with its name and scope set; by linking its name to a scope that already
//! owns it; or by declining it. The value goes to the service once, as Add sends it. The request resolves at the service,
//! and its card changes when the vault is read again.

use gpui::{Context, Window};
use massorca_protocol::methods::secrets::{SecretDecline, SecretLink};
use massorca_ui::components::secret_request_card::{SecretAction, SecretFocus};
use massorca_ui::components::transcript::TranscriptRow;

use super::Shell;
use crate::model::navigation::Page;
use crate::model::remote_sessions::host_label_of_session;
use crate::model::secret_form::refusal_sentence;
use crate::model::secret_requests::{RequestRow, request_rows};
use crate::model::settings_sections::SettingsSection;
use crate::model::transcript_secret_cards::{SecretCard, session_secret_rows};
use crate::service::Refusal;

impl Shell {
    /// Opens the Add dialog for request `id`, with its name and scope set.
    pub(super) fn open_request_secret(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(row) = self.request_row(id, cx) {
            self.open_add_for_request(&row, cx);
        }
    }

    /// Links request `id`'s name in its scope to the owned secret of `owner`, which answers the request.
    pub(super) fn link_request(&mut self, id: &str, owner: &str, cx: &mut Context<Self>) {
        let (Some(service), Some(row)) = (self.service.clone(), self.request_row(id, cx)) else {
            return;
        };
        let params = SecretLink {
            scope: row.scope.clone(),
            name: row.name.clone(),
            from_scope: owner.to_owned(),
        };
        let (id, name) = (row.id, row.name);
        cx.spawn(async move |this, cx| {
            let result = service.secret_link(params).await.map(drop);
            let _ = this.update(cx, |shell, cx| {
                shell.request_answered(&id, &name, result, cx)
            });
        })
        .detach();
    }

    /// Declines request `id`. No secret changes.
    pub(super) fn decline_request(&mut self, id: &str, cx: &mut Context<Self>) {
        let (Some(service), Some(row)) = (self.service.clone(), self.request_row(id, cx)) else {
            return;
        };
        let params = SecretDecline {
            request: row.id.clone(),
        };
        let (id, name) = (row.id, row.name);
        cx.spawn(async move |this, cx| {
            let result = service.secret_decline(params).await.map(drop);
            let _ = this.update(cx, |shell, cx| {
                shell.request_answered(&id, &name, result, cx)
            });
        })
        .detach();
    }

    pub(super) fn request_row(&self, id: &str, cx: &Context<Self>) -> Option<RequestRow> {
        let state = self.store.read(cx).state();
        request_rows(&state.secrets, &state.projects)
            .into_iter()
            .find(|row| row.id == id)
    }

    /// The service's answer to an action on request `id`: a refusal shows on that request's card, success clears it.
    fn request_answered(
        &mut self,
        id: &str,
        name: &str,
        result: Result<(), Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.request_notice = result
            .err()
            .map(|refusal| (id.to_owned(), refusal_sentence(&refusal, name)));
        cx.notify();
    }

    /// The secret cards of session `session`'s transcript, from the requests the store holds. `agent` names the asker.
    /// Each card carries its request's focus handles.
    pub(super) fn session_secret_cards(
        &mut self,
        session: &str,
        agent: &str,
        cx: &mut Context<Self>,
    ) -> Vec<SecretCard> {
        let mut cards = {
            let state = self.store.read(cx).state();
            let entering = self
                .vault_dialog
                .as_ref()
                .and_then(|dialog| dialog.request.as_deref());
            let host = host_label_of_session(&state, session);
            session_secret_rows(
                &state.secrets,
                &state.projects,
                session,
                agent,
                &host,
                self.request_notice.as_ref(),
                entering,
            )
        };
        for card in &mut cards {
            if let TranscriptRow::Secret { secret, .. } = &mut card.row {
                secret.focus = Some(self.secret_focus_for(&secret.request_id, cx));
            }
        }
        cards
    }

    /// The focus handles of request `request`'s card, made the first time the card is drawn.
    fn secret_focus_for(&mut self, request: &str, cx: &mut Context<Self>) -> SecretFocus {
        self.secret_focus
            .entry(request.to_owned())
            .or_insert_with(|| SecretFocus {
                control: cx.focus_handle(),
                card: cx.focus_handle(),
            })
            .clone()
    }

    /// Moves focus when request `request`'s Add dialog closes: to its Add or Retry button while the request is still
    /// pending and no save or link answered it, and otherwise to its card, which stays in place as the row it settles to.
    pub(super) fn return_secret_focus(
        &self,
        request: &str,
        answered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(focus) = self.secret_focus.get(request).cloned() else {
            return;
        };
        let pending = self.request_row(request, cx).is_some();
        let target = if pending && !answered {
            focus.control
        } else {
            focus.card
        };
        target.focus(window, cx);
    }

    /// Answers a press on a secret card: Add and Retry open the Add dialog for request `id`, Decline declines it, and
    /// Open vault opens the vault.
    pub(super) fn secret_card_action(
        &mut self,
        id: &str,
        action: SecretAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            SecretAction::Add | SecretAction::Retry => self.open_request_secret(id, cx),
            SecretAction::Decline => self.decline_request(id, cx),
            SecretAction::OpenVault => self.open_vault(cx),
        }
    }

    /// Opens Settings at its vault section, where the secrets are listed.
    fn open_vault(&mut self, cx: &mut Context<Self>) {
        self.model.open_page(Page::Settings);
        self.settings.section = SettingsSection::Vault;
        cx.notify();
    }
}
