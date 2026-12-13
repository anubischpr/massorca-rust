//! Background bridge connecting MassOrca Desktop's embedded browser tabs to the local service
//! (`browser/1`), so coding agents can inspect and live-modify open pages via `massorca browser`.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use massorca_client::Client;
use massorca_profile::Profile;
use massorca_protocol::capabilities;
use massorca_protocol::methods::browser::{
    self, BrowserHostCommand, BrowserHostRegisterParams, BrowserHostRegisterResult,
    BrowserHostReplyParams, BrowserHostReplyResult, BrowserHostSubscribeParams, BrowserTabInfo,
};
use tokio::sync::{mpsc, watch};
use tokio::time::sleep;

use super::connect_options;

const RECONNECT_MIN: Duration = Duration::from_secs(1);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Reconstructs the active [`Profile`] from its `desktop/browser` storage directory
/// (`<home>/profiles/<name>/desktop/browser`).
pub fn profile_from_browser_dir(browser_dir: &Path) -> Option<Profile> {
    let desktop_dir = browser_dir.parent()?;
    if desktop_dir.file_name().and_then(|s| s.to_str()) != Some("desktop") {
        return None;
    }
    let profile_dir = desktop_dir.parent()?;
    let name = profile_dir.file_name()?.to_str()?.to_owned();
    let profiles_dir = profile_dir.parent()?;
    if profiles_dir.file_name().and_then(|s| s.to_str()) != Some("profiles") {
        return None;
    }
    let home = profiles_dir.parent()?.to_path_buf();
    Profile::resolve_with(Some(home), Some(name), |_| None).ok()
}

/// Non-blocking UI-thread handle to the embedded browser control bridge.
#[derive(Clone, Debug)]
pub struct BrowserBridgeHandle {
    tabs_tx: watch::Sender<Vec<BrowserTabInfo>>,
    replies_tx: mpsc::UnboundedSender<BrowserHostReplyParams>,
    _shutdown: Arc<watch::Sender<bool>>,
}

/// Test-only harness driving [`BrowserBridgeHandle`] without a live service socket.
#[cfg(test)]
pub(crate) struct BrowserBridgeScript {
    pub(crate) tabs_rx: watch::Receiver<Vec<BrowserTabInfo>>,
    pub(crate) commands_tx: mpsc::UnboundedSender<BrowserHostCommand>,
    pub(crate) replies_rx: mpsc::UnboundedReceiver<BrowserHostReplyParams>,
}

impl BrowserBridgeHandle {
    /// Starts the dedicated background bridge thread for `profile`.
    pub fn start(
        profile: Profile,
    ) -> io::Result<(Self, mpsc::UnboundedReceiver<BrowserHostCommand>)> {
        let (tabs_tx, tabs_rx) = watch::channel(Vec::new());
        let (replies_tx, replies_rx) = mpsc::unbounded_channel();
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        thread::Builder::new()
            .name("massorca-browser-bridge".to_owned())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(run_bridge(
                    profile,
                    tabs_rx,
                    replies_rx,
                    commands_tx,
                    shutdown_rx,
                ));
            })?;

        Ok((
            Self {
                tabs_tx,
                replies_tx,
                _shutdown: Arc::new(shutdown_tx),
            },
            commands_rx,
        ))
    }

    /// Creates an in-memory scripted bridge handle for deterministic GPUI tests.
    #[cfg(test)]
    pub(crate) fn scripted() -> (
        Self,
        mpsc::UnboundedReceiver<BrowserHostCommand>,
        BrowserBridgeScript,
    ) {
        let (tabs_tx, tabs_rx) = watch::channel(Vec::new());
        let (replies_tx, replies_rx) = mpsc::unbounded_channel();
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        (
            Self {
                tabs_tx,
                replies_tx,
                _shutdown: Arc::new(shutdown_tx),
            },
            commands_rx,
            BrowserBridgeScript {
                tabs_rx,
                commands_tx,
                replies_rx,
            },
        )
    }

    /// Publishes the latest open embedded browser tabs snapshot to the service.
    pub fn publish_tabs(&self, tabs: Vec<BrowserTabInfo>) {
        let _ = self.tabs_tx.send(tabs);
    }

    /// Sends the result of a live browser command back to the service.
    pub fn reply(&self, reply: BrowserHostReplyParams) {
        let _ = self.replies_tx.send(reply);
    }
}

