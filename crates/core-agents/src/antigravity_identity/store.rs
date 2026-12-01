//! The OS store agy keeps its sign-in in (decision 0159), read-only: the Windows Credential Manager, the macOS keychain,
//! or none. A build with test hooks never reaches a real store: it reads only a fake a test registered.

use zeroize::Zeroizing;

/// The keyring service agy stores its sign-in under.
#[cfg(all(
    any(windows, target_os = "macos"),
    not(any(test, feature = "test-hooks"))
))]
pub(crate) const SERVICE: &str = "gemini";
/// The keyring account agy stores its sign-in under.
#[cfg(all(
    any(windows, target_os = "macos"),
    not(any(test, feature = "test-hooks"))
))]
pub(crate) const ACCOUNT: &str = "antigravity";

/// Which OS store a host keeps agy's sign-in in, as far as phase 1 reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    /// A Generic Credential with target `gemini:antigravity`.
    WindowsCredentials,
    /// A generic password with service `gemini` and account `antigravity`.
    MacKeychain,
    /// No store phase 1 reads (Linux's Secret Service, say): only agy's token file.
    None,
}

impl StoreKind {
    /// This host's store.
    pub(crate) const fn current() -> Self {
        if cfg!(windows) {
            Self::WindowsCredentials
        } else if cfg!(target_os = "macos") {
            Self::MacKeychain
        } else {
            Self::None
        }
    }
}

/// One read of an OS store. Its Debug never prints the blob, only its length.
pub enum StoreRead {
    /// The entry's blob, zeroed when dropped.
    Entry(Zeroizing<Vec<u8>>),
    /// The store has no entry for agy.
    NoEntry,
    /// The store could not be read (denied, timed out, or an unexpected error).
    Failed,
}

impl std::fmt::Debug for StoreRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entry(blob) => write!(f, "Entry(<{} bytes>)", blob.len()),
            Self::NoEntry => f.write_str("NoEntry"),
            Self::Failed => f.write_str("Failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_debug_of_a_read_names_its_length_and_never_its_bytes() {
        let read = StoreRead::Entry(Zeroizing::new(b"placeholder-secret".to_vec()));
        let shown = format!("{read:?}");
        assert_eq!(shown, "Entry(<18 bytes>)");
        assert!(
            !shown.contains("placeholder") && !shown.contains("112"),
            "{shown}"
        );
        assert_eq!(format!("{:?}", StoreRead::NoEntry), "NoEntry");
        assert_eq!(format!("{:?}", StoreRead::Failed), "Failed");
    }
}

/// Reads agy's entry from `kind`'s store. Production builds read the real store.
#[cfg(not(any(test, feature = "test-hooks")))]
pub(crate) fn read(kind: StoreKind) -> StoreRead {
    // Written as ifs, so a host with no readable store has no single-arm match.
    #[cfg(windows)]
    if kind == StoreKind::WindowsCredentials {
        return windows::read();
    }
    #[cfg(target_os = "macos")]
    if kind == StoreKind::MacKeychain {
        return macos::read();
    }
    let _ = kind;
    StoreRead::NoEntry
}

/// Reads agy's entry from the fake a test registered; with none, reports no entry and never reaches a real store.
#[cfg(any(test, feature = "test-hooks"))]
pub(crate) fn read(kind: StoreKind) -> StoreRead {
    hooks::read(kind)
}

#[cfg(any(test, feature = "test-hooks"))]
pub use hooks::{FakeStore, StoreRegistration, register_store, unregistered_reads};

#[cfg(any(test, feature = "test-hooks"))]
mod hooks {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use super::{StoreKind, StoreRead};

    /// A test's stand-in for the OS store.
    pub type FakeStore = Arc<dyn Fn(StoreKind) -> StoreRead + Send + Sync>;

    struct Registered {
        store: FakeStore,
        home: PathBuf,
    }

    /// The registered fake and the fake home the service reads agy's file from.
    static REGISTERED: Mutex<Option<Registered>> = Mutex::new(None);
    /// Held by each registration, so tests that register run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());
    /// How many reads found no fake registered; each returned no entry without reaching a real store.
    static UNREGISTERED: AtomicU64 = AtomicU64::new(0);

    pub(super) fn read(kind: StoreKind) -> StoreRead {
        let store = REGISTERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|registered| Arc::clone(&registered.store));
        match store {
            Some(store) => store(kind),
            None => {
                UNREGISTERED.fetch_add(1, Ordering::SeqCst);
                StoreRead::NoEntry
            }
        }
    }

    /// The fake home a test registered.
    pub(crate) fn registered_home() -> Option<PathBuf> {
        REGISTERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|registered| registered.home.clone())
    }

    /// How many store reads so far found no fake registered. Tests only.
    pub fn unregistered_reads() -> u64 {
        UNREGISTERED.load(Ordering::SeqCst)
    }

    /// Registers `store` as agy's OS store and `home` as the user home its file is read from, until the guard drops.
    /// Registrations are serialised: a second one waits for the first guard to drop. Tests only.
    #[must_use]
    pub fn register_store(store: FakeStore, home: &Path) -> StoreRegistration {
        let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        *REGISTERED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Registered {
            store,
            home: home.to_path_buf(),
        });
        StoreRegistration { _serial: serial }
    }

    /// Removes the registration when dropped.
    pub struct StoreRegistration {
        _serial: MutexGuard<'static, ()>,
    }

    impl std::fmt::Debug for StoreRegistration {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("StoreRegistration")
        }
    }

    impl Drop for StoreRegistration {
        fn drop(&mut self) {
            *REGISTERED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    /// Holds the registration lock with nothing registered. Tests only.
    #[cfg(test)]
    pub(crate) fn hold_unregistered() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
pub(crate) use hooks::hold_unregistered;
#[cfg(any(test, feature = "test-hooks"))]
pub(crate) use hooks::registered_home;

#[cfg(all(windows, not(any(test, feature = "test-hooks"))))]
mod windows;

#[cfg(all(target_os = "macos", not(any(test, feature = "test-hooks"))))]
mod macos;
