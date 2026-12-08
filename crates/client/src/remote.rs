//! Connecting to a host over the network (decisions 0040, 0041, 0046): TLS with the pinned server key and this device's
//! certificate, the WebSocket upgrade, then the same handshake and client as the local socket.

use std::str::FromStr;
use std::time::Duration;

#[cfg(feature = "local")]
use massorca_core_remote::ssh_prompt::PromptSetup;
use massorca_net::{ClientWsOver, Keepalive, NetError, Pin, TlsIdentity};

/// How a paired host's SSH route is dialed (decision 0139).
#[cfg(feature = "local")]
#[derive(Clone, Debug, Default)]
pub struct RouteDialOptions<'a> {
    pub prompts: Option<&'a PromptSetup>,
    /// Stand-in ssh binary for tests; `None` resolves the system ssh as normal.
    #[doc(hidden)]
    pub ssh_program: Option<&'a std::path::Path>,
}
use massorca_protocol::methods::devices::Secret;
use massorca_protocol::pairing::{AuthRequest, Offer};
use massorca_protocol::{MAX_FRAME_LEN_NETWORK, PeerInfo};

use crate::client::Client;
use crate::error::ClientError;
use crate::handshake;
use crate::host_storage::{HostRecord, HostStorage, SshRoute};
use crate::identity_mismatch::{IdentityMismatch, TrustedFrom};
use crate::transport::FrameIo;

/// How long one address may take to accept a TCP connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

impl Client {
    /// Connects to a paired host as this device.
    pub async fn connect_host(
        hosts: &(impl HostStorage + ?Sized),
        name: &str,
        client: &PeerInfo,
    ) -> Result<Self, ClientError> {
        connect_host_inner(
            hosts,
            name,
            client,
            #[cfg(feature = "local")]
            RouteDialOptions::default(),
        )
        .await
    }

    /// Connects to a paired host as this device, answering any SSH route prompts through `prompts` (decision 0139).
    #[cfg(feature = "local")]
    pub async fn connect_host_with_prompts(
        hosts: &(impl HostStorage + ?Sized),
        name: &str,
        client: &PeerInfo,
        prompts: Option<&PromptSetup>,
    ) -> Result<Self, ClientError> {
        Self::connect_host_with(
            hosts,
            name,
            client,
            RouteDialOptions {
                prompts,
                ssh_program: None,
            },
        )
        .await
    }

    /// Connects to a paired host as this device with explicit route dial `options`.
    #[cfg(feature = "local")]
    #[doc(hidden)]
    pub async fn connect_host_with(
        hosts: &(impl HostStorage + ?Sized),
        name: &str,
        client: &PeerInfo,
        options: RouteDialOptions<'_>,
    ) -> Result<Self, ClientError> {
        connect_host_inner(hosts, name, client, options).await
    }

    /// Pairs this client with the server of `offer` and stores it as host `name` (decision 0041). The offer is used once.
    pub async fn pair(
        hosts: &(impl HostStorage + ?Sized),
        offer: &Offer,
        name: &str,
        device_name: &str,
        client: &PeerInfo,
    ) -> Result<(Self, HostRecord), ClientError> {
        Self::pair_through(hosts, offer, name, device_name, client, None).await
    }

    /// `pair`, dialing the server through `route` when one is given (decision 0133). The route is not stored here.
    pub async fn pair_through(
        hosts: &(impl HostStorage + ?Sized),
        offer: &Offer,
        name: &str,
        device_name: &str,
        client: &PeerInfo,
        route: Option<&SshRoute>,
    ) -> Result<(Self, HostRecord), ClientError> {
        pair_through_inner(
            hosts,
            offer,
            name,
            device_name,
            client,
            route,
            #[cfg(feature = "local")]
            RouteDialOptions::default(),
        )
        .await
    }

    /// `pair_through`, answering any SSH route prompts through `prompts` (decision 0139).
    #[cfg(feature = "local")]
    pub async fn pair_through_with_prompts(
        hosts: &(impl HostStorage + ?Sized),
        offer: &Offer,
        name: &str,
        device_name: &str,
        client: &PeerInfo,
        route: Option<&SshRoute>,
        prompts: Option<&PromptSetup>,
    ) -> Result<(Self, HostRecord), ClientError> {
        Self::pair_through_with(
            hosts,
            offer,
            name,
            device_name,
            client,
            route,
            RouteDialOptions {
                prompts,
                ssh_program: None,
            },
        )
        .await
    }

    /// `pair_through` with explicit route dial `options`.
    #[cfg(feature = "local")]
    #[doc(hidden)]
    pub async fn pair_through_with(
        hosts: &(impl HostStorage + ?Sized),
        offer: &Offer,
        name: &str,
        device_name: &str,
        client: &PeerInfo,
        route: Option<&SshRoute>,
        options: RouteDialOptions<'_>,
    ) -> Result<(Self, HostRecord), ClientError> {
        pair_through_inner(hosts, offer, name, device_name, client, route, options).await
    }
}

