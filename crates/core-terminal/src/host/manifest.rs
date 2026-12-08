//! `<profile>/terminal-host.json`: atomic per-profile manifest for the terminal host.

use std::{fs, io, path::PathBuf};

use massorca_profile::Profile;
use serde::{Deserialize, Serialize};

use super::auth::write_owner_only_atomic;

pub const HOST_PROTOCOL_NAME: &str = "terminal-host/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostManifest {
    pub schema: String,
    pub schema_version: u32,
    pub instance_id: String,
    pub pid: u32,
    pub version: String,
    pub protocol: String,
    pub profile: String,
    pub endpoint: String,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
}

#[must_use]
pub fn manifest_path(profile: &Profile) -> PathBuf {
    profile.dir().join("terminal-host.json")
}

pub fn write_manifest(profile: &Profile, m: &HostManifest) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(m).map_err(io::Error::other)?;
    write_owner_only_atomic(&manifest_path(profile), &bytes)
}

pub fn read_manifest(profile: &Profile) -> io::Result<HostManifest> {
    let p = manifest_path(profile);
    if fs::symlink_metadata(&p)?.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "symlink"));
    }
    let data = fs::read(&p)?;
    serde_json::from_slice(&data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