async fn run_bridge(
    profile: Profile,
    mut tabs_rx: watch::Receiver<Vec<BrowserTabInfo>>,
    mut replies_rx: mpsc::UnboundedReceiver<BrowserHostReplyParams>,
    commands_tx: mpsc::UnboundedSender<BrowserHostCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let host_id = format!("desktop-{}", std::process::id());
    let mut backoff = RECONNECT_MIN;

    loop {
        if *shutdown_rx.borrow() || commands_tx.is_closed() {
            break;
        }
        let client = match Client::connect(&profile, connect_options(None)).await {
            Ok(client) => client,
            Err(_) => {
                tokio::select! {
                    () = sleep(backoff) => {}
                    _ = shutdown_rx.changed() => break,
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            }
        };
        if !client.has_capability(capabilities::BROWSER) {
            client.close();
            tokio::select! {
                () = sleep(RECONNECT_MAX) => {}
                _ = shutdown_rx.changed() => break,
            }
            continue;
        }
        backoff = RECONNECT_MIN;
        if let Err(err) = drive_connection(
            &client,
            &host_id,
            &mut tabs_rx,
            &mut replies_rx,
            &commands_tx,
            &mut shutdown_rx,
        )
        .await
        {
            tracing::debug!(error = %err, "browser control bridge connection ended");
        }
        client.close();
        if *shutdown_rx.borrow() || commands_tx.is_closed() {
            break;
        }
        tokio::select! {
            () = sleep(RECONNECT_MIN) => {}
            _ = shutdown_rx.changed() => break,
        }
    }
}

async fn drive_connection(
    client: &Client,
    host_id: &str,
    tabs_rx: &mut watch::Receiver<Vec<BrowserTabInfo>>,
    replies_rx: &mut mpsc::UnboundedReceiver<BrowserHostReplyParams>,
    commands_tx: &mpsc::UnboundedSender<BrowserHostCommand>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut sub = client
        .subscribe(
            browser::HOST_SUBSCRIBE,
            &BrowserHostSubscribeParams {
                host_id: host_id.to_owned(),
            },
        )
        .await
        .map_err(|err| err.to_string())?;

    let initial_tabs = tabs_rx.borrow_and_update().clone();
    let _: BrowserHostRegisterResult = client
        .call(
            browser::HOST_REGISTER,
            &BrowserHostRegisterParams {
                host_id: host_id.to_owned(),
                tabs: initial_tabs,
            },
        )
        .await
        .map_err(|err| err.to_string())?;

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => return Ok(()),
            changed = tabs_rx.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let tabs = tabs_rx.borrow_and_update().clone();
                let _: BrowserHostRegisterResult = client
                    .call(
                        browser::HOST_REGISTER,
                        &BrowserHostRegisterParams {
                            host_id: host_id.to_owned(),
                            tabs,
                        },
                    )
                    .await
                    .map_err(|err| err.to_string())?;
            }
            reply = replies_rx.recv() => {
                let Some(reply) = reply else {
                    return Ok(());
                };
                let _: BrowserHostReplyResult = client
                    .call(browser::HOST_REPLY, &reply)
                    .await
                    .map_err(|err| err.to_string())?;
            }
            item = sub.next() => {
                match item {
                    Some(Ok(value)) => {
                        match serde_json::from_value::<BrowserHostCommand>(value) {
                            Ok(cmd) => {
                                if commands_tx.send(cmd).is_err() {
                                    return Ok(());
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "ignored malformed browser host command");
                            }
                        }
                    }
                    Some(Err(err)) => return Err(format!("{}: {}", err.code, err.message)),
                    None => return Ok(()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_from_browser_dir_roundtrips_profile_root_and_name() {
        let temp = tempfile::tempdir().expect("tempdir");
        let profile = Profile::resolve_with(
            Some(temp.path().to_path_buf()),
            Some("work".to_owned()),
            |_| None,
        )
        .expect("profile resolves");
        let browser_dir = profile.desktop_browser_dir();
        let recovered = profile_from_browser_dir(&browser_dir).expect("recovers profile");
        assert_eq!(recovered.name(), "work");
        assert_eq!(recovered.dir(), profile.dir());

        assert!(profile_from_browser_dir(temp.path()).is_none());
    }
}