async fn connect_host_inner(
    hosts: &(impl HostStorage + ?Sized),
    name: &str,
    client: &PeerInfo,
    #[cfg(feature = "local")] options: RouteDialOptions<'_>,
) -> Result<Client, ClientError> {
    let record = hosts.get(name)?;
    let identity = hosts.identity(name)?;
    let pin = parse_pin(&record.pin)?;
    let route = hosts.route(name)?;
    let dial = match &route {
        Some(route) => Dial::Ssh {
            route,
            addresses: &record.addresses,
            #[cfg(feature = "local")]
            options,
        },
        None => Dial::Direct(&record.addresses),
    };
    open(
        dial,
        pin,
        &identity,
        client,
        AuthRequest::Device {},
        (name, TrustedFrom::Pairing),
    )
    .await
}

async fn pair_through_inner(
    hosts: &(impl HostStorage + ?Sized),
    offer: &Offer,
    name: &str,
    device_name: &str,
    client: &PeerInfo,
    route: Option<&SshRoute>,
    #[cfg(feature = "local")] options: RouteDialOptions<'_>,
) -> Result<(Client, HostRecord), ClientError> {
    crate::host_storage::validate_host_name(name)?;
    if hosts.exists(name) {
        return Err(ClientError::HostExists(name.to_owned()));
    }
    // Before the offer is used: it works once, and a refused profile could not keep the pairing.
    hosts.ensure_writable()?;
    let pin = parse_pin(&offer.pin)?;
    let identity = TlsIdentity::generate(device_name)
        .map_err(|error| ClientError::Protocol(format!("cannot create a device key: {error}")))?;
    let auth = AuthRequest::Pair {
        secret: Secret::new(offer.secret.expose()),
        name: device_name.to_owned(),
    };
    let dial = match route {
        Some(route) => Dial::Ssh {
            route,
            addresses: &offer.addresses,
            #[cfg(feature = "local")]
            options,
        },
        None => Dial::Direct(&offer.addresses),
    };
    let connected = open(
        dial,
        pin,
        &identity,
        client,
        auth,
        (name, TrustedFrom::Offer),
    )
    .await?;
    let me = connected.device_whoami().await?;
    let device = me.device.ok_or_else(|| {
        ClientError::Protocol("the server did not report the paired device".to_owned())
    })?;
    let record = HostRecord {
        name: name.to_owned(),
        server: offer.server.clone(),
        addresses: offer.addresses.clone(),
        pin: offer.pin.clone(),
        device_id: device.id,
        device_name: device.name,
        scopes: device.scopes,
        paired_at_ms: device.paired_at_ms,
    };
    hosts.add(&record, &identity)?;
    Ok((connected, record))
}

/// How a connection reaches the server: its addresses in order, or through an SSH route (decision 0133).
enum Dial<'a> {
    Direct(&'a [String]),
    Ssh {
        route: &'a SshRoute,
        addresses: &'a [String],
        #[cfg(feature = "local")]
        options: RouteDialOptions<'a>,
    },
}

async fn open(
    dial: Dial<'_>,
    pin: Pin,
    identity: &TlsIdentity,
    client: &PeerInfo,
    auth: AuthRequest,
    (host, trusted_from): (&str, TrustedFrom),
) -> Result<Client, ClientError> {
    let mut io = match dial {
        Dial::Direct(addresses) => {
            let (ws, _address) = massorca_net::connect(addresses, pin, identity, CONNECT_TIMEOUT)
                .await
                .map_err(|error| network_error(error, host, trusted_from, pin))?;
            frame_io(ws)
        }
        #[cfg(feature = "local")]
        Dial::Ssh {
            route,
            addresses,
            options,
        } => {
            use crate::ssh_dial::{DialFailure, dial};
            match dial(route, addresses, pin, identity, &options).await {
                Ok(ws) => frame_io(ws),
                Err(DialFailure::Mismatch(error)) => {
                    return Err(network_error(error, host, trusted_from, pin));
                }
                Err(DialFailure::Unreachable(sentence)) => {
                    return Err(ClientError::HostUnreachable(sentence));
                }
            }
        }
        // A store without the local feature never runs ssh.
        #[cfg(not(feature = "local"))]
        Dial::Ssh {
            route, addresses, ..
        } => {
            return Err(ClientError::HostUnreachable(format!(
                "through the SSH route `{}`: this device cannot run ssh to reach {}",
                route.describe(),
                addresses.join(", ")
            )));
        }
    };
    match handshake::exchange(&mut io, client, Some(auth.to_auth())).await {
        Ok(welcome) => Ok(Client::open(io, welcome)),
        Err(error) => {
            io.abort();
            Err(error)
        }
    }
}

fn frame_io<S>(ws: ClientWsOver<S>) -> FrameIo
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    FrameIo::spawn_with(MAX_FRAME_LEN_NETWORK, |queues| {
        massorca_net::spawn_frame_tasks(
            ws,
            MAX_FRAME_LEN_NETWORK,
            Keepalive::default(),
            queues.inbound,
            queues.outbound,
        )
    })
}

fn parse_pin(text: &str) -> Result<Pin, ClientError> {
    Pin::from_str(text).map_err(|error| ClientError::Protocol(format!("bad server pin: {error}")))
}

fn network_error(error: NetError, host: &str, trusted_from: TrustedFrom, pin: Pin) -> ClientError {
    match error {
        NetError::ServerPinMismatch { actual } => {
            ClientError::ServerIdentityMismatch(Box::new(IdentityMismatch {
                host: host.to_owned(),
                trusted_from,
                expected: pin.to_string(),
                actual: actual.map(|pin| pin.to_string()),
            }))
        }
        other => ClientError::HostUnreachable(other.to_string()),
    }
}
