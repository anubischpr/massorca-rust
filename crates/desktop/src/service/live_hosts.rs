//! One live link per paired host (REM-07), kept by the bridge: each link holds the one connection to its host,
//! reconnects with the network backoff, and its state reaches the store as `HostLinkChanged`. Everything else that
//! talks to a paired host borrows that connection: the session follower, terminal attaches and one-off calls. A host
//! that is forgotten has its link stopped, and its borrowers with it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use massorca_client::{
    Backoff, Client, ClientError, Connect, Hosts, LiveHost, LiveState, LiveWatch,
};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::service::GitStatus as ServiceGitStatus;
use tokio::sync::{mpsc, watch};

use super::host_sessions;
use super::hosts::peer;
use super::refusal::Refusal;
use super::ssh_prompt::SshPromptCoordinator;
use super::update::{HostLink, StoreUpdate};

#[cfg(test)]
type Start = Arc<dyn Fn(&str) -> LiveHost + Send + Sync>;
type StartWithGate = Arc<dyn Fn(&str, Arc<AtomicBool>) -> LiveHost + Send + Sync>;

struct ManagedHost {
    live: LiveHost,
    suppressed_retry: Arc<AtomicBool>,
}

/// Dials a paired host over its SSH route with interactive askpass prompts unless suppressed after
/// an explicit decline/timeout on an earlier attempt (re-armed by `reconnect`).
struct InteractiveHostDial {
    hosts: Hosts,
    name: String,
    peer: PeerInfo,
    prompts: Option<SshPromptCoordinator>,
    suppressed_retry: Arc<AtomicBool>,
}

impl Connect for InteractiveHostDial {
    async fn connect(&mut self) -> Result<Client, ClientError> {
        let setup = if !self.suppressed_retry.load(Ordering::SeqCst) {
            match (self.hosts.route(&self.name), &self.prompts) {
                (Ok(Some(route)), Some(prompts)) => {
                    prompts
                        .prompt_setup_for_host(
                            self.name.clone(),
                            route.ssh_target,
                            Arc::clone(&self.suppressed_retry),
                        )
                        .await
                }
                _ => None,
            }
        } else {
            None
        };
        Client::connect_host_with_prompts(&self.hosts, &self.name, &self.peer, setup.as_ref()).await
    }
}

/// The live links of the paired hosts, by name. Clones share them.
#[derive(Clone)]
pub(super) struct LiveHosts {
    links: Arc<Mutex<BTreeMap<String, ManagedHost>>>,
    start: StartWithGate,
    updates: mpsc::UnboundedSender<StoreUpdate>,
}

impl LiveHosts {
    /// Links that connect to the hosts of `profile` as this desktop, with the network backoff.
    #[cfg(test)]
    pub(super) fn new(profile: &Profile, updates: mpsc::UnboundedSender<StoreUpdate>) -> Self {
        Self::with_prompts(profile, updates, None)
    }

    /// Links that connect to the hosts of `profile`, wiring interactive SSH askpass prompts on route dials.
    pub(super) fn with_prompts(
        profile: &Profile,
        updates: mpsc::UnboundedSender<StoreUpdate>,
        prompts: Option<SshPromptCoordinator>,
    ) -> Self {
        let hosts = Hosts::of(profile);
        let start: StartWithGate =
            Arc::new(move |name: &str, suppressed_retry: Arc<AtomicBool>| {
                LiveHost::start(
                    InteractiveHostDial {
                        hosts: hosts.clone(),
                        name: name.to_owned(),
                        peer: peer(),
                        prompts: prompts.clone(),
                        suppressed_retry,
                    },
                    Backoff::default(),
                )
            });
        Self::with_gated_start(start, updates)
    }

    #[cfg(test)]
    fn with_start(start: Start, updates: mpsc::UnboundedSender<StoreUpdate>) -> Self {
        let gated: StartWithGate = Arc::new(move |name, _gate| start(name));
        Self::with_gated_start(gated, updates)
    }

    fn with_gated_start(start: StartWithGate, updates: mpsc::UnboundedSender<StoreUpdate>) -> Self {
        Self {
            links: Arc::new(Mutex::new(BTreeMap::new())),
            start,
            updates,
        }
    }

    /// Starts a link for each listed host that has none, and stops the links of hosts no longer listed. A link that
    /// runs keeps its connection and state. Needs a Tokio runtime.
    pub(super) fn follow(&self, names: impl IntoIterator<Item = String>) {
        let names: Vec<String> = names.into_iter().collect();
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.retain(|name, _| names.contains(name));
        for name in names {
            if links.contains_key(&name) {
                continue;
            }
            let suppressed_retry = Arc::new(AtomicBool::new(false));
            let live = (self.start)(&name, Arc::clone(&suppressed_retry));
            tokio::spawn(forward(
                name.clone(),
                live.subscribe(),
                self.updates.clone(),
            ));
            tokio::spawn(host_sessions::follow(
                name.clone(),
                live.watch(),
                self.updates.clone(),
            ));
            tokio::spawn(follow_git(name.clone(), live.watch(), self.updates.clone()));
            links.insert(
                name,
                ManagedHost {
                    live,
                    suppressed_retry,
                },
            );
        }
    }

