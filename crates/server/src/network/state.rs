//! The network state shared by the listeners, the handshake and the device methods.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use massorca_net::Pin;
use massorca_protocol::methods::devices::ListenerInfo;

use crate::network::listen::ListenSpec;
use crate::network::live::LiveDevices;
use crate::network::pairing::Pairing;

/// What one listener is doing now.
#[derive(Debug, Clone)]
pub(crate) enum ListenerState {
    Starting,
    Waiting {
        reason: String,
    },
    Listening {
        bound: Option<SocketAddr>,
        /// Another name for the same address (the MagicDNS name), offered after it.
        extra: Option<String>,
    },
}

/// The host name, lowercased and reduced to the characters of a host name on the client (decision 0046).
fn machine_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .unwrap_or_default();
    let name: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    if name.is_empty() {
        "server".to_owned()
    } else {
        name
    }
}

/// Test-only: parks `authenticate` before it registers a connection, so a test can act in between.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct AdmissionHold {
    pub(crate) reached: tokio::sync::Notify,
    pub(crate) release: tokio::sync::Notify,
}

#[derive(Debug)]
pub struct NetworkState {
    /// The server's pin; `None` when the service has no network listener.
    pub(crate) server_pin: Option<Pin>,
    /// This machine's name, offered to new devices as the default host name.
    pub(crate) machine_name: String,
    listeners: Mutex<Vec<(ListenSpec, ListenerState)>>,
    pub(crate) pairing: Arc<Pairing>,
    pub(crate) live: Arc<LiveDevices>,
    /// Test-only: parks `authenticate` before it registers a connection.
    #[cfg(test)]
    pub(crate) admission_hold: Option<Arc<AdmissionHold>>,
}

impl NetworkState {
    pub(crate) fn new(server_pin: Option<Pin>, specs: &[ListenSpec]) -> Self {
        Self {
            server_pin,
            machine_name: machine_name(),
            listeners: Mutex::new(
                specs
                    .iter()
                    .map(|spec| (spec.clone(), ListenerState::Starting))
                    .collect(),
            ),
            pairing: Arc::default(),
            live: Arc::new(LiveDevices::default()),
            #[cfg(test)]
            admission_hold: None,
        }
    }

    pub(crate) fn set_listener(&self, index: usize, state: ListenerState) {
        if let Some(entry) = self.lock().get_mut(index) {
            entry.1 = state;
        }
    }

    /// Addresses a new device can dial: each bound listener, then its extra name.
    pub(crate) fn advertised_addresses(&self) -> Vec<String> {
        let mut addresses = Vec::new();
        for (_, state) in self.lock().iter() {
            if let ListenerState::Listening { bound, extra } = state {
                if let Some(bound) = bound.filter(|bound| !bound.ip().is_unspecified()) {
                    addresses.push(bound.to_string());
                }
                if let Some(extra) = extra {
                    addresses.push(extra.clone());
                }
            }
        }
        addresses
    }

    pub(crate) fn listener_infos(&self) -> Vec<ListenerInfo> {
        self.lock()
            .iter()
            .map(|(spec, state)| {
                let (state, bound, error) = match state {
                    ListenerState::Starting => ("waiting", None, None),
                    ListenerState::Waiting { reason } => ("waiting", None, Some(reason.clone())),
                    ListenerState::Listening { bound, .. } => {
                        ("listening", bound.map(|bound| bound.to_string()), None)
                    }
                };
                ListenerInfo {
                    requested: spec.to_string(),
                    bound,
                    state: state.to_owned(),
                    error,
                }
            })
            .collect()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(ListenSpec, ListenerState)>> {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
