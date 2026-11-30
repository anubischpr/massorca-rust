//! The server side of the handshake (ADR 0002): `hello` in, `welcome` out. Every refusal goes through `refuse`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use massorca_core_agents::RunIdentity;
use massorca_core_store::new_id;
use massorca_protocol::methods::agents::RunAuth;
use massorca_protocol::{
    Auth, ErrorBody, Frame, MIN_PROTOCOL_VERSION, Message, PROTOCOL_VERSION, ProtocolRange, codes,
    negotiate,
};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::connection::Origin;
use crate::context::AppState;
use crate::network::{self, LiveGuard};
use crate::permission::{Principal, RunScope};

/// How long a client may take to send its first frame.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// The protocol range this build speaks, named in every refusal.
const SUPPORTED: ProtocolRange = ProtocolRange {
    min: MIN_PROTOCOL_VERSION,
    max: PROTOCOL_VERSION,
};

/// What a connection agreed in its handshake.
pub(crate) struct Negotiated {
    pub(crate) connection_id: String,
    /// The capabilities the service offered in `welcome`; a method of any other capability is refused.
    pub(crate) capabilities: HashSet<String>,
    /// The capabilities the client listed in `hello`. Recorded for handlers; no behaviour depends on them yet.
    pub(crate) client_capabilities: HashSet<String>,
    /// Who the connection acts as. A local connection acts as the owner of the profile.
    pub(crate) principal: Principal,
    /// A device connection's place in the live list, registered before `welcome` so a revocation cannot miss it.
    pub(crate) live: Option<LiveGuard>,
}

/// Answers the first frame. `None` closes the connection; a refusal, when one is due, is already queued.
pub(crate) async fn accept(
    inbound: &mut mpsc::Receiver<Frame>,
    outbound: &mpsc::Sender<Frame>,
    state: &AppState,
    max_frame_len: u32,
    origin: &Origin,
) -> Option<Negotiated> {
    let first = first_frame(inbound, outbound).await?;
    let Frame::Message(Message::Hello {
        protocol,
        capabilities: offered,
        auth,
        ..
    }) = first
    else {
        refuse(
            outbound,
            ErrorBody::new(codes::PROTOCOL_HANDSHAKE, "the first message must be hello"),
        )
        .await;
        return None;
    };
    let version = match negotiate(protocol, SUPPORTED) {
        Ok(version) => version,
        Err(error) => {
            refuse(outbound, error).await;
            return None;
        }
    };

    let (principal, live) = match origin {
        Origin::Local => {
            let agents = state.agents.clone();
            let auth = auth.clone();
            let decided = tokio::task::spawn_blocking(move || {
                local_principal(auth.as_ref(), |session, token| {
                    agents.run_identity(session, token).map_err(ErrorBody::from)
                })
            })
            .await
            .unwrap_or_else(|_| {
                Err(ErrorBody::new(
                    codes::INTERNAL,
                    "checking the run token failed",
                ))
            });
            match decided {
                Ok(principal) => (principal, None),
                Err(error) => {
                    tracing::info!(code = %error.code, "a local connection was refused");
                    refuse(outbound, error).await;
                    return None;
                }
            }
        }
        Origin::Network { client_pin, peer } => {
            match network::authenticate(state, *client_pin, *peer, auth.as_ref()).await {
                Ok(network::Authenticated { principal, live }) => (principal, Some(live)),
                Err(error) => {
                    tracing::info!(%peer, code = %error.code, "a network connection was refused");
                    refuse(outbound, error).await;
                    return None;
                }
            }
        }
    };

    let capabilities = state.registries.capabilities.names();
    let connection_id = new_id();
    let welcome = Message::Welcome {
        protocol: version,
        server: state.server.clone(),
        capabilities: capabilities.clone(),
        connection_id: connection_id.clone(),
        max_frame_len: Some(max_frame_len),
    };
    outbound.send(Frame::Message(welcome)).await.ok()?;
    Some(Negotiated {
        connection_id,
        capabilities: capabilities.into_iter().collect(),
        client_capabilities: offered.into_iter().collect(),
        principal,
        live,
    })
}

/// Who a local connection acts as (decision 0191): the owner, or the agent run whose session and token its `hello.auth`
/// carries. `identify` checks the token; a token that matches no live run of the session is refused, never downgraded to
/// the owner. A connection without a run's auth (an older client, the desktop, the owner's CLI) is the owner, as before.
fn local_principal(
    auth: Option<&Auth>,
    identify: impl FnOnce(&str, &str) -> Result<Option<RunIdentity>, ErrorBody>,
) -> Result<Principal, ErrorBody> {
    let Some(run) = RunAuth::from_auth(auth) else {
        return Ok(Principal::Owner);
    };
    match identify(&run.session, &run.token)? {
        Some(identity) => Ok(Principal::Run(RunScope {
            session: Arc::from(identity.session),
            workspace: Arc::from(identity.workspace),
            project: Arc::from(identity.project),
        })),
        None => Err(ErrorBody::new(
            codes::AUTH_RUN_TOKEN_INVALID,
            format!(
                "agent session {} has no live run with this token: the run has ended (or the token is not its own). \
                 Run the command from the owner's own terminal, where MASSORCA_AGENT_SESSION and MASSORCA_AGENT_TOKEN \
                 are not set",
                run.session
            ),
        )),
    }
}

