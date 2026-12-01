//! agy's Generic Credential in the Windows Credential Manager, read with `CredReadW` and nothing else: no write, no delete.
#![allow(unsafe_code)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
};
use zeroize::{Zeroize, Zeroizing};

use super::{ACCOUNT, SERVICE, StoreRead};
use crate::antigravity_identity::codec::MAX_BLOB_BYTES;

/// Reads the credential `gemini:antigravity`, go-keyring's target for service and account. Its blob is copied into a
/// zeroed buffer and the system's copy is freed.
pub(super) fn read() -> StoreRead {
    let target: Vec<u16> = OsStr::new(&format!("{SERVICE}:{ACCOUNT}"))
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` is NUL-terminated and outlives the call; on success `credential` points at a block the system
    // allocated, which `Credential` frees exactly once.
    let found = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
    if found == 0 || credential.is_null() {
        // SAFETY: reads the calling thread's last error, set by the failed call above.
        let error = unsafe { GetLastError() };
        return if error == ERROR_NOT_FOUND {
            StoreRead::NoEntry
        } else {
            StoreRead::Failed
        };
    }
    let credential = Credential(credential);
    // SAFETY: `credential.0` is the non-null block `CredReadW` returned, valid until it is freed on drop.
    let (size, blob) = unsafe {
        (
            (*credential.0).CredentialBlobSize,
            (*credential.0).CredentialBlob,
        )
    };
    let Ok(size) = usize::try_from(size) else {
        return StoreRead::Failed;
    };
    if size > MAX_BLOB_BYTES {
        return StoreRead::Failed;
    }
    if size == 0 || blob.is_null() {
        return StoreRead::Entry(Zeroizing::new(Vec::new()));
    }
    // SAFETY: the system reports `size` readable bytes at `blob`, inside the block that lives until `credential` drops.
    let bytes = unsafe { std::slice::from_raw_parts(blob, size) };
    StoreRead::Entry(Zeroizing::new(bytes.to_vec()))
}

/// Frees the block `CredReadW` returned, after zeroing its blob.
struct Credential(*mut CREDENTIALW);

impl Drop for Credential {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the non-null block `CredReadW` returned, freed only here. Its blob is writable memory of
        // `CredentialBlobSize` bytes inside that block, zeroed before the block is freed.
        unsafe {
            let credential = &*self.0;
            if !credential.CredentialBlob.is_null()
                && let Ok(size) = usize::try_from(credential.CredentialBlobSize)
            {
                std::slice::from_raw_parts_mut(credential.CredentialBlob, size).zeroize();
            }
            CredFree(self.0.cast());
        }
    }
}
