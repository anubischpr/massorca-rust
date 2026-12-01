//! Agent run identity over the local pipe (decision 0191, capability `agent-run-identity/1`): a `hello.auth` that names a
//! run whose token matches no live run is refused at the handshake, never downgraded to the owner; a connection without
//! one is the owner, as before.

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::agents::RunAuth;
use massorca_protocol::{capabilities, codes};

use super::common::{client_options, connect, profile, start, stop, temp_home};

#[tokio::test]
async fn an_ended_run_token_is_refused_at_the_handshake_with_what_to_do() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let mut options = client_options();
    options.auth = Some(RunAuth::new("ended-session", "ended-token").to_auth());

    let refused = Client::connect(&profile(home.path(), "default"), options).await;
    match refused {
        Err(ClientError::Handshake { error, .. }) => {
            assert_eq!(error.code, codes::AUTH_RUN_TOKEN_INVALID);
            assert!(
                error.message.contains("the run has ended"),
                "{}",
                error.message
            );
            assert!(
                error.message.contains("owner's own terminal"),
                "{}",
                error.message
            );
            assert!(
                !error.message.contains("ended-token"),
                "the token is never echoed"
            );
        }
        Err(other) => panic!("expected a handshake refusal, got {other:?}"),
        Ok(_) => panic!("an ended run's token must not connect"),
    }
    stop(running).await;
}

#[tokio::test]
async fn a_connection_without_a_run_auth_is_the_owner_and_is_offered_run_identity() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::AGENT_RUN_IDENTITY));
    stop(running).await;
}
