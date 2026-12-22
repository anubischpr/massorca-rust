//! The update checks of installed packages (decision 0062) and host programs / agent CLIs
//! (decision 0265). A folder or archive package is inspected once per read of the lists; a review
//! whose sha256 differs from the installed one lists the package on Updates with that review's
//! version, and its Update button sends `extensions.update` with that review's consent. When the
//! service advertises `extensions-program-updates/1`, a cached CLI update check also runs on each
//! read, and manual "Check for updates" actions force a fresh check.

use std::collections::BTreeMap;

use gpui::{App, Context};
use massorca_protocol::methods::extensions::{
    ExtensionInstalled, ExtensionItem, ExtensionReview, ExtensionUpdateParams,
    ProgramUpdateCheckState, ProgramUpdateStatus, ProgramUpdatesCheckResult, SourceKind,
};
use massorca_ui::components::toast::{ToastKind, ToastSpec, Toasts};

use crate::model::marketplace::{HostTarget, MarketplaceItemId};
use crate::model::navigation::MarketplacePage;
use crate::service::Refusal;
use crate::shell::Shell;

/// The check of the read that ran last, the review each checked dir/file package returned, and the
/// latest CLI program update statuses keyed by package id.
#[derive(Debug, Default)]
pub(in crate::shell) struct UpdateChecks {
    read: Option<u64>,
    reviews: BTreeMap<String, ExtensionReview>,
    program_updates: BTreeMap<String, ProgramUpdateStatus>,
    checking_program_updates: bool,
}

impl UpdateChecks {
    /// The packages a new read needs inspected, each with the source to inspect it at; None for a read already checked.
    /// A package no longer installed loses its review and CLI update status.
    pub(in crate::shell) fn begin(
        &mut self,
        read: u64,
        installed: &[ExtensionItem],
    ) -> Option<Vec<(String, String)>> {
        if self.read == Some(read) {
            return None;
        }
        self.read = Some(read);
        let checks: Vec<(String, String)> = installed
            .iter()
            .filter_map(|entry| Some((entry.id.clone(), inspect_source(entry)?)))
            .collect();
        self.reviews
            .retain(|package, _| checks.iter().any(|(id, _)| id == package));
        self.program_updates
            .retain(|package, _| installed.iter().any(|entry| &entry.id == package));
        Some(checks)
    }

    pub(super) fn program_update(&self, package: &str) -> Option<&ProgramUpdateStatus> {
        self.program_updates.get(package)
    }

    pub(super) fn is_checking_program_updates(&self) -> bool {
        self.checking_program_updates
    }

    pub(super) fn has_package_update(&self, entry: &ExtensionItem) -> bool {
        let Some(installed) = entry.installed.as_ref() else {
            return false;
        };
        self.reviews
            .get(&entry.id)
            .is_some_and(|review| review.sha256 != installed.sha256)
    }

    fn held_reviews(&self) -> Vec<ExtensionReview> {
        self.reviews.values().cloned().collect()
    }
}

/// Inserts a batch of CLI update statuses into `target`, preferring `UpdateAvailable` if a package
/// reports multiple programs.
fn merge_program_statuses(
    target: &mut BTreeMap<String, ProgramUpdateStatus>,
    items: Vec<ProgramUpdateStatus>,
) {
    for status in items {
        let replace = match target.get(&status.id) {
            None => true,
            Some(existing) => {
                existing.status != ProgramUpdateCheckState::UpdateAvailable
                    || status.status == ProgramUpdateCheckState::UpdateAvailable
            }
        };
        if replace {
            target.insert(status.id.clone(), status);
        }
    }
}

