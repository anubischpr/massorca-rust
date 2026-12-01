//! The programs a host-level reader runs (decision 0158), and the test hook that registers them.
//!
//! A build with test hooks never searches PATH for a host reader's program: it runs only a program a test registered
//! here. That is the rule of the usage endpoint's reach gate (`vendor_endpoint`), so no test runs a vendor CLI it finds.
//! Production builds have no registry, and a reader resolves its declared program on the host's search path.

#[cfg(any(test, feature = "test-hooks"))]
use std::collections::BTreeMap;
#[cfg(any(test, feature = "test-hooks"))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::{Mutex, PoisonError};

/// Whether this build has the test hooks compiled in. Then a host reader runs only a program a test registered.
pub const fn test_hooks_built() -> bool {
    cfg!(any(test, feature = "test-hooks"))
}

/// One program per host reader kind, set only by [`register_program`]: a build with test hooks runs no other.
#[cfg(any(test, feature = "test-hooks"))]
static REGISTERED: Mutex<BTreeMap<String, PathBuf>> = Mutex::new(BTreeMap::new());

/// The program a test registered for `kind`'s host reader, or `None` when none is registered.
#[cfg(any(test, feature = "test-hooks"))]
pub fn registered_program(kind: &str) -> Option<PathBuf> {
    REGISTERED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(kind)
        .cloned()
}

/// A build without test hooks registers no program.
#[cfg(not(any(test, feature = "test-hooks")))]
pub fn registered_program(_kind: &str) -> Option<PathBuf> {
    None
}

/// Registers `program` as the program of `kind`'s host reader until the returned guard is dropped. Tests only.
///
/// # Panics
///
/// When `program` is not an absolute path to an existing file.
#[cfg(any(test, feature = "test-hooks"))]
#[must_use]
pub fn register_program(kind: &str, program: &Path) -> ProgramRegistration {
    assert!(
        program.is_absolute() && program.is_file(),
        "a registered program is an absolute path to an existing file"
    );
    REGISTERED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(kind.to_owned(), program.to_path_buf());
    ProgramRegistration {
        kind: kind.to_owned(),
    }
}

/// Removes its kind's registration when dropped.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Debug)]
pub struct ProgramRegistration {
    kind: String,
}

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for ProgramRegistration {
    fn drop(&mut self) {
        REGISTERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.kind);
    }
}
