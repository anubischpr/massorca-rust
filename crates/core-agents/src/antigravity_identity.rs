//! The identity Antigravity (`agy`) is signed in with (decision 0159), read-only: from the OS store agy uses, else from
//! its token file. Only the auth method and the identity leave this module; the credential blob is zeroed after parsing
//! and never logged, returned or stored. Nothing here writes to a store or to agy's files.

mod account;
mod codec;
mod store;

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use massorca_protocol::methods::agents::SignIn;
use zeroize::Zeroizing;

use crate::kind::KindDecl;
pub(crate) use account::{host_use, refuse_host_removal};
use codec::MAX_BLOB_BYTES;
#[cfg(any(test, feature = "test-hooks"))]
pub use store::{FakeStore, StoreRegistration, register_store, unregistered_reads};
pub use store::{StoreKind, StoreRead};

/// What a kind's own sign-in reads as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeIdentity {
    /// Signed in: how, and as whom (an email, or a subject and its issuer).
    SignedIn {
        auth_method: String,
        identity: String,
    },
    /// No entry in the store and no token file.
    SignedOut,
    /// An entry or file is there, but it is not one of the accepted shapes.
    Unreadable,
    /// This host keeps the sign-in where phase 1 does not read (Linux's Secret Service, say).
    Unsupported,
}

/// A kind's native identity reader: the kind it reads for and the reader. `owner` and `sign_out` only word the refusal
/// that names where the person signs out. The table names no host kind: a declaration does that
/// ([`has_native_identity`]).
struct NativeIdentityReader {
    kind: &'static str,
    /// Who owns the sign-in, and how the person signs out there.
    owner: &'static str,
    sign_out: &'static str,
    read: fn(&Path) -> NativeIdentity,
}

/// The kinds with a native identity reader.
const NATIVE_IDENTITY_READERS: &[NativeIdentityReader] = &[NativeIdentityReader {
    kind: "antigravity",
    owner: "Antigravity",
    sign_out: "/logout inside agy",
    read: read_identity,
}];

/// The reader of `kind`, when the table has one.
fn native_reader(kind: &str) -> Option<&'static NativeIdentityReader> {
    NATIVE_IDENTITY_READERS
        .iter()
        .find(|reader| reader.kind == kind)
}

/// Whether the kind `decl` declares has a sign-in that belongs to the agent itself, shown as its single `host` account
/// (decision 0159, design ruling A123). It needs both: the declaration says `host`, and the table has a reader for the
/// kind. Either alone is none.
pub fn has_native_identity(decl: &KindDecl) -> bool {
    decl.sign_in == Some(SignIn::Host) && native_reader(&decl.id).is_some()
}

/// agy's folder under the user's home.
const AGY_DIR: [&str; 2] = [".gemini", "antigravity-cli"];
/// agy's token file, used where it cannot use the keyring.
const TOKEN_FILE: &str = "antigravity-oauth-token";
/// The marker agy leaves when it could not use the keyring, under its `cache` folder.
const KEYRING_UNAVAILABLE: &str = "antigravity-keyring-unavailable";

/// The identity agy is signed in with on this host, with `home` as the user's home.
pub fn read_identity(home: &Path) -> NativeIdentity {
    read_with(StoreKind::current(), home, store::read)
}

/// [`read_identity`] for the store `kind`, read through `read_store`.
fn read_with(
    kind: StoreKind,
    home: &Path,
    read_store: impl Fn(StoreKind) -> StoreRead,
) -> NativeIdentity {
    let agy = AGY_DIR
        .iter()
        .fold(home.to_path_buf(), |path, part| path.join(part));
    let keyring_unavailable =
        fs::symlink_metadata(agy.join("cache").join(KEYRING_UNAVAILABLE)).is_ok();
    if kind != StoreKind::None && !keyring_unavailable {
        match read_store(kind) {
            StoreRead::Entry(blob) => return identity_of(&blob),
            StoreRead::Failed => return NativeIdentity::Unreadable,
            StoreRead::NoEntry => {}
        }
    }
    match read_token_file(&agy.join(TOKEN_FILE)) {
        TokenFile::Blob(blob) => identity_of(&blob),
        TokenFile::Unreadable => NativeIdentity::Unreadable,
        // agy may keep it in a store phase 1 does not read: never guessed as signed out.
        TokenFile::Missing if kind == StoreKind::None && !keyring_unavailable => {
            NativeIdentity::Unsupported
        }
        TokenFile::Missing => NativeIdentity::SignedOut,
    }
}

