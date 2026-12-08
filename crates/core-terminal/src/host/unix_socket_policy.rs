//! Cross-platform policy helpers for Unix terminal-host socket staging, `sun_path` bounds,
//! `lstat` validation, link/rename decisions, and inode-checked socket cleanup.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// `sockaddr_un.sun_path` is 104 bytes on the strictest Unix platforms (leaving room for NUL).
pub(crate) const MAX_UNIX_SOCKET_PATH_BYTES: usize = 104;

/// Socket filename inside the profile directory when it fits within `sun_path`.
pub(crate) const DEFAULT_SOCKET_NAME: &str = "terminal-host.sock";

/// Number of random bytes encoded into `.p<hex>` temporary bind names (12 hex chars = 14 bytes,
/// strictly shorter than `terminal-host.sock` at 18 bytes).
const TEMP_SOCKET_RANDOM_BYTES: usize = 6;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Resolved Unix socket path for a profile, relocating under a short private per-user directory
/// when `<profile>/terminal-host.sock` would exceed `sun_path` (TERM-18).
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SocketLocation {
    pub canonical: PathBuf,
    pub relocated: bool,
}

/// Directory entry identity (`dev + ino`) used to verify socket ownership across publish/cleanup.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SocketInode {
    pub dev: u64,
    pub ino: u64,
}

/// Platform-neutral snapshot of `lstat` metadata for Unix directory/socket validation.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnixEntryMeta {
    pub is_symlink: bool,
    pub is_dir: bool,
    pub is_socket: bool,
    pub uid: u32,
    pub mode: u32,
}

/// Classification of what currently occupies the canonical socket path.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExistingEndpointKind {
    Missing,
    Socket,
    Symlink,
    OtherFile,
}

/// Outcome of probing whether an existing Unix socket has a live listener.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    Live,
    Dead,
    Inconclusive,
}

/// Classification of `std::fs::hard_link` failure during atomic publish.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkFailure {
    AlreadyExists,
    Unsupported,
    Other,
}

/// Action to take when publishing onto an occupied or link-unsupported endpoint.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StaleEndpointDecision {
    ReplaceWithRename,
    RetryPublish,
    AlreadyRunning,
    RefuseInvalid(&'static str),
    RefusePermission(&'static str),
    Inconclusive,
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn path_byte_len(path: &Path) -> usize {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().len()
    }
    #[cfg(not(unix))]
    {
        path.as_os_str().to_string_lossy().len()
    }
}

fn os_str_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.as_os_str().to_string_lossy().into_owned().into_bytes()
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET_BASIS, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

/// Chooses `<profile_dir>/terminal-host.sock` when it fits `sun_path`, else relocates to
/// `<short_tmp_root>/massorca-<uid>/<hash16>.sock` (TERM-18).
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn unix_socket_location(
    profile_dir: &Path,
    uid: u32,
    short_tmp_root: &Path,
) -> SocketLocation {
    let direct = profile_dir.join(DEFAULT_SOCKET_NAME);
    if validate_sun_path_len(&direct).is_ok() {
        return SocketLocation {
            canonical: direct,
            relocated: false,
        };
    }
    let hash = fnv1a_64(&os_str_bytes(profile_dir));
    let relocated = short_tmp_root
        .join(format!("massorca-{uid}"))
        .join(format!("{hash:016x}.sock"));
    SocketLocation {
        canonical: relocated,
        relocated: true,
    }
}

/// Ensures `path` fits within the strictest `sun_path` limit (`<= 103` bytes before NUL).
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn validate_sun_path_len(path: &Path) -> io::Result<()> {
    let len = path_byte_len(path);
    if len >= MAX_UNIX_SOCKET_PATH_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("socket path is {len} bytes (> 103 byte sun_path limit)"),
        ));
    }
    Ok(())
}

