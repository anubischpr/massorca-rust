//! Importing the Electron app's agent accounts (decision 0156): a preview, then a run that hands each importable account to
//! [`Agents::accounts_import`], the account store's own import (decision 0059).
//!
//! The Electron profile is only read: its files are opened for reading and never written, renamed or locked. Its SQLite
//! database is copied, with its write-ahead log, into an owner-only folder of the MassOrca profile
//! and opened there, so no `-shm`, `-wal` or
//! journal file ever appears next to the source. Login files are never read here: the preview judges them from their
//! metadata, and the run's copy is the account store's.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    ElectronAccount, ElectronAccountImported, ElectronImportPreview, ElectronImportRun,
    ImportResult,
};
use serde_json::Value;

use crate::account_check::{MAX_TEXT_CHARS, normalized_identity};
use crate::catalog::Catalog;
use crate::credentials::{self, MAX_FILE_BYTES};
use crate::paths;
use crate::sessions::{AgentError, Agents};

const INDEX_FILE: &str = "orca-profile-index.json";
const DATABASE_FILE: &str = "profile-state.db";
const LEGACY_FILE: &str = "orca-data.json";
const INDEX_CAP: u64 = 1024 * 1024;
const JSON_CAP: u64 = 64 * 1024 * 1024;
const DATABASE_CAP: u64 = 256 * 1024 * 1024;

/// What of an Electron profile is never imported, and why. Shown by every preview.
const NOT_IMPORTED: [&str; 4] = [
    "values the Electron app encrypted with the operating system's key (integration tokens and other saved secrets): \
     they are not agent accounts, and only the Electron app can decrypt them",
    "the system default logins in ~/.claude and ~/.codex: they are not part of the Electron profile; import them with \
     `massorca agent accounts import <kind>`",
    "OpenCode and Devin data accounts: MassOrca has no such agent kind",
    "every other setting, project, workspace and session of the Electron app",
];

/// One Electron provider of accounts: its settings keys and the MassOrca kind its accounts go to.
struct Provider {
    kind: &'static str,
    accounts_key: &'static str,
    active_key: &'static str,
    active_by_runtime_key: &'static str,
    path_key: &'static str,
    runtime_key: &'static str,
    /// The account's login folder under the user-data folder, from its id.
    home: fn(&Path, &str) -> PathBuf,
    subscription: fn(&Value) -> Option<String>,
}

const PROVIDERS: [Provider; 2] = [
    Provider {
        kind: "claude",
        accounts_key: "claudeManagedAccounts",
        active_key: "activeClaudeManagedAccountId",
        active_by_runtime_key: "activeClaudeManagedAccountIdsByRuntime",
        path_key: "managedAuthPath",
        runtime_key: "managedAuthRuntime",
        home: |from, id| from.join("claude-profiles").join(id).join("home"),
        subscription: claude_subscription,
    },
    Provider {
        kind: "codex",
        accounts_key: "codexManagedAccounts",
        active_key: "activeCodexManagedAccountId",
        active_by_runtime_key: "activeCodexManagedAccountIdsByRuntime",
        path_key: "managedHomePath",
        runtime_key: "managedHomeRuntime",
        home: |from, id| from.join("codex-accounts").join(id).join("home"),
        subscription: |account| {
            text(account, "workspaceLabel").map(|label| format!("ChatGPT workspace {label}"))
        },
    },
];

fn claude_subscription(account: &Value) -> Option<String> {
    let plan = match text(account, "authMethod").as_deref() {
        Some("subscription-oauth") => "Claude subscription",
        _ => "Claude login",
    };
    Some(match text(account, "organizationName") {
        Some(organization) => format!("{plan} ({organization})"),
        None => plan.to_owned(),
    })
}

/// A previewed account and the folder its login files would be copied from.
struct Planned {
    account: ElectronAccount,
    home: Option<PathBuf>,
}

impl Agents {
    /// What an import of the Electron profile in `from` would do (decision 0156). Reads only; writes nothing anywhere.
    pub fn electron_import_preview(
        &self,
        from: &str,
        profile: Option<&str>,
    ) -> Result<ElectronImportPreview, AgentError> {
        Ok(self.electron_plan(from, profile)?.0)
    }

