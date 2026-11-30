//! Restores a host's saved forwards (REM-16, decision 0138): each one opens on this computer's loopback port when the host
//! connects, reports its state, and opens again after every reconnect until the restore stops. A forward that cannot open
//! stays saved; removing one is explicit.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::net::Ipv4Addr;
use std::pin::pin;
use std::sync::Arc;

use massorca_protocol::capabilities;
use massorca_protocol::methods::forwards::ForwardParams;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::client::Client;
use crate::error::ClientError;
use crate::forward_calls::{ForwardEnd, ForwardHandle, carry_connections};
use crate::host_link::{LiveHost, LiveState};
use crate::identity_mismatch::IDENTITY_MISMATCH_CODE;
use crate::saved_forward::SavedForward;

/// The state of one saved forward, as a restore reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardState {
    /// Listening on the local port, and the host carries its connections.
    Active,
    /// Another program holds the local port, so nothing is open. The forward stays saved.
    PortInUse,
    /// The forward could not open, or ended with a reason. It stays saved and opens again at the next connection.
    Failed { code: String, message: String },
    /// The host is not connected, so nothing is open. It opens when the host connects.
    Waiting { reason: String },
    /// The restore stopped, and so did the forward.
    Stopped,
}

/// One saved forward's state, as a restore reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardReport {
    pub host: String,
    pub forward: SavedForward,
    pub state: ForwardState,
}

/// Keeps the saved forwards of the host `link` connects to open until `stop` resolves. `load` is read at each connection,
/// so forwards saved or removed meanwhile apply from then. Each state change goes to `report`. Returns an error only when
/// the link ends for good, such as a refused device or a changed host key.
pub async fn restore_saved_forwards(
    link: &LiveHost,
    host: &str,
    load: impl FnMut() -> Result<Vec<SavedForward>, ClientError>,
    report: impl FnMut(&ForwardReport),
    stop: impl Future<Output = ()>,
) -> Result<(), Arc<ClientError>> {
    let mut stop = pin!(stop);
    let mut states = link.subscribe();
    let (ended_sender, mut ended) = mpsc::unbounded_channel::<Ended>();
    let mut saved = load().map_err(Arc::new)?;
    let mut generation = 0_u64;
    loop {
        let next = tokio::select! {
            () = &mut stop => None,
            connected = connection(link, host, &mut states, &saved, &mut report) => Some(connected),
        };
        let client = match next {
            None => {
                report_all(host, &saved, &mut report, &ForwardState::Stopped);
                return Ok(());
            }
            Some(connected) => connected?,
        };
        generation += 1;
        saved = load().map_err(Arc::new)?;
        let mut open: BTreeMap<u16, Open> = BTreeMap::new();
        for forward in &saved {
            match open_forward(&client, host, *forward, generation, &ended_sender).await {
                Ok(opened) => {
                    open.insert(forward.local, opened);
                    report_one(host, *forward, ForwardState::Active, &mut report);
                }
                Err(state) => report_one(host, *forward, state, &mut report),
            }
        }
        loop {
            tokio::select! {
                () = &mut stop => {
                    close_all(&mut open).await;
                    report_all(host, &saved, &mut report, &ForwardState::Stopped);
                    return Ok(());
                }
                () = client.closed() => break,
                Some(ended_forward) = ended.recv() => {
                    if ended_forward.generation != generation {
                        continue;
                    }
                    let Ended { local, code, message, .. } = ended_forward;
                    if let Some(opened) = open.remove(&local) {
                        opened.close().await;
                    }
                    if let Some(forward) = saved.iter().find(|forward| forward.local == local).copied() {
                        report_one(host, forward, ForwardState::Failed { code, message }, &mut report);
                    }
                }
            }
        }
        close_all(&mut open).await;
        let reason = format!("the connection to {host} ended");
        report_all(host, &saved, &mut report, &ForwardState::Waiting { reason });
    }
}

/// Waits until the host is connected and returns that connection. While it is not, each saved forward is reported as
/// waiting; a link that ends for good reports each as failed, then its error is returned.
async fn connection(
    link: &LiveHost,
    host: &str,
    states: &mut watch::Receiver<LiveState>,
    saved: &[SavedForward],
    report: &mut impl FnMut(&ForwardReport),
) -> Result<Client, Arc<ClientError>> {
    loop {
        let state = states.borrow_and_update().clone();
        match state {
            LiveState::Connected { .. } => {
                if let Ok(client) = link.watch().client().await {
                    return Ok(client);
                }
            }
            LiveState::Connecting => {
                let reason = format!("connecting to {host}");
                report_all(host, saved, report, &ForwardState::Waiting { reason });
            }
            LiveState::Unreachable { error, .. } => {
                let reason = error.to_string();
                report_all(host, saved, report, &ForwardState::Waiting { reason });
            }
            LiveState::Ended { error } => {
                let state = ForwardState::Failed {
                    code: failure_code(&error),
                    message: error.to_string(),
                };
                report_all(host, saved, report, &state);
                return Err(error);
            }
        }
        if states.changed().await.is_err() {
            return Err(Arc::new(ClientError::Disconnected));
        }
    }
}

