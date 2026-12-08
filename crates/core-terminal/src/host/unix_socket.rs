//! Atomic Unix socket binding, `.p<hex>` staging, `0600` permissions, and peer-UID checks.

/// RAII cleanup guard for the canonical Unix socket (no-op on non-Unix platforms).
#[derive(Debug)]
pub(crate) struct EndpointGuard {
    #[cfg(unix)]
    inner: Option<unix_impl::SocketCleanupGuard>,
}

impl EndpointGuard {
    #[cfg(not(unix))]
    pub(crate) fn none() -> Self {
        Self {}
    }

    #[cfg(unix)]
    pub(crate) fn new(guard: unix_impl::SocketCleanupGuard) -> Self {
        Self { inner: Some(guard) }
    }
}

impl Drop for EndpointGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        drop(self.inner.take());
    }
}

#[cfg(unix)]
mod unix_impl {
    use std::fs::{self, Metadata, Permissions};
    use std::io::{self, ErrorKind};
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    use interprocess::local_socket::tokio::{Listener, Stream};
    use interprocess::local_socket::traits::StreamCommon as _;
    use interprocess::local_socket::{GenericFilePath, ListenerOptions, ToFsName};
    use massorca_profile::Profile;

    use super::EndpointGuard;
    use crate::host::unix_socket_policy::{
        ExistingEndpointKind, LinkFailure, ProbeOutcome, SocketInode, StaleEndpointDecision,
        UnixEntryMeta, classify_link_error, cleanup_file_if_present, cleanup_owned_socket_with,
        decide_existing_endpoint, generate_temp_socket_path, validate_sun_path_len,
        validate_unix_dir_meta, validate_unix_socket_meta,
    };
    use crate::host::{HostError, socket_path};

    const MAX_PUBLISH_ATTEMPTS: usize = 3;

    #[derive(Debug)]
    pub(crate) struct SocketCleanupGuard {
        path: PathBuf,
        inode: SocketInode,
    }

    impl Drop for SocketCleanupGuard {
        fn drop(&mut self) {
            cleanup_owned_socket_with(&self.path, self.inode, read_entry_inode);
        }
    }

    struct TempSocketGuard {
        path: Option<PathBuf>,
    }

    impl TempSocketGuard {
        fn new(path: PathBuf) -> Self {
            Self { path: Some(path) }
        }

        fn disarm(&mut self) {
            self.path = None;
        }
    }

    impl Drop for TempSocketGuard {
        fn drop(&mut self) {
            if let Some(path) = self.path.take() {
                cleanup_file_if_present(&path);
            }
        }
    }

    fn entry_meta_from_fs(meta: &Metadata) -> UnixEntryMeta {
        let ft = meta.file_type();
        UnixEntryMeta {
            is_symlink: ft.is_symlink(),
            is_dir: ft.is_dir(),
            is_socket: ft.is_socket(),
            uid: meta.uid(),
            mode: meta.mode(),
        }
    }

    fn read_entry_inode(path: &Path) -> Option<SocketInode> {
        let meta = fs::symlink_metadata(path).ok()?;
        Some(SocketInode {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    fn probe_unix_socket(path: &Path) -> ProbeOutcome {
        match UnixStream::connect(path) {
            Ok(_stream) => ProbeOutcome::Live,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound
                ) =>
            {
                ProbeOutcome::Dead
            }
            Err(error)
                if error.kind() == ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(libc::EAGAIN) =>
            {
                ProbeOutcome::Live
            }
            Err(_) => ProbeOutcome::Inconclusive,
        }
    }

    fn inspect_existing(
        canonical: &Path,
        uid: u32,
    ) -> (
        ExistingEndpointKind,
        bool,
        Option<SocketInode>,
        ProbeOutcome,
    ) {
        let meta = match fs::symlink_metadata(canonical) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return (
                    ExistingEndpointKind::Missing,
                    true,
                    None,
                    ProbeOutcome::Dead,
                );
            }
            Err(_) => {
                return (
                    ExistingEndpointKind::Socket,
                    true,
                    None,
                    ProbeOutcome::Inconclusive,
                );
            }
        };
        let entry = entry_meta_from_fs(&meta);
        let inode = Some(SocketInode {
            dev: meta.dev(),
            ino: meta.ino(),
        });
        let owned = entry.uid == uid;
        let kind = if entry.is_symlink {
            ExistingEndpointKind::Symlink
        } else if entry.is_socket {
            ExistingEndpointKind::Socket
        } else {
            ExistingEndpointKind::OtherFile
        };
        let probe = if kind == ExistingEndpointKind::Socket && owned {
            probe_unix_socket(canonical)
        } else {
            ProbeOutcome::Inconclusive
        };
        (kind, owned, inode, probe)
    }

    fn decision_to_error(decision: StaleEndpointDecision) -> HostError {
        match decision {
            StaleEndpointDecision::AlreadyRunning => HostError::AlreadyRunning,
            StaleEndpointDecision::RefuseInvalid(msg) => {
                io::Error::new(ErrorKind::InvalidData, msg).into()
            }
            StaleEndpointDecision::RefusePermission(msg) => {
                io::Error::new(ErrorKind::PermissionDenied, msg).into()
            }
            StaleEndpointDecision::Inconclusive
            | StaleEndpointDecision::ReplaceWithRename
            | StaleEndpointDecision::RetryPublish => io::Error::new(
                ErrorKind::AddrInUse,
                "existing terminal host socket state is inconclusive",
            )
            .into(),
        }
    }

