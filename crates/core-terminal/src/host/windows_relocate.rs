//! Windows host executable relocation into `<profile>/terminal-host/runtime/<version>-<hash8>/`
//! so `self_update` swaps `massorca.exe` without locking it and compatible hosts survive (0241).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use massorca_profile::Profile;
use sha2::{Digest, Sha256};

use super::manifest::read_manifest;

const REPARSE_POINT: u32 = 0x0400;
const STAGING_PREFIX: &str = ".staging-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocatedHost {
    pub executable: PathBuf,
    pub runtime_dir: PathBuf,
    pub reused: bool,
}

#[must_use]
pub fn runtime_root(profile: &Profile) -> PathBuf {
    profile.dir().join("terminal-host").join("runtime")
}

/// Stages `source_exe` into `<profile>/terminal-host/runtime/<version>-<hash8>/<exe_name>`,
/// skipping the copy when a non-link target already matches SHA-256. Never follows links.
pub fn stage_host_binary(
    profile: &Profile,
    source_exe: &Path,
    version: &str,
) -> io::Result<RelocatedHost> {
    massorca_profile::ensure_dir(profile)?;
    real_dir(profile.dir(), false)?;
    let sha256 = hash_or_copy(source_exe, None)?;
    let exe_name = source_exe
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains(['/', '\\']))
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid host executable name"))?;

    let host_dir = profile.dir().join("terminal-host");
    real_dir(&host_dir, true)?;
    let root = host_dir.join("runtime");
    real_dir(&root, true)?;

    let clean: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ver = clean.trim_matches('.');
    let dest_dir = root.join(format!(
        "{}-{}",
        if ver.is_empty() { "0.0.0" } else { ver },
        &sha256[..8]
    ));
    let dest_exe = dest_dir.join(exe_name);
    if matches_existing(&dest_dir, &dest_exe, &sha256)? {
        return Ok(RelocatedHost {
            executable: dest_exe,
            runtime_dir: dest_dir,
            reused: true,
        });
    }

    let staging_dir = root.join(format!("{STAGING_PREFIX}{}", uuid::Uuid::now_v7().simple()));
    massorca_profile::create_dir_owner_only(&staging_dir)?;
    let staging_exe = staging_dir.join(exe_name);
    let reused = (|| {
        if hash_or_copy(source_exe, Some(&staging_exe))? != sha256 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "source binary changed",
            ));
        }
        let mut perms = fs::symlink_metadata(&staging_exe)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&staging_exe, perms)?;
        if real_dir(&dest_dir, false).is_ok() {
            let _ = remove_tree(&dest_dir);
        }
        match fs::rename(&staging_dir, &dest_dir) {
            Ok(()) => Ok(false),
            Err(_) if matches_existing(&dest_dir, &dest_exe, &sha256).unwrap_or(false) => {
                let _ = remove_tree(&staging_dir);
                Ok(true)
            }
            Err(err) => Err(err),
        }
    })()
    .inspect_err(|_| {
        let _ = remove_tree(&staging_dir);
    })?;
    Ok(RelocatedHost {
        executable: dest_exe,
        runtime_dir: dest_dir,
        reused,
    })
}

/// Removes unused runtime dirs when no live host holds them, returning `(removed, kept)`.
/// Vetoes pruning when `terminal-host.lock` is held and `terminal-host.json` has no `executable`.
pub fn prune_unused_runtime_dirs(
    profile: &Profile,
    extra_keep: &[&Path],
) -> io::Result<(usize, usize)> {
    let root = runtime_root(profile);
    match real_dir(&root, false) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e),
    }

    let mut keep: HashSet<String> = extra_keep
        .iter()
        .filter_map(|d| child_name(&root, d))
        .collect();
    if host_lock_is_held(profile)? {
        let Some(live) = read_manifest(profile)
            .ok()
            .and_then(|m| m.executable)
            .and_then(|e| Path::new(&e).parent().and_then(|d| child_name(&root, d)))
        else {
            return Ok((0, 0));
        };
        keep.insert(live);
    }

    let (mut removed, mut kept) = (0, 0);
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !is_link(&m)) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(STAGING_PREFIX) {
                continue;
            }
            if keep.contains(&name.to_ascii_lowercase()) || remove_tree(&path).is_err() {
                kept += 1;
            } else {
                removed += 1;
            }
        }
    }
    Ok((removed, kept))
}

fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || (meta.file_attributes() & REPARSE_POINT != 0)
}

fn real_dir(path: &Path, create: bool) -> io::Result<()> {
    let err = match fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) || !meta.is_dir() => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("expected dir at {}", path.display()),
            ));
        }
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    if !create || err.kind() != ErrorKind::NotFound {
        return Err(err);
    }
    match massorca_profile::create_dir_owner_only(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => real_dir(path, false),
        Err(e) => Err(e),
    }
}

fn matches_existing(dest_dir: &Path, dest_exe: &Path, expected: &str) -> io::Result<bool> {
    if let Err(e) = real_dir(dest_dir, false) {
        return if e.kind() == ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(e)
        };
    }
    match hash_or_copy(dest_exe, None) {
        Ok(actual) => Ok(actual == expected),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn hash_or_copy(src: &Path, dst: Option<&Path>) -> io::Result<String> {
    let meta = fs::symlink_metadata(src)?;
    if is_link(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("refusing non-file/link at {}", src.display()),
        ));
    }
    let mut reader = File::open(src)?;
    let mut writer = match dst {
        Some(p) => Some(OpenOptions::new().write(true).create_new(true).open(p)?),
        None => None,
    };
    let mut buf = [0_u8; 64 * 1024];
    let mut hasher = Sha256::new();
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if let Some(out) = writer.as_mut() {
            out.write_all(&buf[..n])?;
        }
    }
    if let Some(out) = writer {
        out.sync_all()?;
    }
    let mut hex = String::with_capacity(64);
    for b in hasher.finalize() {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

#[allow(
    clippy::permissions_set_readonly_false,
    reason = "Windows-only cleanup of read-only staged executables"
)]
fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_link(&meta) {
        return Err(io::Error::new(ErrorKind::InvalidData, "refusing link"));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path())?;
        }
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        fs::set_permissions(path, perms)?;
    }
    if meta.is_dir() {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

fn host_lock_is_held(profile: &Profile) -> io::Result<bool> {
    match OpenOptions::new()
        .read(true)
        .write(true)
        .open(profile.dir().join("terminal-host.lock"))
    {
        Ok(f) => Ok(matches!(f.try_lock(), Err(TryLockError::WouldBlock))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn child_name(root: &Path, dir: &Path) -> Option<String> {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', r"\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let name = dir.file_name()?;
    (norm(root) == norm(dir.parent()?)).then(|| name.to_string_lossy().to_ascii_lowercase())
}
