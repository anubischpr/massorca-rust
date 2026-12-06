//! `massorca host ...`: the hosts this client paired with (decision 0046), and installing new ones over SSH.

pub mod add_ssh;
pub mod discover;
pub mod forward;
pub mod memory;
pub mod ports;
pub mod records;
pub mod route;
pub mod saved_forward;
pub mod self_test;
pub mod ssh_info;
pub mod ssh_terminal_prompt;
pub mod status;
pub mod status_watch;
pub mod update;

use massorca_profile::Profile;

use crate::args::HostCommand;
use crate::error::CliError;
use crate::output::Output;

/// The failures that mean the service could not be reached or was lost mid-call. A host figure is then unknown, never
/// zero: `memory.unverifiable` and `ports.unverifiable` keep the original code in their data.
pub(crate) const LOST_CONTACT: [&str; 4] = [
    "service.unavailable",
    "service.disconnected",
    "host.unreachable",
    "client.io",
];

/// The command path a host subcommand is named by, for the `--host` refusal.
pub fn command_path(command: &HostCommand) -> &'static str {
    match command {
        HostCommand::List => "host list",
        HostCommand::Show { .. } => "host show",
        HostCommand::Remove(_) => "host remove",
        HostCommand::Status { .. } => "host status",
        HostCommand::SelfTest { .. } => "host self-test",
        HostCommand::Discover => "host discover",
        HostCommand::AddSsh(_) => "host add-ssh",
        HostCommand::Update(_) => "host update",
        HostCommand::Route(_) => "host route",
        HostCommand::SshInfo(_) => "host ssh-info",
        HostCommand::Memory => "host memory",
        HostCommand::Ports => "host ports",
        HostCommand::Forward(_) => "host forward",
        HostCommand::SavedForward(_) => "host saved-forward",
    }
}

/// Runs one `host` subcommand against the hosts of `profile`. `host memory` addresses a service instead; the caller
/// runs it through [`memory::execute`].
pub async fn execute(
    profile: &Profile,
    command: HostCommand,
    output: Output,
) -> Result<(), CliError> {
    match command {
        HostCommand::List => records::list(profile, output),
        HostCommand::Show { name } => records::show(profile, &name, output),
        HostCommand::Remove(args) => records::remove(profile, &args, output).await,
        HostCommand::Status { name, watch: false } => {
            status::execute(profile, name.as_deref(), output).await
        }
        HostCommand::Status { name, watch: true } => {
            status_watch::execute(profile, name.as_deref(), output).await
        }
        HostCommand::SelfTest { name } => {
            self_test::execute(profile, name.as_deref(), output).await
        }
        HostCommand::Discover => discover::execute(profile, output).await,
        HostCommand::AddSsh(args) => add_ssh::execute(profile, &args, output).await,
        HostCommand::Update(args) => update::execute(profile, &args, output).await,
        HostCommand::Route(args) => route::execute(profile, &args, output),
        HostCommand::SavedForward(args) => saved_forward::execute(profile, &args, output).await,
        HostCommand::SshInfo(_) => Err(CliError::new(
            "internal",
            "host ssh-info names this computer's ssh program; it does not run on the hosts list",
            crate::error::exit::ERROR,
        )),
        HostCommand::Memory => Err(CliError::new(
            "internal",
            "host memory addresses a service; it does not run on the hosts list",
            crate::error::exit::ERROR,
        )),
        HostCommand::Ports => Err(CliError::new(
            "internal",
            "host ports addresses a service; it does not run on the hosts list",
            crate::error::exit::ERROR,
        )),
        HostCommand::Forward(_) => Err(CliError::new(
            "internal",
            "host forward addresses a host's service; it does not run on the hosts list",
            crate::error::exit::ERROR,
        )),
    }
}
