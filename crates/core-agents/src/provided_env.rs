//! Variables a run receives from outside the agents domain, the profile's vault secrets (decision 0071). Values may be
//! secrets: no `Debug`, error or log line carries one, only names. Only [`ProvidedEnv`] is zeroed on drop: the values
//! are then copied into ordinary strings in `LaunchPlan::env` and the terminal's spawn spec.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use massorca_core_vault::{EnvClass, env_name_class, is_dangerous_env_name};
use zeroize::Zeroizing;

use crate::kind::{KindDecl, valid_env_name};

/// How long a launch waits for the provider before it fails with `agent.secrets_unavailable`: a slow keyring must not
/// hold the start gate, and so every other start, for longer.
pub const PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether a run may receive the vault's variables: only when its caller holds host-admin scope (decision 0071).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretGrant {
    Provide,
    /// The run starts without vault variables; the reason is shown to the caller.
    Withhold(&'static str),
}

/// The `MASSORCA_*` variables belong to the run itself and can never be provided.
const RESERVED_PREFIX: &str = "MASSORCA_";

/// Named values for one run, zeroed on drop. `Debug` lists the names only.
#[derive(Clone, Default)]
pub struct ProvidedEnv(Vec<(String, Zeroizing<String>)>);

impl ProvidedEnv {
    #[must_use]
    pub fn new(variables: Vec<(String, Zeroizing<String>)>) -> Self {
        Self(variables)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(name, _)| name.as_str())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for ProvidedEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// Why the provider could not give a run its variables. The message names causes and variable names, never a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ProviderError(pub String);

type ProviderFn = dyn Fn(&str) -> Result<ProvidedEnv, ProviderError> + Send + Sync;

/// Gives the variables for a run in a project, by project id. Called before a launch is planned, under the start gate
/// only, before the homes gate and the status lock, and waited for at most [`PROVIDER_TIMEOUT`]; a slow provider
/// therefore delays other starts by at most that long.
#[derive(Clone)]
pub struct EnvProvider(Arc<ProviderFn>);

impl EnvProvider {
    pub fn new(
        provide: impl Fn(&str) -> Result<ProvidedEnv, ProviderError> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(provide))
    }

    /// The variables for a run in `project_id`.
    ///
    /// # Errors
    /// The provider's refusal, which names no value.
    pub fn provide(&self, project_id: &str) -> Result<ProvidedEnv, ProviderError> {
        (self.0)(project_id)
    }
}

/// Calls `provider` on its own thread and waits at most `timeout`. A provider that answers later is ignored.
pub(crate) fn provide_bounded(
    provider: &EnvProvider,
    project_id: &str,
    timeout: Duration,
) -> Result<ProvidedEnv, ProviderError> {
    let (sender, receiver) = mpsc::sync_channel(1);
    let (provider, project_id) = (provider.clone(), project_id.to_owned());
    std::thread::Builder::new()
        .name("vault-env".to_owned())
        .spawn(move || {
            let _ = sender.send(provider.provide(&project_id));
        })
        .map_err(|_| ProviderError("the vault reader could not start".to_owned()))?;
    receiver.recv_timeout(timeout).map_err(|_| {
        ProviderError(format!(
            "the vault did not answer within {} seconds",
            timeout.as_secs()
        ))
    })?
}

impl fmt::Debug for EnvProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnvProvider")
    }
}

/// The first provided name the run must not receive: a `MASSORCA_*` variable, the kind's credential home variable, or
/// a name that loads code, redirects lookups or swaps an endpoint ([`is_dangerous_env_name`]). A name in the kind's
/// `strip_env` is allowed: providing it is an explicit grant.
#[must_use]
pub fn reserved_name<'a>(provided: &'a ProvidedEnv, decl: &KindDecl) -> Option<&'a str> {
    provided.names().find(|name| {
        has_reserved_prefix(name)
            || is_dangerous_env_name(name)
            || decl
                .credentials
                .as_ref()
                .is_some_and(|credentials| same_name(name, &credentials.home_env))
    })
}

/// Where a variable of a run's env came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvOrigin {
    /// The start's own `env`.
    Caller,
    /// The kind's standing settings (decision 0174).
    Standing,
}

/// The first name of a run's env that a run holding secrets may not receive, and where it came from. A name in
/// `standing` came from the kind's standing settings, which may set the endpoint class (decision 0174, amendment A5),
/// so only the injection class is refused for it; any other name is the start's own and may be of neither class
/// ([`is_dangerous_env_name`]).
#[must_use]
pub fn refused_run_env_name<'a>(
    env: &'a BTreeMap<String, String>,
    standing: &BTreeSet<String>,
) -> Option<(&'a str, EnvOrigin)> {
    env.keys().map(String::as_str).find_map(|name| {
        if standing.contains(name) {
            (env_name_class(name) == EnvClass::Injection).then_some((name, EnvOrigin::Standing))
        } else {
            is_dangerous_env_name(name).then_some((name, EnvOrigin::Caller))
        }
    })
}

/// Prefixes an agent run may never set in its own start's env (decision 0191, G-b): the run's identity and the XDG homes.
const RUN_REFUSED_PREFIXES: &[&str] = &[RESERVED_PREFIX, "XDG_"];

