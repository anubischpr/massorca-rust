//! The journal of a placement write (decision 0150, crash safety). A write records in `placements.journal.json`, beside the
//! record, what it will create before its first change, and each change it completes. Its commit is the record: once the
//! journal holds the final record every change is done, so recovery only writes that record. Before the commit, recovery
//! undoes a place, and finishes an unplace or a refresh, since their removals cannot be undone. Recovery touches only what
//! the journal proves MassOrca made: a link to the canonical copy, a folder with the journal's digest, or a staging folder
//! the journal names.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::bundled::{bundled_staging, find_bundled, refresh_locked};
use super::placement::{
    Removal, agent_folder, canonical_path, remove_copy, remove_placement, unplace_locked,
    valid_name,
};
use super::placement_agents::PlacementAgent;
use super::placement_error::PlacementError;
use super::placement_lock::Caller;
use super::placement_model::{ManagedSkill, PlacementScope, PlacementStore, Topology};
use super::placement_record;
use super::placement_tree::{is_link, is_plain_folder, staging_is_of};
use crate::lockfile::write_atomic;

/// The version this build writes and reads.
const VERSION: u32 = 1;
/// The journal's file name, beside the record.
const JOURNAL_FILE: &str = "placements.journal.json";

/// What a journaled write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    /// Places a canonical copy and agent folders; an interrupted one is undone.
    Place,
    /// Removes a skill's placements; an interrupted one is finished.
    Unplace,
    /// Replaces a bundled skill's placed text; an interrupted one is finished.
    Refresh,
}

/// The folders and the canonical copy a write creates, recorded before the first one is made.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Placing {
    /// The agents whose folder the write creates, by id.
    pub(super) agents: Vec<String>,
    /// The staging folder of the canonical copy, when the write creates the canonical copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) canonical_staging: Option<String>,
    /// The staging folder of each agent folder that is copied, by agent id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) agent_staging: BTreeMap<String, String>,
}

/// One journaled write, as the journal file holds it.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Journal {
    version: u32,
    operation: Operation,
    name: String,
    /// The workspace a workspace-scope write works under; absent for the home folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
    /// The folder the write works under: the home folder, or a workspace's root.
    root: PathBuf,
    /// The digest of the skill the write places or removes.
    digest: String,
    /// The agents an unplace or a refresh removes, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removing: Vec<String>,
    /// What the write creates, once known: a refresh knows it only after its removals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placing: Option<Placing>,
    /// Each change completed so far, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    completed: Vec<String>,
    /// The record the write commits to, set once every change is final.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committed: Option<Value>,
}

impl Journal {
    /// A write on `name` in `scope` under `root`, before any change.
    pub(super) fn new(
        operation: Operation,
        root: &Path,
        scope: &PlacementScope,
        name: &str,
        digest: &str,
        removing: Vec<String>,
    ) -> Self {
        Self {
            version: VERSION,
            operation,
            name: name.to_owned(),
            workspace: match scope {
                PlacementScope::Global => None,
                PlacementScope::Workspace(id) => Some(id.clone()),
            },
            root: root.to_path_buf(),
            digest: digest.to_owned(),
            removing,
            placing: None,
            completed: Vec::new(),
            committed: None,
        }
    }

    /// The same write, with what it creates recorded before its first change.
    pub(super) fn with_placing(mut self, placing: Placing) -> Self {
        self.placing = Some(placing);
        self
    }
}

/// A journaled write, from its first change to its commit.
pub(super) struct Transaction<'a> {
    store: &'a PlacementStore,
    journal: Journal,
}

impl<'a> Transaction<'a> {
    /// Writes the journal before the write's first change.
    pub(super) fn begin(
        store: &'a PlacementStore,
        journal: Journal,
    ) -> Result<Self, PlacementError> {
        write(store, &journal)?;
        checkpoint("begin");
        Ok(Self { store, journal })
    }

    /// Records what the write is about to create, before the first of it is made.
    pub(super) fn plan_placing(&mut self, placing: Placing) -> Result<(), PlacementError> {
        self.journal.placing = Some(placing);
        write(self.store, &self.journal)
    }

    /// Records one change as completed.
    pub(super) fn complete(&mut self, step: String) -> Result<(), PlacementError> {
        self.journal.completed.push(step);
        write(self.store, &self.journal)
    }

    /// Undoes what the write placed, keeping the journal, so the write can still record its commit.
    pub(super) fn undo_placing(&self) -> Result<(), PlacementError> {
        undo_recorded(&self.journal)
    }

    /// Ends a placement that failed in-process: undoes what it placed, then removes the journal.
    pub(super) fn abandon(self) -> Result<(), PlacementError> {
        self.undo_placing()?;
        remove(self.store)
    }

