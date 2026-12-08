//! `massorca host add-ssh`: installs or upgrades the service on a Linux host over SSH, then pairs with it (decision 0044).

use std::path::PathBuf;
use std::sync::Arc;

use massorca_client::{
    Client, HostRecord, Hosts, SshInstall, SshRoute, default_device_name, validate_host_name,
};
use massorca_core_remote::bootstrap::{BootstrapPlan, BootstrapReport, install_over_ssh_with};
use massorca_core_remote::ssh::{SshMode, find_system_ssh};
use massorca_core_remote::ssh_prompt::PromptSetup;
use massorca_core_remote::ssh_version::{AskpassBrokering, MIN_ASKPASS_REQUIRE, probe};
use massorca_profile::Profile;
use massorca_protocol::codes;
use massorca_protocol::pairing::Offer;
use serde::Serialize;

use crate::args::HostAddSshArgs;
use crate::connect::peer;
use crate::cwd_path;
use crate::error::{CliError, exit};
use crate::host::records::record_lines;
use crate::host::route;
use crate::host::ssh_terminal_prompt::TerminalPrompts;
use crate::host::status::{self, HostStatus};
use crate::output::Output;
use crate::service::unit::listen_addresses;

/// What `host add-ssh` did: the installed binary and unit, and the host it paired or upgraded.
#[derive(Debug, Serialize)]
pub struct InstallReport {
    pub target: String,
    pub remote_os: String,
    pub remote_arch: String,
    pub remote_binary: String,
    pub unit_path: String,
    pub server_version: String,
    /// `paired` for a new host, `upgraded` when a host of that name already existed.
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<HostRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<HostStatus>,
}

/// Installs or upgrades massorca on the SSH host, then pairs this computer with it as host `--name`.
/// A host that already exists is not paired again: it is checked and reported as upgraded.
pub async fn execute(
    profile: &Profile,
    args: &HostAddSshArgs,
    output: Output,
) -> Result<(), CliError> {
    if let Some(name) = &args.name {
        validate_host_name(name)?;
    }
    tunnel_route(args)?;
    let listen = listen_addresses(&args.listen)?;
    let device_name = args.device_name.clone().unwrap_or_else(default_device_name);
    let plan = BootstrapPlan::for_ssh_host(
        PathBuf::from(cwd_path::absolute(&args.binary)?),
        listen,
        device_name.clone(),
    );
    let prompts = if args.interactive {
        Some(prepare_interactive_prompts(args.target.clone()).await?)
    } else {
        None
    };
    let installed = run_bootstrap(
        ssh_mode(args),
        prompts.clone(),
        args.target.clone(),
        args.ssh_arg.clone(),
        plan,
        output,
    )
    .await?;
    let offer = Offer::decode(installed.offer.expose())?;
    let name = args.name.clone().unwrap_or_else(|| offer.server.clone());
    let hosts = Hosts::of(profile);
    if hosts.exists(&name) {
        return upgrade(&hosts, &name, args, &installed, prompts.as_ref(), output).await;
    }
    let tunnel = tunnel_route(args)?;
    let paired = Client::pair_through_with_prompts(
        &hosts,
        &offer,
        &name,
        &device_name,
        &peer(),
        tunnel.as_ref(),
        prompts.as_ref(),
    )
    .await;
    let (client, record) = paired.map_err(|error| {
        let mut error = CliError::from(error);
        error.message = format!(
            "massorca was installed on {}, but pairing failed: {}",
            args.target, error.message
        );
        error
    })?;
    drop(client);
    note_install(&hosts, &name, args, output);
    if let Some(route) = &tunnel
        && let Err(error) = hosts.set_route(&name, Some(route))
    {
        output.progress(&format!(
            "warning: the SSH route of host {name} was not saved, so it is dialed directly: {error}; run `massorca host route {name} --ssh {}`",
            args.target
        ));
    }
    let mut lines = install_lines(&installed, &args.target);
    lines.extend(record_lines(&record));
    let report = install_report(&args.target, &installed, "paired", Some(record), None);
    output.success(&report, &lines);
    Ok(())
}

/// The host already exists: it is checked, and nothing is paired again.
async fn upgrade(
    hosts: &Hosts,
    name: &str,
    args: &HostAddSshArgs,
    installed: &BootstrapReport,
    prompts: Option<&PromptSetup>,
    output: Output,
) -> Result<(), CliError> {
    if let Some(route) = tunnel_route(args)? {
        hosts.set_route(name, Some(&route))?;
    }
    match status::check_with_prompts(hosts, name, prompts).await {
        Ok(connected) => {
            note_install(hosts, name, args, output);
            let state = status::status_of(name, Ok(connected));
            let mut lines = install_lines(installed, &args.target);
            lines.push(format!(
                "host {name} is already paired: no new pairing needed; the offer made for this run expires unused"
            ));
            lines.push(status::status_line(&state));
            let report = install_report(&args.target, installed, "upgraded", None, Some(state));
            output.success(&report, &lines);
            Ok(())
        }
        Err(error) => {
            let mut error = CliError::from(error);
            error.message = format!(
                "massorca was upgraded on {}, but host {name} did not answer: {}",
                args.target, error.message
            );
            Err(error)
        }
    }
}

/// The route `--tunnel` asks for: the install's own ssh target and options.
/// Checked as `host route` checks a route, before anything runs, so a refused option uses up no install or offer.
fn tunnel_route(args: &HostAddSshArgs) -> Result<Option<SshRoute>, CliError> {
    if !args.tunnel {
        return Ok(None);
    }
    let route = SshRoute {
        ssh_target: args.target.clone(),
        ssh_args: args.ssh_arg.clone(),
        forward: None,
    };
    route::check_options(&route)?;
    Ok(Some(route))
}

