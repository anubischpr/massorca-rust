//! The desktop's folder in the profile, private to its owner like the profile's other private folders (ADR 0073).

use std::fs;
use std::io;
use std::path::PathBuf;

use crate::private_dir::{PrivateDir, open_private_dir_skipping_child};
use crate::profile::{Profile, ensure_dir};
use crate::root_access::RootAccessError;

/// Opens `<profile>/desktop`, creating the profile and that folder when they are missing.
pub fn open_desktop_dir(profile: &Profile) -> Result<PrivateDir, RootAccessError> {
    ensure_dir(profile)?;
    open_private_dir_skipping_child(&profile.desktop_dir(), "browser")
}

/// Opens `<profile>/desktop/state`, which holds the desktop's remembered UI state (SET-02).
pub fn open_desktop_state_dir(profile: &Profile) -> Result<PrivateDir, RootAccessError> {
    open_desktop_dir(profile)?.child("state")
}

/// Ensures `<profile>/desktop/browser` exists as a private directory for embedded browser storage (BRW-01),
/// returning its path without holding a directory pin or scanning WebView engine internals.
pub fn ensure_desktop_browser_dir(profile: &Profile) -> Result<PathBuf, RootAccessError> {
    let desktop = open_desktop_dir(profile)?;
    let path = profile.desktop_browser_dir();
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            drop(desktop.child("browser")?);
        }
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(RootAccessError::UnsafeLocation { path });
            }
        }
        Err(error) => return Err(RootAccessError::Io(error)),
    }
    Ok(path)
}
