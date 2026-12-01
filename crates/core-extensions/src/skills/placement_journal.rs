//! The journal of a placement write (decision 0150, crash safety). A write records in `placements.journal.json`, beside the
//! record, what it will create, what it moves aside before removing it, and each change it completes. Its commit is the
//! record: once the journal holds the final record every change is done, so recovery only writes that record. Before the
//! commit, recovery undoes a place, and finishes an unplace or a refresh, since their removals cannot be undone. Recovery
//! removes only what the journal proves MassOrca made: a link to the canonical copy, a folder whose identity and digest
//! match what the journal recorded, or a folder moved aside under a name the journal holds. A journal that does not check
//! out, or that belongs to another folder than the call's, is refused and nothing is removed. A journal of another scope
//! waits for a write in its own scope; reads skip it.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::bundled::{bundled_staging, find_bundled, refresh_locked};
use super::placement::{agent_folder, canonical_path, unplace_locked, valid_name};
use super::placement_agents::PlacementAgent;
use super::placement_error::PlacementError;
use super::placement_link::{link_points_to, remove_link};
use super::placement_lock::Caller;
use super::placement_model::{ManagedSkill, PlacementScope, PlacementStore};
use super::placement_record;
use super::placement_tree::{
    Identity, identity_of, is_link, is_plain_folder, staging_is_of, tombstone_is_of,
    tombstone_name, tree_digest,
};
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
    /// The identity of each agent folder or link the write created, recorded once it exists, by agent id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    agent_identity: BTreeMap<String, Identity>,
    /// The identity of the canonical copy, recorded once the write has created it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canonical_identity: Option<Identity>,
}

impl Placing {
    /// What a write creates, before any of it exists.
    pub(super) fn new(
        agents: Vec<String>,
        canonical_staging: Option<String>,
        agent_staging: BTreeMap<String, String>,
    ) -> Self {
        Self {
            agents,
            canonical_staging,
            agent_staging,
            agent_identity: BTreeMap::new(),
            canonical_identity: None,
        }
    }
}

