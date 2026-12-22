//! The Marketplace of a connected service: its agent kinds, as `agent.kinds` lists them, and its extension packages
//! (decision 0062). Agent kinds stay as they are; extension items are added beside them.

use std::collections::BTreeMap;

use massorca_protocol::methods::agents::{AccountSummary, AgentKind, PackageState};
use massorca_protocol::methods::extensions::{ExtensionItem, ExtensionReview, ProgramUpdateStatus};

use super::service_accounts::ServiceAccounts;

use super::HostTarget;
use super::extension_items::{
    ExtensionIds, banner_prompts, extension_items, permissions_text, provides_agent, source_of,
    state_of as package_state, update_version,
};
use super::run_log::kept_version;
use super::source::{MarketplaceSource, SourceError};
use super::types::{
    Host, HostId, HostState, ItemKind, ItemState, MarketplaceItem, MarketplaceItemId,
    MarketplaceSnapshot,
};
use crate::service::{ExtensionHistory, Refusal};

/// The Marketplace a connected service makes up. It is empty until a connect reads its lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServiceMarketplace {
    /// The host the lists belong to: This computer, or a paired host.
    host: HostTarget,
    snapshot: MarketplaceSnapshot,
    kinds: Vec<AgentKind>,
    installed: Vec<ExtensionItem>,
    catalogue: Vec<ExtensionItem>,
    /// The current update checks: each installed package's review, from the last read.
    reviews: Vec<ExtensionReview>,
    /// The latest CLI program update check results, keyed by package id.
    program_updates: BTreeMap<String, ProgramUpdateStatus>,
    /// What the service offers for rollback and the run log, and each installed package's runs.
    history: ExtensionHistory,
    ids: ExtensionIds,
    /// The accounts of every kind, as the service lists them.
    accounts: ServiceAccounts,
}

impl ServiceMarketplace {
    /// Builds the snapshot from the lists it holds: the agent items first, then the extension items.
    fn rebuild(&mut self) {
        let base = agent_snapshot_on(&self.host, &self.kinds);
        let kind_ids: Vec<String> = self.kinds.iter().map(|kind| kind.id.clone()).collect();
        let host = self.host.id();
        let extensions = extension_items(
            &self.installed,
            &self.catalogue,
            &kind_ids,
            &mut self.ids,
            &self.reviews,
            &self.program_updates,
        )
        .into_iter()
        .map(|item| MarketplaceItem {
            host: host.clone(),
            ..item
        });
        let agents = base.items.into_iter().map(|agent| {
            with_package(
                agent,
                &self.installed,
                &self.catalogue,
                &self.reviews,
                &self.program_updates,
            )
        });
        let items = agents
            .chain(extensions)
            .map(|item| with_kept_version(item, &self.history))
            .collect();
        self.snapshot = MarketplaceSnapshot {
            items,
            rollback_offered: self.history.rollback_offered,
            log_offered: self.history.log_offered,
            points: self.history.points.clone(),
            ..base
        };
    }
}

/// Names the version a rollback of an installed item restores, from the run log of its package, and summarizes
/// registered extension point counts when `adds` is empty.
fn with_kept_version(mut item: MarketplaceItem, history: &ExtensionHistory) -> MarketplaceItem {
    if let Some(entry) = item.extension.as_deref() {
        item.previous_version = history
            .runs
            .get(&entry.id)
            .and_then(|runs| kept_version(runs));
        if item.adds.is_empty()
            && let Some(owner) = history
                .points
                .owners
                .iter()
                .find(|owner| owner.owner.strip_prefix("ext:") == Some(entry.id.as_str()))
        {
            item.adds = super::item_page::point_add_summaries(owner);
        }
    }
    item
}

impl ServiceMarketplace {
    /// The Marketplace of a paired host: its items are the host's, shown under the host's name.
    pub fn of_paired_host(name: &str) -> Self {
        Self {
            host: HostTarget::Paired(name.to_owned()),
            ..Self::default()
        }
    }
}

/// Gives an agent item the package its kind names, the installed one before the catalogue's, so the item's install,
/// switch and removal go to that package and its state is the package's. An agent kind with no package is unchanged.
fn with_package(
    mut agent: MarketplaceItem,
    installed: &[ExtensionItem],
    catalogue: &[ExtensionItem],
    reviews: &[ExtensionReview],
    program_updates: &BTreeMap<String, ProgramUpdateStatus>,
) -> MarketplaceItem {
    let Some(kind) = agent.agent_kind.as_deref() else {
        return agent;
    };
    let package = installed
        .iter()
        .chain(catalogue)
        .find(|entry| provides_agent(entry, kind));
    if let Some(entry) = package {
        agent.state = package_state(entry.state, update_version(entry, reviews, program_updates));
        // The kind carries only its name; what the page shows about the package comes from the package.
        agent.examples = banner_prompts(entry);
        agent.permissions = permissions_text(&entry.permissions);
        agent.source_url = source_of(entry);
        agent.has_settings = !entry.settings.is_empty();
        agent.extension = Some(Box::new(entry.clone()));
    }
    agent
}

