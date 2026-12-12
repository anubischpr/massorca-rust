//! Per-profile layout, the service endpoint name (ADR 0004) and the desktop's single-instance lock (PLAT-07).

mod desktop_dir;
mod desktop_instance;
mod endpoint;
mod error;
mod local_stream;
mod private_dir;
mod profile;
mod root_access;
#[cfg(windows)]
mod scan_cache;
#[cfg(unix)]
mod unix_dir_fd;
#[cfg(unix)]
mod unix_profile_root;
#[cfg(unix)]
mod unix_user;
#[cfg(windows)]
mod windows_dir_access;
#[cfg(windows)]
mod windows_endpoint_access;
#[cfg(windows)]
mod windows_handle_walk;
#[cfg(windows)]
mod windows_profile_root;
#[cfg(windows)]
mod windows_profile_secure;
#[cfg(windows)]
mod windows_sddl;
#[cfg(windows)]
mod windows_trust;

pub use desktop_dir::{ensure_desktop_browser_dir, open_desktop_dir, open_desktop_state_dir};
pub use desktop_instance::{DesktopClaim, DesktopOwner, claim_desktop};
pub use endpoint::local_socket_name;
#[cfg(unix)]
pub use endpoint::restrict_socket;
pub use error::ProfileError;
pub use local_stream::LocalStream;
pub use private_dir::{LOCK_FILE, PrivateDir, TOMBSTONE_PREFIX, is_leftover, open_private_dir};
pub use profile::{Profile, UI_STATE_FILE, ensure_dir};
pub use root_access::{
    FolderPlan, MAX_LISTED_ENTRIES, RootAccess, RootAccessError, apply_secure, check_location,
    create_home, create_private_dir, create_root, plan_secure, secure_root,
};
#[cfg(unix)]
pub use unix_user::current_uid;
#[cfg(windows)]
pub use windows_dir_access::{
    PinnedDir, Sid, create_dir_owner_only, dacl_grantees, dacl_sddl, dir_owner_is_acceptable,
    has_owner_only_dacl, owner_is_acceptable, owner_matches, owner_only_dir_sddl,
    restrict_dir_to_owner,
};
#[cfg(windows)]
pub use windows_endpoint_access::{
    owner_only_sddl, owner_only_security_descriptor, process_belongs_to_current_user,
    restrict_to_owner, set_dacl_sddl,
};
