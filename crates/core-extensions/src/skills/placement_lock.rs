//! The lock that serialises one profile's placement store across processes (decision 0150). Every placement write and read
//! takes it, so the desktop, the headless service, the CLI and SSH callers take turns. The lock is the operating system's:
//! it ends when its holder exits, killed or not, so a crash never leaves it held.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use massorca_profile::LOCK_FILE;

use super::placement_error::PlacementError;
use super::placement_journal::{journal_path, recover_locked};
use super::placement_model::{PlacementScope, PlacementStore};

/// How long a placement waits for another one to finish before it gives up.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// How often a waiting placement tries the lock again.
const LOCK_POLL: Duration = Duration::from_millis(50);

/// The folder and scope a call works under. A leftover journal is recovered only for the same ones.
#[derive(Debug, Clone, Copy)]
pub(super) struct Caller<'a> {
    pub(super) root: &'a Path,
    pub(super) scope: &'a PlacementScope,
}

/// The held lock; dropping it releases the lock.
#[derive(Debug)]
pub(super) struct StoreLock {
    _file: fs::File,
}

/// Runs `run` under the store's lock, after recovering an interrupted write for `caller`. A read passes `create` as false: a
/// profile without a placement folder has no record or journal to protect, so nothing is created for it, and a read leaves a
/// journal of another scope to that scope's next write (see `recover_locked`).
pub(super) fn with_lock<T>(
    store: &PlacementStore,
    caller: Caller<'_>,
    create: bool,
    run: impl FnOnce() -> Result<T, PlacementError>,
) -> Result<T, PlacementError> {
    let held = lock(store, create)?;
    if held.is_some() {
        recover_locked(store, &caller, create)?;
    }
    run()
}

/// Takes the lock of the store's folder, waiting for another placement to finish. `None` when there is no lock file and
/// `create` is false: then no write has ever run here, so there is nothing to protect.
pub(super) fn lock(
    store: &PlacementStore,
    create: bool,
) -> Result<Option<StoreLock>, PlacementError> {
    lock_with_wait(store, create, LOCK_WAIT)
}

/// `lock`, refused as `Busy` when another placement still holds the lock after `wait`.
pub(super) fn lock_with_wait(
    store: &PlacementStore,
    create: bool,
    wait: Duration,
) -> Result<Option<StoreLock>, PlacementError> {
    let folder = store
        .path()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let path = folder.join(LOCK_FILE);
    // Why: a leftover journal is recovered under the lock, so a journal that exists gets its lock file even on a read.
    let create = create || journal_path(store).exists();
    let Some(file) = open_lock_file(&folder, &path, create)? else {
        return Ok(None);
    };
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(StoreLock { _file: file })),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(fs::TryLockError::WouldBlock) => return Err(PlacementError::Busy),
            Err(fs::TryLockError::Error(source)) => {
                return Err(PlacementError::Io {
                    message: "cannot lock the skills of this profile",
                    path,
                    source,
                });
            }
        }
    }
}

fn open_lock_file(
    folder: &Path,
    path: &Path,
    create: bool,
) -> Result<Option<fs::File>, PlacementError> {
    if create {
        fs::create_dir_all(folder).map_err(|source| PlacementError::Io {
            message: "cannot create the skills folder of this profile",
            path: folder.to_path_buf(),
            source,
        })?;
    }
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        // Why: a link planted at the lock file is opened as itself, never followed (as the profile's own lock does).
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    match options.open(path) {
        Ok(file) => Ok(Some(file)),
        Err(source) if source.kind() == io::ErrorKind::NotFound && !create => Ok(None),
        Err(source) => Err(PlacementError::Io {
            message: "cannot open the skills lock of this profile",
            path: path.to_path_buf(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{PlacementError, PlacementStore, lock_with_wait};

    #[test]
    fn a_lock_another_writer_holds_is_refused_as_busy_after_the_wait() {
        let temp = tempfile::TempDir::new().expect("a temporary folder");
        let store = PlacementStore::new(temp.path().join("skills").join("placements.json"));
        let wait = Duration::from_millis(50);
        let held = lock_with_wait(&store, true, wait)
            .expect("the first lock")
            .expect("the folder exists");

        let refused = lock_with_wait(&store, true, wait);

        assert!(matches!(refused, Err(PlacementError::Busy)), "{refused:?}");
        drop(held);
        assert!(lock_with_wait(&store, true, wait).is_ok_and(|held| held.is_some()));
    }
}