    fn ensure_private_socket_dir(dir: &Path, uid: u32) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let meta = fs::symlink_metadata(dir)?;
        validate_unix_dir_meta(entry_meta_from_fs(&meta), uid)
    }

    pub(crate) fn verify_unix_endpoint_before_connect(profile: &Profile) -> io::Result<()> {
        let uid = massorca_profile::current_uid();
        let dir_meta = fs::symlink_metadata(profile.dir())?;
        validate_unix_dir_meta(entry_meta_from_fs(&dir_meta), uid)?;
        let path = socket_path(profile);
        if let Some(parent) = path.parent().filter(|parent| *parent != profile.dir()) {
            let parent_meta = fs::symlink_metadata(parent)?;
            validate_unix_dir_meta(entry_meta_from_fs(&parent_meta), uid)?;
        }
        validate_sun_path_len(&path)?;
        let sock_meta = fs::symlink_metadata(&path)?;
        validate_unix_socket_meta(entry_meta_from_fs(&sock_meta), uid)?;
        Ok(())
    }

    pub(crate) fn verify_unix_peer_uid(stream: &Stream) -> io::Result<()> {
        let uid = stream
            .peer_creds()?
            .euid()
            .ok_or_else(|| io::Error::other("terminal host socket names no peer user"))?;
        if uid != massorca_profile::current_uid() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "terminal host socket peer belongs to another user",
            ));
        }
        Ok(())
    }

    pub(crate) fn bind_and_publish(
        profile: &Profile,
    ) -> Result<(Listener, EndpointGuard), HostError> {
        let uid = massorca_profile::current_uid();
        let dir_meta = fs::symlink_metadata(profile.dir())?;
        validate_unix_dir_meta(entry_meta_from_fs(&dir_meta), uid)?;

        let canonical = socket_path(profile);
        if let Some(parent) = canonical.parent().filter(|parent| *parent != profile.dir()) {
            ensure_private_socket_dir(parent, uid)?;
        }
        validate_sun_path_len(&canonical)?;

        let (kind, owned, _, probe) = inspect_existing(&canonical, uid);
        if kind != ExistingEndpointKind::Missing {
            match decide_existing_endpoint(kind, owned, true, probe) {
                StaleEndpointDecision::ReplaceWithRename | StaleEndpointDecision::RetryPublish => {}
                other => return Err(decision_to_error(other)),
            }
        }

        let temp = generate_temp_socket_path(&canonical)?;
        let mut temp_guard = TempSocketGuard::new(temp.clone());
        let temp_name = temp
            .clone()
            .into_os_string()
            .to_fs_name::<GenericFilePath>()?;
        let listener = ListenerOptions::new()
            .name(temp_name)
            .reclaim_name(false)
            .try_overwrite(false)
            .create_tokio()?;

        let pre_meta = fs::symlink_metadata(&temp)?;
        if pre_meta.file_type().is_symlink() || pre_meta.uid() != uid {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "temporary socket ownership mismatch",
            )
            .into());
        }
        fs::set_permissions(&temp, Permissions::from_mode(0o600))?;
        let temp_meta = fs::symlink_metadata(&temp)?;
        validate_unix_socket_meta(entry_meta_from_fs(&temp_meta), uid)?;
        let inode = SocketInode {
            dev: temp_meta.dev(),
            ino: temp_meta.ino(),
        };

        let mut published = false;
        for _ in 0..MAX_PUBLISH_ATTEMPTS {
            match fs::hard_link(&temp, &canonical) {
                Ok(()) => {
                    cleanup_file_if_present(&temp);
                    temp_guard.disarm();
                    published = true;
                    break;
                }
                Err(error) => match classify_link_error(error.kind(), error.raw_os_error()) {
                    LinkFailure::AlreadyExists => {
                        let (kind, owned, pre_inode, probe) = inspect_existing(&canonical, uid);
                        match decide_existing_endpoint(kind, owned, true, probe) {
                            StaleEndpointDecision::RetryPublish => continue,
                            StaleEndpointDecision::ReplaceWithRename => {
                                if read_entry_inode(&canonical) != pre_inode {
                                    continue;
                                }
                                fs::rename(&temp, &canonical)?;
                                temp_guard.disarm();
                                published = true;
                                break;
                            }
                            other => return Err(decision_to_error(other)),
                        }
                    }
                    LinkFailure::Unsupported => {
                        let (kind, owned, pre_inode, probe) = inspect_existing(&canonical, uid);
                        if kind != ExistingEndpointKind::Missing {
                            match decide_existing_endpoint(kind, owned, true, probe) {
                                StaleEndpointDecision::RetryPublish => {}
                                StaleEndpointDecision::ReplaceWithRename => {
                                    if read_entry_inode(&canonical) != pre_inode {
                                        continue;
                                    }
                                }
                                other => return Err(decision_to_error(other)),
                            }
                        }
                        fs::rename(&temp, &canonical)?;
                        temp_guard.disarm();
                        published = true;
                        break;
                    }
                    LinkFailure::Other => return Err(error.into()),
                },
            }
        }

        if !published {
            return Err(io::Error::new(
                ErrorKind::AddrInUse,
                "exhausted attempts publishing terminal host socket",
            )
            .into());
        }

        let pub_meta = fs::symlink_metadata(&canonical)?;
        validate_unix_socket_meta(entry_meta_from_fs(&pub_meta), uid)?;
        let pub_inode = SocketInode {
            dev: pub_meta.dev(),
            ino: pub_meta.ino(),
        };
        if pub_inode != inode {
            return Err(HostError::AlreadyRunning);
        }

        Ok((
            listener,
            EndpointGuard::new(SocketCleanupGuard {
                path: canonical,
                inode,
            }),
        ))
    }
}

#[cfg(unix)]
pub(crate) use unix_impl::{
    bind_and_publish, verify_unix_endpoint_before_connect, verify_unix_peer_uid,
};