    /// Follows the listed hosts, then tries `name` again at once: it was just paired, re-added or upgraded, so a link
    /// that had ended may now get through. The link alone reports the host's state.
    pub(super) fn follow_again(&self, names: impl IntoIterator<Item = String>, name: &str) {
        self.follow(names);
        self.reconnect(name);
    }

    /// Tries host `name` again at once, re-arming interactive SSH prompts if an earlier prompt was declined.
    /// `false` when it has no link.
    pub(super) fn reconnect(&self, name: &str) -> bool {
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(managed) = links.get(name) else {
            return false;
        };
        managed.suppressed_retry.store(false, Ordering::SeqCst);
        managed.live.reconnect();
        true
    }

    /// A view of host `name`'s link for a borrower of its connection. `None` when the host has no link.
    pub(super) fn watch(&self, name: &str) -> Option<LiveWatch> {
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.get(name).map(|managed| managed.live.watch())
    }

    /// Host `name`'s connection once its link's attempt under way has settled, or why there is none. A host this
    /// computer is not paired with is `HostNotFound`, as a dial would say.
    pub(super) async fn client(&self, name: &str) -> Result<Client, Arc<ClientError>> {
        let Some(mut watch) = self.watch(name) else {
            return Err(Arc::new(ClientError::HostNotFound(name.to_owned())));
        };
        watch.client().await
    }

    /// Stops the link of host `name`, closing its connection.
    pub(super) fn stop(&self, name: &str) {
        let removed = self
            .links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
        drop(removed);
    }
}

/// Sends each state of one link to the store until the link stops. The first `Connecting` is left out: the store
/// already shows a host it has not heard from as checking, and a pairing just reported it connected.
async fn forward(
    name: String,
    mut states: watch::Receiver<LiveState>,
    updates: mpsc::UnboundedSender<StoreUpdate>,
) {
    let mut first = true;
    loop {
        let link = {
            let state = states.borrow_and_update();
            let skip = first && matches!(*state, LiveState::Connecting);
            (!skip).then(|| host_link(&state, Instant::now()))
        };
        first = false;
        if let Some(link) = link {
            let update = StoreUpdate::HostLinkChanged {
                name: name.clone(),
                link,
            };
            if updates.send(update).is_err() {
                return;
            }
        }
        if states.changed().await.is_err() {
            return;
        }
    }
}

/// What `follow_git` reads from a live host connection. `Client` asks the service; tests script answers.
trait GitProbe: Send + Sync {
    fn service_git(
        &self,
    ) -> impl std::future::Future<Output = Result<Option<ServiceGitStatus>, ClientError>> + Send;
}

impl GitProbe for Client {
    async fn service_git(&self) -> Result<Option<ServiceGitStatus>, ClientError> {
        self.service_info().await.map(|info| info.git)
    }
}

/// Reads `service.info` on each live connection of a paired host and sends its Git report to the store.
async fn follow_git(
    name: String,
    mut link: LiveWatch,
    updates: mpsc::UnboundedSender<StoreUpdate>,
) {
    loop {
        if let Some(client) = link.current() {
            let link_changed = report_git(&name, &client, &mut link, &updates).await;
            drop(client);
            match link_changed {
                Some(true) => continue,
                Some(false) => return,
                None => {
                    if !link.changed().await {
                        return;
                    }
                    continue;
                }
            }
        }
        if !link.changed().await {
            return;
        }
    }
}

/// Probes `probe` once while `link` holds this connection; stops immediately if `link` drops or changes.
async fn report_git<P: GitProbe>(
    name: &str,
    probe: &P,
    link: &mut LiveWatch,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
) -> Option<bool> {
    tokio::select! {
        answer = read_git(probe) => {
            if let Some(result) = answer
                && updates
                    .send(StoreUpdate::HostGit {
                        name: name.to_owned(),
                        result,
                    })
                    .is_err()
            {
                return Some(false);
            }
            None
        }
        running = link.changed() => Some(running),
    }
}

async fn read_git<P: GitProbe>(probe: &P) -> Option<Result<Option<ServiceGitStatus>, Refusal>> {
    match probe.service_git().await {
        Ok(git) => Some(Ok(git)),
        Err(error @ (ClientError::Remote(_) | ClientError::Protocol(_))) => {
            Some(Err(Refusal::from(&error)))
        }
        Err(_) => None,
    }
}

/// A link state in the store's words, at `now`.
pub(super) fn host_link(state: &LiveState, now: Instant) -> HostLink {
    match state {
        LiveState::Connecting => HostLink::Checking,
        LiveState::Connected { server, version } => HostLink::Connected {
            server: server.clone(),
            version: version.clone(),
        },
        LiveState::Unreachable {
            error,
            attempt,
            retry_in,
        } => HostLink::Reconnecting {
            reason: Refusal::from(&**error).sentence(),
            attempt: *attempt,
            retry_at: now + *retry_in,
        },
        LiveState::Ended { error } => HostLink::from_error(error),
    }
}

#[cfg(test)]
#[path = "live_hosts_tests.rs"]
mod tests;
