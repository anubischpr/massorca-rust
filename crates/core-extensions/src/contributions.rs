//! The enabled packages and what their manifests contribute, for the extension points that register them (decision
//! 0153).

use std::path::PathBuf;

use massorca_ext_package::display_chars;
pub use massorca_ext_package::manifest::Manifest;
pub use massorca_ext_package::manifest::contributes::Contributes;
use massorca_ext_package::permission::{PermissionKind, PermissionScope};

use crate::catalogue::is_unvouched_first_party;
use crate::error::Error;
use crate::service::Extensions;

/// Secret names an enabled extension package is permitted to read via its manifest `permissions`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SecretAccess {
    #[default]
    None,
    Any,
    Named(Vec<String>),
}

impl SecretAccess {
    /// Whether this package permission covers `name`.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        match self {
            Self::None => false,
            Self::Any => true,
            Self::Named(names) => names.iter().any(|allowed| allowed == name),
        }
    }
}

/// Whether `manifest` declares the `process` permission required for MCP servers.
#[must_use]
pub fn has_process_permission(manifest: &Manifest) -> bool {
    manifest
        .permissions
        .iter()
        .any(|permission| permission.kind == PermissionKind::Process)
}

/// Secret access granted by `manifest`'s `secrets` permission, if any.
#[must_use]
pub fn secret_access(manifest: &Manifest) -> SecretAccess {
    let Some(permission) = manifest
        .permissions
        .iter()
        .find(|permission| permission.kind == PermissionKind::Secrets)
    else {
        return SecretAccess::None;
    };
    match &permission.scope {
        None => SecretAccess::Any,
        Some(PermissionScope::Secrets(names)) => SecretAccess::Named(names.clone()),
        Some(_) => SecretAccess::None,
    }
}

/// Whether `argv` satisfies manifest validation rules for an MCP server command.
#[must_use]
pub fn is_valid_mcp_argv(argv: &[String]) -> bool {
    argv.first()
        .is_some_and(|program| !program.trim().is_empty())
        && !argv.iter().any(|part| {
            part.chars().any(char::is_control) || part.chars().any(display_chars::is_format)
        })
}
/// One enabled installed package: its trusted manifest and the folder its files are in, or why they cannot be trusted.
#[derive(Debug, Clone)]
pub struct EnabledPackage {
    pub id: String,
    pub version: String,
    /// The unpacked folder; contribution paths in the manifest are relative to it.
    pub root: PathBuf,
    /// The manifest, read after the folder's hash matched the lockfile, or the error code that refused it.
    pub manifest: Result<Manifest, String>,
}

impl Extensions {
    /// The enabled packages in lockfile order. A first-party id the catalogue does not vouch for contributes nothing,
    /// as it provides no agent kind (0098).
    pub fn enabled_packages(&self) -> Result<Vec<EnabledPackage>, Error> {
        let lockfile = self.read_lockfile()?;
        Ok(lockfile
            .packages
            .iter()
            .filter(|entry| entry.enabled && !is_unvouched_first_party(entry))
            .map(|entry| EnabledPackage {
                id: entry.id.clone(),
                version: entry.version.clone(),
                root: self.layout.resolve(&entry.path),
                manifest: self
                    .installed_manifest(entry)
                    .map_err(|error| error.code().to_owned()),
            })
            .collect())
    }
}