/// The Marketplace snapshot for the agent kinds This computer's service lists, in the order it lists them.
pub fn agent_snapshot(kinds: &[AgentKind]) -> MarketplaceSnapshot {
    agent_snapshot_on(&HostTarget::Local, kinds)
}

/// The Marketplace snapshot for the agent kinds one host lists, in the order it lists them.
fn agent_snapshot_on(host: &HostTarget, kinds: &[AgentKind]) -> MarketplaceSnapshot {
    let id = host.id();
    MarketplaceSnapshot {
        items: kinds
            .iter()
            .enumerate()
            .map(|(index, kind)| agent_item(index, kind, id.clone()))
            .collect(),
        hosts: vec![Host {
            id,
            name: host_name(host),
            state: HostState::Connected,
        }],
        accounts: Vec::new(),
        sign_in: None,
        default_agent_available: false,
        rollback_offered: false,
        log_offered: false,
        points: Default::default(),
    }
}

/// The name a host's items are shown under: This computer's service, or the paired host's name.
fn host_name(host: &HostTarget) -> String {
    match host {
        HostTarget::Local => "MassOrca service".to_owned(),
        HostTarget::Paired(name) => name.clone(),
    }
}

/// One agent kind as a Marketplace item. Its install state is the package's; `detected` only says the
/// program was found on this computer, which is information rather than an install.
fn agent_item(index: usize, kind: &AgentKind, host: HostId) -> MarketplaceItem {
    // The service's own kinds have owner `core`; a profile's file reports `user`.
    let publisher = match kind.owner.as_str() {
        "core" => "MassOrca",
        "user" => "This profile",
        _ => "Extension",
    };
    MarketplaceItem {
        id: MarketplaceItemId(u32::try_from(index + 1).unwrap_or(u32::MAX)),
        kind: ItemKind::Agent,
        name: kind.name.clone(),
        publisher: publisher.to_owned(),
        third_party: kind.owner != "core",
        version: kind.package.version.clone().unwrap_or_default(),
        description: format!(
            "Starts {} sessions from MassOrca and lets you pick it in the model picker.",
            kind.name
        ),
        adds: vec!["Agent in the model picker".to_owned()],
        state: state_of(kind),
        host,
        developer: publisher.to_owned(),
        category: "Agent".to_owned(),
        permissions: None,
        found_on_this_pc: kind.detected.then(|| format!("{} (detected)", kind.name)),
        examples: Vec::new(),
        agent_kind: Some(kind.id.clone()),
        source_url: String::new(),
        previous_version: None,
        has_settings: false,
        extension: None,
    }
}

/// A kind's package as its item state: an installed package is on or off, an available one is not installed.
fn state_of(kind: &AgentKind) -> ItemState {
    match kind.package.state {
        PackageState::Enabled => ItemState::Installed {
            enabled: true,
            update: None,
        },
        PackageState::Disabled => ItemState::Installed {
            enabled: false,
            update: None,
        },
        PackageState::Available | PackageState::Unknown => ItemState::NotInstalled,
    }
}