impl Shell {
    /// Starts the inspects of a new read in the background, plus a cached CLI program update check
    /// when the connected local service advertises `extensions-program-updates/1`.
    pub(in crate::shell) fn start_update_checks(
        &mut self,
        read: u64,
        checks: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        for (package, source) in checks {
            let service = service.clone();
            cx.spawn(async move |this, cx| {
                let result = service.inspect_extension(source).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.finish_update_check(read, package, result, cx)
                });
            })
            .detach();
        }
        let store = self.store.read(cx);
        if !store.is_sample() && store.state().program_updates {
            let service = service.clone();
            cx.spawn(async move |this, cx| {
                let result = service.check_program_updates(None, false).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.finish_program_updates_check(Some(read), None, false, result, cx)
                });
            })
            .detach();
        }
    }

    /// Whether an item's menu can offer "Check for updates": only installed local packages on a
    /// connected non-sample service when either CLI update checks are offered or the package is
    /// installed from a folder/archive.
    pub(super) fn can_check_updates(&self, item: MarketplaceItemId, cx: &App) -> bool {
        if self.service.is_none()
            || self.store.read(cx).is_sample()
            || self.paired_host_of(item).is_some()
        {
            return false;
        }
        let Some(entry) = self
            .model
            .marketplace()
            .item(item)
            .filter(|found| found.state.is_installed())
            .and_then(|found| found.extension.as_deref())
        else {
            return false;
        };
        self.store.read(cx).state().program_updates || inspect_source(entry).is_some()
    }

    /// Triggers a forced refresh of CLI program updates and dir:/file: package inspects for either
    /// one package (`Some(item)`) or all installed packages (`None`, from the Updates header).
    pub(super) fn check_marketplace_updates(
        &mut self,
        item: Option<MarketplaceItemId>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if self.store.read(cx).is_sample() || self.shown_target() != HostTarget::Local {
            return;
        }
        if item.is_some_and(|id| self.paired_host_of(id).is_some()) {
            return;
        }
        let package_filter = match item {
            Some(id) => match self.package_of(id) {
                Some(pkg) => Some(pkg),
                None => return,
            },
            None => None,
        };
        let (installed, _) = self.store.read(cx).state().extension_lists();
        let dir_file_checks: Vec<(String, String)> = installed
            .iter()
            .filter(|entry| {
                package_filter
                    .as_deref()
                    .is_none_or(|target| entry.id == target)
            })
            .filter_map(|entry| Some((entry.id.clone(), inspect_source(entry)?)))
            .collect();
        let read = *self.marketplace_updates.read.get_or_insert(0);
        for (package, source) in &dir_file_checks {
            let service = service.clone();
            let package = package.clone();
            let source = source.clone();
            cx.spawn(async move |this, cx| {
                let result = service.inspect_extension(source).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.finish_update_check(read, package, result, cx)
                });
            })
            .detach();
        }
        if self.store.read(cx).state().program_updates {
            self.marketplace_updates.checking_program_updates = true;
            cx.notify();
            let target = package_filter.clone();
            cx.spawn(async move |this, cx| {
                let result = service.check_program_updates(target.clone(), true).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.finish_program_updates_check(None, target, true, result, cx)
                });
            })
            .detach();
        } else if dir_file_checks.is_empty() {
            Toasts::show(
                cx,
                ToastSpec::new(ToastKind::Info, "Everything is up to date."),
            );
            cx.notify();
        }
    }

    /// Forces a silent refresh of CLI update status for a single package after a program update
    /// finishes, so the Updates view clears immediately.
    pub(super) fn refresh_program_update_for(&mut self, package: String, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let store = self.store.read(cx);
        if store.is_sample() || !store.state().program_updates {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = service
                .check_program_updates(Some(package.clone()), true)
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_program_updates_check(None, Some(package), false, result, cx)
            });
        })
        .detach();
    }

    fn finish_program_updates_check(
        &mut self,
        expected_read: Option<u64>,
        package_filter: Option<String>,
        notify_user: bool,
        result: Result<ProgramUpdatesCheckResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if let Some(read) = expected_read
            && self.marketplace_updates.read != Some(read)
        {
            return;
        }
        if notify_user {
            self.marketplace_updates.checking_program_updates = false;
        }
        match result {
            Ok(checked) => {
                if let Some(pkg) = package_filter.as_deref() {
                    self.marketplace_updates.program_updates.remove(pkg);
                } else {
                    self.marketplace_updates.program_updates.clear();
                }
                let updates_found = checked
                    .items
                    .iter()
                    .filter(|status| status.status == ProgramUpdateCheckState::UpdateAvailable)
                    .count();
                merge_program_statuses(
                    &mut self.marketplace_updates.program_updates,
                    checked.items,
                );
                self.marketplace
                    .follow_program_updates(&self.marketplace_updates.program_updates);
                self.show_marketplace(cx);
                if notify_user {
                    let message = match updates_found {
                        0 => "Everything is up to date.".to_owned(),
                        1 => "1 update available.".to_owned(),
                        count => format!("{count} updates available."),
                    };
                    Toasts::show(cx, ToastSpec::new(ToastKind::Info, message));
                }
            }
            Err(refusal) => {
                if notify_user {
                    Toasts::show(cx, ToastSpec::new(ToastKind::Error, refusal.sentence()));
                }
            }
        }
        cx.notify();
    }

    /// Keeps a checked package's review, or drops it when its inspect was refused, and offers the updates again.
    fn finish_update_check(
        &mut self,
        read: u64,
        package: String,
        result: Result<ExtensionReview, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if self.marketplace_updates.read != Some(read) {
            return;
        }
        match result {
            Ok(review) => {
                self.marketplace_updates.reviews.insert(package, review);
            }
            Err(_) => {
                self.marketplace_updates.reviews.remove(&package);
            }
        }
        self.marketplace
            .follow_update_reviews(&self.marketplace_updates.held_reviews());
        self.show_marketplace(cx);
        cx.notify();
    }

    /// Routes a card's Update button: dir:/file: package updates go through `update_package`, while
    /// CLI program updates open the explicit `open_program_update` review dialog.
    pub(super) fn run_card_update(&mut self, item: MarketplaceItemId, cx: &mut Context<Self>) {
        let is_package_update = self
            .model
            .marketplace()
            .item(item)
            .and_then(|found| found.extension.as_deref())
            .is_some_and(|entry| self.marketplace_updates.has_package_update(entry));
        if is_package_update {
            self.update_package(item, cx);
        } else if self.updatable_program(item, cx).is_some() {
            self.open_program_update(item, cx);
        } else {
            self.update_package(item, cx);
        }
    }

    /// The Update button: sends `extensions.update` with the consent of the review the check kept. A refusal opens the
    /// item page, where its sentence is shown; a change that worked arrives as a new read and is checked again.
    pub(super) fn update_package(&mut self, item: MarketplaceItemId, cx: &mut Context<Self>) {
        // Update checks run on This computer only, so a paired host's package is not updated from here yet.
        if self.paired_host_of(item).is_some() {
            return;
        }
        let Some(package) = self.package_of(item) else {
            return;
        };
        let Some(review) = self.marketplace_updates.reviews.get(&package).cloned() else {
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        let archive = self
            .model
            .marketplace()
            .item(item)
            .and_then(|found| found.extension.as_deref())
            .and_then(|entry| entry.installed.as_ref())
            .is_some_and(|installed| installed.source.kind == SourceKind::File);
        let params = ExtensionUpdateParams {
            id: package,
            consent: Some(review.consent),
            sha256: archive.then_some(review.sha256),
            agent_token: None,
        };
        self.marketplace_item_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.update_extension(params).await;
            let _ = this.update(cx, |shell, cx| shell.finish_update(item, result, cx));
        })
        .detach();
    }

    fn finish_update(
        &mut self,
        item: MarketplaceItemId,
        result: Result<ExtensionInstalled, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let refused = result.is_err();
        self.finish_package_change(item, result.map(|_| ()), cx);
        if refused {
            self.open_marketplace(MarketplacePage::Item(item), cx);
        }
    }
}

/// The source `extensions.inspect` reads a checked package at: its folder or archive. A built-in package refreshes at
/// service start, and a source this build does not know has no check, so both give None.
fn inspect_source(entry: &ExtensionItem) -> Option<String> {
    let source = &entry.installed.as_ref()?.source;
    match source.kind {
        SourceKind::Dir => Some(format!("dir:{}", source.reference)),
        SourceKind::File => Some(format!("file:{}", source.reference)),
        SourceKind::Catalogue | SourceKind::Unknown => None,
    }
}
