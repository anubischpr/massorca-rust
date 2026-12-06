//! Crash-safe journal and OS lock for `<profile>/skills/trash/` (SKL-14, decision 0245).

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_profile::LOCK_FILE;
use serde::{Deserialize, Serialize};

use super::placement_tree::is_link;
use super::trash::{SkillDeleteError, io_at, is_inside_root, valid_trash_id};
use crate::lockfile::write_atomic;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashStore(PathBuf);

impl TrashStore {
    pub fn in_profile(profile_dir: &Path) -> Self {
        Self(profile_dir.join("skills").join("trash"))
    }
    pub fn root(&self) -> &Path {
        &self.0
    }
    pub(super) fn entry_dir(&self, id: &str) -> PathBuf {
        self.0.join(id)
    }
    pub(super) fn journal_path(&self) -> PathBuf {
        self.0.join("journal.json")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TrashOp {
    Delete,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TrashPhase {
    Prepared,
    Staged,
    Committed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct TrashJournal {
    pub(super) version: u32,
    pub(super) operation: TrashOp,
    pub(super) phase: TrashPhase,
    pub(super) trash_id: String,
    pub(super) source_path: PathBuf,
    pub(super) trash_dir: PathBuf,
    pub(super) allowed_roots: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) staging_path: Option<PathBuf>,
}

pub(super) fn with_trash_lock<T>(
    store: &TrashStore,
    create: bool,
    run: impl FnOnce() -> Result<T, SkillDeleteError>,
) -> Result<T, SkillDeleteError> {
    let held = acquire_lock(store, create)?;
    if held.is_some() {
        recover_locked(store)?;
    }
    run()
}

/// Recovers an interrupted trash or restore transaction on `store`, if a journal exists.
pub fn recover_skill_trash(store: &TrashStore) -> Result<(), SkillDeleteError> {
    with_trash_lock(store, false, || Ok(()))
}

pub(super) fn write_journal(store: &TrashStore, j: &TrashJournal) -> Result<(), SkillDeleteError> {
    let bytes =
        serde_json::to_vec(j).map_err(|e| SkillDeleteError::InvalidRecord(e.to_string()))?;
    write_atomic(&store.journal_path(), &bytes).map_err(SkillDeleteError::from)
}

pub(super) fn clear_journal(store: &TrashStore) -> Result<(), SkillDeleteError> {
    match fs::remove_file(store.journal_path()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_at("cannot remove trash journal", &store.journal_path())(
            e,
        )),
    }
}

fn recover_locked(store: &TrashStore) -> Result<(), SkillDeleteError> {
    let path = store.journal_path();
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_at("cannot read trash journal", &path)(e)),
    };
    let j: TrashJournal =
        serde_json::from_str(&text).map_err(|e| SkillDeleteError::InvalidRecord(e.to_string()))?;
    if j.version != 1
        || !valid_trash_id(&j.trash_id)
        || j.trash_dir != store.entry_dir(&j.trash_id)
        || !j.source_path.is_absolute()
        || j.source_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || !j
            .allowed_roots
            .iter()
            .any(|r| is_inside_root(r, &j.source_path))
    {
        return Err(SkillDeleteError::InvalidRecord(
            "invalid trash journal".to_owned(),
        ));
    }
    let payload = j.trash_dir.join("skill");
    match (j.operation, j.phase) {
        (TrashOp::Delete, TrashPhase::Prepared)
            if j.source_path.symlink_metadata().is_ok() || payload.symlink_metadata().is_err() =>
        {
            remove_if_exists(&j.trash_dir)?;
        }
        (TrashOp::Delete, TrashPhase::Staged) => {
            if let Ok(m) = fs::symlink_metadata(&j.source_path)
                && !is_link(&m)
                && j.allowed_roots
                    .iter()
                    .any(|r| is_inside_root(r, &j.source_path))
            {
                fs::remove_dir_all(&j.source_path)
                    .map_err(io_at("cannot remove trashed skill", &j.source_path))?;
            }
        }
        (TrashOp::Restore, TrashPhase::Prepared) => {
            if j.source_path.symlink_metadata().is_ok() && payload.symlink_metadata().is_err() {
                remove_if_exists(&j.trash_dir)?;
            } else if let Some(staging) = &j.staging_path {
                remove_if_exists(staging)?;
            }
        }
        (TrashOp::Restore, TrashPhase::Staged) => remove_if_exists(&j.trash_dir)?,
        _ => {}
    }
    clear_journal(store)
}

fn remove_if_exists(path: &Path) -> Result<(), SkillDeleteError> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_at("cannot inspect path during recovery", path)(e)),
        Ok(m) if is_link(&m) => Err(SkillDeleteError::UnsafeTarget("recovery refused link")),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path).map_err(io_at("cleanup failed", path)),
        Ok(_) => fs::remove_file(path).map_err(io_at("cleanup failed", path)),
    }
}

fn acquire_lock(store: &TrashStore, create: bool) -> Result<Option<fs::File>, SkillDeleteError> {
    let create = create || store.journal_path().exists();
    if create {
        fs::create_dir_all(store.root())
            .map_err(io_at("cannot create trash folder", store.root()))?;
    }
    let lock_path = store.root().join(LOCK_FILE);
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true).create(create).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x0020_0000);
    }
    let file = match opts.open(&lock_path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
        Err(e) => return Err(io_at("cannot open trash lock", &lock_path)(e)),
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(fs::TryLockError::WouldBlock) => return Err(SkillDeleteError::Busy),
            Err(fs::TryLockError::Error(e)) => {
                return Err(io_at("cannot lock trash folder", &lock_path)(e));
            }
        }
    }
}