impl MarketplaceSource for ServiceMarketplace {
    fn snapshot(&self) -> MarketplaceSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.accounts = self.accounts.rows().to_vec();
        snapshot
    }

    fn follow_accounts(
        &mut self,
        accounts: &BTreeMap<String, Result<Vec<AccountSummary>, Refusal>>,
    ) {
        self.accounts.follow(accounts);
    }

    fn service_account(&self, account: super::types::AccountId) -> Option<(String, String)> {
        self.accounts.key(account)
    }

    fn account_number(&mut self, kind: &str, account: &str) -> Option<super::types::AccountId> {
        Some(self.accounts.number(kind, account))
    }

    fn follow_agent_kinds(&mut self, kinds: &[AgentKind]) {
        self.kinds = kinds.to_vec();
        self.rebuild();
    }

    fn follow_extensions(&mut self, installed: &[ExtensionItem], catalogue: &[ExtensionItem]) {
        self.installed = installed.to_vec();
        self.catalogue = catalogue.to_vec();
        self.rebuild();
    }

    fn follow_update_reviews(&mut self, reviews: &[ExtensionReview]) {
        self.reviews = reviews.to_vec();
        self.rebuild();
    }

    fn follow_program_updates(&mut self, updates: &BTreeMap<String, ProgramUpdateStatus>) {
        self.program_updates = updates.clone();
        self.rebuild();
    }

    fn follow_history(&mut self, history: &ExtensionHistory) {
        self.history = history.clone();
        self.rebuild();
    }

    fn set_enabled(&mut self, _: MarketplaceItemId, _: bool) -> Result<(), SourceError> {
        Err(agents_unchangeable())
    }

    fn uninstall(&mut self, _: MarketplaceItemId) -> Result<(), SourceError> {
        Err(agents_unchangeable())
    }

    fn add_account(&mut self, _: &str) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }

    fn open_sign_in_page(&mut self) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }

    fn submit_sign_in_code(&mut self, _: &str) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }

    fn retry_sign_in(&mut self) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }

    fn cancel_sign_in(&mut self) {}

    fn activate_account(&mut self, _: super::types::AccountId) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }

    fn remove_account(&mut self, _: super::types::AccountId) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }

    fn check_account(&mut self, _: super::types::AccountId) -> Result<(), SourceError> {
        Err(accounts_unavailable())
    }
}

fn agents_unchangeable() -> SourceError {
    SourceError::Unavailable("Agents cannot be changed from the Marketplace yet.".to_owned())
}

