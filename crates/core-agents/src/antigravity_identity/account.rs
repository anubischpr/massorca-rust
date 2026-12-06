//! The synthetic `host` account of a kind whose sign-in belongs to the agent itself (decision 0159). It is read at list
//! time only and never stored: no row, no home, no migration.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use massorca_protocol::codes;
use massorca_protocol::methods::agents::{AccountOrigin, AccountState, AccountSummary};
use massorca_protocol::methods::usage::HOST_ACCOUNT;

use super::{NativeIdentity, has_native_identity, native_home, native_reader};
use crate::accounts::AccountUse;
use crate::catalog::{Catalog, CatalogEntry};
use crate::kind::KindDecl;
use crate::sessions::{AgentError, Agents};

/// How long a read identity is reused, so a loop of listings cannot become a loop of store reads or `security` spawns.
const CACHE_FOR: Duration = Duration::from_secs(30);

type IdentityCache = HashMap<(&'static str, PathBuf), (Instant, NativeIdentity)>;
/// The last identity read per kind and home, with when it was read. Every answer, unreadable included, expires alike.
static CACHE: Mutex<Option<IdentityCache>> = Mutex::new(None);

/// `kind`'s identity under `home`: the cached one when younger than [`CACHE_FOR`] and `fresh` is false, else read now.
/// The lock is held over the read, so concurrent listings share one read.
fn cached_identity(
    kind: &'static str,
    home: &Path,
    fresh: bool,
    read: impl FnOnce(&Path) -> NativeIdentity,
) -> NativeIdentity {
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let cache = cache.get_or_insert_with(HashMap::new);
    let key = (kind, home.to_path_buf());
    if !fresh
        && let Some((read_at, identity)) = cache.get(&key)
        && read_at.elapsed() < CACHE_FOR
    {
        return identity.clone();
    }
    cache.retain(|_, (read_at, _)| read_at.elapsed() < CACHE_FOR);
    let identity = read(home);
    cache.insert(key, (Instant::now(), identity.clone()));
    identity
}

impl Agents {
    /// The `host` account of `kind`, when the kind has a native identity reader and is declared. Its identity comes
    /// from the short cache, or is read now when `fresh`.
    pub(crate) fn native_account(&self, kind: &str, fresh: bool) -> Option<AccountSummary> {
        let decl = self.host_decl(kind)?;
        if !has_native_identity(&decl) {
            return None;
        }
        let reader = native_reader(&decl.id)?;
        let identity = native_home().map_or(NativeIdentity::Unsupported, |home| {
            cached_identity(reader.kind, &home, fresh, reader.read)
        });
        Some(host_summary(decl.name, identity))
    }

    /// The valid declaration of `kind`, as the catalog reads it now. `None` when the kind is unknown or invalid.
    pub(crate) fn host_decl(&self, kind: &str) -> Option<KindDecl> {
        Catalog::load(self.kind_packages(), self.profile_dir())
            .find(kind)
            .and_then(CatalogEntry::valid)
            .cloned()
    }

    /// The `host` account when `account` names it for a kind with a native identity; `None` otherwise.
    pub(crate) fn host_account(
        &self,
        kind: &str,
        account: &str,
        fresh: bool,
    ) -> Option<AccountSummary> {
        (account == HOST_ACCOUNT)
            .then(|| self.native_account(kind, fresh))
            .flatten()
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

/// The account a start that names `host` uses for a kind with a native identity, as does a start that names none and
/// has no stored account: the agent's own sign-in, with no home. A changed identity never refuses it, so agy's own
/// re-login never blocks a start.
pub(crate) fn host_use(decl: &KindDecl, named: Option<&str>) -> Option<AccountUse> {
    (named == Some(HOST_ACCOUNT) && has_native_identity(decl)).then(|| AccountUse {
        home: None,
        account: Some(HOST_ACCOUNT.to_owned()),
    })
}

/// Refuses removing the `host` account of a kind with a native identity: the sign-in is the agent's own. `decl` is the
/// kind's valid declaration, or `None` when it has none.
pub(crate) fn refuse_host_removal(
    decl: Option<&KindDecl>,
    account: &str,
) -> Result<(), AgentError> {
    let Some(decl) = decl.filter(|decl| has_native_identity(decl)) else {
        return Ok(());
    };
    match native_reader(&decl.id) {
        Some(reader) if account == HOST_ACCOUNT => Err(AgentError::new(
            codes::AGENT_CREDENTIALS_UNSUPPORTED,
            format!(
                "the {} sign-in belongs to {}; sign out there with {}",
                decl.id, reader.owner, reader.sign_out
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
            "program": ["agy"],
            "sign_in": "host"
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

    /// A fake home whose marker makes every host read only agy's file, so no answer depends on the host's store.
    fn marked_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let cache = home.path().join(".gemini/antigravity-cli/cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("antigravity-keyring-unavailable"), "").unwrap();
        home
    }

    fn email_blob(email: &str) -> String {
        blob_json(&serde_json::json!({ "id_token": jwt(&serde_json::json!({ "email": email })) }))
    }

    #[test]
    fn a_signed_out_agent_needs_a_sign_in_and_an_unreadable_one_is_unknown() {
        let (agents, _, _profile) = service();
        let signed_out = marked_home();
        {
            let _store = register_store(no_entry(), signed_out.path());
            let host = host_of(&agents);
            assert_eq!(host.state, AccountState::NeedsSignIn);
            assert_eq!(host.identity, None);
        }
        let unreadable = marked_home();
        write_token(unreadable.path(), "placeholder");
        let _store = register_store(no_entry(), unreadable.path());
        let host = host_of(&agents);
        assert_eq!(host.state, AccountState::Unknown);
        assert_eq!(host.identity, None);
    }

    #[test]
    fn two_lists_within_the_window_read_once() {
        let (agents, _, _profile) = service();
        let home = tempfile::tempdir().unwrap();
        let blob = email_blob("person@example.com");
        write_token(home.path(), &blob);
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let store: FakeStore = Arc::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            StoreRead::Entry(Zeroizing::new(blob.clone().into_bytes()))
        });
        let _store = register_store(store, home.path());

        assert_eq!(host_of(&agents).state, AccountState::SignedIn);
        // Gone from both places a read would look: a second read would now find no file.
        fs::remove_file(
            home.path()
                .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        )
        .unwrap();
        let again = host_of(&agents);

        assert_eq!(again.state, AccountState::SignedIn, "the cached identity");
        assert!(
            reads.load(Ordering::SeqCst) <= 1,
            "the store is read at most once"
        );
    }

    #[test]
    fn checking_the_host_account_reads_it_again_past_the_cache() {
        let (agents, _, _profile) = service();
        let home = marked_home();
        write_token(home.path(), &email_blob("first@example.com"));
        let _store = register_store(no_entry(), home.path());
        assert_eq!(
            host_of(&agents).identity.as_deref(),
            Some("first@example.com")
        );

        write_token(home.path(), &email_blob("second@example.com"));
        assert_eq!(
            host_of(&agents).identity.as_deref(),
            Some("first@example.com"),
            "a list inside the window answers the cache"
        );
        for account in [Some(HOST_ACCOUNT), None] {
            let checked = agents
                .accounts_check("antigravity", account)
                .expect("the host account is checked");
            assert_eq!(checked.id, HOST_ACCOUNT);
            assert_eq!(checked.identity.as_deref(), Some("second@example.com"));
        }
        assert_eq!(
            host_of(&agents).identity.as_deref(),
            Some("second@example.com")
        );
    }

    #[test]
    fn activating_the_host_account_changes_nothing_and_answers_it() {
        let (agents, _, _profile) = service();
        let home = marked_home();
        let _store = register_store(no_entry(), home.path());
        for project in [None, Some("a-project")] {
            let active = agents
                .accounts_activate("antigravity", HOST_ACCOUNT, project)
                .expect("the host account is already active");
            assert_eq!(active.id, HOST_ACCOUNT);
            assert!(active.active);
        }
        assert_eq!(
            agents
                .store()
                .get_active_agent_account("antigravity")
                .unwrap(),
            None
        );
        assert!(!agents.store().kind_has_had_account("antigravity").unwrap());
    }

    #[test]
    fn a_start_naming_no_account_runs_on_the_host_account_and_leaves_no_history() {
        let (agents, _, _profile) = service();
        let gate = credentials::lock_homes();
        let used = agents
            .resolve_home(&gate, &antigravity_decl(), "a-project", None)
            .expect("the host account is used");
        assert_eq!(used.home, None);
        assert_eq!(used.account.as_deref(), Some(HOST_ACCOUNT));
        assert!(!agents.store().kind_has_had_account("antigravity").unwrap());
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