    /// Commits the write: every change is final and `skills` is the record. Writes it, then removes the journal.
    pub(super) fn commit(mut self, skills: &[ManagedSkill]) -> Result<(), PlacementError> {
        let record = placement_record::to_value(skills)?;
        checkpoint("commit");
        self.journal.committed = Some(record.clone());
        write(self.store, &self.journal)?;
        checkpoint("record");
        placement_record::save_value(self.store, &record)?;
        remove(self.store)
    }
}

/// Recovers an interrupted write for the folder and scope `caller` works under. Runs under the store's lock, before any
/// placement state is read. A journal for another folder or scope is refused, and nothing is removed.
pub(super) fn recover_locked(
    store: &PlacementStore,
    caller: &Caller<'_>,
) -> Result<(), PlacementError> {
    let Some(journal) = read(store)? else {
        return Ok(());
    };
    check_caller(&journal, caller)?;
    if let Some(record) = &journal.committed {
        // Why: every change is final, so only the record is left to write.
        placement_record::save_value(store, record)?;
        return remove(store);
    }
    match journal.operation {
        Operation::Place => {
            undo_recorded(&journal)?;
            remove(store)
        }
        Operation::Unplace => {
            let agents = agents_of(&journal.removing)?;
            settle(
                unplace_locked(caller.root, caller.scope, store, &journal.name, &agents)
                    .map(drop),
                store,
            )
        }
        Operation::Refresh => {
            undo_recorded(&journal)?;
            let skill = find_bundled(&journal.name).ok_or_else(|| {
                PlacementError::InvalidRecord(format!(
                    "the placement journal names a bundled skill {:?} this build does not ship",
                    journal.name
                ))
            })?;
            settle(
                refresh_locked(caller.root, store, &bundled_staging(store), skill).map(drop),
                store,
            )
        }
    }
}

/// The refusal for a journal that does not check out. The message names no path (decision 0150 says how to resolve it).
fn refused(why: &str) -> PlacementError {
    PlacementError::InvalidRecord(format!(
        "the placement journal {why}; decision 0150 says how to resolve it"
    ))
}

/// Refuses a journal for another folder or scope than the call's: its paths would not be the call's to change.
fn check_caller(journal: &Journal, caller: &Caller<'_>) -> Result<(), PlacementError> {
    if journal.root.as_path() != caller.root || scope_of(journal) != *caller.scope {
        return Err(refused("belongs to another folder or scope than this call"));
    }
    Ok(())
}

/// Whether `path` is absolute and made only of prefix, root and normal parts: no `..` and no `.`.
fn is_plain_root(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| {
            matches!(
                part,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        })
}

/// Whether `text` is a SHA-256 digest as the placement writes it: 64 lowercase hexadecimal digits.
fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Refuses a journal whose names, paths or digests could not have come from this build's writes. Every path a recovery
/// removes is built from the journal's name and root, so both are checked before anything else reads them.
fn check(journal: &Journal) -> Result<(), PlacementError> {
    if !valid_name(&journal.name) {
        return Err(refused("names a skill that is not a plain skill name"));
    }
    if !is_plain_root(&journal.root) {
        return Err(refused("names a folder that is not an absolute path without parent parts"));
    }
    if !is_digest(&journal.digest) {
        return Err(refused("holds a digest that is not a SHA-256 digest"));
    }
    if journal.workspace.as_deref() == Some("") {
        return Err(refused("names an empty workspace"));
    }
    for id in &journal.removing {
        agent_of(id)?;
    }
    if let Some(placing) = &journal.placing {
        for id in &placing.agents {
            agent_of(id)?;
        }
        for (id, staging) in &placing.agent_staging {
            agent_of(id)?;
            if !staging_is_of(&journal.name, staging) {
                return Err(refused("names a staging folder it could not have made"));
            }
        }
        if let Some(staging) = &placing.canonical_staging {
            if !staging_is_of(&journal.name, staging) {
                return Err(refused("names a staging folder it could not have made"));
            }
        }
    }
    Ok(())
}

/// A rerun that has nothing left to do ends the journal; any other failure keeps it for the next recovery.
fn settle(
    result: Result<(), PlacementError>,
    store: &PlacementStore,
) -> Result<(), PlacementError> {
    match result {
        Ok(()) | Err(PlacementError::NotPlaced(_) | PlacementError::NoAgents) => remove(store),
        Err(error) => Err(error),
    }
}

fn undo_recorded(journal: &Journal) -> Result<(), PlacementError> {
    match &journal.placing {
        Some(placing) => undo(journal, placing),
        None => Ok(()),
    }
}

