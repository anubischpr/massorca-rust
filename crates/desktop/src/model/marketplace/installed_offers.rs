//! What an installed row's More menu offers: only the actions that work for its item (teams-extensions-settings.md 7.4).

use super::types::{MarketplaceItem, MarketplaceSnapshot};

/// Each More menu action, offered only when it works for the item now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowOffers {
    /// Checks for package or CLI updates on demand.
    pub check_updates: bool,
    /// Updates a host program or agent CLI (decision 0151 / 0265).
    pub update: bool,
    /// Reinstalls a host program MassOrca installed, when the service offers it (decision 0155).
    pub reinstall: bool,
    /// Rolls back to the version an update replaced, when the service keeps it.
    pub rollback: bool,
    /// Shows the package's run log.
    pub log: bool,
    /// Removes the item: a package on a connected service, or any sample item while nothing is connected.
    pub remove: bool,
}

/// The offers of one installed item. `updatable`, `reinstallable`, and `checkable` are its program update,
/// reinstall, and update-check eligibility; `connected` is whether a service answers, since only a service
/// can change the packages it lists.
pub fn row_offers(
    item: &MarketplaceItem,
    snapshot: &MarketplaceSnapshot,
    updatable: bool,
    reinstallable: bool,
    checkable: bool,
    connected: bool,
) -> RowOffers {
    let package = item.extension.is_some();
    RowOffers {
        check_updates: package && connected && checkable,
        update: updatable,
        reinstall: reinstallable,
        rollback: package && snapshot.rollback_offered && item.previous_version.is_some(),
        log: package && snapshot.log_offered,
        remove: package || !connected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::marketplace::extension_items::tests::{items, package};
    use massorca_protocol::methods::extensions::ExtensionState;

    fn snapshot(rollback: bool, log: bool) -> MarketplaceSnapshot {
        MarketplaceSnapshot {
            rollback_offered: rollback,
            log_offered: log,
            ..MarketplaceSnapshot::default()
        }
    }

    fn installed_package() -> MarketplaceItem {
        let entry = package("acme.notes", "extensions", ExtensionState::Enabled);
        items(&[entry], &[], &[]).remove(0)
    }

    #[test]
    fn a_package_offers_only_what_the_service_can_do() {
        let mut item = installed_package();
        item.previous_version = Some("0.9.0".to_owned());
        let offers = row_offers(&item, &snapshot(true, true), false, false, true, true);
        assert_eq!(
            offers,
            RowOffers {
                check_updates: true,
                update: false,
                reinstall: false,
                rollback: true,
                log: true,
                remove: true,
            }
        );
        let plain = row_offers(&item, &snapshot(false, false), false, false, false, true);
        assert!(!plain.check_updates && !plain.rollback && !plain.log && plain.remove);
    }

    #[test]
    fn an_agent_without_a_package_cannot_be_removed_or_logged_on_a_connected_service() {
        let mut item = installed_package();
        item.extension = None;
        item.previous_version = Some("0.9.0".to_owned());
        let offers = row_offers(&item, &snapshot(true, true), false, false, true, true);
        assert_eq!(offers, RowOffers::default());
    }

    #[test]
    fn a_sample_item_stays_removable_while_nothing_is_connected() {
        let mut item = installed_package();
        item.extension = None;
        let offers = row_offers(&item, &snapshot(true, true), false, false, true, false);
        assert!(offers.remove);
        assert!(!offers.check_updates);
    }

    #[test]
    fn update_follows_the_program_update_check() {
        let item = installed_package();
        assert!(
            row_offers(
                &item,
                &MarketplaceSnapshot::default(),
                true,
                false,
                false,
                true
            )
            .update
        );
    }

    #[test]
    fn reinstall_follows_the_reinstall_check() {
        let item = installed_package();
        assert!(
            row_offers(
                &item,
                &MarketplaceSnapshot::default(),
                false,
                true,
                false,
                true
            )
            .reinstall
        );
        assert!(
            !row_offers(
                &item,
                &MarketplaceSnapshot::default(),
                false,
                false,
                false,
                true
            )
            .reinstall
        );
    }
}
