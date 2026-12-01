//! agy's generic password in the macOS keychain, read with `security find-generic-password` and nothing else: no `add-`
//! and no `delete-`.

use std::time::Duration;

use zeroize::Zeroizing;

use super::{ACCOUNT, SERVICE, StoreRead};
use crate::antigravity_identity::codec::MAX_BLOB_BYTES;
use crate::model_catalog::run_capped;

/// The system's own `security`, never one found on PATH.
const SECURITY: &str = "/usr/bin/security";
/// A keychain prompt the person leaves open is not waited for.
const TIMEOUT: Duration = Duration::from_secs(5);
/// `security`'s exit code when the item does not exist.
const ITEM_NOT_FOUND: i32 = 44;

/// Reads the generic password with service `gemini` and account `antigravity`; the password is printed on stdout.
pub(super) fn read() -> StoreRead {
    let mut command = massorca_process::command(SECURITY);
    command.args(["find-generic-password", "-s", SERVICE, "-a", ACCOUNT, "-w"]);
    // One byte over the cap tells an oversized blob from one that fits; stdout ends with a newline.
    let limit = u64::try_from(MAX_BLOB_BYTES + 2).unwrap_or(u64::MAX);
    let Ok(run) = run_capped(&mut command, None, TIMEOUT, limit) else {
        return StoreRead::Failed;
    };
    let mut stdout = Zeroizing::new(run.stdout);
    drop(Zeroizing::new(run.stderr));
    match run.exit {
        Some(0) if !run.timed_out => {
            if stdout.last() == Some(&b'\n') {
                stdout.pop();
            }
            StoreRead::Entry(stdout)
        }
        Some(ITEM_NOT_FOUND) => StoreRead::NoEntry,
        _ => StoreRead::Failed,
    }
}