/// Removes what a write placed: each agent folder it created and the canonical copy, where the folder is still the link or
/// the copy the write made, and each staging folder the journal names. The record is not touched.
fn undo(journal: &Journal, placing: &Placing) -> Result<(), PlacementError> {
    let canonical = canonical_path(&journal.root, &journal.name);
    for id in &placing.agents {
        let agent = agent_of(id)?;
        let Some(path) = agent_folder(&journal.root, agent, &journal.name) else {
            continue;
        };
        if let Some(staging) = placing.agent_staging.get(id) {
            remove_staging(&path, &journal.name, staging)?;
        }
        remove_own_folder(&path, &journal.digest, &canonical)?;
    }
    if let Some(staging) = &placing.canonical_staging {
        remove_staging(&canonical, &journal.name, staging)?;
        if matches!(remove_copy(&canonical, &journal.digest), Removal::Failed) {
            return Err(failed(&canonical));
        }
    }
    Ok(())
}

/// Removes an agent folder the write made: a link only while it reaches the canonical copy, a copy only while its digest
/// matches. Anything else is left as it is.
fn remove_own_folder(path: &Path, digest: &str, canonical: &Path) -> Result<(), PlacementError> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    let topology = if is_link(&meta) {
        Topology::Alias
    } else {
        Topology::Copy
    };
    if matches!(
        remove_placement(path, topology, digest, canonical),
        Removal::Failed
    ) {
        return Err(failed(path));
    }
    Ok(())
}

/// Removes the staging folder a write named beside `target`, if one is there. A name the skill could not have made is refused.
fn remove_staging(target: &Path, name: &str, staging: &str) -> Result<(), PlacementError> {
    if !staging_is_of(name, staging) {
        return Err(PlacementError::InvalidRecord(format!(
            "the placement journal names a folder {staging:?} that is not a staging folder of {name}"
        )));
    }
    let Some(parent) = target.parent() else {
        return Ok(());
    };
    let path = parent.join(staging);
    if is_plain_folder(&path) {
        fs::remove_dir_all(&path).map_err(|source| PlacementError::Io {
            message: "cannot remove a copy an interrupted write left",
            path,
            source,
        })?;
    }
    Ok(())
}

fn failed(path: &Path) -> PlacementError {
    PlacementError::Io {
        message: "cannot remove what an interrupted write left",
        path: path.to_path_buf(),
        source: io::Error::other("the folder could not be removed"),
    }
}

pub(super) fn journal_path(store: &PlacementStore) -> PathBuf {
    store.path().with_file_name(JOURNAL_FILE)
}

fn read(store: &PlacementStore) -> Result<Option<Journal>, PlacementError> {
    let path = journal_path(store);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(PlacementError::Io {
                message: "cannot read the placement journal",
                path,
                source,
            });
        }
    };
    let journal: Journal = serde_json::from_slice(&bytes).map_err(|error| {
        PlacementError::InvalidRecord(format!("the placement journal: {error}"))
    })?;
    if journal.version != VERSION {
        return Err(PlacementError::InvalidRecord(format!(
            "the placement journal is version {}; this build reads version {VERSION}",
            journal.version
        )));
    }
    check(&journal)?;
    Ok(Some(journal))
}

fn write(store: &PlacementStore, journal: &Journal) -> Result<(), PlacementError> {
    let bytes = serde_json::to_vec_pretty(journal)
        .map_err(|error| PlacementError::InvalidRecord(error.to_string()))?;
    write_atomic(&journal_path(store), &bytes).map_err(PlacementError::Store)
}

fn remove(store: &PlacementStore) -> Result<(), PlacementError> {
    let path = journal_path(store);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(PlacementError::Io {
            message: "cannot remove the placement journal",
            path,
            source,
        }),
    }
}

fn agent_of(id: &str) -> Result<PlacementAgent, PlacementError> {
    PlacementAgent::from_id(id).ok_or_else(|| {
        PlacementError::InvalidRecord(format!(
            "the placement journal names an unknown agent {id:?}"
        ))
    })
}

fn agents_of(ids: &[String]) -> Result<Vec<PlacementAgent>, PlacementError> {
    ids.iter().map(|id| agent_of(id)).collect()
}

fn scope_of(journal: &Journal) -> PlacementScope {
    match &journal.workspace {
        None => PlacementScope::Global,
        Some(id) => PlacementScope::Workspace(id.clone()),
    }
}

/// What a test runs at each change of a write.
#[cfg(test)]
pub(super) type CheckpointHook = Box<dyn FnMut(&str)>;

// The crash seam: a test stops or freezes a write at a named change. Outside tests it does nothing.
#[cfg(test)]
thread_local! {
    pub(super) static CHECKPOINT: std::cell::RefCell<Option<CheckpointHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn checkpoint(label: &str) {
    CHECKPOINT.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(label);
        }
    });
}

#[cfg(not(test))]
#[inline]
pub(super) fn checkpoint(_label: &str) {}
