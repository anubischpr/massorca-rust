//! The desktop's folder in the profile, private to its owner like the profile's other private folders (ADR 0073).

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