/// A saved forward open on the current connection: its accept loop, and the task that watches the host's forward.
/// Closing it frees the local port and closes the forward on the host.
struct Open {
    carrying: JoinHandle<()>,
    watching: JoinHandle<()>,
}

impl Open {
    async fn close(self) {
        self.watching.abort();
        self.carrying.abort();
        let _ = self.watching.await;
        let _ = self.carrying.await;
    }
}

/// A saved forward the host ended while its connection stayed up, tagged with the connection it was open on.
struct Ended {
    generation: u64,
    local: u16,
    code: String,
    message: String,
}

/// Opens one saved forward on `client`: binds its local port on loopback, asks the host for the forward and carries
/// this connection's local connections through it. Returns why it could not open otherwise.
async fn open_forward(
    client: &Client,
    host: &str,
    forward: SavedForward,
    generation: u64,
    ended: &mpsc::UnboundedSender<Ended>,
) -> Result<Open, ForwardState> {
    if !(client.has_capability(capabilities::PORT_FORWARD)
        && client.has_capability(capabilities::BINARY_FRAMES))
    {
        return Err(ForwardState::Failed {
            code: "service.capability_missing".to_owned(),
            message: format!(
                "host {host} cannot forward ports: its service offers no {}; update it there",
                capabilities::PORT_FORWARD
            ),
        });
    }
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, forward.local)).await {
        Ok(listener) => listener,
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            return Err(ForwardState::PortInUse);
        }
        Err(error) => {
            return Err(ForwardState::Failed {
                code: "forward.local_bind_failed".to_owned(),
                message: error.to_string(),
            });
        }
    };
    let params = ForwardParams {
        port: forward.remote,
        address: None,
        local_port: Some(forward.local),
    };
    let handle = client
        .forward_open(&params)
        .await
        .map_err(|error| ForwardState::Failed {
            code: failure_code(&error),
            message: error.to_string(),
        })?;
    let carrying = carry_connections(client.clone(), handle.info().id.clone(), listener);
    let watching = tokio::spawn(watch_forward(
        handle,
        forward.local,
        generation,
        ended.clone(),
    ));
    Ok(Open { carrying, watching })
}

/// Waits for the host to end `handle`'s forward and reports it, unless the connection was lost: then the connection's
/// own wait reports it.
async fn watch_forward(
    mut handle: ForwardHandle,
    local: u16,
    generation: u64,
    ended: mpsc::UnboundedSender<Ended>,
) {
    let (code, message) = match handle.ended().await {
        ForwardEnd::Lost => return,
        ForwardEnd::Stopped(_) => (
            "forward.stopped".to_owned(),
            "the host stopped the forward".to_owned(),
        ),
        ForwardEnd::Ended(Some(error)) => (failure_code(&error), error.to_string()),
        ForwardEnd::Ended(None) => (
            "forward.ended".to_owned(),
            "the host ended the forward".to_owned(),
        ),
    };
    let _ = ended.send(Ended {
        generation,
        local,
        code,
        message,
    });
}

async fn close_all(open: &mut BTreeMap<u16, Open>) {
    for (_, forward) in std::mem::take(open) {
        forward.close().await;
    }
}

fn report_one(
    host: &str,
    forward: SavedForward,
    state: ForwardState,
    report: &mut impl FnMut(&ForwardReport),
) {
    report(&ForwardReport {
        host: host.to_owned(),
        forward,
        state,
    });
}

fn report_all(
    host: &str,
    saved: &[SavedForward],
    report: &mut impl FnMut(&ForwardReport),
    state: &ForwardState,
) {
    for forward in saved {
        report_one(host, *forward, state.clone(), report);
    }
}

/// The code a failed forward reports: the CLI's own code for the same failure, so one vocabulary serves both.
fn failure_code(error: &ClientError) -> String {
    let code = match error {
        ClientError::Remote(body) => return body.code.clone(),
        ClientError::Handshake { error, .. } => return error.code.clone(),
        ClientError::CapabilityMissing { .. } => "service.capability_missing",
        ClientError::Unavailable(_) => "service.unavailable",
        ClientError::Disconnected => "service.disconnected",
        ClientError::HostUnreachable(_) => "host.unreachable",
        ClientError::ServerIdentityMismatch(_) => IDENTITY_MISMATCH_CODE,
        ClientError::Protocol(_) => "client.protocol",
        ClientError::Io(_) => "client.io",
        _ => "client.failed",
    };
    code.to_owned()
}
