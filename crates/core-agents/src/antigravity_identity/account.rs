//! The synthetic `host` account of a kind whose sign-in belongs to the agent itself (decision 0159). It is read at list
//! time only and never stored: no row, no home, no migration.

use massorca_protocol::codes;
use massorca_protocol::methods::agents::{AccountOrigin, AccountState, AccountSummary};
use massorca_protocol::methods::usage::HOST_ACCOUNT;

use super::{NativeIdentity, native_home, native_kind};
use crate::accounts::AccountUse;
use crate::catalog::{Catalog, CatalogEntry};
use crate::sessions::{AgentError, Agents};

impl Agents {
    /// The `host` account of `kind`, read now, when the kind has a native identity reader and is declared.
    pub(crate) fn native_account(&self, kind: &str) -> Option<AccountSummary> {
        let entry = native_kind(kind)?;
        let label = Catalog::load(self.kind_packages(), self.profile_dir())
            .find(kind)
            .and_then(CatalogEntry::valid)
            .map(|decl| decl.name.clone())?;
        let identity =
            native_home().map_or(NativeIdentity::Unsupported, |home| (entry.read)(&home));
        Some(host_summary(label, identity))
    }
}

fn host_summary(label: String, identity: NativeIdentity) -> AccountSummary {
    let (state, identity) = match identity {
        NativeIdentity::SignedIn { identity, .. } => (AccountState::SignedIn, Some(identity)),
        NativeIdentity::SignedOut => (AccountState::NeedsSignIn, None),
        NativeIdentity::Unreadable | NativeIdentity::Unsupported => (AccountState::Unknown, None),
    };
    AccountSummary {
        id: HOST_ACCOUNT.to_owned(),
        label,
        state,
        identity,
        active: true,
        projects: Vec::new(),
        origin: AccountOrigin::Host,
    }
}

/// The account a start that names `host` uses for a kind with a native identity: the agent's own sign-in, with no home.
/// A changed identity never refuses it, so agy's own re-login never blocks a start.
pub(crate) fn host_use(kind: &str, named: Option<&str>) -> Option<AccountUse> {
    (named == Some(HOST_ACCOUNT) && native_kind(kind).is_some()).then(|| AccountUse {
        home: None,
        account: Some(HOST_ACCOUNT.to_owned()),
    })
}