fn accounts_unavailable() -> SourceError {
    SourceError::Unavailable("Agent accounts are not available from the service yet.".to_owned())
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::agents::PackageState;

    use super::*;
    use crate::model::marketplace::{AgentLink, ItemKind, ItemState, installed_agent_links};
    use crate::service::fixtures::agent_kind;

    /// Claude is installed and on, Codex installed but off, and Cursor only listed; Cursor's program is found.
    fn service_kinds() -> Vec<AgentKind> {
        vec![
            agent_kind("claude", "Claude", PackageState::Enabled),
            agent_kind("codex", "Codex", PackageState::Disabled),
            agent_kind("cursor", "Cursor", PackageState::Available),
        ]
    }

    fn item_named<'a>(
        snapshot: &'a MarketplaceSnapshot,
        name: &str,
    ) -> &'a super::super::types::MarketplaceItem {
        snapshot
            .items
            .iter()
            .find(|item| item.name == name)
            .expect("the item is listed")
    }

    #[test]
    fn each_kind_the_service_lists_is_an_agent_item_under_its_id() {
        let snapshot = agent_snapshot(&service_kinds());
        let listed: Vec<(&str, ItemKind, Option<&str>)> = snapshot
            .items
            .iter()
            .map(|item| (item.name.as_str(), item.kind, item.agent_kind.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [
                ("Claude", ItemKind::Agent, Some("claude")),
                ("Codex", ItemKind::Agent, Some("codex")),
                ("Cursor", ItemKind::Agent, Some("cursor")),
            ]
        );
    }

    #[test]
    fn an_enabled_or_disabled_package_is_installed_and_an_available_one_is_not() {
        let snapshot = agent_snapshot(&service_kinds());
        assert_eq!(
            item_named(&snapshot, "Claude").state,
            ItemState::Installed {
                enabled: true,
                update: None
            }
        );
        assert_eq!(
            item_named(&snapshot, "Codex").state,
            ItemState::Installed {
                enabled: false,
                update: None
            }
        );
        assert_eq!(
            item_named(&snapshot, "Cursor").state,
            ItemState::NotInstalled
        );
    }

    #[test]
    fn found_on_this_pc_is_information_and_never_makes_a_kind_installed() {
        let snapshot = agent_snapshot(&service_kinds());
        let cursor = item_named(&snapshot, "Cursor");
        assert!(cursor.found_on_this_pc.is_some(), "the program is found");
        assert_eq!(cursor.state, ItemState::NotInstalled);
    }

    #[test]
    fn settings_lists_only_the_installed_kinds_by_name() {
        let snapshot = agent_snapshot(&service_kinds());
        let names: Vec<String> = installed_agent_links(&snapshot)
            .into_iter()
            .map(|link: AgentLink| link.name)
            .collect();
        assert_eq!(names, ["Claude", "Codex"]);
    }

    #[test]
    fn a_service_that_lists_no_kinds_lists_no_items() {
        let snapshot = agent_snapshot(&[]);
        assert!(snapshot.items.is_empty());
    }

    #[test]
    fn following_the_kinds_again_replaces_the_items() {
        let mut source = ServiceMarketplace::default();
        source.follow_agent_kinds(&service_kinds());
        source.follow_agent_kinds(&[agent_kind("claude", "Claude", PackageState::Enabled)]);
        let names: Vec<String> = source
            .snapshot()
            .items
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(names, ["Claude"]);
    }

    #[test]
    fn the_listed_accounts_stay_in_the_snapshot_when_the_kinds_are_read_again() {
        use massorca_protocol::methods::agents::AccountState as WireState;
        let mut source = ServiceMarketplace::default();
        source.follow_agent_kinds(&service_kinds());
        let summary = AccountSummary {
            id: "acct-1".to_owned(),
            label: "Work account".to_owned(),
            state: WireState::SignedIn,
            identity: None,
            active: true,
            projects: Vec::new(),
            origin: massorca_protocol::methods::agents::AccountOrigin::Unknown,
        };
        source.follow_accounts(&BTreeMap::from([("claude".to_owned(), Ok(vec![summary]))]));
        source.follow_agent_kinds(&service_kinds());
        let snapshot = source.snapshot();
        let rows = snapshot.accounts_for("claude");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            source.service_account(rows[0].id),
            Some(("claude".to_owned(), "acct-1".to_owned()))
        );
        assert_eq!(source.account_number("claude", "acct-1"), Some(rows[0].id));
    }

    #[test]
    fn the_service_source_refuses_the_changes_it_cannot_make_yet() {
        let mut source = ServiceMarketplace::default();
        source.follow_agent_kinds(&service_kinds());
        assert!(source.set_enabled(MarketplaceItemId(1), false).is_err());
        assert!(source.uninstall(MarketplaceItemId(1)).is_err());
        assert!(source.add_account("claude").is_err());
    }

    #[test]
    fn a_paired_host_shows_its_items_under_its_own_key_and_name() {
        let mut source = ServiceMarketplace::of_paired_host("vps");
        source.follow_agent_kinds(&service_kinds());
        let snapshot = source.snapshot();
        let key = HostTarget::Paired("vps".to_owned()).id();
        assert_eq!(
            snapshot.hosts,
            [Host {
                id: key.clone(),
                name: "vps".to_owned(),
                state: HostState::Connected,
            }]
        );
        assert!(snapshot.items.iter().all(|item| item.host == key));
    }

    #[test]
    fn cli_program_updates_surface_in_updates_and_badge_for_agents_and_tools() {
        use massorca_protocol::methods::extensions::{
            ExtensionState, ProgramUpdateCheckState, ProgramUpdateStatus,
        };

        use crate::model::marketplace::counts;
        use crate::model::marketplace::extension_items::tests::{agent_package, package};

        let claude_pkg = agent_package("claude", ExtensionState::Enabled);
        let git_pkg = package("massorca.git", "tools", ExtensionState::Enabled);
        let mut source = ServiceMarketplace::default();
        source.follow_agent_kinds(&[agent_kind("claude", "Claude", PackageState::Enabled)]);
        source.follow_extensions(&[claude_pkg, git_pkg], &[]);

        let mut updates = BTreeMap::new();
        updates.insert(
            "massorca.claude".to_owned(),
            ProgramUpdateStatus {
                id: "massorca.claude".to_owned(),
                program: "claude".to_owned(),
                binary: "claude".to_owned(),
                installed_version: Some("1.0.0".to_owned()),
                latest_version: Some("1.2.0".to_owned()),
                status: ProgramUpdateCheckState::UpdateAvailable,
                installed_by_package: false,
                can_update: true,
                source: Some("npm".to_owned()),
                error: None,
            },
        );
        updates.insert(
            "massorca.git".to_owned(),
            ProgramUpdateStatus {
                id: "massorca.git".to_owned(),
                program: "git".to_owned(),
                binary: "git".to_owned(),
                installed_version: Some("2.49.0".to_owned()),
                latest_version: Some("2.56.1".to_owned()),
                status: ProgramUpdateCheckState::UpdateAvailable,
                installed_by_package: false,
                can_update: true,
                source: Some("winget".to_owned()),
                error: None,
            },
        );
        source.follow_program_updates(&updates);

        let snapshot = source.snapshot();
        assert_eq!(counts(&snapshot), (2, 2));
        let claude = item_named(&snapshot, "Claude");
        assert_eq!(
            claude.state,
            ItemState::Installed {
                enabled: true,
                update: Some("1.0.0 -> 1.2.0".to_owned()),
            }
        );
        let git = item_named(&snapshot, "Name of massorca.git");
        assert_eq!(
            git.state,
            ItemState::Installed {
                enabled: true,
                update: Some("2.49.0 -> 2.56.1".to_owned()),
            }
        );
    }
}
