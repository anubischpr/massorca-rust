//! Trash storage, restore, and manual purge for deleted local skill folders (SKL-14, decision 0245).

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::placement_error::PlacementError;
use super::placement_tree::{is_link, move_into_place, stage_copy};
use super::roots::SkillSourceKind;
use super::trash_journal::{
    TrashJournal, TrashOp, TrashPhase, TrashStore, clear_journal, with_trash_lock, write_journal,
};
use crate::lockfile::write_atomic;

/// Maximum number of skills that can be previewed, deleted, or purged in one batch.
pub const MAX_DELETE_BATCH: usize = 512;
const MANIFEST_FILE: &str = "manifest.json";
static TRASH_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, thiserror::Error)]
pub enum SkillDeleteError {
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("cannot process {count} skills at once; the batch limit is {max}")]
    BatchLimitExceeded { count: usize, max: usize },
    #[error(
        "the skill changed on disk or the guard token is invalid; preview again before deleting"
    )]
    GuardMismatch,
    #[error("another skill deletion or trash operation is running on this host; try again")]
    Busy,
    #[error("no trashed skill with id {0:?} was found")]
    TrashNotFound(String),
    #[error("cannot restore skill: {0} already exists")]
    RestoreConflict(PathBuf),
    #[error("cannot delete or restore skill: {0}")]
    UnsafeTarget(&'static str),
    #[error("the trash record is unreadable: {0}")]
    InvalidRecord(String),
    #[error("{message}: {path}")]
    Io {
        message: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Store(#[from] crate::error::Error),
}

impl From<PlacementError> for SkillDeleteError {
    fn from(err: PlacementError) -> Self {
        match err {
            PlacementError::Unsupported { reason, .. } => Self::UnsafeTarget(reason),
            PlacementError::Busy => Self::Busy,
            other => Self::InvalidRecord(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashEntry {
    pub trash_id: String,
    pub skill_id: String,
    pub name: String,
    pub source_kind: String,
    pub source_label: String,
    pub root_path: PathBuf,
    pub original_path: PathBuf,
    pub deleted_at_ms: i64,
}

impl TrashEntry {
    pub fn kind(&self) -> SkillSourceKind {
        if self.source_kind == "repo" {
            SkillSourceKind::Repo
        } else {
            SkillSourceKind::Home
        }
    }
}

/// Lists all recoverable skills currently in `<profile>/skills/trash/`.
pub fn list_trash(store: &TrashStore) -> Result<Vec<TrashEntry>, SkillDeleteError> {
    with_trash_lock(store, false, || {
        let Ok(entries) = fs::read_dir(store.root()) else {
            return Ok(Vec::new());
        };
        let mut items: Vec<TrashEntry> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|id| valid_trash_id(id) && store.entry_dir(id).join("skill").is_dir())
            .filter_map(|id| read_entry(store, &id).ok())
            .collect();
        items.sort_by(|a, b| {
            b.deleted_at_ms
                .cmp(&a.deleted_at_ms)
                .then_with(|| a.trash_id.cmp(&b.trash_id))
        });
        Ok(items)
    })
}

/// Restores `trash_id` back to its `original_path`, failing if the target exists or leaves allowed roots.
pub fn restore_trash(
    store: &TrashStore,
    allowed_roots: &[PathBuf],
    trash_id: &str,
) -> Result<TrashEntry, SkillDeleteError> {
    if !valid_trash_id(trash_id) {
        return Err(SkillDeleteError::TrashNotFound(trash_id.to_owned()));
    }
    with_trash_lock(store, true, || {
        let m = read_entry(store, trash_id)?;
        let trash_dir = store.entry_dir(trash_id);
        let payload = trash_dir.join("skill");
        let meta = fs::symlink_metadata(&payload)
            .map_err(|_| SkillDeleteError::TrashNotFound(trash_id.to_owned()))?;
        if is_link(&meta) || !meta.is_dir() {
            return Err(SkillDeleteError::UnsafeTarget(
                "trashed payload is not a plain folder",
            ));
        }
        let root = allowed_roots
            .iter()
            .find(|r| is_inside_root(r, &m.original_path))
            .ok_or(SkillDeleteError::UnsafeTarget(
                "original path is outside listed skill roots",
            ))?;
        if has_link_between(root, &m.original_path)? {
            return Err(SkillDeleteError::UnsafeTarget(
                "restore path crosses a symlink or junction",
            ));
        }
        if fs::symlink_metadata(&m.original_path).is_ok() {
            return Err(SkillDeleteError::RestoreConflict(m.original_path));
        }
        let parent = m
            .original_path
            .parent()
            .ok_or(SkillDeleteError::UnsafeTarget("missing parent"))?;
        fs::create_dir_all(parent).map_err(io_at("cannot create restore parent", parent))?;
        let mut j = TrashJournal {
            version: 1,
            operation: TrashOp::Restore,
            phase: TrashPhase::Prepared,
            trash_id: trash_id.to_owned(),
            source_path: m.original_path.clone(),
            trash_dir: trash_dir.clone(),
            allowed_roots: allowed_roots.to_vec(),
            staging_path: None,
        };
        write_journal(store, &j)?;
        let staging = parent.join(format!(
            ".{}.restoring-{}-{}",
            m.name,
            std::process::id(),
            TRASH_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        if let Err(err) = move_with_fallback(store, &mut j, &payload, &m.original_path, &staging) {
            let _ = clear_journal(store);
            return Err(err);
        }
        fs::remove_dir_all(&trash_dir).map_err(io_at("cannot clean trash entry", &trash_dir))?;
        clear_journal(store)?;
        Ok(m)
    })
}

/// `(purged_ids, failed_id_and_error)` returned by [`purge_trash`].
pub type PurgeOutcome = (Vec<String>, Vec<(String, String)>);

/// Permanently removes trashed entries manually. Never called automatically.
pub fn purge_trash(
    store: &TrashStore,
    trash_ids: &[String],
    all: bool,
) -> Result<PurgeOutcome, SkillDeleteError> {
    if !all && trash_ids.is_empty() {
        return Err(SkillDeleteError::InvalidInput(
            "choose at least one trash id or pass --all",
        ));
    }
    if !all && trash_ids.len() > MAX_DELETE_BATCH {
        return Err(SkillDeleteError::BatchLimitExceeded {
            count: trash_ids.len(),
            max: MAX_DELETE_BATCH,
        });
    }
    with_trash_lock(store, true, || {
        let targets = if all {
            fs::read_dir(store.root())
                .map(|es| {
                    es.flatten()
                        .filter_map(|e| e.file_name().into_string().ok())
                        .filter(|id| {
                            valid_trash_id(id) && store.entry_dir(id).join(MANIFEST_FILE).is_file()
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            trash_ids.to_vec()
        };
        let (mut purged, mut failed) = (Vec::new(), Vec::new());
        for id in targets {
            let dir = store.entry_dir(&id);
            if !valid_trash_id(&id) || !dir.join(MANIFEST_FILE).is_file() {
                failed.push((id, "trashed skill not found".to_owned()));
                continue;
            }
            match fs::remove_dir_all(&dir) {
                Ok(()) => purged.push(id),
                Err(e) => failed.push((id, e.to_string())),
            }
        }
        Ok((purged, failed))
    })
}

pub(super) struct TrashTarget<'a> {
    pub(super) skill_id: &'a str,
    pub(super) name: &'a str,
    pub(super) is_repo: bool,
    pub(super) source_label: &'a str,
    pub(super) root_path: &'a Path,
    pub(super) original_path: &'a Path,
}

pub(super) fn move_to_trash_locked(
    store: &TrashStore,
    allowed_roots: &[PathBuf],
    target: &TrashTarget<'_>,
) -> Result<String, SkillDeleteError> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let seq = TRASH_COUNTER.fetch_add(1, Ordering::Relaxed);
    let slug: String = target
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let trash_id = format!("{}-{now_ms}-{seq}", slug.trim_matches('-'));
    let trash_dir = store.entry_dir(&trash_id);
    let mut j = TrashJournal {
        version: 1,
        operation: TrashOp::Delete,
        phase: TrashPhase::Prepared,
        trash_id: trash_id.clone(),
        source_path: target.original_path.to_path_buf(),
        trash_dir: trash_dir.clone(),
        allowed_roots: allowed_roots.to_vec(),
        staging_path: None,
    };
    write_journal(store, &j)?;
    fs::create_dir_all(&trash_dir).map_err(io_at("cannot create trash entry", &trash_dir))?;
    let manifest = TrashEntry {
        trash_id: trash_id.clone(),
        skill_id: target.skill_id.to_owned(),
        name: target.name.to_owned(),
        source_kind: if target.is_repo { "repo" } else { "home" }.to_owned(),
        source_label: target.source_label.to_owned(),
        root_path: target.root_path.to_path_buf(),
        original_path: target.original_path.to_path_buf(),
        deleted_at_ms: now_ms,
    };
    let bytes = serde_json::to_vec(&manifest)
        .map_err(|e| SkillDeleteError::InvalidRecord(e.to_string()))?;
    write_atomic(&trash_dir.join(MANIFEST_FILE), &bytes)?;
    if let Err(err) = move_with_fallback(
        store,
        &mut j,
        target.original_path,
        &trash_dir.join("skill"),
        &trash_dir.join(".staging"),
    ) {
        let _ = fs::remove_dir_all(&trash_dir);
        let _ = clear_journal(store);
        return Err(err);
    }
    j.phase = TrashPhase::Committed;
    write_journal(store, &j)?;
    clear_journal(store)?;
    Ok(trash_id)
}

fn move_with_fallback(
    store: &TrashStore,
    j: &mut TrashJournal,
    from: &Path,
    to: &Path,
    staging: &Path,
) -> Result<(), SkillDeleteError> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e)
            if e.kind() == io::ErrorKind::CrossesDevices
                || matches!(e.raw_os_error(), Some(17 | 18)) =>
        {
            cross_volume_move(from, to, staging, |staged| {
                if !staged && matches!(j.operation, TrashOp::Restore) {
                    j.staging_path = Some(staging.to_path_buf());
                    write_journal(store, j)?;
                } else if staged {
                    j.phase = TrashPhase::Staged;
                    j.staging_path = None;
                    write_journal(store, j)?;
                }
                Ok(())
            })
        }
        Err(e) => Err(io_at("cannot move skill folder", from)(e)),
    }
}

pub(super) fn cross_volume_move(
    from: &Path,
    to: &Path,
    staging: &Path,
    mut on_step: impl FnMut(bool) -> Result<(), SkillDeleteError>,
) -> Result<(), SkillDeleteError> {
    on_step(false)?;
    stage_copy(from, staging)?;
    move_into_place(staging, to)?;
    on_step(true)?;
    fs::remove_dir_all(from).map_err(io_at(
        "cannot remove original folder after cross-volume copy",
        from,
    ))
}

fn read_entry(store: &TrashStore, trash_id: &str) -> Result<TrashEntry, SkillDeleteError> {
    let path = store.entry_dir(trash_id).join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            SkillDeleteError::TrashNotFound(trash_id.to_owned())
        } else {
            io_at("cannot read trash manifest", &path)(e)
        }
    })?;
    let entry: TrashEntry =
        serde_json::from_str(&text).map_err(|e| SkillDeleteError::InvalidRecord(e.to_string()))?;
    if entry.trash_id != trash_id {
        return Err(SkillDeleteError::InvalidRecord("id mismatch".into()));
    }
    Ok(entry)
}

pub(super) fn valid_trash_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn is_inside_root(root: &Path, target: &Path) -> bool {
    target.strip_prefix(root).is_ok_and(|rel| {
        rel.components().next().is_some()
            && rel.components().all(|c| matches!(c, Component::Normal(_)))
    })
}

pub(super) fn has_link_between(root: &Path, target: &Path) -> Result<bool, SkillDeleteError> {
    if fs::symlink_metadata(root).is_ok_and(|m| is_link(&m)) {
        return Ok(true);
    }
    let Ok(rel) = target.strip_prefix(root) else {
        return Ok(false);
    };
    let mut cur = root.to_path_buf();
    for part in rel.components() {
        cur.push(part.as_os_str());
        match fs::symlink_metadata(&cur) {
            Ok(m) if is_link(&m) => return Ok(true),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_at("cannot inspect path", &cur)(e)),
        }
    }
    Ok(false)
}

pub(super) fn io_at(msg: &'static str, path: &Path) -> impl FnOnce(io::Error) -> SkillDeleteError {
    let path = path.to_path_buf();
    move |source| SkillDeleteError::Io {
        message: msg,
        path,
        source,
    }
}
