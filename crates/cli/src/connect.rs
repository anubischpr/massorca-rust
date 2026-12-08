//! Connecting to the service a command addresses: a paired host over the network, or the local service of a profile.
//!
//! Inside an agent run, a local connection carries the run's session and token in `hello.auth` (decision 0191), so the
//! service scopes what the run creates to its own project. The identity goes only to the service that started the run,
//! by the rule CLI-12 applies to `MASSORCA_TERMINAL_ID`: the local service of the home and profile the run's terminal
//! exported, never a `--host`.

use std::path::PathBuf;

use massorca_client::{Autostart, Client, ClientError, ConnectOptions, Hosts};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::RunAuth;
use massorca_protocol::{Auth, PeerInfo};

use crate::agent_hook::{ENV_SESSION, ENV_TOKEN};
use crate::error::{CliError, exit};
use crate::host::ssh_terminal_prompt::route_prompts_for_terminal;
use crate::orchestration::terminal_for;
use crate::target::Target;

/// Who this command says it is in the handshake.
pub fn peer() -> PeerInfo {
    PeerInfo {
        name: "massorca".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

/// Connects to the service `target` names. A host is reached over the network and never started.
pub async fn connect(target: &Target, autostart: bool) -> Result<Client, CliError> {
    match &target.host {
        Some(name) => {
            let hosts = Hosts::of(&target.profile);
            let prompts = route_prompts_for_terminal(&hosts, name).await;
            Ok(Client::connect_host_with_prompts(&hosts, name, &peer(), prompts.as_ref()).await?)
        }
        None => connect_local(&target.profile, autostart).await,
    }
}

/// Connects again to the service `target` names, for a stream that lost it. A local service is never started: it may
/// have been stopped on purpose.
pub async fn reconnect(target: &Target) -> Result<Client, ClientError> {
    match &target.host {
        Some(name) => Client::connect_host(&Hosts::of(&target.profile), name, &peer()).await,
        None => Client::connect(&target.profile, local_options(&target.profile)).await,
    }
}

/// Connects to the local service of `profile`, starting it first when nothing listens and `autostart` is set.
pub async fn connect_local(profile: &Profile, autostart: bool) -> Result<Client, CliError> {
    let mut options = local_options(profile);
    if autostart {
        options.autostart = Some(Autostart {
            exe: current_exe()?,
            args_extra: Vec::new(),
        });
    }
    Ok(Client::connect(profile, options).await?)
}

/// Connects without starting the service. `None` when nothing is listening.
pub async fn connect_running(profile: &Profile) -> Result<Option<Client>, CliError> {
    match Client::connect(profile, local_options(profile)).await {
        Ok(client) => Ok(Some(client)),
        Err(ClientError::Unavailable(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The options of a local connection: this command's peer, and the calling run's identity when there is one.
fn local_options(profile: &Profile) -> ConnectOptions {
    let mut options = ConnectOptions::new(peer());
    options.auth = calling_run(profile);
    options
}

/// The `hello.auth` of the agent run this command runs in, for the local service of `profile`.
fn calling_run(profile: &Profile) -> Option<Auth> {
    let var = |name: &str| std::env::var(name).ok();
    run_auth_for(
        profile,
        var(ENV_SESSION),
        var(ENV_TOKEN),
        var("MASSORCA_HOME"),
        var("MASSORCA_PROFILE"),
    )
}

/// A run's identity for the local service of `profile`: only when both the session and its token are set, and the run's
/// terminal exported this profile and home (`terminal_for`'s rule). Anything else connects as before, as the owner.
pub fn run_auth_for(
    profile: &Profile,
    session: Option<String>,
    token: Option<String>,
    run_home: Option<String>,
    run_profile: Option<String>,
) -> Option<Auth> {
    let token = token.filter(|token| !token.is_empty())?;
    let local = Target::new(profile.clone(), None);
    let session = terminal_for(&local, session, run_home, run_profile)?;
    Some(RunAuth::new(session, token).to_auth())
}

fn current_exe() -> Result<PathBuf, CliError> {
    std::env::current_exe().map_err(|error| {
        CliError::new(
            "io.failed",
            format!("cannot locate the massorca executable: {error}"),
            exit::ERROR,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(home: &str, name: &str) -> Profile {
        Profile::resolve_with(Some(PathBuf::from(home)), Some(name.to_owned()), |_| None)
            .expect("the profile resolves")
    }

    #[test]
    fn a_run_sends_its_identity_only_to_the_service_that_started_it() {
        let home = std::env::temp_dir().join("run-identity-home");
        let home_text = home.to_string_lossy().into_owned();
        let work = profile(&home_text, "work");
        let some = |text: &str| Some(text.to_owned());

        let sent = run_auth_for(
            &work,
            some("run-1"),
            some("token-1"),
            some(&home_text),
            some("work"),
        )
        .expect("the starting service gets the run's identity");
        assert_eq!(
            RunAuth::from_auth(Some(&sent)),
            Some(RunAuth::new("run-1", "token-1"))
        );

        // Another profile or home is another service; a missing session, token or profile proves nothing.
        let other_profile = profile(&home_text, "default");
        assert_eq!(
            run_auth_for(
                &other_profile,
                some("run-1"),
                some("token-1"),
                some(&home_text),
                some("work")
            ),
            None
        );
        let elsewhere = std::env::temp_dir()
            .join("elsewhere")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            run_auth_for(
                &work,
                some("run-1"),
                some("token-1"),
                Some(elsewhere),
                some("work")
            ),
            None
        );
        assert_eq!(
            run_auth_for(&work, None, some("token-1"), some(&home_text), some("work")),
            None
        );
        assert_eq!(
            run_auth_for(&work, some("run-1"), None, some(&home_text), some("work")),
            None
        );
        assert_eq!(
            run_auth_for(
                &work,
                some("run-1"),
                some(""),
                some(&home_text),
                some("work")
            ),
            None
        );
        assert_eq!(
            run_auth_for(
                &work,
                some("run-1"),
                some("token-1"),
                some(&home_text),
                None
            ),
            None
        );
    }
}