/// Suffixes an agent run may never set: credentials, keys, profiles, homes, config, endpoints and hosts of any vendor.
/// Deliberately broad (decision 0191, G-b): a run that needs one asks the owner to start it.
const RUN_REFUSED_SUFFIXES: &[&str] = &[
    "_KEY",
    "_KEY_ID",
    "_TOKEN",
    "_TOKEN_FILE",
    "_SECRET",
    "_PASSWORD",
    "_CREDENTIALS",
    "_PROFILE",
    "HOME",
    "_CONFIG_DIR",
    "_CONFIG_FILE",
    "_BASE_URL",
    "_API_URL",
    "_ENDPOINT",
    "_HOST",
    "_PROXY",
];

/// Exact names an agent run may never set that no prefix or suffix above covers: tool config and shell startup folders.
const RUN_REFUSED_NAMES: &[&str] = &["KUBECONFIG", "DOCKER_CONFIG", "ZDOTDIR", "CLOUDSDK_CONFIG"];

/// Whether an agent run may not set `name` in its own start's env (decision 0191, G-b): it would redirect a home, a
/// credential, a vendor endpoint or config, or name the run itself. That is every name the vault refuses
/// ([`is_dangerous_env_name`]), the fixed prefixes, suffixes and names above, and every variable a kind declares
/// (`declared`, from [`kind_env_names`]). Names compare without case.
#[must_use]
pub fn run_refuses_env_name<'a>(name: &str, declared: impl IntoIterator<Item = &'a str>) -> bool {
    let upper = name.to_ascii_uppercase();
    is_dangerous_env_name(name)
        || RUN_REFUSED_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        || RUN_REFUSED_SUFFIXES
            .iter()
            .any(|suffix| upper.ends_with(suffix))
        || RUN_REFUSED_NAMES.contains(&upper.as_str())
        || declared
            .into_iter()
            .any(|declared| declared.eq_ignore_ascii_case(name))
}

/// Whether a run of `decl` may set `name` in its own start's env (decision 0191, G-h): only a name the kind lists in
/// `run_env`, compared without case. The floor ([`run_refuses_env_name`]) still applies on top.
#[must_use]
pub fn kind_allows_run_env(decl: Option<&KindDecl>, name: &str) -> bool {
    decl.is_some_and(|decl| {
        decl.run_env
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    })
}

/// What is wrong with `decl`'s `run_env` (decision 0191, G-h): each entry is a variable name, listed once without case,
/// and never on the run floor ([`run_refuses_env_name`], with the variables the kind itself names), so no kind can let a
/// run set a `MASSORCA_` variable, a home, a credential, an endpoint or its own account variables.
#[must_use]
pub fn run_env_problems(decl: &KindDecl) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for name in &decl.run_env {
        if !valid_env_name(name) {
            problems.push(format!("run_env entry {name:?} is not a variable name"));
        } else if !seen.insert(name.to_ascii_uppercase()) {
            problems.push(format!("run_env lists {name:?} twice"));
        } else if run_refuses_env_name(name, kind_env_names(decl)) {
            problems.push(format!(
                "run_env entry {name:?} redirects a home, a credential, an endpoint or config, or names the run, so no \
                 agent run may set it"
            ));
        }
    }
    problems
}

/// Every variable `decl` names as a home, a credential, an account setting or the CLI's own session marker: its
/// credential home and override variables, the variables it strips for accounts, its transcript folder variable and its
/// inherited session markers.
pub fn kind_env_names(decl: &KindDecl) -> impl Iterator<Item = &str> {
    let credentials = decl.credentials.iter().flat_map(|credentials| {
        std::iter::once(credentials.home_env.as_str())
            .chain(credentials.strip_env.iter().map(String::as_str))
            .chain(
                credentials
                    .sources
                    .iter()
                    .filter_map(|source| source.env.as_deref()),
            )
    });
    let accounts = decl
        .accounts
        .iter()
        .flat_map(|accounts| accounts.strip_env.iter().map(String::as_str));
    let transcript = decl
        .resume_transcript
        .iter()
        .filter_map(|transcript| transcript.env.as_deref());
    credentials
        .chain(accounts)
        .chain(transcript)
        .chain(decl.strip_inherited_env.iter().map(String::as_str))
}

pub(crate) fn has_reserved_prefix(name: &str) -> bool {
    name.get(..RESERVED_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(RESERVED_PREFIX))
}

/// Environment names compare without case on Windows.
pub(crate) fn same_name(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use std::time::Duration;

    use super::{EnvProvider, ProvidedEnv, has_reserved_prefix, provide_bounded};

    #[test]
    fn debug_lists_names_and_never_values() {
        let env = ProvidedEnv::new(vec![(
            "API_KEY".to_owned(),
            Zeroizing::new("provided-value-8812".to_owned()),
        )]);
        let text = format!("{env:?}");
        assert!(text.contains("API_KEY"));
        assert!(!text.contains("provided-value-8812"));
    }

    #[test]
    fn a_provider_slower_than_the_timeout_fails_naming_the_wait() {
        let slow = EnvProvider::new(|_| {
            std::thread::sleep(Duration::from_secs(2));
            Ok(ProvidedEnv::default())
        });
        let error = provide_bounded(&slow, "p", Duration::from_millis(50)).unwrap_err();
        assert!(error.0.contains("did not answer"), "{error}");
        let quick = EnvProvider::new(|_| Ok(ProvidedEnv::default()));
        assert!(provide_bounded(&quick, "p", Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn the_massorca_prefix_is_reserved_in_any_case() {
        for reserved in ["MASSORCA_X", "massorca_token", "MASSORCA_"] {
            assert!(has_reserved_prefix(reserved), "{reserved}");
        }
        for allowed in ["MASSORC", "API_KEY", "XMASSORCA_X"] {
            assert!(!has_reserved_prefix(allowed), "{allowed}");
        }
    }
}