/// Derives a sibling `.p<hex>` temporary bind path in the same directory as `canonical`,
/// validating that both `canonical` and the temporary path satisfy the `<= 103` byte limit.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn temp_socket_path_from_bytes(
    canonical: &Path,
    random: [u8; TEMP_SOCKET_RANDOM_BYTES],
) -> io::Result<PathBuf> {
    validate_sun_path_len(canonical)?;
    let parent = canonical.parent().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidInput,
            "socket path has no parent directory",
        )
    })?;
    let mut name = String::with_capacity(2 + TEMP_SOCKET_RANDOM_BYTES * 2);
    name.push_str(".p");
    for byte in random {
        let _ = write!(&mut name, "{byte:02x}");
    }
    let candidate = parent.join(name);
    validate_sun_path_len(&candidate)?;
    Ok(candidate)
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn generate_temp_socket_path(canonical: &Path) -> io::Result<PathBuf> {
    let mut random = [0_u8; TEMP_SOCKET_RANDOM_BYTES];
    getrandom::fill(&mut random).map_err(|_| io::Error::other("rng failed"))?;
    temp_socket_path_from_bytes(canonical, random)
}

#[cfg_attr(not(unix), allow(dead_code))]
fn validate_unix_entry_meta(
    meta: UnixEntryMeta,
    expected_uid: u32,
    label: &str,
    expected_type: bool,
    type_err: &str,
) -> io::Result<()> {
    if meta.is_symlink {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("{label} is a symlink"),
        ));
    }
    if !expected_type {
        return Err(io::Error::new(ErrorKind::InvalidData, type_err));
    }
    if meta.uid != expected_uid {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("{label} is owned by another user"),
        ));
    }
    if meta.mode & 0o077 != 0 {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("{label} permissions are too permissive"),
        ));
    }
    Ok(())
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn validate_unix_dir_meta(meta: UnixEntryMeta, expected_uid: u32) -> io::Result<()> {
    validate_unix_entry_meta(
        meta,
        expected_uid,
        "profile directory",
        meta.is_dir,
        "profile path is not a directory",
    )
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn validate_unix_socket_meta(meta: UnixEntryMeta, expected_uid: u32) -> io::Result<()> {
    validate_unix_entry_meta(
        meta,
        expected_uid,
        "socket path",
        meta.is_socket,
        "socket path is not a Unix socket",
    )
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn classify_link_error(kind: ErrorKind, raw_os_error: Option<i32>) -> LinkFailure {
    if kind == ErrorKind::AlreadyExists {
        return LinkFailure::AlreadyExists;
    }
    if kind == ErrorKind::Unsupported {
        return LinkFailure::Unsupported;
    }
    #[cfg(unix)]
    if raw_os_error == Some(libc::EPERM)
        || raw_os_error == Some(libc::EOPNOTSUPP)
        || raw_os_error == Some(libc::ENOTSUP)
        || raw_os_error == Some(libc::ENOSYS)
    {
        return LinkFailure::Unsupported;
    }
    let _ = raw_os_error;
    LinkFailure::Other
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn decide_existing_endpoint(
    kind: ExistingEndpointKind,
    owned_by_current_user: bool,
    lock_held: bool,
    probe: ProbeOutcome,
) -> StaleEndpointDecision {
    match kind {
        ExistingEndpointKind::Symlink => {
            StaleEndpointDecision::RefuseInvalid("socket path is a symlink")
        }
        ExistingEndpointKind::OtherFile => {
            if !owned_by_current_user {
                StaleEndpointDecision::RefusePermission("socket path is owned by another user")
            } else {
                StaleEndpointDecision::RefuseInvalid("socket path is not a Unix socket")
            }
        }
        ExistingEndpointKind::Missing => StaleEndpointDecision::RetryPublish,
        ExistingEndpointKind::Socket => {
            if !owned_by_current_user {
                return StaleEndpointDecision::RefusePermission(
                    "socket path is owned by another user",
                );
            }
            match probe {
                ProbeOutcome::Live => StaleEndpointDecision::AlreadyRunning,
                ProbeOutcome::Dead if lock_held => StaleEndpointDecision::ReplaceWithRename,
                ProbeOutcome::Dead | ProbeOutcome::Inconclusive => {
                    StaleEndpointDecision::Inconclusive
                }
            }
        }
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn should_unlink_owned_socket(owned: SocketInode, current: Option<SocketInode>) -> bool {
    current == Some(owned)
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn cleanup_file_if_present(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::debug!(path = %path.display(), %error, "failed removing socket artifact");
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn cleanup_owned_socket_with<F>(path: &Path, owned: SocketInode, read_inode: F)
where
    F: FnOnce(&Path) -> Option<SocketInode>,
{
    if should_unlink_owned_socket(owned, read_inode(path)) {
        cleanup_file_if_present(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_socket_path_uses_short_dot_p_hex_within_sun_path_limit() {
        let dir = PathBuf::from("/tmp/p");
        let canonical = dir.join("terminal-host.sock");
        let temp = temp_socket_path_from_bytes(&canonical, [0x01, 0x23, 0x45, 0x67, 0x89, 0xab])
            .expect("valid temp socket path");
        assert_eq!(temp.parent(), Some(dir.as_path()));
        let name = temp.file_name().and_then(|n| n.to_str()).expect("utf8");
        assert_eq!(name, ".p0123456789ab");
        assert!(name.len() < "terminal-host.sock".len());
        assert!(path_byte_len(&temp) < MAX_UNIX_SOCKET_PATH_BYTES);
    }

    #[test]
    fn sun_path_length_enforces_103_byte_ceiling() {
        let ok_dir = "a".repeat(103 - "terminal-host.sock".len() - 1);
        let ok_path = PathBuf::from(format!("{ok_dir}/terminal-host.sock"));
        assert_eq!(path_byte_len(&ok_path), 103);
        assert!(validate_sun_path_len(&ok_path).is_ok());

        let bad_dir = "a".repeat(104 - "terminal-host.sock".len() - 1);
        let bad_path = PathBuf::from(format!("{bad_dir}/terminal-host.sock"));
        assert_eq!(path_byte_len(&bad_path), 104);
        let err = temp_socket_path_from_bytes(&bad_path, [0; 6]).expect_err("must reject 104");
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn unix_dir_and_socket_metadata_checks_reject_unsafe_entries() {
        let good_dir = UnixEntryMeta {
            is_symlink: false,
            is_dir: true,
            is_socket: false,
            uid: 1000,
            mode: 0o040700,
        };
        assert!(validate_unix_dir_meta(good_dir, 1000).is_ok());
        for (bad_dir, kind) in [
            (
                UnixEntryMeta {
                    is_symlink: true,
                    ..good_dir
                },
                ErrorKind::InvalidData,
            ),
            (
                UnixEntryMeta {
                    uid: 2000,
                    ..good_dir
                },
                ErrorKind::PermissionDenied,
            ),
            (
                UnixEntryMeta {
                    mode: 0o040750,
                    ..good_dir
                },
                ErrorKind::PermissionDenied,
            ),
        ] {
            assert_eq!(
                validate_unix_dir_meta(bad_dir, 1000).unwrap_err().kind(),
                kind
            );
        }

        let good_sock = UnixEntryMeta {
            is_symlink: false,
            is_dir: false,
            is_socket: true,
            uid: 1000,
            mode: 0o140600,
        };
        assert!(validate_unix_socket_meta(good_sock, 1000).is_ok());
        for (bad_sock, kind) in [
            (
                UnixEntryMeta {
                    is_symlink: true,
                    ..good_sock
                },
                ErrorKind::InvalidData,
            ),
            (
                UnixEntryMeta {
                    is_socket: false,
                    ..good_sock
                },
                ErrorKind::InvalidData,
            ),
            (
                UnixEntryMeta {
                    uid: 2000,
                    ..good_sock
                },
                ErrorKind::PermissionDenied,
            ),
            (
                UnixEntryMeta {
                    mode: 0o140644,
                    ..good_sock
                },
                ErrorKind::PermissionDenied,
            ),
        ] {
            assert_eq!(
                validate_unix_socket_meta(bad_sock, 1000)
                    .unwrap_err()
                    .kind(),
                kind
            );
        }
    }

    #[test]
    fn link_error_classification_and_stale_endpoint_decisions() {
        assert_eq!(
            classify_link_error(ErrorKind::AlreadyExists, None),
            LinkFailure::AlreadyExists
        );
        assert_eq!(
            classify_link_error(ErrorKind::Unsupported, None),
            LinkFailure::Unsupported
        );
        assert_eq!(
            classify_link_error(ErrorKind::PermissionDenied, None),
            LinkFailure::Other
        );
        assert_eq!(
            decide_existing_endpoint(
                ExistingEndpointKind::Symlink,
                true,
                true,
                ProbeOutcome::Dead
            ),
            StaleEndpointDecision::RefuseInvalid("socket path is a symlink")
        );
        assert_eq!(
            decide_existing_endpoint(
                ExistingEndpointKind::OtherFile,
                true,
                true,
                ProbeOutcome::Dead
            ),
            StaleEndpointDecision::RefuseInvalid("socket path is not a Unix socket")
        );
        assert_eq!(
            decide_existing_endpoint(
                ExistingEndpointKind::Socket,
                false,
                true,
                ProbeOutcome::Dead
            ),
            StaleEndpointDecision::RefusePermission("socket path is owned by another user")
        );
        assert_eq!(
            decide_existing_endpoint(ExistingEndpointKind::Socket, true, true, ProbeOutcome::Live),
            StaleEndpointDecision::AlreadyRunning
        );
        assert_eq!(
            decide_existing_endpoint(ExistingEndpointKind::Socket, true, true, ProbeOutcome::Dead),
            StaleEndpointDecision::ReplaceWithRename
        );
        assert_eq!(
            decide_existing_endpoint(
                ExistingEndpointKind::Socket,
                true,
                false,
                ProbeOutcome::Dead
            ),
            StaleEndpointDecision::Inconclusive
        );
        assert_eq!(
            decide_existing_endpoint(
                ExistingEndpointKind::Socket,
                true,
                true,
                ProbeOutcome::Inconclusive
            ),
            StaleEndpointDecision::Inconclusive
        );
        assert_eq!(
            decide_existing_endpoint(
                ExistingEndpointKind::Missing,
                true,
                true,
                ProbeOutcome::Dead
            ),
            StaleEndpointDecision::RetryPublish
        );
    }

    #[test]
    fn ownership_checked_socket_cleanup_only_unlinks_matching_inode() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let owned = SocketInode { dev: 1, ino: 42 };
        let other = SocketInode { dev: 1, ino: 99 };

        let keep_path = dir.path().join("keep.sock");
        fs::write(&keep_path, b"replacement").expect("write keep");
        cleanup_owned_socket_with(&keep_path, owned, |_| Some(other));
        assert!(keep_path.exists());

        let remove_path = dir.path().join("remove.sock");
        fs::write(&remove_path, b"owned").expect("write remove");
        cleanup_owned_socket_with(&remove_path, owned, |_| Some(owned));
        assert!(!remove_path.exists());

        cleanup_owned_socket_with(&remove_path, owned, |_| None);
    }

    #[test]
    fn long_profile_dirs_relocate_unix_socket_to_short_private_tmp_folder() {
        let short_profile = PathBuf::from("/tmp/p");
        let direct = unix_socket_location(&short_profile, 1000, Path::new("/tmp"));
        assert!(!direct.relocated);
        assert_eq!(direct.canonical, PathBuf::from("/tmp/p/terminal-host.sock"));

        let long_profile = PathBuf::from(format!("/home/example/{}/profile", "nested/".repeat(20)));
        assert!(
            path_byte_len(&long_profile.join(DEFAULT_SOCKET_NAME)) >= MAX_UNIX_SOCKET_PATH_BYTES
        );
        let relocated = unix_socket_location(&long_profile, 1000, Path::new("/tmp"));
        assert!(relocated.relocated);
        assert!(path_byte_len(&relocated.canonical) < MAX_UNIX_SOCKET_PATH_BYTES);
        let parent = relocated.canonical.parent().expect("parent");
        assert_eq!(parent, Path::new("/tmp/massorca-1000"));
        assert!(
            temp_socket_path_from_bytes(&relocated.canonical, [0xaa; 6]).is_ok(),
            "relocated socket keeps room for .p<hex> staging"
        );
    }
}