/// The one place a handshake refusal is written: a `rejected` message names the range this service speaks.
/// The peer's first frame. A peer silent for `HELLO_TIMEOUT` is refused; `None` closes the connection.
async fn first_frame(
    inbound: &mut mpsc::Receiver<Frame>,
    outbound: &mpsc::Sender<Frame>,
) -> Option<Frame> {
    match timeout(HELLO_TIMEOUT, inbound.recv()).await {
        Ok(first) => first,
        Err(_elapsed) => {
            refuse(
                outbound,
                ErrorBody::new(codes::PROTOCOL_HANDSHAKE, "no hello within 10 seconds"),
            )
            .await;
            None
        }
    }
}

async fn refuse(outbound: &mpsc::Sender<Frame>, error: ErrorBody) {
    let _ = outbound
        .send(Frame::Message(Message::Rejected {
            error,
            supported: SUPPORTED,
        }))
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Instant, sleep};

    fn identity() -> RunIdentity {
        RunIdentity {
            session: "run-1".to_owned(),
            workspace: "ws-1".to_owned(),
            project: "proj-1".to_owned(),
        }
    }

    #[test]
    fn a_connection_without_a_run_auth_acts_as_the_owner() {
        let never = |_: &str, _: &str| -> Result<Option<RunIdentity>, ErrorBody> {
            panic!("no token is checked without a run's auth")
        };
        assert_eq!(local_principal(None, never), Ok(Principal::Owner));
        let device = Auth::from(serde_json::json!({ "method": "device" }));
        assert_eq!(local_principal(Some(&device), never), Ok(Principal::Owner));
    }

    #[test]
    fn a_live_run_token_makes_the_connection_that_run() {
        let auth = RunAuth::new("run-1", "token-1").to_auth();
        let principal = local_principal(Some(&auth), |session, token| {
            assert_eq!((session, token), ("run-1", "token-1"));
            Ok(Some(identity()))
        })
        .expect("a live run's token is accepted");
        assert_eq!(principal, crate::permission::tests::run_principal());
    }

    #[test]
    fn a_token_that_matches_no_live_run_is_refused_not_downgraded() {
        let auth = RunAuth::new("run-1", "stale").to_auth();
        let refused = local_principal(Some(&auth), |_, _| Ok(None)).unwrap_err();
        assert_eq!(refused.code, codes::AUTH_RUN_TOKEN_INVALID);
        assert!(refused.message.contains("run-1"), "{}", refused.message);
        assert!(
            !refused.message.contains("stale"),
            "the token is never echoed"
        );
    }

    #[test]
    fn an_ended_run_is_told_to_use_the_owners_own_terminal() {
        let auth = RunAuth::new("run-1", "token-of-an-ended-run").to_auth();
        let refused = local_principal(Some(&auth), |_, _| Ok(None)).unwrap_err();
        assert!(
            refused.message.contains("the run has ended"),
            "{}",
            refused.message
        );
        assert!(
            refused.message.contains("owner's own terminal"),
            "the refusal says what to do instead: {}",
            refused.message
        );
        assert!(
            !refused.message.to_lowercase().contains("invalid token"),
            "{}",
            refused.message
        );
    }

    fn rejection_code(frame: Option<Frame>) -> Option<String> {
        match frame {
            Some(Frame::Message(Message::Rejected { error, .. })) => Some(error.code),
            _ => None,
        }
    }

    // The clock is paused, so the window is measured exactly however loaded the machine is.
    #[tokio::test(start_paused = true)]
    async fn a_silent_peer_is_refused_when_the_hello_window_ends() {
        let (_peer, mut inbound) = mpsc::channel(1);
        let (outbound, mut sent) = mpsc::channel(1);
        let started = Instant::now();

        assert!(first_frame(&mut inbound, &outbound).await.is_none());
        assert_eq!(started.elapsed(), HELLO_TIMEOUT);
        assert_eq!(
            rejection_code(sent.try_recv().ok()).as_deref(),
            Some(codes::PROTOCOL_HANDSHAKE)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_first_frame_just_inside_the_window_is_read() {
        let (peer, mut inbound) = mpsc::channel(1);
        let (outbound, mut sent) = mpsc::channel(1);
        tokio::spawn(async move {
            sleep(HELLO_TIMEOUT - Duration::from_millis(1)).await;
            let _ = peer
                .send(Frame::Message(Message::Cancel { stream: 1 }))
                .await;
        });

        let first = first_frame(&mut inbound, &outbound).await;
        assert!(
            matches!(first, Some(Frame::Message(Message::Cancel { stream: 1 }))),
            "{first:?}"
        );
        assert!(sent.try_recv().is_err(), "nothing is refused");
    }
}
