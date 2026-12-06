//! An API key a built-in agent keeps in the person's usual home, lent to a closure for one vendor request (decision 0176,
//! amendment for Gentle Shell).
//!
//! Some agents have no MassOrca account: they run with the person's own sign-in, in the person's own home. For a kind in
//! [`USUAL_KEYS`] (code, never kind data), [`Agents::with_usual_key`] checks the target URL against the kind's official
//! origin first, then reads the key the agent itself would use, and lends it to a closure beside the [`CheckedUrl`].
//!
//! Gentle Shell keeps its gateway key in `<agent home>/auth.json`, entry `nan`, an object whose `type` is absent or
//! `api_key`, field `key`. The agent home is `PI_CODING_AGENT_DIR` when it is set, else `<user home>/.gentle-shell/agent`.
//! Without a usable key there, the agent's own `NAN_API_KEY` is used. A usable key is trimmed, not empty, has no CR or
//! LF, and does not start with `!`: the agent runs such a value as a shell command, which MassOrca never does, so it
//! counts as no key.
//!
//! The file is read at lend time, read only, through the capped exact read that does not follow a final link
//! ([`credentials::read_exact_capped`]). MassOrca never writes it, never logs, stores or sends the key anywhere but the
//! checked URL, and never puts it in a protocol type: it is a [`Secret`], zeroed when dropped, `Debug` `[redacted]`.
//!
//! The environment and the user home come from a [`KeySource`], so tests pass fakes. In a build with test hooks,
//! [`KeySource::process`] is empty: no test build ever reads the real home or the real environment for a key.

use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use zeroize::Zeroizing;

use crate::access_token;
use crate::account_credential::{Fingerprint, Secret};
use crate::catalog::Catalog;
use crate::credentials;
use crate::kind::remote_path;
use crate::sessions::{AgentError, Agents};
use crate::vendor_endpoint::{self, CheckedUrl, EndpointRefused};

/// Where a built-in kind keeps its usual API key.
struct UsualHome {
    kind: &'static str,
    /// The variable that moves the agent's home; trimmed, it must be a local absolute path.
    home_env: &'static str,
    /// The agent's home under the user home when the variable is unset.
    home_default: &'static [&'static str],
    /// The file in the agent's home.
    file: &'static str,
    /// The entry of the file that holds the key: an object with `type` and `key`.
    entry: &'static str,
    /// The only `type` the entry may name; an entry with no `type` is taken too.
    entry_type: &'static str,
    /// The variable the agent reads when its file has no usable key.
    fallback_env: &'static str,
}

/// The kinds whose usual key may be read, and where. A kind not listed has none.
const USUAL_KEYS: &[UsualHome] = &[UsualHome {
    kind: "gentle-shell",
    home_env: "PI_CODING_AGENT_DIR",
    home_default: &[".gentle-shell", "agent"],
    file: "auth.json",
    entry: "nan",
    entry_type: "api_key",
    fallback_env: "NAN_API_KEY",
}];

/// An environment lookup that can be kept and shared.
type Vars = Arc<dyn Fn(&str) -> Option<OsString> + Send + Sync>;

/// Where a usual key is looked for: an environment and the user's home. `Debug` prints neither.
#[derive(Clone)]
pub struct KeySource {
    vars: Vars,
    home: Option<PathBuf>,
}

impl fmt::Debug for KeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeySource")
    }
}

impl KeySource {
    /// A source with the environment `vars` and the user home `home`.
    pub fn new(
        vars: impl Fn(&str) -> Option<OsString> + Send + Sync + 'static,
        home: Option<PathBuf>,
    ) -> Self {
        Self {
            vars: Arc::new(vars),
            home,
        }
    }

    /// A source with no variable and no home: no key is ever found.
    pub fn empty() -> Self {
        Self::new(|_| None, None)
    }

    /// This process's environment and home.
    #[cfg(not(any(test, feature = "test-hooks")))]
    pub fn process() -> Self {
        Self::new(
            |name: &str| std::env::var_os(name),
            crate::sources::service_home(),
        )
    }

    /// In a build with test hooks, an empty source: no test build reads the real home or environment for a key.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn process() -> Self {
        Self::empty()
    }

    fn var(&self, name: &str) -> Option<OsString> {
        (self.vars)(name)
    }
}

/// A usual key, lent to a closure: the key and which key it is. `Debug` shows no value; no `Display`, `Serialize` or
/// `Clone`.
pub struct UsualKey {
    key: Secret,
    fingerprint: Fingerprint,
}

impl fmt::Debug for UsualKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsualKey")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl UsualKey {
    /// The key. Use it only in the request to the [`CheckedUrl`] it was lent with.
    pub fn key(&self) -> &Secret {
        &self.key
    }

    /// Which key this is, without the key (see [`Fingerprint`]): a refused key is not sent again until it changes.
    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }
}