    /// Imports every account the preview lists as importable, each through [`Agents::accounts_import`]. The Electron app's
    /// active account of a kind becomes MassOrca's active one when the kind had none before.
    pub fn electron_import_run(
        &self,
        from: &str,
        profile: Option<&str>,
    ) -> Result<ElectronImportRun, AgentError> {
        let (preview, mut planned) = self.electron_plan(from, profile)?;
        // The active account goes first, so the account store's first-account rule already makes it active.
        planned.sort_by_key(|plan| !plan.account.active);
        let mut imported = Vec::new();
        for provider in &PROVIDERS {
            let had_active = self
                .store()
                .get_active_agent_account(provider.kind)?
                .is_some();
            for plan in planned
                .iter()
                .filter(|plan| plan.account.kind == provider.kind && plan.account.importable)
            {
                let Some(home) = plan.home.as_deref().and_then(Path::to_str) else {
                    continue;
                };
                let account = &plan.account;
                let mut outcome = match self.accounts_import(
                    provider.kind,
                    Some(home),
                    Some(account.label.clone()),
                ) {
                    Ok(done) => ElectronAccountImported {
                        kind: account.kind.clone(),
                        source_id: account.source_id.clone(),
                        label: account.label.clone(),
                        result: done.result,
                        account: done.account,
                        reason: done.reason,
                        updated: done.updated,
                    },
                    Err(error) => ElectronAccountImported {
                        kind: account.kind.clone(),
                        source_id: account.source_id.clone(),
                        label: account.label.clone(),
                        result: ImportResult::Failed,
                        account: None,
                        reason: Some(error.message),
                        updated: None,
                    },
                };
                if account.active && !had_active {
                    activate(self, provider.kind, &mut outcome);
                }
                imported.push(outcome);
            }
        }
        tracing::info!(
            accounts = imported.len(),
            kept = imported
                .iter()
                .filter(|outcome| outcome.result == ImportResult::Imported)
                .count(),
            "imported the Electron app's agent accounts"
        );
        Ok(ElectronImportRun { preview, imported })
    }