fn identity_of(blob: &[u8]) -> NativeIdentity {
    codec::decode(blob).map_or(NativeIdentity::Unreadable, |sign_in| {
        NativeIdentity::SignedIn {
            auth_method: sign_in.auth_method,
            identity: sign_in.identity,
        }
    })
}

enum TokenFile {
    Blob(Zeroizing<Vec<u8>>),
    Missing,
    Unreadable,
}

/// agy's token file: a plain file of at most [`MAX_BLOB_BYTES`]; a link, a folder or a larger file is unreadable.
fn read_token_file(path: &Path) -> TokenFile {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return TokenFile::Missing,
        Err(_) => return TokenFile::Unreadable,
    };
    if !meta.is_file() || meta.len() > MAX_BLOB_BYTES as u64 {
        return TokenFile::Unreadable;
    }
    let Ok(file) = fs::File::open(path) else {
        return TokenFile::Unreadable;
    };
    // Allocated once at full size, so no partial copy is left behind by a reallocation.
    let mut blob = Zeroizing::new(Vec::with_capacity(MAX_BLOB_BYTES + 1));
    let limit = u64::try_from(MAX_BLOB_BYTES + 1).unwrap_or(u64::MAX);
    match file.take(limit).read_to_end(&mut blob) {
        Ok(read) if read <= MAX_BLOB_BYTES => TokenFile::Blob(blob),
        _ => TokenFile::Unreadable,
    }
}

