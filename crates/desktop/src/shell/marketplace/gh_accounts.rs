//! GitHub CLI multi-account Connection section on the `massorca.gh` Marketplace item page.

use gpui::{AnyElement, App, Context, Global, SharedString, div, prelude::*, px};
use massorca_protocol::methods::hosted_review::{HostedReviewProgram, HostedReviewSignedIn};
use massorca_protocol::methods::hosted_services::{GhAccount, GhAccountsStatus, GhSwitchParams};
use massorca_ui::components::account_connection_list::{
    AccountConnectionList, AccountRow, AccountStatus,
};
use massorca_ui::components::button::ButtonVariant;
use massorca_ui::tokens::{SPACE_3, TYPE_BODY_SM};
use massorca_ui::{ActiveTheme, TextStyled};

use super::MarketplaceFrame;
use super::host_pick::effective_target;
use super::item::{alert, shell_button};
use crate::model::marketplace::{HostTarget, MarketplaceItemId, is_github_cli};
use crate::service::Refusal;
use crate::shell::Shell;

/// Cached `gh auth status` view state for the currently selected Marketplace host.
#[derive(Default)]
pub(super) struct GhAccountsState {
    host_key: Option<String>,
    request: u64,
    loading: bool,
    switching: Option<(String, String)>,
    status: Option<GhAccountsStatus>,
    error: Option<String>,
}

impl Global for GhAccountsState {}

impl GhAccountsState {
    #[cfg(test)]
    pub(super) fn status(&self) -> Option<&GhAccountsStatus> {
        self.status.as_ref()
    }
}

/// Drops cached GitHub CLI account state when switching Marketplace hosts.
pub(super) fn reset(cx: &mut App) {
    if cx.has_global::<GhAccountsState>() {
        *cx.global_mut::<GhAccountsState>() = GhAccountsState::default();
    }
}

impl Shell {
    /// Returns whether `id` refers to the GitHub CLI Marketplace item.
    pub(super) fn is_github_cli_item(&self, id: MarketplaceItemId) -> bool {
        self.model.marketplace().item(id).is_some_and(is_github_cli)
    }

    /// The host currently targeted by the Marketplace host picker.
    fn gh_accounts_host(&self) -> Option<String> {
        match effective_target(self.marketplace_pick.target(), &self.marketplace_offers) {
            HostTarget::Paired(name) => Some(name),
            HostTarget::Local => None,
        }
    }