    fn electron_plan(
        &self,
        from: &str,
        profile: Option<&str>,
    ) -> Result<(ElectronImportPreview, Vec<Planned>), AgentError> {
        let from = Path::new(from);
        credentials::refuse_network_path(from).map_err(invalid)?;
        if !from.is_absolute() || !from.is_dir() {
            return Err(invalid(format!(
                "{} is not an absolute path to the Electron app's user-data folder",
                from.display()
            )));
        }
        let root = fs::canonicalize(from)
            .map_err(|error| invalid(format!("cannot read {}: {error}", from.display())))?;
        credentials::refuse_network_path(&root).map_err(invalid)?;
        let (profile, source, settings) = read_settings(&root, profile, self.profile_dir())?;
        let mut planned = Vec::new();
        for provider in &PROVIDERS {
            let active = active_id(&settings, provider);
            let accounts = settings
                .get(provider.accounts_key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for entry in &accounts {
                planned.push(self.plan_account(&root, provider, entry, active.as_deref()));
            }
        }
        let preview = ElectronImportPreview {
            profile,
            source: source.to_owned(),
            accounts: planned.iter().map(|plan| plan.account.clone()).collect(),
            not_imported: NOT_IMPORTED.iter().map(|&note| note.to_owned()).collect(),
        };
        Ok((preview, planned))
    }

    /// Judges one Electron account: its id, where its login folder is, its declared files, and whether it was imported
    /// already.
    fn plan_account(
        &self,
        root: &Path,
        provider: &Provider,
        entry: &Value,
        active: Option<&str>,
    ) -> Planned {
        let source_id = text(entry, "id").unwrap_or_default();
        let email = text(entry, "email").unwrap_or_default();
        let mut account = ElectronAccount {
            kind: provider.kind.to_owned(),
            label: label_of(&email, provider.kind),
            subscription: (provider.subscription)(entry),
            active: active == Some(source_id.as_str()) && !source_id.is_empty(),
            importable: false,
            reason: None,
            files: Vec::new(),
            source_id,
        };
        match self.locate(root, provider, entry, &account) {
            Ok((home, files)) => {
                account.importable = true;
                account.files = files;
                Planned {
                    account,
                    home: Some(home),
                }
            }
            Err(reason) => {
                account.reason = Some(reason);
                Planned {
                    account,
                    home: None,
                }
            }
        }
    }

    /// The account's login folder inside `root` and the declared files the import would copy, or why it cannot be
    /// imported.
    fn locate(
        &self,
        root: &Path,
        provider: &Provider,
        entry: &Value,
        account: &ElectronAccount,
    ) -> Result<(PathBuf, Vec<String>), String> {
        if !valid_source_id(&account.source_id) {
            return Err("its id is not a plain folder name".to_owned());
        }
        if text(entry, provider.runtime_key).as_deref() == Some("wsl") {
            let distro = text(entry, "wslDistro").unwrap_or_else(|| "WSL".to_owned());
            return Err(format!(
                "its login lives inside the WSL distribution {distro}; import it there with `massorca agent accounts \
                 import {}`",
                provider.kind
            ));
        }
        self.require_enabled_kind(provider.kind)
            .map_err(|error| error.message)?;
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let Some(decl) = catalog.find(provider.kind).and_then(|entry| entry.valid()) else {
            return Err(format!(
                "MassOrca has no usable agent kind {}",
                provider.kind
            ));
        };
        // Only a recorded identity equal to the account's email marks it as imported already; labels prove nothing.
        let email = text(entry, "email").map(|email| normalized_identity(&email));
        if let Some(email) = email
            && let Ok(existing) = self.accounts_list(provider.kind)
            && let Some(found) = existing.iter().find(|row| {
                row.identity
                    .as_deref()
                    .is_some_and(|identity| normalized_identity(identity) == email)
            })
        {
            return Err(format!("already imported as account {}", found.id));
        }
        let home = login_folder(root, provider, entry, &account.source_id)?;
        let Some(declared) = decl.credentials.as_ref() else {
            return Err(format!(
                "agent kind {} declares no login files",
                provider.kind
            ));
        };
        let mut files = Vec::new();
        let mut missing = Vec::new();
        for name in &declared.files {
            // The state file's source may be larger (decision 0099).
            let cap = declared
                .state
                .as_ref()
                .filter(|state| &state.file == name)
                .map_or(MAX_FILE_BYTES, |state| state.max_source_bytes);
            match credentials::judge(&home.join(name), cap) {
                Ok(()) => files.push(name.clone()),
                Err(reason) if declared.required(name) => {
                    missing.push(format!("{name} ({reason})"))
                }
                Err(_) => {}
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "its login folder cannot be imported: {}{}",
                missing.join(", "),
                if cfg!(target_os = "macos") && provider.kind == "claude" {
                    "; on macOS Claude keeps its login in the Keychain, so sign the account in again"
                } else {
                    ""
                }
            ));
        }
        Ok((home, files))
    }
}

/// Makes the imported account its kind's active one, unless the account store already did.
fn activate(agents: &Agents, kind: &str, outcome: &mut ElectronAccountImported) {
    let Some(summary) = outcome.account.as_ref().filter(|summary| !summary.active) else {
        return;
    };
    if outcome.result != ImportResult::Imported {
        return;
    }
    match agents.accounts_activate(kind, &summary.id, None) {
        Ok(active) => outcome.account = Some(active),
        Err(error) => {
            tracing::warn!(kind, code = %error.code, "the Electron app's active account was not made active");
        }
    }
}

/// The account's login folder: the one its id names under `root`, or the one its settings name when that lies inside
/// `root`. Anything outside `root`, reached through a link or not, is refused.
fn login_folder(
    root: &Path,
    provider: &Provider,
    entry: &Value,
    id: &str,
) -> Result<PathBuf, String> {
    let named = text(entry, provider.path_key).map(PathBuf::from);
    let candidates =
        std::iter::once((provider.home)(root, id)).chain(named.filter(|path| path.is_absolute()));
    let mut refused = None;
    for candidate in candidates {
        // A path from the settings is checked before anything touches it: resolving a UNC path opens a connection.
        if let Err(reason) = credentials::refuse_network_path(&candidate) {
            refused = Some(reason);
            continue;
        }
        let Ok(resolved) = fs::canonicalize(&candidate) else {
            continue;
        };
        if resolved.starts_with(root) && resolved != root && resolved.is_dir() {
            return Ok(resolved);
        }
    }
    Err(refused.map_or_else(
        || "its login folder was not found inside the Electron app's user-data folder".to_owned(),
        |reason| format!("its login folder cannot be used: {reason}"),
    ))
}

