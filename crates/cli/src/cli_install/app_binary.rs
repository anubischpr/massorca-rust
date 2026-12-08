//! Stages and updates the stable per-user `massorca.exe` under `%LOCALAPPDATA%\Programs\MassOrca\app\`
//! without disrupting a running background service or ADR 0241-relocated `terminal-host` processes.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::layout::{Platform, same_path};

const PREVIOUS_PREFIX: &str = ".massorca.previous.";
const STAGING_PREFIX: &str = ".massorca.";
const STAGING_SUFFIX: &str = ".partial";

/// Ensures `dest_exe` holds the same bytes as `source_exe`, returning `true` when `dest_exe` was written or replaced.
///
/// When `dest_exe` already exists with different bytes and may be mapped by a running service, the incumbent binary is
/// moved aside to a sibling `.massorca.previous.<pid>-<n>.exe` first so the running process continues undisturbed while
/// `terminal-host` stays isolated in its ADR 0241 runtime directory.
pub fn stage(source_exe: &Path, dest_exe: &Path) -> io::Result<bool> {
    let app_dir = dest_exe.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "installed app path has no parent directory",
        )
    })?;
    if same_path(Platform::Windows, source_exe, dest_exe) {
        cleanup_stale_files(app_dir);
        return Ok(false);
    }

    ensure_regular_source(source_exe)?;
    let source_hash = sha256_file(source_exe)?;

    let dest_exists = match check_destination(dest_exe)? {
        Destination::Missing => false,
        Destination::Regular => {
            if sha256_file(dest_exe)? == source_hash {
                cleanup_stale_files(app_dir);
                return Ok(false);
            }
            true
        }
    };

    fs::create_dir_all(app_dir)?;
    cleanup_stale_files(app_dir);

    let staging = app_dir.join(format!(
        "{STAGING_PREFIX}{}{STAGING_SUFFIX}",
        std::process::id()
    ));
    let _ = fs::remove_file(&staging);
    write_staged_copy(source_exe, &staging, &source_hash).inspect_err(|_| {
        let _ = fs::remove_file(&staging);
    })?;

    if !dest_exists {
        return fs::rename(&staging, dest_exe)
            .inspect_err(|_| {
                let _ = fs::remove_file(&staging);
            })
            .map(|()| true);
    }

    let backup = unique_backup_path(app_dir)?;
    fs::rename(dest_exe, &backup).inspect_err(|_| {
        let _ = fs::remove_file(&staging);
    })?;
    if let Err(error) = fs::rename(&staging, dest_exe) {
        let _ = fs::rename(&backup, dest_exe);
        let _ = fs::remove_file(&staging);
        return Err(error);
    }
    // Best-effort: succeeds immediately when unlocked; if a service still maps the previous image, it exits with it
    // and a later install or uninstall sweeps the leftover file.
    let _ = fs::remove_file(&backup);
    Ok(true)
}

/// Best-effort removal of unlocked backup and staging files inside `app_dir`.
pub fn cleanup_stale_files(app_dir: &Path) {
    let Ok(entries) = fs::read_dir(app_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_ours = (name.starts_with(PREVIOUS_PREFIX) && name.ends_with(".exe"))
            || (name.starts_with(STAGING_PREFIX) && name.ends_with(STAGING_SUFFIX));
        if is_ours && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Destination {
    Missing,
    Regular,
}

fn check_destination(dest_exe: &Path) -> io::Result<Destination> {
    match fs::symlink_metadata(dest_exe) {
        Ok(meta) if is_link(&meta) || !meta.is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "refusing to overwrite non-regular entry at {}",
                dest_exe.display()
            ),
        )),
        Ok(_) => Ok(Destination::Regular),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Destination::Missing),
        Err(error) => Err(error),
    }
}

fn ensure_regular_source(source_exe: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source_exe)?;
    if is_link(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "source binary is not a regular file: {}",
                source_exe.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn is_link(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_digest(&hasher.finalize()))
}

fn write_staged_copy(source_exe: &Path, staging: &Path, expected_hash: &str) -> io::Result<()> {
    let mut src = File::open(source_exe)?;
    let mut dst = File::create(staging)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = src.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        dst.write_all(&buf[..read])?;
    }
    dst.flush()?;
    dst.sync_all()?;
    drop(dst);
    let actual_hash = hex_digest(&hasher.finalize());
    if actual_hash != expected_hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source binary changed while staging",
        ));
    }
    Ok(())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn unique_backup_path(app_dir: &Path) -> io::Result<PathBuf> {
    let pid = std::process::id();
    for index in 0..10_000u32 {
        let candidate = app_dir.join(format!("{PREVIOUS_PREFIX}{pid}-{index}.exe"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many previous binary backups in app directory",
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    #[test]
    fn stage_copies_once_skips_matching_digest_and_replaces_when_bytes_change() {
        let root = tempdir().expect("temp dir");
        let v1 = root.path().join("src-v1").join("massorca.exe");
        let v2 = root.path().join("src-v2").join("massorca.exe");
        let dest = root
            .path()
            .join("Programs")
            .join("MassOrca")
            .join("app")
            .join("massorca.exe");
        fs::create_dir_all(v1.parent().expect("dir")).expect("dir");
        fs::create_dir_all(v2.parent().expect("dir")).expect("dir");
        fs::write(&v1, b"binary-v1").expect("v1");
        fs::write(&v2, b"binary-v2").expect("v2");

        assert!(stage(&v1, &dest).expect("initial stage"));
        assert_eq!(fs::read(&dest).expect("dest"), b"binary-v1");
        assert!(!stage(&v1, &dest).expect("idempotent stage"));

        assert!(stage(&v2, &dest).expect("upgrade stage"));
        assert_eq!(fs::read(&dest).expect("dest"), b"binary-v2");
        assert!(!stage(&dest, &dest).expect("self stage"));
    }

    #[test]
    fn stage_refuses_to_overwrite_a_directory_at_the_installed_path() {
        let root = tempdir().expect("temp dir");
        let src = root.path().join("src").join("massorca.exe");
        let dest = root.path().join("app").join("massorca.exe");
        fs::create_dir_all(src.parent().expect("dir")).expect("dir");
        fs::create_dir_all(&dest).expect("dir at dest");
        fs::write(&src, b"binary").expect("src");

        let error = stage(&src, &dest).expect_err("must refuse directory");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
