//! Who a network connection is (decision 0041): a paired device found by its certificate, or a new device pairing with
//! an offer's secret. Every refusal is a `rejected` handshake.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use massorca_core_store::{DeviceRow, StoreError, new_id, now_ms};
use massorca_net::Pin;
use massorca_protocol::pairing::AuthRequest;
use massorca_protocol::{Auth, ErrorBody, codes};

use crate::context::AppState;
use crate::network::live::{LiveGuard, revoked_error};
use crate::network::pairing::HeldOffer;
use crate::permission::{Principal, Scopes};
use crate::store_blocking;

const MAX_DEVICE_NAME: usize = 64;

/// Who a network connection is, and its place in the live list so revoking the device closes it.
pub(crate) struct Authenticated {
    pub(crate) principal: Principal,
    pub(crate) live: LiveGuard,
}

/// Decides the principal of a network connection from its client certificate and `hello.auth`.
pub(crate) async fn authenticate(
    state: &AppState,
    client_pin: Pin,
    peer: SocketAddr,
    auth: Option<&Auth>,
) -> Result<Authenticated, ErrorBody> {
    let (id, scopes) = match AuthRequest::from_auth(auth) {
        Some(AuthRequest::Device {}) => known_device(state, client_pin).await?,
        Some(AuthRequest::Pair { secret, name }) => {
            let name = device_name(&name)?;
            let reservation =
                state
                    .network
                    .pairing
                    .redeem(secret.expose(), peer.ip(), Instant::now())?;
            let scopes = reservation.scopes();
            let id = pair(state, client_pin, name, scopes, reservation.hold()).await?;
            (id, scopes)
        }
        Some(AuthRequest::Unknown) | None => {
            return Err(ErrorBody::new(
                codes::AUTH_REQUIRED,
                "a network connection must authenticate as a paired device or pair with an offer",
            ));
        }
    };
    #[cfg(test)]
    hold_before_admission(state).await;
    let live = state
        .network
        .live
        .admit(&id, || still_revoked(state, id.clone()))
        .await?;
    Ok(Authenticated {
        principal: Principal::Device {
            id: Arc::from(id),
            scopes,
        },
        live,
    })
}

/// Whether the device's row now says revoked (or is gone), read after the connection registered.
async fn still_revoked(state: &AppState, id: String) -> Result<bool, ErrorBody> {
    let row = store_blocking::run(state, move |store| store.get_device(&id)).await?;
    Ok(row.is_none_or(|row| row.revoked_at.is_some()))
}

/// Test-only: lets a test revoke between the device row read and the registration.
#[cfg(test)]
async fn hold_before_admission(state: &AppState) {
    if let Some(hold) = &state.network.admission_hold {
        hold.reached.notify_one();
        hold.release.notified().await;
    }
}

async fn known_device(state: &AppState, client_pin: Pin) -> Result<(String, Scopes), ErrorBody> {
    let key_pin = client_pin.to_string();
    let row =
        store_blocking::run(state, move |store| store.find_device_by_key_pin(&key_pin)).await?;
    let Some(row) = row else {
        return Err(ErrorBody::new(
            codes::AUTH_UNKNOWN_DEVICE,
            "this device is not paired with the server; pair it again",
        ));
    };
    if row.revoked_at.is_some() {
        return Err(revoked_error());
    }
    let id = row.id.clone();
    // A failed last-seen write must not lock the device out.
    if let Err(error) =
        store_blocking::run(state, move |store| store.touch_device(&id, now_ms())).await
    {
        tracing::warn!(error = %error.message, "recording a device's last connection failed");
    }
    Ok((row.id, Scopes::from_names(&row.scopes)))
}

/// Stores a newly paired device and returns its id.
async fn pair(
    state: &AppState,
    client_pin: Pin,
    name: String,
    scopes: Scopes,
    offer: HeldOffer,
) -> Result<String, ErrorBody> {
    let now = now_ms();
    let row = DeviceRow {
        id: new_id(),
        name,
        key_pin: client_pin.to_string(),
        scopes: scopes.names(),
        paired_at: now,
        last_seen_at: Some(now),
        revoked_at: None,
    };
    let id = row.id.clone();
    let pairing = Arc::clone(&state.network.pairing);
    // The offer is settled inside the store task, which runs to the end even if this connection is dropped: spent
    // with the stored device, or restored when nothing was stored.
    let inserted = store_blocking::run(state, move |store| {
        let result = store.insert_device(&row);
        if result.is_err() {
            pairing.restore(offer);
        }
        match result {
            Ok(()) => Ok(Ok(())),
            Err(StoreError::Conflict { .. }) => Ok(Err(())),
            Err(error) => Err(error),
        }
    })
    .await?;
    if inserted.is_err() {
        return Err(ErrorBody::new(
            codes::PAIRING_INVALID,
            "this device key is already paired; pair with a new key",
        ));
    }
    tracing::info!(device = %id, "a device paired");
    Ok(id)
}