    /// Reads all authenticated `gh` accounts for the picked host, optionally bypassing the short cache.
    pub(super) fn read_gh_accounts(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let host = self.gh_accounts_host();
        let req = {
            let state = cx.default_global::<GhAccountsState>();
            if state.host_key != host {
                state.host_key = host.clone();
                state.status = None;
                state.switching = None;
                state.error = None;
            }
            state.request += 1;
            state.loading = true;
            state.error = None;
            state.request
        };
        let Some(service) = self.service.clone() else {
            let state = cx.default_global::<GhAccountsState>();
            state.loading = false;
            state.error = Some("The service is not connected.".to_owned());
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let result: Result<GhAccountsStatus, Refusal> =
                service.gh_accounts(host.clone(), refresh).await;
            let _ = this.update(cx, |_shell, cx| {
                let state = cx.default_global::<GhAccountsState>();
                if state.request != req || state.host_key != host {
                    return;
                }
                state.loading = false;
                match result {
                    Ok(status) => {
                        state.status = Some(status);
                        state.error = None;
                    }
                    Err(refusal) => {
                        state.error = Some(refusal.sentence());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Switches the active GitHub CLI account on `host` to `login`, then updates the list.
    pub(super) fn switch_gh_account(
        &mut self,
        gh_host: String,
        login: String,
        cx: &mut Context<Self>,
    ) {
        let target_host = self.gh_accounts_host();
        let req = {
            let state = cx.default_global::<GhAccountsState>();
            if state.host_key != target_host {
                state.host_key = target_host.clone();
                state.status = None;
            }
            state.request += 1;
            state.switching = Some((gh_host.clone(), login.clone()));
            state.error = None;
            state.request
        };
        let Some(service) = self.service.clone() else {
            let state = cx.default_global::<GhAccountsState>();
            state.switching = None;
            state.error = Some("The service is not connected.".to_owned());
            cx.notify();
            return;
        };
        let params = GhSwitchParams {
            host: gh_host,
            login,
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: Result<GhAccountsStatus, Refusal> =
                service.switch_gh_account(target_host.clone(), params).await;
            let _ = this.update(cx, |_shell, cx| {
                let state = cx.default_global::<GhAccountsState>();
                if state.request != req || state.host_key != target_host {
                    return;
                }
                state.switching = None;
                match result {
                    Ok(status) => {
                        state.status = Some(status);
                        state.error = None;
                    }
                    Err(refusal) => {
                        state.error = Some(refusal.sentence());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn account_status(signed_in: HostedReviewSignedIn) -> AccountStatus {
    match signed_in {
        HostedReviewSignedIn::Yes => AccountStatus::SignedIn,
        HostedReviewSignedIn::No => AccountStatus::NeedsSignIn,
        HostedReviewSignedIn::Unknown => AccountStatus::Unknown,
    }
}

fn account_details(account: &GhAccount) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(protocol) = &account.protocol {
        parts.push(protocol.clone());
    }
    if !account.scopes.is_empty() {
        parts.push(account.scopes.join(", "));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn diagnostic_line(status: &GhAccountsStatus) -> Option<String> {
    let diag = status.diagnostic.trim();
    match (&status.version, diag.is_empty()) {
        (Some(version), false) => Some(format!("gh {version} · {diag}")),
        (Some(version), true) => Some(format!("gh {version}")),
        (None, false) => Some(diag.to_owned()),
        (None, true) => None,
    }
}

fn empty_copy(state: &GhAccountsState) -> &'static str {
    if state.loading {
        "Checking GitHub CLI accounts..."
    } else if matches!(
        state.status.as_ref().map(|s| s.program),
        Some(HostedReviewProgram::Missing)
    ) {
        "GitHub CLI (gh) is not installed on this host."
    } else {
        "No GitHub CLI accounts found. Sign in with `gh auth login`."
    }
}

/// Renders the Connection section body for `massorca.gh`.
pub(super) fn connection_body(frame: &MarketplaceFrame, cx: &App) -> AnyElement {
    let state = cx.try_global::<GhAccountsState>();
    let loading = state.is_some_and(|s| s.loading);
    let switching = state.and_then(|s| s.switching.as_ref());
    let busy_any = loading || switching.is_some();

    let refresh = shell_button(
        &frame.shell,
        "marketplace-gh-refresh",
        if loading { "Refreshing..." } else { "Refresh" },
        ButtonVariant::Secondary,
        move |shell, cx| shell.read_gh_accounts(true, cx),
    )
    .disabled(busy_any);

    let mut list = AccountConnectionList::new("marketplace-connection-gh")
        .empty(state.map_or("Checking GitHub CLI accounts...", empty_copy))
        .add_account(refresh);

    if let Some(status) = state.and_then(|s| s.status.as_ref()) {
        for account in &status.accounts {
            let is_switching =
                switching.is_some_and(|(h, l)| h == &account.host && l == &account.login);
            let mut row = AccountRow::new(
                SharedString::from(format!(
                    "marketplace-gh-account-{}-{}",
                    account.host, account.login
                )),
                account.login.clone(),
                account_status(account.signed_in),
            )
            .identity(account.host.clone())
            .busy(is_switching)
            .active(account.active);

            if let Some(details) = account_details(account) {
                row = row.used_by(details);
            }
            if !account.active && account.signed_in == HostedReviewSignedIn::Yes {
                let host = account.host.clone();
                let login = account.login.clone();
                let action = shell_button(
                    &frame.shell,
                    SharedString::from(format!(
                        "marketplace-gh-make-active-{}-{}",
                        account.host, account.login
                    )),
                    "Make active",
                    ButtonVariant::Secondary,
                    move |shell, cx| shell.switch_gh_account(host.clone(), login.clone(), cx),
                )
                .disabled(busy_any);
                row = row.make_active(action);
            }
            list = list.account(row);
        }
    }

    let mut body = div().flex().flex_col().gap(px(SPACE_3)).min_w_0();
    if let Some(message) = state.and_then(|s| s.error.as_deref()) {
        body = body.child(alert(message, cx));
    }
    if let Some(diag) = state
        .and_then(|s| s.status.as_ref())
        .and_then(diagnostic_line)
    {
        let p = &cx.theme().palette;
        body = body.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(diag),
        );
    }
    body.child(list).into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use massorca_protocol::methods::extensions::{
        ExtensionItem, ExtensionState, Listing, Risk, UninstallEffects,
    };
    use massorca_protocol::methods::hosted_review::{HostedReviewProgram, HostedReviewSignedIn};
    use massorca_protocol::methods::hosted_services::{GhAccount, GhAccountsStatus};

    use super::*;
    use crate::model::marketplace::MarketplaceItemId;
    use crate::model::navigation::MarketplacePage;
    use crate::service::{Command, ExtensionsRead, Refusal, ServicesCommand, StoreUpdate};
    use crate::shell::service_tests::{Rig, click, draw, rig};

    fn three_account_status(active_login: &str) -> GhAccountsStatus {
        GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: Some("2.63.0".to_owned()),
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![
                GhAccount {
                    host: "github.com".to_owned(),
                    login: "alice".to_owned(),
                    protocol: Some("https".to_owned()),
                    active: active_login == "alice",
                    signed_in: HostedReviewSignedIn::Yes,
                    scopes: vec!["repo".to_owned(), "read:org".to_owned()],
                },
                GhAccount {
                    host: "github.com".to_owned(),
                    login: "bob".to_owned(),
                    protocol: Some("ssh".to_owned()),
                    active: active_login == "bob",
                    signed_in: HostedReviewSignedIn::Yes,
                    scopes: vec!["gist".to_owned(), "repo".to_owned()],
                },
                GhAccount {
                    host: "github.com".to_owned(),
                    login: "carol".to_owned(),
                    protocol: Some("https".to_owned()),
                    active: active_login == "carol",
                    signed_in: HostedReviewSignedIn::Yes,
                    scopes: vec!["repo".to_owned()],
                },
            ],
            diagnostic: "Signed in as alice on github.com.".to_owned(),
        }
    }

    fn gh_cli_package() -> ExtensionItem {
        ExtensionItem {
            id: "massorca.gh".to_owned(),
            name: "GitHub CLI".to_owned(),
            description: "GitHub CLI for pull requests and account status.".to_owned(),
            version: "0.1.0".to_owned(),
            publisher: "massorca".to_owned(),
            state: ExtensionState::Available,
            installed: None,
            listing: Listing {
                category: "tools".to_owned(),
                ..crate::service::fixtures::base_listing()
            },
            permissions: Vec::new(),
            risk: Risk {
                ..crate::service::fixtures::base_risk()
            },
            readme: None,
            agents: Vec::new(),
            programs: Vec::new(),
            detected: Some(true),
            settings: Vec::new(),
            uninstall: UninstallEffects {
                ..crate::service::fixtures::base_uninstall_effects()
            },
            problem: None,
        }
    }

    fn seed_gh_item(rig: &Rig, cx: &mut gpui::VisualTestContext) -> MarketplaceItemId {
        let pkg = gh_cli_package();
        rig.updates
            .send(StoreUpdate::Extensions(ExtensionsRead {
                number: 1,
                installed: Ok(vec![pkg.clone()]),
                catalogue: Ok(vec![pkg]),
                history: Default::default(),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            shell
                .model
                .marketplace()
                .items
                .iter()
                .find(|item| is_github_cli(item))
                .expect("seeded massorca.gh item")
                .id
        })
    }

    #[gpui::test]
    fn github_cli_item_lists_three_accounts_switches_active_and_refreshes(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[]);
        let item_id = seed_gh_item(&rig, cx);
        rig.shell.update(cx, |shell, cx| {
            shell.open_marketplace(MarketplacePage::Item(item_id), cx);
        });
        cx.run_until_parked();

        match rig.script.next() {
            Some(Command::HostedServices {
                host: None,
                command:
                    ServicesCommand::GhAccounts {
                        refresh: false,
                        reply,
                    },
            }) => {
                let _ = reply.send(Ok(three_account_status("alice")));
            }
            _ => panic!("expected GhAccounts load"),
        }
        cx.run_until_parked();
        draw(cx);

        cx.read(|app| {
            let status = app
                .global::<GhAccountsState>()
                .status()
                .expect("accounts loaded");
            assert_eq!(status.accounts.len(), 3);
            assert!(status.accounts[0].active);
            assert!(!status.accounts[1].active);
        });

        click(cx, "button:marketplace-gh-make-active-github.com-bob");
        match rig.script.next() {
            Some(Command::HostedServices {
                host: None,
                command: ServicesCommand::GhSwitch { params, reply },
            }) => {
                assert_eq!(params.host, "github.com");
                assert_eq!(params.login, "bob");
                let _ = reply.send(Ok(three_account_status("bob")));
            }
            _ => panic!("expected GhSwitch command"),
        }
        cx.run_until_parked();
        draw(cx);

        cx.read(|app| {
            let status = app
                .global::<GhAccountsState>()
                .status()
                .expect("updated accounts");
            assert!(!status.accounts[0].active);
            assert!(status.accounts[1].active);
        });

        click(cx, "button:marketplace-gh-refresh");
        match rig.script.next() {
            Some(Command::HostedServices {
                host: None,
                command:
                    ServicesCommand::GhAccounts {
                        refresh: true,
                        reply,
                    },
            }) => {
                let _ = reply.send(Err(Refusal::unavailable("gh timed out")));
            }
            _ => panic!("expected GhAccounts refresh=true"),
        }
        cx.run_until_parked();
        draw(cx);

        cx.read(|app| {
            let state = app.global::<GhAccountsState>();
            assert!(
                state
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("timed out"))
            );
        });
    }
}
