//! Port forwards a user saves for a host (REM-16, decision 0138): a loopback port on this computer carried to a loopback
//! port on the host. The list is pure here; `Hosts` keeps it beside the host's other files, so removing the host removes
//! it too.

use serde::{Deserialize, Serialize};

use crate::error::ClientError;

/// A saved forward: this computer's loopback port `local`, carried to the host's loopback port `remote`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedForward {
    pub local: u16,
    pub remote: u16,
}

/// What `forwards.json` holds. A file without the key holds none.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SavedForwardFile {
    #[serde(default)]
    pub(crate) forwards: Vec<SavedForward>,
}

/// The entries of a saved forwards file, sorted for a restore (decision 0138).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SavedForwards {
    /// The forwards a restore opens, in the order the file lists them.
    pub valid: Vec<SavedForward>,
    /// The entries a restore refuses, with the reason. They stay in the file.
    pub refused: Vec<RefusedForward>,
}

/// An entry of a saved forwards file that a restore refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedForward {
    pub forward: SavedForward,
    pub reason: String,
}

/// Why a forward cannot be saved, or removed.
#[derive(Debug, thiserror::Error)]
pub enum SavedForwardError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("{0}")]
    Refused(String),
    #[error("host {host:?} already saves a forward on local port {local}; remove it first")]
    Exists { host: String, local: u16 },
    #[error("host {host:?} saves no forward on local port {local}")]
    NotSaved { host: String, local: u16 },
}

/// Refuses a forward that could not be restored later: both ports must be above 0 (decision 0138).
pub fn check(forward: &SavedForward) -> Result<(), SavedForwardError> {
    if forward.local == 0 {
        return Err(SavedForwardError::Refused(
            "a saved forward needs a local port above 0: a restored forward keeps its local port"
                .to_owned(),
        ));
    }
    if forward.remote == 0 {
        return Err(SavedForwardError::Refused(
            "the remote port must be above 0".to_owned(),
        ));
    }
    Ok(())
}

/// `saved` with `forward` added, in order. Refused when the host saves a forward on that local port already.
pub fn with_added(
    host: &str,
    saved: &[SavedForward],
    forward: SavedForward,
) -> Result<Vec<SavedForward>, SavedForwardError> {
    check(&forward)?;
    if saved.iter().any(|existing| existing.local == forward.local) {
        return Err(SavedForwardError::Exists {
            host: host.to_owned(),
            local: forward.local,
        });
    }
    let mut next = saved.to_vec();
    next.push(forward);
    Ok(next)
}

/// `saved` without the forward on local port `local`, in order. Refused when there is none on that port.
pub fn without(
    host: &str,
    saved: &[SavedForward],
    local: u16,
) -> Result<Vec<SavedForward>, SavedForwardError> {
    if !saved.iter().any(|existing| existing.local == local) {
        return Err(SavedForwardError::NotSaved {
            host: host.to_owned(),
            local,
        });
    }
    Ok(saved
        .iter()
        .copied()
        .filter(|existing| existing.local != local)
        .collect())
}

/// Sorts the entries of a saved forwards file. An entry `check` refuses, or one whose local port an earlier valid entry
/// already uses, is refused; the file itself keeps every entry.
pub fn sort_entries(entries: &[SavedForward]) -> SavedForwards {
    let mut sorted = SavedForwards::default();
    for entry in entries {
        if let Err(refusal) = check(entry) {
            sorted.refused.push(RefusedForward {
                forward: *entry,
                reason: refusal.to_string(),
            });
        } else if sorted
            .valid
            .iter()
            .any(|earlier| earlier.local == entry.local)
        {
            sorted.refused.push(RefusedForward {
                forward: *entry,
                reason: format!(
                    "local port {} is already used by an earlier entry",
                    entry.local
                ),
            });
        } else {
            sorted.valid.push(*entry);
        }
    }
    sorted
}

#[cfg(test)]
#[path = "saved_forward_tests.rs"]
mod tests;
