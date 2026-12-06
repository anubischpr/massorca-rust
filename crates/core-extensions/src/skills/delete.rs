//! Server-driven safe deletion planning and execution for local skills (SKL-14, decision 0245).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use super::discover::{DiscoveredSkill, DiscoveryRequest, discover, in_system_folder};
use super::placement_tree::is_link;
use super::roots::{SkillRoot, SkillSourceKind, discovery_roots};
use super::trash::{
    MAX_DELETE_BATCH as TRASH_MAX_BATCH, SkillDeleteError, TrashTarget, has_link_between,
    is_inside_root, move_to_trash_locked,
};
use super::trash_journal::{TrashStore, with_trash_lock};

/// Maximum number of skills that can be previewed, deleted, or purged in one batch.
pub const MAX_DELETE_BATCH: usize = TRASH_MAX_BATCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteBlockReason {
    NotFound,
    Bundled,
    Plugin,
    Symlink,
    OutsideRoots,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePlanEntry {
    pub skill_id: String,
    pub name: String,
    pub source_kind: Option<SkillSourceKind>,
    pub source_label: String,
    pub root_path: Option<PathBuf>,
    pub directory_path: Option<PathBuf>,
    pub block_reason: Option<DeleteBlockReason>,
    fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePlan {
    pub entries: Vec<DeletePlanEntry>,
    pub guard_token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteStatus {
    Deleted,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteEntryReport {
    pub skill_id: String,
    pub name: String,
    pub status: DeleteStatus,
    pub trash_id: Option<String>,
    pub block_reason: Option<DeleteBlockReason>,
    pub error: Option<String>,
}

/// Allowed `Home` and `Repo` skill roots derived from `request`.
pub fn allowed_delete_roots(request: &DiscoveryRequest) -> Vec<PathBuf> {
    discovery_roots(request)
        .into_iter()
        .filter(|r| matches!(r.kind, SkillSourceKind::Home | SkillSourceKind::Repo))
        .map(|r| r.path)
        .collect()
}

/// Builds a fresh deletion plan and fail-closed `guard_token` from disk; changes nothing.
pub fn preview_delete(
    request: &DiscoveryRequest,
    skill_ids: &[String],
) -> Result<DeletePlan, SkillDeleteError> {
    let ids = normalize_ids(skill_ids)?;
    let all_roots = discovery_roots(request);
    let scan = discover(&DiscoveryRequest {
        source_kinds: Vec::new(),
        ..request.clone()
    });
    let by_id: HashMap<&str, &DiscoveredSkill> =
        scan.skills.iter().map(|s| (s.id.as_str(), s)).collect();
    let entries: Vec<DeletePlanEntry> = ids
        .into_iter()
        .map(|id| match by_id.get(id.as_str()) {
            None => blocked(id, String::new(), None, DeleteBlockReason::NotFound),
            Some(skill) => plan_skill(skill, &all_roots),
        })
        .collect();
    let guard_token = compute_guard_token(&entries);
    Ok(DeletePlan {
        entries,
        guard_token,
    })
}

/// Re-scans disk under the trash lock, verifies `guard_token`, and moves eligible skills to trash.
pub fn execute_delete(
    request: &DiscoveryRequest,
    store: &TrashStore,
    skill_ids: &[String],
    guard_token: &str,
) -> Result<Vec<DeleteEntryReport>, SkillDeleteError> {
    if guard_token.trim().is_empty() {
        return Err(SkillDeleteError::GuardMismatch);
    }
    let allowed_roots = allowed_delete_roots(request);
    with_trash_lock(store, true, || {
        let plan = preview_delete(request, skill_ids)?;
        if plan.guard_token.as_deref() != Some(guard_token) {
            return Err(SkillDeleteError::GuardMismatch);
        }
        Ok(plan
            .entries
            .into_iter()
            .map(|e| {
                if e.block_reason.is_some() {
                    return DeleteEntryReport {
                        skill_id: e.skill_id,
                        name: e.name,
                        status: DeleteStatus::Skipped,
                        trash_id: None,
                        block_reason: e.block_reason,
                        error: None,
                    };
                }
                let (Some(root), Some(dir)) = (e.root_path.as_deref(), e.directory_path.as_deref())
                else {
                    return DeleteEntryReport {
                        skill_id: e.skill_id,
                        name: e.name,
                        status: DeleteStatus::Skipped,
                        trash_id: None,
                        block_reason: Some(DeleteBlockReason::OutsideRoots),
                        error: None,
                    };
                };
                let target = TrashTarget {
                    skill_id: &e.skill_id,
                    name: &e.name,
                    is_repo: e.source_kind == Some(SkillSourceKind::Repo),
                    source_label: &e.source_label,
                    root_path: root,
                    original_path: dir,
                };
                match move_to_trash_locked(store, &allowed_roots, &target) {
                    Ok(id) => DeleteEntryReport {
                        skill_id: e.skill_id,
                        name: e.name,
                        status: DeleteStatus::Deleted,
                        trash_id: Some(id),
                        block_reason: None,
                        error: None,
                    },
                    Err(err) => DeleteEntryReport {
                        skill_id: e.skill_id,
                        name: e.name,
                        status: DeleteStatus::Failed,
                        trash_id: None,
                        block_reason: None,
                        error: Some(err.to_string()),
                    },
                }
            })
            .collect())
    })
}

fn plan_skill(skill: &DiscoveredSkill, all_roots: &[SkillRoot]) -> DeletePlanEntry {
    let block = |reason| {
        blocked(
            skill.id.clone(),
            skill.name.clone(),
            Some(skill.source_kind),
            reason,
        )
    };
    match skill.source_kind {
        SkillSourceKind::Bundled => return block(DeleteBlockReason::Bundled),
        SkillSourceKind::Plugin => return block(DeleteBlockReason::Plugin),
        SkillSourceKind::Home | SkillSourceKind::Repo => {}
    }
    let Some(owning_root) = all_roots.iter().find(|r| {
        matches!(r.kind, SkillSourceKind::Home | SkillSourceKind::Repo)
            && is_inside_root(&r.path, &skill.directory_path)
    }) else {
        return block(DeleteBlockReason::OutsideRoots);
    };
    if all_roots.iter().any(|r| {
        r.kind == SkillSourceKind::Plugin && is_inside_root(&r.path, &skill.directory_path)
    }) {
        return block(DeleteBlockReason::Plugin);
    }
    if owning_root.kind == SkillSourceKind::Home
        && in_system_folder(owning_root, &skill.skill_file_path)
    {
        return block(DeleteBlockReason::Bundled);
    }
    match has_link_between(&owning_root.path, &skill.skill_file_path) {
        Ok(true) => return block(DeleteBlockReason::Symlink),
        Err(_) => return block(DeleteBlockReason::Unreadable),
        Ok(false) => {}
    }
    let (Ok(dm), Ok(fm)) = (
        fs::symlink_metadata(&skill.directory_path),
        fs::symlink_metadata(&skill.skill_file_path),
    ) else {
        return block(DeleteBlockReason::Unreadable);
    };
    if is_link(&dm) || !dm.is_dir() || is_link(&fm) || !fm.is_file() {
        return block(DeleteBlockReason::Symlink);
    }
    let Some(fp) = skill_fingerprint(&skill.id, &skill.directory_path) else {
        return block(DeleteBlockReason::Unreadable);
    };
    DeletePlanEntry {
        skill_id: skill.id.clone(),
        name: skill.name.clone(),
        source_kind: Some(skill.source_kind),
        source_label: skill.source_label.clone(),
        root_path: Some(owning_root.path.clone()),
        directory_path: Some(skill.directory_path.clone()),
        block_reason: None,
        fingerprint: Some(fp),
    }
}

fn skill_fingerprint(skill_id: &str, dir: &Path) -> Option<String> {
    let mut entries = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), PathBuf::new())];
    while let Some((cur, rel)) = stack.pop() {
        let meta = fs::symlink_metadata(&cur).ok()?;
        let mtime = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_nanos())?;
        entries.push((
            rel.to_string_lossy().into_owned(),
            meta.len(),
            mtime,
            meta.is_dir(),
        ));
        if meta.is_dir() && !is_link(&meta) {
            for child in fs::read_dir(&cur).ok()? {
                let child = child.ok()?;
                stack.push((child.path(), rel.join(child.file_name())));
            }
        }
    }
    entries.sort();
    let mut h = Sha256::new();
    h.update(skill_id.as_bytes());
    h.update(b"\0");
    h.update(dir.to_string_lossy().as_bytes());
    for (rel, len, mtime, is_dir) in entries {
        h.update(b"\0");
        h.update(rel.as_bytes());
        h.update(len.to_le_bytes());
        h.update(mtime.to_le_bytes());
        h.update([u8::from(is_dir)]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn compute_guard_token(entries: &[DeletePlanEntry]) -> Option<String> {
    if !entries.iter().any(|e| e.block_reason.is_none()) {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"skill-delete-guard-v1\0");
    for e in entries {
        h.update(e.skill_id.as_bytes());
        h.update(b"\0");
        h.update(e.fingerprint.as_deref().unwrap_or("blocked").as_bytes());
        h.update(b"\n");
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn normalize_ids(skill_ids: &[String]) -> Result<Vec<String>, SkillDeleteError> {
    if skill_ids.is_empty() {
        return Err(SkillDeleteError::InvalidInput("choose at least one skill"));
    }
    if skill_ids.len() > MAX_DELETE_BATCH {
        return Err(SkillDeleteError::BatchLimitExceeded {
            count: skill_ids.len(),
            max: MAX_DELETE_BATCH,
        });
    }
    let mut seen = HashSet::new();
    Ok(skill_ids
        .iter()
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect())
}

fn blocked(
    skill_id: String,
    name: String,
    source_kind: Option<SkillSourceKind>,
    reason: DeleteBlockReason,
) -> DeletePlanEntry {
    DeletePlanEntry {
        skill_id,
        name,
        source_kind,
        source_label: String::new(),
        root_path: None,
        directory_path: None,
        block_reason: Some(reason),
        fingerprint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::trash::{cross_volume_move, list_trash, purge_trash, restore_trash};
    use super::super::trash_journal::{
        TrashJournal, TrashOp, TrashPhase, recover_skill_trash, write_journal,
    };
    use super::*;

    #[test]
    fn refuses_symlink_or_junction_and_batch_over_512_and_recovers_crash() {
        let tmp = tempfile::tempdir().expect("tmp");
        let home = tmp.path().join("home");
        let store = TrashStore::in_profile(&tmp.path().join("profile"));
        let real = tmp.path().join("outside");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("SKILL.md"), "---\nname: ext\n---\n").unwrap();
        let link = home.join(".cursor/skills/ext");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        #[cfg(windows)]
        junction::create(&real, &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let req = DiscoveryRequest {
            home: home.clone(),
            ..Default::default()
        };
        let scan = discover(&req);
        let plan = preview_delete(&req, &[scan.skills[0].id.clone()]).unwrap();
        assert_eq!(
            plan.entries[0].block_reason,
            Some(DeleteBlockReason::Symlink)
        );
        assert!(plan.guard_token.is_none());

        let too_many: Vec<String> = (0..=MAX_DELETE_BATCH).map(|i| format!("s{i}")).collect();
        assert!(matches!(
            preview_delete(&req, &too_many),
            Err(SkillDeleteError::BatchLimitExceeded { .. })
        ));

        let src = home.join(".claude/skills/cross");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "---\nname: cross\n---\n").unwrap();
        let dst = store.root().join("cross-1/skill");
        let stg = store.root().join("cross-1/.stg");
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        cross_volume_move(&src, &dst, &stg, |_| Ok(())).unwrap();
        assert!(!src.exists() && dst.join("SKILL.md").is_file());

        let orphan = home.join(".claude/skills/orphan");
        fs::create_dir_all(&orphan).unwrap();
        fs::write(orphan.join("SKILL.md"), "---\nname: orphan\n---\n").unwrap();
        let trash_dir = store.root().join("orphan-1");
        fs::create_dir_all(trash_dir.join("skill")).unwrap();
        write_journal(
            &store,
            &TrashJournal {
                version: 1,
                operation: TrashOp::Delete,
                phase: TrashPhase::Prepared,
                trash_id: "orphan-1".into(),
                source_path: orphan.clone(),
                trash_dir: trash_dir.clone(),
                allowed_roots: allowed_delete_roots(&req),
                staging_path: None,
            },
        )
        .unwrap();
        recover_skill_trash(&store).unwrap();
        assert!(orphan.join("SKILL.md").is_file() && !trash_dir.exists());
        assert!(list_trash(&store).unwrap().is_empty());
        let _ = (restore_trash, purge_trash);
    }
}
