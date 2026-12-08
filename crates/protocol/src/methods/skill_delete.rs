//! Safe local skill deletion and trash recovery (`skills-delete/1`, SKL-14, decision 0245).

use serde::{Deserialize, Serialize};

use super::skills::SkillSourceKind;

pub const PREVIEW: &str = "skills.delete_preview";
pub const DELETE: &str = "skills.delete";
pub const TRASH_LIST: &str = "skills.trash.list";
pub const TRASH_RESTORE: &str = "skills.trash.restore";
pub const TRASH_PURGE: &str = "skills.trash.purge";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsDeletePreviewParams {
    #[serde(default)]
    pub skill_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsDeletePreviewResult {
    #[serde(default)]
    pub entries: Vec<SkillDeletePlanEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDeletePlanEntry {
    pub skill_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<SkillSourceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<SkillDeleteBlockReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillDeleteBlockReason {
    NotFound,
    Bundled,
    Plugin,
    Symlink,
    OutsideRoots,
    Unreadable,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsDeleteParams {
    #[serde(default)]
    pub skill_ids: Vec<String>,
    #[serde(default)]
    pub guard_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsDeleteResult {
    #[serde(default)]
    pub entries: Vec<SkillDeleteEntryResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDeleteEntryResult {
    pub skill_id: String,
    #[serde(default)]
    pub name: String,
    pub status: SkillDeleteStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trash_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<SkillDeleteBlockReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillDeleteStatus {
    Deleted,
    Skipped,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsTrashListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsTrashListResult {
    #[serde(default)]
    pub entries: Vec<SkillTrashEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillTrashEntry {
    pub trash_id: String,
    pub skill_id: String,
    pub name: String,
    pub source_kind: SkillSourceKind,
    #[serde(default)]
    pub source_label: String,
    pub original_path: String,
    pub deleted_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsTrashRestoreParams {
    pub trash_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsTrashRestoreResult {
    pub trash_id: String,
    pub name: String,
    pub restored_path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsTrashPurgeParams {
    #[serde(default)]
    pub trash_ids: Vec<String>,
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsTrashPurgeResult {
    #[serde(default)]
    pub purged_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<SkillTrashPurgeFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillTrashPurgeFailure {
    pub trash_id: String,
    pub error: String,
}