/// Records how host `name` was installed, for the self-test's log hint. A note that cannot be written is only a warning:
/// the host is installed and paired either way.
fn note_install(hosts: &Hosts, name: &str, args: &HostAddSshArgs, output: Output) {
    let install = SshInstall {
        ssh_target: args.target.clone(),
        ssh_args: args.ssh_arg.clone(),
    };
    if let Err(error) = hosts.note_ssh_install(name, &install) {
        output.progress(&format!(
            "warning: the install target of host {name} was not recorded: {error}"
        ));
    }
}

/// Batch unless `--interactive` (decisions 0137 and 0139): interactive mode enables askpass prompts for both
/// the install steps and any route dial (`--tunnel` pairing or upgrade check).
fn ssh_mode(args: &HostAddSshArgs) -> SshMode {
    if args.interactive {
        SshMode::Interactive
    } else {
        SshMode::Batch
    }
}

async fn prepare_interactive_prompts(target: String) -> Result<PromptSetup, CliError> {
    tokio::task::spawn_blocking(move || interactive_prompts(&target)).await?
}

/// The prompt setup of `host add-ssh --interactive` (decisions 0137 and 0139). OpenSSH's version is read before any
/// install step runs: a version that cannot read SSH_ASKPASS_REQUIRE, or one that cannot be read, is refused with
/// nothing changed on the host.
fn interactive_prompts(target: &str) -> Result<PromptSetup, CliError> {
    let program = find_system_ssh()?;
    let report = probe(&program)?;
    match report.brokering {
        AskpassBrokering::Available => {}
        AskpassBrokering::TooOld => {
            return Err(askpass_unsupported(format!(
                "this ssh is {}, and SSH_ASKPASS_REQUIRE needs OpenSSH {MIN_ASKPASS_REQUIRE} or later to answer ssh's prompts; upgrade OpenSSH, or run without --interactive if your key is loaded in ssh-agent",
                report.banner
            )));
        }
        AskpassBrokering::Unknown => {
            return Err(askpass_unsupported(format!(
                "the ssh version could not be read from {:?}, so MassOrca cannot tell that SSH_ASKPASS_REQUIRE works; install OpenSSH {MIN_ASKPASS_REQUIRE} or later, or run without --interactive",
                report.banner
            )));
        }
    }
    Ok(PromptSetup {
        helper: std::env::current_exe()?,
        answerer: Arc::new(TerminalPrompts {
            host: target.to_owned(),
        }),
    })
}

fn askpass_unsupported(message: String) -> CliError {
    CliError::new(codes::SSH_ASKPASS_UNSUPPORTED, message, exit::UNAVAILABLE)
}

/// Installs or upgrades the service on the host, on a blocking thread. Progress goes to stderr in text mode.
async fn run_bootstrap(
    mode: SshMode,
    prompts: Option<PromptSetup>,
    target: String,
    ssh_args: Vec<String>,
    plan: BootstrapPlan,
    output: Output,
) -> Result<BootstrapReport, CliError> {
    tokio::task::spawn_blocking(move || {
        let mut progress = |line: &str| output.progress(line);
        install_over_ssh_with(mode, prompts, &target, ssh_args, &plan, &mut progress)
            .map_err(CliError::from)
    })
    .await?
}

fn install_lines(installed: &BootstrapReport, target: &str) -> Vec<String> {
    let version = if installed.server_version.is_empty() {
        "unknown"
    } else {
        installed.server_version.as_str()
    };
    vec![
        format!(
            "installed massorca on {target} ({} {})",
            installed.remote_os, installed.remote_arch
        ),
        format!("binary: {}", installed.remote_binary),
        format!("unit: {}", installed.unit_path),
        format!("service version: {version}"),
    ]
}

fn install_report(
    target: &str,
    installed: &BootstrapReport,
    outcome: &'static str,
    host: Option<HostRecord>,
    status: Option<HostStatus>,
) -> InstallReport {
    InstallReport {
        target: target.to_owned(),
        remote_os: installed.remote_os.clone(),
        remote_arch: installed.remote_arch.clone(),
        remote_binary: installed.remote_binary.clone(),
        unit_path: installed.unit_path.clone(),
        server_version: installed.server_version.clone(),
        outcome,
        host,
        status,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::tunnel_route;
    use crate::args::HostAddSshArgs;

    fn args(ssh_arg: &[&str]) -> HostAddSshArgs {
        HostAddSshArgs {
            target: "deploy@vps.example.ts.net".to_owned(),
            binary: PathBuf::from("massorca"),
            name: None,
            listen: Vec::new(),
            ssh_arg: ssh_arg.iter().map(|arg| (*arg).to_owned()).collect(),
            device_name: None,
            tunnel: true,
            interactive: false,
        }
    }

    #[test]
    fn a_tunnel_route_ssh_would_misread_or_background_is_refused_before_anything_runs() {
        let refused = tunnel_route(&args(&["-f"])).expect_err("-f is refused");
        assert_eq!(refused.code, "usage.invalid_ssh_target");
        let route = tunnel_route(&args(&["-J", "bastion"]))
            .expect("a valid route")
            .expect("--tunnel asks for one");
        assert_eq!(route.ssh_args, ["-J", "bastion"]);
    }
}