/// Refuses removing the `host` account of a kind with a native identity: the sign-in is the agent's own.
pub(crate) fn refuse_host_removal(kind: &str, account: &str) -> Result<(), AgentError> {
    match native_kind(kind) {
        Some(entry) if account == HOST_ACCOUNT => Err(AgentError::new(
            codes::AGENT_CREDENTIALS_UNSUPPORTED,
            format!(
                "the {kind} sign-in belongs to {}; sign out there with {}",
                entry.owner, entry.sign_out
            ),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    use zeroize::Zeroizing;

    use super::super::codec::tests::{blob_json, jwt};
    use super::super::{FakeStore, StoreRead, register_store};
    use super::*;
    use crate::credentials;
    use crate::kind::KindDecl;
    use crate::sessions::tests::service;

    fn store_with(text: String) -> FakeStore {
        Arc::new(move |_| StoreRead::Entry(Zeroizing::new(text.clone().into_bytes())))
    }

    fn no_entry() -> FakeStore {
        Arc::new(|_| StoreRead::NoEntry)
    }

    fn write_token(home: &Path, text: &str) {
        let dir = home.join(".gemini").join("antigravity-cli");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("antigravity-oauth-token"), text).unwrap();
    }

    fn antigravity_decl() -> KindDecl {
        serde_json::from_value(serde_json::json!({
            "id": "antigravity",
            "name": "Antigravity",
            "program": ["agy"]
        }))
        .unwrap()
    }

    fn host_of(agents: &Agents) -> AccountSummary {
        let listed = agents.accounts_list("antigravity").expect("a list");
        assert_eq!(listed.len(), 1, "{listed:?}");
        listed.into_iter().next().unwrap()
    }

    #[test]
    fn the_list_shows_the_signed_in_identity_as_the_host_account() {
        let (agents, _, _profile) = service();
        let home = tempfile::tempdir().unwrap();
        let blob = blob_json(&serde_json::json!({
            "id_token": jwt(&serde_json::json!({ "email": "person@example.com" }))
        }));
        // The fake store answers wherever this test runs; the file covers a host whose store phase 1 does not read.
        write_token(home.path(), &blob);
        let _store = register_store(store_with(blob), home.path());

        let host = host_of(&agents);

        assert_eq!(host.id, HOST_ACCOUNT);
        assert_eq!(host.label, "Antigravity");
        assert_eq!(host.state, AccountState::SignedIn);
        assert_eq!(host.identity.as_deref(), Some("person@example.com"));
        assert!(host.active);
        assert!(host.projects.is_empty());
        assert_eq!(host.origin, AccountOrigin::Host);
        assert!(
            agents
                .store()
                .list_agent_accounts("antigravity")
                .unwrap()
                .is_empty(),
            "nothing is stored"
        );
    }

    #[test]
    fn a_signed_out_agent_needs_a_sign_in_and_an_unreadable_one_is_unknown() {
        let (agents, _, _profile) = service();
        let home = tempfile::tempdir().unwrap();
        let marker = home.path().join(".gemini/antigravity-cli/cache");
        fs::create_dir_all(&marker).unwrap();
        // The marker makes every host read only the file, so the answer does not depend on the host's store.
        fs::write(marker.join("antigravity-keyring-unavailable"), "").unwrap();
        {
            let _store = register_store(no_entry(), home.path());
            let host = host_of(&agents);
            assert_eq!(host.state, AccountState::NeedsSignIn);
            assert_eq!(host.identity, None);
        }
        write_token(home.path(), "placeholder");
        let _store = register_store(no_entry(), home.path());
        let host = host_of(&agents);
        assert_eq!(host.state, AccountState::Unknown);
        assert_eq!(host.identity, None);
    }

    #[test]
    fn other_kinds_get_no_host_account() {
        let (agents, _, _profile) = service();
        assert!(agents.accounts_list("claude").unwrap().is_empty());
    }

    #[test]
    fn removing_the_host_account_is_refused_with_where_to_sign_out() {
        let (agents, _, _profile) = service();
        let refused = agents
            .accounts_remove("antigravity", HOST_ACCOUNT)
            .expect_err("the host account is not MassOrca's to remove");
        assert_eq!(refused.code, codes::AGENT_CREDENTIALS_UNSUPPORTED);
        assert!(
            refused.message.contains("/logout inside agy"),
            "{}",
            refused.message
        );
        let other = agents
            .accounts_remove("claude", HOST_ACCOUNT)
            .expect_err("no such account");
        assert_eq!(other.code, codes::AGENT_ACCOUNT_NOT_FOUND);
    }

    #[test]
    fn a_start_naming_host_uses_the_agents_own_sign_in_and_leaves_no_history() {
        let (agents, _, _profile) = service();
        let gate = credentials::lock_homes();
        let used = agents
            .resolve_home(&gate, &antigravity_decl(), "a-project", Some(HOST_ACCOUNT))
            .expect("the host account is used");
        assert_eq!(used.home, None);
        assert_eq!(used.account.as_deref(), Some(HOST_ACCOUNT));
        assert!(!agents.store().kind_has_had_account("antigravity").unwrap());

        let claude: KindDecl = serde_json::from_value(serde_json::json!({
            "id": "claude", "name": "Claude", "program": ["claude"]
        }))
        .unwrap();
        let refused = agents
            .resolve_home(&gate, &claude, "a-project", Some(HOST_ACCOUNT))
            .expect_err("another kind cannot name host");
        assert_eq!(refused.code, codes::AGENT_ACCOUNT_NOT_FOUND);
    }
}
