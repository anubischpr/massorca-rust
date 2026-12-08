//! Standalone per-profile Terminal Host process and authenticated local IPC (decision 0240).

pub mod auth;
pub mod client;
pub mod manifest;
pub mod proxy;
pub mod server;
#[cfg(windows)]
pub mod spawn_windows;
mod unix_socket;
mod unix_socket_policy;
#[cfg(windows)]
pub mod windows_relocate;
pub mod wire;

use std::{io, path::PathBuf};

use interprocess::local_socket::Name;
#[cfg(unix)]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ToNsName};
use massorca_profile::{Profile, RootAccessError};

pub use auth::{HostToken, TOKEN_FILE, read_token, token_path, write_token};
pub use client::HostTerminalClient;
pub use manifest::{
    HOST_PROTOCOL_NAME, HostManifest, manifest_path, read_manifest, write_manifest,
};
pub use proxy::HostAttachment;
pub use server::{
    RunningHost, connect_authenticated, connect_authenticated_any_protocol, send_request,
    start_host,
};

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("another terminal host is already running for this profile")]
    AlreadyRunning,
    #[error(transparent)]
    RootAccess(#[from] RootAccessError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[must_use]
pub fn socket_path(p: &Profile) -> PathBuf {
    #[cfg(unix)]
    {
        unix_socket_policy::unix_socket_location(
            p.dir(),
            massorca_profile::current_uid(),
            std::path::Path::new("/tmp"),
        )
        .canonical
    }
    #[cfg(not(unix))]
    {
        p.dir().join(unix_socket_policy::DEFAULT_SOCKET_NAME)
    }
}

#[must_use]
pub fn endpoint_string(p: &Profile) -> String {
    #[cfg(windows)]
    return format!(r"\\.\pipe\{}", pipe_name(p));
    #[cfg(not(windows))]
    return socket_path(p).display().to_string();
}

#[cfg(windows)]
pub fn local_socket_name(p: &Profile) -> io::Result<Name<'static>> {
    pipe_name(p).to_ns_name::<GenericNamespaced>()
}

#[cfg(unix)]
pub fn local_socket_name(p: &Profile) -> io::Result<Name<'static>> {
    let path = socket_path(p);
    unix_socket_policy::validate_sun_path_len(&path)?;
    path.into_os_string().to_fs_name::<GenericFilePath>()
}

#[cfg(windows)]
fn pipe_name(p: &Profile) -> String {
    let t = p.dir().to_string_lossy();
    let base = match t.strip_prefix(r"\\?\UNC\") {
        Some(u) => format!(r"\\{u}"),
        None => t.strip_prefix(r"\\?\").unwrap_or(&t).to_owned(),
    };
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in base.replace('/', r"\").to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("massorca-terminal-host-{}-{h:016x}", p.name())
}