/// A folder moved aside before its removal: recorded before the rename, deleted after it, so a crash in between is finished
/// by recovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Tombstone {
    /// The agent whose folder it was, or `None` for the canonical copy's folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    /// The name it was moved to, in the folder it was in.
    name: String,
    /// The identity of the folder that was moved, when it was known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<Identity>,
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
    /// The folders moved aside and not yet deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tombstones: Vec<Tombstone>,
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
            tombstones: Vec::new(),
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

    /// Takes over a journal already on disk, for recovery. Nothing is written until a change is recorded.
    fn resume(store: &'a PlacementStore, journal: Journal) -> Self {
        Self { store, journal }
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

    /// Records a folder or link this write made, with its identity, before it is moved into place. `owner` is the agent id, or
    /// `None` for the canonical copy.
    pub(super) fn record_created(
        &mut self,
        owner: Option<&str>,
        step: String,
        identity: Option<Identity>,
    ) -> Result<(), PlacementError> {
        if let (Some(placing), Some(identity)) = (self.journal.placing.as_mut(), identity) {
            match owner {
                None => placing.canonical_identity = Some(identity),
                Some(owner) => {
                    placing.agent_identity.insert(owner.to_owned(), identity);
                }
            }
        }
        self.journal.completed.push(step);
        write(self.store, &self.journal)
    }

    /// Removes a folder this write just made and does not keep.
    pub(super) fn discard_created(
        &mut self,
        owner: Option<&str>,
        path: &Path,
        identity: Option<Identity>,
    ) -> Result<(), PlacementError> {
        self.retire(owner, path, identity)
    }

    /// Removes a folder MassOrca placed, by moving it aside first. The tombstone is recorded before the rename and deleted
    /// after it, so a crash in between is finished by recovery, and a folder left half-deleted is never the skill's own name.
    pub(super) fn retire(
        &mut self,
        owner: Option<&str>,
        path: &Path,
        identity: Option<Identity>,
    ) -> Result<(), PlacementError> {
        let Some(parent) = path.parent() else {
            return Err(PlacementError::Io {
                message: "cannot remove a folder without a parent",
                path: path.to_path_buf(),
                source: io::Error::from(io::ErrorKind::InvalidInput),
            });
        };
        let tombstone = tombstone_name(&self.journal.name);
        self.journal.tombstones.push(Tombstone {
            agent: owner.map(str::to_owned),
            name: tombstone.clone(),
            identity,
        });
        write(self.store, &self.journal)?;
        checkpoint("tombstone-rename");
        if let Err(source) = fs::rename(path, parent.join(&tombstone)) {
            self.forget_tombstone(&tombstone)?;
            return Err(PlacementError::Io {
                message: "cannot move a folder aside before removing it",
                path: path.to_path_buf(),
                source,
            });
        }
        checkpoint("tombstone-delete");
        // Why: a folder that cannot be deleted now stays under its tombstone name, which the sweep removes later.
        let _ = fs::remove_dir_all(parent.join(&tombstone));
        self.forget_tombstone(&tombstone)
    }

    fn forget_tombstone(&mut self, tombstone: &str) -> Result<(), PlacementError> {
        self.journal
            .tombstones
            .retain(|entry| entry.name != tombstone);
        write(self.store, &self.journal)
    }

    /// Finishes the folders a crash left moved aside: each is deleted only where it is the folder the journal recorded.
    pub(super) fn resume_tombstones(&mut self) -> Result<(), PlacementError> {
        for entry in self.journal.tombstones.clone() {
            let Some(folder) = tombstone_folder(
                &self.journal.root,
                &self.journal.name,
                entry.agent.as_deref(),
            )?
            else {
                continue;
            };
            let path = folder.join(&entry.name);
            let proven = tombstone_is_of(&self.journal.name, &entry.name)
                && is_plain_folder(&path)
                && entry
                    .identity
                    .is_none_or(|identity| identity_of(&path) == Some(identity));
            if proven {
                fs::remove_dir_all(&path).map_err(|source| PlacementError::Io {
                    message: "cannot finish removing a folder an interrupted write moved aside",
                    path: path.clone(),
                    source,
                })?;
            }
        }
        self.journal.tombstones.clear();
        write(self.store, &self.journal)
    }

    /// Undoes what the write placed, keeping the journal, so the write can still record its commit. Each folder or link is
    /// removed only where the object is the one the write recorded, and each staging folder the journal names is removed.
    pub(super) fn undo_placing(&mut self) -> Result<(), PlacementError> {
        let Some(placing) = self.journal.placing.clone() else {
            return Ok(());
        };
        let root = self.journal.root.clone();
        let name = self.journal.name.clone();
        let digest = self.journal.digest.clone();
        let canonical = canonical_path(&root, &name);
        for id in &placing.agents {
            let agent = agent_of(id)?;
            let Some(path) = agent_folder(&root, agent, &name) else {
                continue;
            };
            if let Some(staging) = placing.agent_staging.get(id) {
                remove_staging(&path, &name, staging, &canonical)?;
            }
            if let Some(identity) = placing.agent_identity.get(id).copied() {
                self.undo_own(Some(id), &path, identity, &digest, &canonical)?;
            }
        }
        if let Some(staging) = &placing.canonical_staging {
            remove_staging(&canonical, &name, staging, &canonical)?;
        }
        if let Some(identity) = placing.canonical_identity {
            self.undo_own(None, &canonical, identity, &digest, &canonical)?;
        }
        Ok(())
    }

    /// Removes one object the write created, if it is still that object: a link only while it reaches the canonical copy,
    /// a folder only while its digest still matches. Anything else is left as it is.
    fn undo_own(
        &mut self,
        owner: Option<&str>,
        path: &Path,
        identity: Identity,
        digest: &str,
        canonical: &Path,
    ) -> Result<(), PlacementError> {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(());
        };
        // Why: a folder that appeared at this path after the write made its own is not ours, however it looks.
        if identity_of(path) != Some(identity) {
            return Ok(());
        }
        if is_link(&meta) {
            if link_points_to(path, canonical) {
                remove_link(path).map_err(|source| PlacementError::Io {
                    message: "cannot remove a link an interrupted write made",
                    path: path.to_path_buf(),
                    source,
                })?;
            }
            return Ok(());
        }
        if is_plain_folder(path) && tree_digest(path).ok().as_deref() == Some(digest) {
            self.retire(owner, path, Some(identity))?;
        }
        Ok(())
    }

    /// Ends a placement that failed in-process: finishes what it moved aside, undoes what it placed, removes the journal.
    pub(super) fn abandon(mut self) -> Result<(), PlacementError> {
        self.resume_tombstones()?;
        self.undo_placing()?;
        remove(self.store)
    }

    /// Commits the write: every change is final and `skills` is the record. Writes it, then removes the journal.
    pub(super) fn commit(mut self, skills: &[ManagedSkill]) -> Result<(), PlacementError> {
        self.resume_tombstones()?;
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
/// placement state is read. A journal for another folder is refused, and nothing is removed. A journal for another scope is
/// refused for a write, which must not replace it, and skipped by a read, which changes nothing (decision 0150).
pub(super) fn recover_locked(
    store: &PlacementStore,
    caller: &Caller<'_>,
    writing: bool,
) -> Result<(), PlacementError> {
    let Some(journal) = read(store)? else {
        return Ok(());
    };
    if !check_caller(&journal, caller, writing)? {
        return Ok(());
    }
    let mut tx = Transaction::resume(store, journal);
    tx.resume_tombstones()?;
    if let Some(record) = tx.journal.committed.clone() {
        // Why: every change is final, so only the record is left to write.
        placement_record::save_value(store, &record)?;
        return remove(store);
    }
    match tx.journal.operation {
        Operation::Place => {
            tx.undo_placing()?;
            remove(store)
        }
        Operation::Unplace => {
            let agents = agents_of(&tx.journal.removing)?;
            settle(
                unplace_locked(caller.root, caller.scope, store, &tx.journal.name, &agents)
                    .map(drop),
                store,
            )
        }
        Operation::Refresh => {
            tx.undo_placing()?;
            let skill = find_bundled(&tx.journal.name)
                .ok_or_else(|| refused("names a bundled skill this build does not ship"))?;
            settle(
                refresh_locked(caller.root, store, &bundled_staging(store), skill).map(drop),
                store,
            )
        }
    }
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

/// The refusal for a journal that does not check out. The message names no path (decision 0150 says how to resolve it).
fn refused(why: &str) -> PlacementError {
    PlacementError::InvalidRecord(format!(
        "the placement journal {why}; decision 0150 says how to resolve it"
    ))
}

/// Whether the call recovers `journal`. A journal for another folder is refused: its paths would not be the call's to change.
/// A journal for another scope is refused for a write, and skipped by a read until its own scope's write recovers it.
fn check_caller(
    journal: &Journal,
    caller: &Caller<'_>,
    writing: bool,
) -> Result<bool, PlacementError> {
    if scope_of(journal) != *caller.scope {
        if writing {
            return Err(refused("belongs to another scope than this call"));
        }
        return Ok(false);
    }
    if journal.root.as_path() != caller.root {
        return Err(refused("belongs to another folder than this call"));
    }
    Ok(true)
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
        return Err(refused(
            "names a folder that is not an absolute path without parent parts",
        ));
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
        if let Some(staging) = &placing.canonical_staging
            && !staging_is_of(&journal.name, staging)
        {
            return Err(refused("names a staging folder it could not have made"));
        }
    }
    for tombstone in &journal.tombstones {
        if let Some(agent) = &tombstone.agent {
            agent_of(agent)?;
        }
        if !tombstone_is_of(&journal.name, &tombstone.name) {
            return Err(refused(
                "names a folder moved aside under a name it could not have taken",
            ));
        }
    }
    Ok(())
}

/// The folder a tombstone was moved within: the canonical root, or the agent's own folder.
fn tombstone_folder(
    root: &Path,
    name: &str,
    owner: Option<&str>,
) -> Result<Option<PathBuf>, PlacementError> {
    match owner {
        None => Ok(canonical_path(root, name).parent().map(Path::to_path_buf)),
        Some(id) => Ok(agent_folder(root, agent_of(id)?, name)
            .and_then(|path| path.parent().map(Path::to_path_buf))),
    }
}

/// Removes the staging copy or link a write named beside `target`, if one is there. A link is removed only while it reaches
/// the canonical copy; a name the skill could not have made is refused.
fn remove_staging(
    target: &Path,
    name: &str,
    staging: &str,
    canonical: &Path,
) -> Result<(), PlacementError> {
    if !staging_is_of(name, staging) {
        return Err(refused("names a staging folder it could not have made"));
    }
    let Some(parent) = target.parent() else {
        return Ok(());
    };
    let path = parent.join(staging);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return Ok(());
    };
    if is_link(&meta) {
        if link_points_to(&path, canonical) {
            remove_link(&path).map_err(|source| PlacementError::Io {
                message: "cannot remove a link an interrupted write left",
                path: path.clone(),
                source,
            })?;
        }
    } else if is_plain_folder(&path) {
        fs::remove_dir_all(&path).map_err(|source| PlacementError::Io {
            message: "cannot remove a copy an interrupted write left",
            path,
            source,
        })?;
    }
    Ok(())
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
    PlacementAgent::from_id(id).ok_or_else(|| refused("names an unknown agent"))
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