/// A device name the server lists: 1 to 64 characters, no control characters, trimmed.
fn device_name(name: &str) -> Result<String, ErrorBody> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_DEVICE_NAME
        || name.chars().any(char::is_control)
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("a device name is 1 to {MAX_DEVICE_NAME} printable characters"),
        ));
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use massorca_core_agents::{Agents, AgentsConfig};
    use massorca_core_git::Git;
    use massorca_core_store::Store;
    use massorca_core_terminal::shell::EnvSnapshot;
    use massorca_core_terminal::{ManagerConfig, TerminalManager};
    use massorca_core_workspace::Workspaces;
    use massorca_profile::Profile;
    use massorca_protocol::PeerInfo;
    use tokio::sync::broadcast;
    use tokio::time::timeout;

    use super::*;
    use crate::activity::Activity;
    use crate::context::Registries;
    use crate::event_bus::EventBus;
    use crate::network::NetworkState;
    use crate::network::state::AdmissionHold;
    use crate::shutdown;

    /// Built as `Service::start_with_network` builds its state, which that service keeps private.
    fn service_state(home: &Path) -> AppState {
        let profile =
            Profile::resolve_with(Some(home.to_path_buf()), Some("test".to_owned()), |_| None)
                .expect("the profile resolves");
        let store = Store::open_in_memory().expect("an in-memory store");
        let workspaces = Arc::new(Workspaces::new(
            store.clone(),
            Git::with_binary("git"),
            home.to_path_buf(),
        ));
        let terminals = TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "0.0.0-test".to_owned(),
        ));
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: terminals.clone(),
            workspaces: Arc::clone(&workspaces),
            profile_dir: profile.dir().to_path_buf(),
            massorca_bin: std::env::current_exe().expect("the test binary's path"),
        });
        let (shutdown, _signal) = shutdown::channel();
        AppState {
            profile,
            store,
            events: EventBus::new(),
            shutdown,
            registries: Registries::default(),
            workspaces,
            terminals,
            agents,
            agent_changes: broadcast::channel(1).0,
            server: PeerInfo {
                name: "massorca-test".to_owned(),
                version: "0.0.0-test".to_owned(),
            },
            network: NetworkState::new(None, &[]),
            started_at_ms: now_ms(),
            activity: Activity::default(),
        }
    }

    /// A revoke between a device's row read and its registration refuses the device and stays unregistered.
    #[tokio::test]
    async fn a_revoke_between_the_row_read_and_registration_refuses_the_device() {
        let home = tempfile::tempdir().expect("a temporary home");
        let mut state = service_state(home.path());
        let hold = Arc::new(AdmissionHold::default());
        state.network.admission_hold = Some(Arc::clone(&hold));
        let client_pin: Pin = format!("sha256:{}", "A".repeat(43))
            .parse()
            .expect("a pin of 32 bytes");
        let id = "device-1".to_owned();
        state
            .store
            .insert_device(&DeviceRow {
                id: id.clone(),
                name: "laptop".to_owned(),
                key_pin: client_pin.to_string(),
                scopes: Scopes::STANDARD.names(),
                paired_at: now_ms(),
                last_seen_at: None,
                revoked_at: None,
            })
            .expect("the device is paired");
        let auth = AuthRequest::Device {}.to_auth();
        let peer = SocketAddr::from(([127, 0, 0, 1], 9));
        let revoking = async {
            hold.reached.notified().await;
            // The steps of `device.revoke`, so the race is the one a real revoke makes.
            let revoked = id.clone();
            store_blocking::run(&state, move |store| store.revoke_device(&revoked, now_ms()))
                .await
                .expect("the device is revoked");
            assert_eq!(
                state.network.live.revoke(&id),
                0,
                "no connection of the device is open yet"
            );
            hold.release.notify_one();
        };
        let (admitted, ()) = timeout(Duration::from_secs(10), async {
            tokio::join!(
                authenticate(&state, client_pin, peer, Some(&auth)),
                revoking
            )
        })
        .await
        .expect("authentication and the revoke both finish");
        let Err(error) = admitted else {
            panic!("a device revoked before its connection registered was admitted");
        };
        assert_eq!(error.code, codes::AUTH_DEVICE_REVOKED);
        assert_eq!(
            state.network.live.revoke(&id),
            0,
            "a refused connection stays unregistered"
        );
    }
}
