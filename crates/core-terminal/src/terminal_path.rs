//! The PATH a terminal starts with (decision 0032, TERM-17).
//!
//! On Windows the machine and user `Path` values are read from the registry at every start, so a tool installed after
//! the service started is found. They are merged the way Explorer builds a new process's environment (machine first,
//! then user). Entries only the service's own PATH lists are kept after them.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::shell::EnvSnapshot;
#[cfg(windows)]
use crate::windows_registry::{Hive, RegistryPath, read_env_var, read_path};

/// Where a terminal's PATH came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathSource {
    /// The machine and user PATH from the registry, merged with the service's own.
    Registry,
    /// The service's own PATH: no registry value was set, or one could not be read.
    Inherited,
}

impl PathSource {
    /// The name the CLI and the protocol show.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Registry => "registry",
            Self::Inherited => "inherited",
        }
    }
}

/// The environment a terminal's program is resolved and started with, and where its PATH came from. On Windows the
/// PATH is the registry's, merged with the service's; elsewhere the service's environment is used as it is.
pub fn start_environment(base: &EnvSnapshot) -> (Cow<'_, EnvSnapshot>, PathSource) {
    #[cfg(windows)]
    {
        if let Some(path) = registry_path(base) {
            return (
                Cow::Owned(base.clone().with_var("PATH", &path)),
                PathSource::Registry,
            );
        }
    }
    (Cow::Borrowed(base), PathSource::Inherited)
}

/// One registry `Path` value as the start reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HiveValue {
    /// The value is not set.
    Missing,
    /// The value exists but could not be read.
    Unreadable,
    /// The value's text; `expandable` is true for `REG_EXPAND_SZ`.
    Text { text: String, expandable: bool },
}

/// The merged PATH for these registry values, or `None` when the service's own PATH must be used: neither value is
/// set, or one could not be read. A partial read would drop that hive's entries while still claiming the registry.
pub fn registry_merge(machine: &HiveValue, user: &HiveValue, base: &EnvSnapshot) -> Option<String> {
    registry_merge_with_lookup(machine, user, base, |name| {
        base.get(name).map(str::to_owned)
    })
}

fn registry_merge_with_lookup(
    machine: &HiveValue,
    user: &HiveValue,
    base: &EnvSnapshot,
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let text = |value: &HiveValue| match value {
        HiveValue::Text {
            text,
            expandable: true,
        } => Some(expand_references_with(text, &lookup)),
        HiveValue::Text { text, .. } => Some(text.clone()),
        HiveValue::Missing | HiveValue::Unreadable => None,
    };
    if matches!(machine, HiveValue::Unreadable) || matches!(user, HiveValue::Unreadable) {
        return None;
    }
    let (machine, user) = (text(machine), text(user));
    if machine.is_none() && user.is_none() {
        return None;
    }
    Some(merge_path(
        machine.as_deref().unwrap_or(""),
        user.as_deref().unwrap_or(""),
        base.get("PATH").unwrap_or(""),
    ))
}

#[cfg(windows)]
fn registry_path(base: &EnvSnapshot) -> Option<String> {
    registry_merge_with_lookup(
        &hive_value(Hive::Machine),
        &hive_value(Hive::User),
        base,
        |name| lookup_env_or_registry(base, name),
    )
}

/// Looks up `name` in `base`, falling back on Windows to HKCU and HKLM Environment registry values so variables
/// added after the service started (e.g. `NVM_SYMLINK`, `NVM_HOME`) still expand cleanly.
pub fn expand_path_references(value: &str, base: &EnvSnapshot) -> String {
    #[cfg(windows)]
    {
        expand_references_with(value, |name| lookup_env_or_registry(base, name))
    }
    #[cfg(not(windows))]
    {
        expand_references(value, base)
    }
}

#[cfg(windows)]
fn lookup_env_or_registry(base: &EnvSnapshot, name: &str) -> Option<String> {
    if let Some(found) = base.get(name) {
        return Some(found.to_owned());
    }
    for hive in [Hive::User, Hive::Machine] {
        if let Ok(Some(val)) = read_env_var(hive, name) {
            return Some(if val.expandable {
                expand_references(&val.text, base)
            } else {
                val.text
            });
        }
    }
    None
}

#[cfg(windows)]
fn hive_value(hive: Hive) -> HiveValue {
    match read_path(hive) {
        Ok(Some(RegistryPath { text, expandable })) => HiveValue::Text { text, expandable },
        Ok(None) => HiveValue::Missing,
        Err(error) => {
            tracing::warn!(
                ?hive,
                ?error,
                "a registry PATH value could not be read; the service PATH is used"
            );
            HiveValue::Unreadable
        }
    }
}

/// The machine PATH, then the user PATH, then the entries of `inherited` that neither lists. Empty entries are dropped.
pub fn merge_path(machine: &str, user: &str, inherited: &str) -> String {
    let mut entries: Vec<&str> = Vec::new();
    let mut listed: HashSet<String> = HashSet::new();
    for entry in machine
        .split(';')
        .chain(user.split(';'))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        listed.insert(comparable(entry));
        entries.push(entry);
    }
    for entry in inherited
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        if listed.insert(comparable(entry)) {
            entries.push(entry);
        }
    }
    entries.join(";")
}

/// Windows compares PATH entries without regard to case or a trailing separator.
fn comparable(entry: &str) -> String {
    entry.trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

/// Expands `%NAME%` references from `env`; an unknown or unclosed reference is kept as written.
pub fn expand_references(value: &str, env: &EnvSnapshot) -> String {
    expand_references_with(value, |name| env.get(name).map(str::to_owned))
}

/// Expands `%NAME%` references via `lookup`; an unknown or unclosed reference is kept as written.
pub fn expand_references_with(value: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            break;
        };
        let name = &after[..end];
        out.push_str(&rest[..start]);
        match (!name.is_empty()).then(|| lookup(name)).flatten() {
            Some(found) => out.push_str(&found),
            None => out.push_str(&rest[start..start + end + 2]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}