/// The user home agy's file is read under. A build with test hooks reads only the fake home a test registered.
fn native_home() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-hooks"))]
    {
        store::registered_home()
    }
    #[cfg(not(any(test, feature = "test-hooks")))]
    {
        crate::sources::service_home()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::codec::tests::{blob_json, jwt};
    use super::*;

    fn email_blob(email: &str) -> String {
        blob_json(&serde_json::json!({ "id_token": jwt(&serde_json::json!({ "email": email })) }))
    }

    fn signed(identity: &str) -> NativeIdentity {
        NativeIdentity::SignedIn {
            auth_method: "oauth".to_owned(),
            identity: identity.to_owned(),
        }
    }

    fn agy_dir(home: &Path) -> PathBuf {
        let dir = home.join(".gemini").join("antigravity-cli");
        fs::create_dir_all(dir.join("cache")).unwrap();
        dir
    }

    fn write_token(home: &Path, text: &str) {
        fs::write(agy_dir(home).join(TOKEN_FILE), text).unwrap();
    }

    fn mark_keyring_unavailable(home: &Path) {
        fs::write(agy_dir(home).join("cache").join(KEYRING_UNAVAILABLE), "").unwrap();
    }

    fn entry(text: &str) -> StoreRead {
        StoreRead::Entry(Zeroizing::new(text.as_bytes().to_vec()))
    }

    #[test]
    fn the_os_store_entry_is_read_first_on_windows_and_macos() {
        let home = tempfile::tempdir().unwrap();
        write_token(home.path(), &email_blob("file@example.com"));
        for kind in [StoreKind::WindowsCredentials, StoreKind::MacKeychain] {
            let asked = Cell::new(None);
            let found = read_with(kind, home.path(), |asked_kind| {
                asked.set(Some(asked_kind));
                entry(&email_blob("store@example.com"))
            });
            assert_eq!(found, signed("store@example.com"), "{kind:?}");
            assert_eq!(asked.get(), Some(kind));
        }
    }

    #[test]
    fn no_store_entry_falls_back_to_the_file_then_signed_out() {
        let home = tempfile::tempdir().unwrap();
        for kind in [StoreKind::WindowsCredentials, StoreKind::MacKeychain] {
            assert_eq!(
                read_with(kind, home.path(), |_| StoreRead::NoEntry),
                NativeIdentity::SignedOut,
                "{kind:?}"
            );
        }
        write_token(home.path(), &email_blob("file@example.com"));
        for kind in [StoreKind::WindowsCredentials, StoreKind::MacKeychain] {
            assert_eq!(
                read_with(kind, home.path(), |_| StoreRead::NoEntry),
                signed("file@example.com"),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_store_that_fails_or_holds_an_odd_entry_is_unreadable() {
        let home = tempfile::tempdir().unwrap();
        write_token(home.path(), &email_blob("file@example.com"));
        let failed = read_with(StoreKind::WindowsCredentials, home.path(), |_| {
            StoreRead::Failed
        });
        assert_eq!(failed, NativeIdentity::Unreadable);
        let odd = read_with(StoreKind::MacKeychain, home.path(), |_| {
            entry("placeholder")
        });
        assert_eq!(odd, NativeIdentity::Unreadable);
    }

    #[test]
    fn the_keyring_unavailable_marker_skips_the_store_and_reads_the_file() {
        let home = tempfile::tempdir().unwrap();
        mark_keyring_unavailable(home.path());
        let never = |_| -> StoreRead { panic!("the store is not read under the marker") };
        assert_eq!(
            read_with(StoreKind::MacKeychain, home.path(), never),
            NativeIdentity::SignedOut
        );
        write_token(home.path(), &email_blob("file@example.com"));
        assert_eq!(
            read_with(StoreKind::WindowsCredentials, home.path(), never),
            signed("file@example.com")
        );
    }

    #[test]
    fn a_host_without_a_read_store_is_unsupported_unless_the_file_or_marker_says_otherwise() {
        let home = tempfile::tempdir().unwrap();
        let never = |_| -> StoreRead { panic!("no store is read here") };
        assert_eq!(
            read_with(StoreKind::None, home.path(), never),
            NativeIdentity::Unsupported
        );
        mark_keyring_unavailable(home.path());
        assert_eq!(
            read_with(StoreKind::None, home.path(), never),
            NativeIdentity::SignedOut
        );
        write_token(home.path(), &email_blob("file@example.com"));
        assert_eq!(
            read_with(StoreKind::None, home.path(), never),
            signed("file@example.com")
        );
    }

    #[test]
    fn an_odd_or_oversized_token_file_is_unreadable() {
        let home = tempfile::tempdir().unwrap();
        write_token(home.path(), "placeholder");
        assert_eq!(
            read_with(StoreKind::None, home.path(), |_| StoreRead::NoEntry),
            NativeIdentity::Unreadable
        );
        write_token(home.path(), &"x".repeat(MAX_BLOB_BYTES + 1));
        assert_eq!(
            read_with(StoreKind::None, home.path(), |_| StoreRead::NoEntry),
            NativeIdentity::Unreadable
        );
        fs::remove_file(agy_dir(home.path()).join(TOKEN_FILE)).unwrap();
        fs::create_dir(agy_dir(home.path()).join(TOKEN_FILE)).unwrap();
        assert_eq!(
            read_with(StoreKind::None, home.path(), |_| StoreRead::NoEntry),
            NativeIdentity::Unreadable,
            "a folder in its place"
        );
    }

    #[test]
    fn with_hooks_built_and_nothing_registered_no_real_store_is_reached() {
        let _serial = store::hold_unregistered();
        let home = tempfile::tempdir().unwrap();
        let before = unregistered_reads();
        let found = read_identity(home.path());
        if StoreKind::current() == StoreKind::None {
            assert_eq!(found, NativeIdentity::Unsupported);
            assert_eq!(unregistered_reads(), before, "no store step on this host");
        } else {
            assert_eq!(
                found,
                NativeIdentity::SignedOut,
                "the guard answers no entry"
            );
            assert_eq!(
                unregistered_reads(),
                before + 1,
                "the guard path answered the store read"
            );
        }
        assert_eq!(
            native_home(),
            None,
            "no fake home registered, so no real home is read"
        );
    }

    /// A declaration of `id` with `sign_in` when given, as a profile file would state it.
    fn declared(id: &str, sign_in: Option<&str>) -> KindDecl {
        let mut value = serde_json::json!({ "id": id, "name": "Fake", "program": ["fake-agent"] });
        if let Some(sign_in) = sign_in {
            value["sign_in"] = serde_json::json!(sign_in);
        }
        KindDecl::from_json(&value.to_string()).expect("a declaration parses")
    }

    #[test]
    fn a_declared_host_kind_with_a_reader_has_a_host_identity() {
        assert!(has_native_identity(&declared("antigravity", Some("host"))));
    }

    #[test]
    fn a_declared_host_kind_without_a_reader_has_none() {
        assert!(!has_native_identity(&declared("fake", Some("host"))));
    }

    #[test]
    fn a_reader_without_a_host_declaration_has_none() {
        assert!(!has_native_identity(&declared("antigravity", None)));
        assert!(!has_native_identity(&declared("antigravity", Some("own"))));
    }
}
