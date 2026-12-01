//! The identity Antigravity (`agy`) is signed in with (decision 0159), read-only: from the OS store agy uses, else from
//! its token file. Only the auth method and the identity leave this module; the credential blob is zeroed after parsing
//! and never logged, returned or stored. Nothing here writes to a store or to agy's files.

mod codec;
mod store;

#[cfg(any(test, feature = "test-hooks"))]
pub use store::{FakeStore, StoreRegistration, register_store, unregistered_reads};
pub use store::{StoreKind, StoreRead};