/// The profile id read, the file its settings came from, and the settings object.
fn read_settings(
    root: &Path,
    profile: Option<&str>,
    profile_dir: &Path,
) -> Result<(String, &'static str, Value), AgentError> {
    let index = [
        root.join(INDEX_FILE),
        root.join(format!("{INDEX_FILE}.bak")),
    ]
    .into_iter()
    .find_map(|path| read_json(&path, INDEX_CAP).ok());
    let profile = match (profile, &index) {
        (Some(chosen), _) => Some(chosen.to_owned()),
        (None, Some(index)) => text(index, "activeProfileId"),
        (None, None) => None,
    };
    let Some(profile) = profile else {
        // A build from before profiles keeps its state in the user-data folder itself.
        let legacy = root.join(LEGACY_FILE);
        let data = read_json(&legacy, JSON_CAP).map_err(|reason| {
            invalid(format!(
                "{} holds no Electron profile index and no readable {LEGACY_FILE} ({reason})",
                root.display()
            ))
        })?;
        return Ok(("legacy".to_owned(), LEGACY_FILE, settings_of(data)));
    };
    if !valid_profile_id(&profile) {
        return Err(invalid(format!(
            "{profile:?} is not an Electron profile id"
        )));
    }
    if let Some(index) = &index {
        let listed = index
            .get("profiles")
            .and_then(Value::as_array)
            .is_some_and(|profiles| {
                profiles
                    .iter()
                    .any(|listed| text(listed, "id").as_deref() == Some(profile.as_str()))
            });
        if !listed {
            return Err(invalid(format!(
                "the Electron profile index lists no profile {profile}"
            )));
        }
    }
    let mut directory = root.join("profiles").join(&profile);
    if let Ok(resolved) = fs::canonicalize(&directory) {
        if !resolved.starts_with(root) || resolved == root {
            return Err(invalid(format!(
                "Electron profile {profile} resolves outside the user-data folder; it is never read"
            )));
        }
        directory = resolved;
    }
    let database = directory.join(DATABASE_FILE);
    if fs::symlink_metadata(&database).is_ok() {
        let settings = read_database_settings(&database, profile_dir)?;
        return Ok((profile, DATABASE_FILE, settings));
    }
    let data = read_json(&directory.join(LEGACY_FILE), JSON_CAP).map_err(|reason| {
        invalid(format!(
            "Electron profile {profile} has no {DATABASE_FILE} and no readable {LEGACY_FILE} ({reason})"
        ))
    })?;
    Ok((profile, LEGACY_FILE, settings_of(data)))
}

