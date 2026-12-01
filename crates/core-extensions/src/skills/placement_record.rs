//! The record of the skills MassOrca placed: one JSON file in the profile, written atomically. A missing file is an empty
//! record; a file that does not parse is refused rather than guessed at, so removal never acts on a wrong record.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::placement::valid_name;
use super::placement_agents::PlacementAgent;
use super::placement_error::PlacementError;
use super::placement_model::{
    ManagedAgent, ManagedSkill, PlacementScope, PlacementStore, Topology,
};
use crate::lockfile::write_atomic;

#[derive(Debug, Default, Serialize, Deserialize)]
struct RecordFile {
    #[serde(default)]
    skills: Vec<RecordSkill>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordSkill {
    name: String,
    /// Absent for a global placement, so a record written before scopes existed reads as global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
    canonical: PathBuf,
    digest: String,
    #[serde(default)]
    agents: Vec<RecordAgent>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordAgent {
    agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    topology: Topology,
}

/// Every skill in the record.
pub(super) fn load(store: &PlacementStore) -> Result<Vec<ManagedSkill>, PlacementError> {
    let text = match fs::read_to_string(store.path()) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(PlacementError::Io {
                message: "cannot read the placement record",
                path: store.path().to_path_buf(),
                source,
            });
        }
    };
    let file: RecordFile = serde_json::from_str(&text)
        .map_err(|error| PlacementError::InvalidRecord(error.to_string()))?;
    file.skills.into_iter().map(into_managed).collect()
}

/// Replaces the record with `skills`, atomically.
pub(super) fn save(store: &PlacementStore, skills: &[ManagedSkill]) -> Result<(), PlacementError> {
    let file = RecordFile {
        skills: skills.iter().map(from_managed).collect(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|error| PlacementError::InvalidRecord(error.to_string()))?;
    write_atomic(store.path(), &bytes).map_err(PlacementError::Store)
}

/// `skills` as the record's JSON, the form a journal keeps as the record it commits to.
// Temporary: the journal's commit is the first caller, and it lands with the write path; the allow goes there.
#[allow(dead_code)]
pub(super) fn to_value(skills: &[ManagedSkill]) -> Result<Value, PlacementError> {
    let file = RecordFile {
        skills: skills.iter().map(from_managed).collect(),
    };
    serde_json::to_value(&file).map_err(|error| PlacementError::InvalidRecord(error.to_string()))
}

/// Replaces the record with `record`, from `to_value`, atomically. It is read back first, so a value that the record would
/// refuse is never written.
#[allow(dead_code)]
pub(super) fn save_value(store: &PlacementStore, record: &Value) -> Result<(), PlacementError> {
    let file: RecordFile = serde_json::from_value(record.clone())
        .map_err(|error| PlacementError::InvalidRecord(error.to_string()))?;
    file.skills
        .into_iter()
        .map(into_managed)
        .collect::<Result<Vec<_>, _>>()?;
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|error| PlacementError::InvalidRecord(error.to_string()))?;
    write_atomic(store.path(), &bytes).map_err(PlacementError::Store)
}

fn into_managed(skill: RecordSkill) -> Result<ManagedSkill, PlacementError> {
    // Why: the name builds every path removal touches, so one that could leave the skill folders is refused.
    if !valid_name(&skill.name) {
        return Err(PlacementError::InvalidRecord(format!(
            "a skill name {:?} MassOrca never places",
            skill.name
        )));
    }
    let agents = skill
        .agents
        .into_iter()
        .map(|row| {
            let agent = PlacementAgent::from_id(&row.agent).ok_or_else(|| {
                PlacementError::InvalidRecord(format!("an unknown agent {:?}", row.agent))
            })?;
            Ok(ManagedAgent {
                agent,
                path: row.path,
                topology: row.topology,
            })
        })
        .collect::<Result<Vec<_>, PlacementError>>()?;
    let scope = match skill.workspace {
        None => PlacementScope::Global,
        Some(id) if !id.is_empty() => PlacementScope::Workspace(id),
        Some(_) => {
            return Err(PlacementError::InvalidRecord(
                "a workspace id that is empty".to_owned(),
            ));
        }
    };
    Ok(ManagedSkill {
        name: skill.name,
        scope,
        canonical: skill.canonical,
        digest: skill.digest,
        agents,
    })
}

fn from_managed(skill: &ManagedSkill) -> RecordSkill {
    RecordSkill {
        name: skill.name.clone(),
        workspace: match &skill.scope {
            PlacementScope::Global => None,
            PlacementScope::Workspace(id) => Some(id.clone()),
        },
        canonical: skill.canonical.clone(),
        digest: skill.digest.clone(),
        agents: skill
            .agents
            .iter()
            .map(|row| RecordAgent {
                agent: row.agent.id().to_owned(),
                path: row.path.clone(),
                topology: row.topology,
            })
            .collect(),
    }
}