/// Why a usual key was not lent. No variant holds anything read.
#[derive(Debug, thiserror::Error)]
pub enum UsualKeyError {
    /// The URL is not on the kind's official vendor origin, or the kind has none; nothing was read.
    #[error(transparent)]
    Endpoint(#[from] EndpointRefused),
    /// MassOrca reads no usual key for this kind; nothing was read.
    #[error("agent kind {kind} has no usual API key MassOrca reads")]
    Unsupported { kind: String },
    /// The kind is unknown or invalid on this host; nothing was read.
    #[error("{}", .0.message)]
    Refused(AgentError),
    /// Neither the agent's file nor its variable holds a usable key.
    #[error("agent kind {kind} has no usable API key on this host")]
    Missing { kind: String },
}

impl Agents {
    /// Lends `kind`'s usual API key to `use_key`, with `url` once it is checked, and returns what `use_key` returns.
    ///
    /// Refused, in this order: for a `url` that [`vendor_endpoint::check_url`] refuses; for a kind with no usual key; for
    /// a kind not declared on this host; when no usable key is found in `source`. The first two touch nothing.
    /// The request to `url` must not follow redirects (see [`CheckedUrl`]). Blocking: it reads the disk.
    pub fn with_usual_key<T>(
        &self,
        kind: &str,
        url: &str,
        source: &KeySource,
        use_key: impl FnOnce(&CheckedUrl, &UsualKey) -> T,
    ) -> Result<T, UsualKeyError> {
        let checked = vendor_endpoint::check_url(kind, url)?;
        let home = usual_home(kind).ok_or_else(|| UsualKeyError::Unsupported {
            kind: kind.to_owned(),
        })?;
        credentials::declared_kind(self.profile_dir(), self.kind_packages(), kind)
            .map_err(UsualKeyError::Refused)?;
        let key = find(home, source).ok_or_else(|| UsualKeyError::Missing {
            kind: kind.to_owned(),
        })?;
        Ok(use_key(&checked, &key))
    }

    /// Whether `kind` is declared on this host, valid, and its package enabled (decision 0059).
    pub fn kind_enabled(&self, kind: &str) -> bool {
        Catalog::load(self.kind_packages(), self.profile_dir())
            .find(kind)
            .is_some_and(|entry| entry.valid().is_some() && entry.enabled())
    }
}

fn usual_home(kind: &str) -> Option<&'static UsualHome> {
    USUAL_KEYS.iter().find(|home| home.kind == kind)
}

/// The key of `home`'s kind in `source`: its file first, then its variable.
fn find(home: &UsualHome, source: &KeySource) -> Option<UsualKey> {
    let key = file_key(home, source).or_else(|| env_key(home, source))?;
    let fingerprint = Fingerprint::of(key.as_bytes());
    Some(UsualKey {
        key: Secret::new(key),
        fingerprint,
    })
}

/// The agent's home: its variable, trimmed, when set to a local absolute path that does not climb; else the default
/// under the user home. A variable set to anything else names no home, so no file is read.
fn agent_home(home: &UsualHome, source: &KeySource) -> Option<PathBuf> {
    match source.var(home.home_env) {
        Some(value) => {
            let value = value.to_str()?.trim();
            if value.is_empty() {
                return default_home(home, source);
            }
            let dir = PathBuf::from(value);
            let climbs = dir.components().any(|part| part == Component::ParentDir);
            (dir.is_absolute() && !remote_path(value) && !climbs).then_some(dir)
        }
        None => default_home(home, source),
    }
}

fn default_home(home: &UsualHome, source: &KeySource) -> Option<PathBuf> {
    let mut dir = source.home.clone()?;
    if !dir.is_absolute() || remote_path(&dir.to_string_lossy()) {
        return None;
    }
    dir.extend(home.home_default);
    Some(dir)
}

/// The key in the agent's file, when the file is a regular file (no final link followed), at most 1 MiB, and its entry
/// is an object of the accepted type holding a usable key.
fn file_key(home: &UsualHome, source: &KeySource) -> Option<Zeroizing<String>> {
    let path = agent_home(home, source)?.join(home.file);
    key_in_file(home, &path)
}

fn key_in_file(home: &UsualHome, path: &Path) -> Option<Zeroizing<String>> {
    let bytes = credentials::read_exact_capped(path, credentials::MAX_FILE_BYTES).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    match access_token::find_optional(text, &[home.entry, "type"]) {
        Ok(None) => {}
        Ok(Some(kind)) if kind == home.entry_type => {}
        _ => return None,
    }
    let key = access_token::find_token(text, &[home.entry, "key"])?;
    usable(key).map(|key| Zeroizing::new(key.to_owned()))
}

/// The key in the agent's variable, when it is text and usable.
fn env_key(home: &UsualHome, source: &KeySource) -> Option<Zeroizing<String>> {
    let value = Zeroizing::new(source.var(home.fallback_env)?.into_string().ok()?);
    usable(&value).map(|key| Zeroizing::new(key.to_owned()))
}

/// `key` trimmed, when it is not empty, has no CR or LF and does not start with `!` (a shell command to the agent,
/// never run here).
fn usable(key: &str) -> Option<&str> {
    let key = key.trim();
    (!key.is_empty() && !key.starts_with('!') && !key.contains(['\r', '\n'])).then_some(key)
}

#[cfg(test)]
mod tests;