/// The settings document of a profile database, read from a private copy of the database and its write-ahead log.
fn read_database_settings(database: &Path, profile_dir: &Path) -> Result<Value, AgentError> {
    // One copy at a time: each import sweeps the copies an interrupted one left.
    let _gate = COPY_GATE.lock().unwrap_or_else(PoisonError::into_inner);
    let copy = CopyDir::create(profile_dir)?;
    let copied = copy.0.join(DATABASE_FILE);
    for (source, target) in [
        (database.to_path_buf(), copied.clone()),
        (with_suffix(database, "-wal"), with_suffix(&copied, "-wal")),
    ] {
        let bytes = match credentials::read_capped(&source, DATABASE_CAP) {
            Ok(bytes) => bytes,
            Err(reason) if reason == credentials::MISSING && source != database => continue,
            Err(reason) => {
                return Err(invalid(format!(
                    "{} cannot be read: {reason}",
                    source.display()
                )));
            }
        };
        credentials::write_private_file(&target, &bytes)
            .map_err(|error| internal("copy the Electron profile database", &error))?;
    }
    let connection = rusqlite::Connection::open(&copied).map_err(|error| {
        invalid(format!(
            "the Electron profile database cannot be opened: {error}"
        ))
    })?;
    let payload: Option<String> = connection
        .query_row(
            "SELECT payload FROM profile_state_documents WHERE domain = 'settings'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })
        .map_err(|error| {
            invalid(format!(
                "the Electron profile database cannot be read: {error}"
            ))
        })?;
    drop(connection);
    let Some(payload) = payload else {
        return Ok(Value::Object(serde_json::Map::new()));
    };
    let settings: Value = serde_json::from_str(&payload)
        .map_err(|_| invalid("the Electron profile's settings are not JSON".to_owned()))?;
    Ok(settings_of(settings))
}

/// Serialises database copies in this process, so a sweep never deletes a copy still being read.
static COPY_GATE: Mutex<()> = Mutex::new(());

/// Where database copies are made: `<profile>/agents/electron-copies`, never the shared temporary folder.
const COPIES_DIR: &str = "electron-copies";

/// One owner-only folder holding a database copy, deleted when dropped.
struct CopyDir(PathBuf);

impl CopyDir {
    /// Makes `<profile>/agents/electron-copies/<id>` owner-only (a protected owner-only DACL on Windows, `0700`
    /// elsewhere), after deleting the copies an interrupted import left. A link anywhere on the way is refused.
    fn create(profile_dir: &Path) -> Result<Self, AgentError> {
        let agents = paths::agents_dir(profile_dir);
        let copies = agents.join(COPIES_DIR);
        for dir in [&agents, &copies] {
            match credentials::create_private_dir(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(internal("make the private copies folder", &error)),
            }
            plain_dir(dir)?;
        }
        sweep_copies(&copies);
        let copy = Self(copies.join(uuid::Uuid::new_v4().simple().to_string()));
        credentials::create_private_dir(&copy.0)
            .map_err(|error| internal("make a private folder for the copy", &error))?;
        plain_dir(&copy.0)?;
        #[cfg(windows)]
        if !massorca_profile::has_owner_only_dacl(&copy.0)
            .map_err(|error| internal("read the copy folder's access", &error))?
        {
            return Err(invalid(format!(
                "the copy folder {} is not owner-only; nothing was read",
                copy.0.display()
            )));
        }
        Ok(copy)
    }
}

impl Drop for CopyDir {
    fn drop(&mut self) {
        let plain = fs::symlink_metadata(&self.0)
            .is_ok_and(|meta| meta.is_dir() && !credentials::is_link(&meta));
        if plain && fs::remove_dir_all(&self.0).is_err() {
            tracing::warn!(copy = %self.0.display(), "a copy of the Electron profile database could not be deleted");
        }
    }
}

/// Deletes every copy folder left in `copies`; a link is left alone, never followed.
fn sweep_copies(copies: &Path) {
    let Ok(entries) = fs::read_dir(copies) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let plain = fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_dir() && !credentials::is_link(&meta));
        if plain && fs::remove_dir_all(&path).is_err() {
            tracing::warn!(copy = %path.display(), "a leftover Electron database copy could not be deleted");
        }
    }
}

/// Refuses `dir` unless it is a plain directory, not a link.
fn plain_dir(dir: &Path) -> Result<(), AgentError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !credentials::is_link(&meta) => Ok(()),
        _ => Err(invalid(format!(
            "{} is not a plain directory; database copies are never made through a link",
            dir.display()
        ))),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A whole `orca-data.json` keeps its settings under `settings`; a settings document is the object itself.
fn settings_of(value: Value) -> Value {
    match value.get("settings") {
        Some(settings) if settings.is_object() => settings.clone(),
        _ => value,
    }
}

/// A JSON file, read without following a link, at most `cap` bytes.
fn read_json(path: &Path, cap: u64) -> Result<Value, String> {
    let bytes = credentials::read_capped(path, cap)?;
    serde_json::from_slice(&bytes).map_err(|_| "not JSON".to_owned())
}

/// The Electron app's active account of a provider on the host: its per-runtime choice first, then its single one.
fn active_id(settings: &Value, provider: &Provider) -> Option<String> {
    settings
        .get(provider.active_by_runtime_key)
        .and_then(|by_runtime| text(by_runtime, "host"))
        .or_else(|| text(settings, provider.active_key))
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The new account's label: the email without control characters, at most the store's label length.
fn label_of(email: &str, kind: &str) -> String {
    let cleaned: String = email
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_TEXT_CHARS)
        .collect();
    if cleaned.is_empty() {
        format!("electron {kind}")
    } else {
        cleaned
    }
}

fn valid_source_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

fn valid_profile_id(id: &str) -> bool {
    valid_source_id(id) && id.starts_with(|character: char| character.is_ascii_alphanumeric())
}

fn invalid(message: String) -> AgentError {
    AgentError::new(codes::REQUEST_INVALID_PARAMS, message)
}

fn internal(doing: &str, error: &io::Error) -> AgentError {
    AgentError::new(codes::INTERNAL, format!("cannot {doing}: {error}"))
}

#[cfg(test)]
#[path = "electron_import_tests.rs"]
mod tests;
