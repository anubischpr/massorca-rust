//! `massorca host saved-forward`: the port forwards saved per host (REM-16, decision 0138). `add`, `ls` and `rm` read and
//! write the host's saved list and make no connection; `restore` connects to the host and keeps the saved forwards open.

use massorca_client::{
    Backoff, ForwardReport, ForwardState, HostDial, Hosts, LiveHost, SavedForward,
    SavedForwardError, restore_saved_forwards,
};
use massorca_profile::Profile;
use serde::Serialize;

use crate::args::{
    HostSavedForwardAddArgs, HostSavedForwardArgs, HostSavedForwardCommand, HostSavedForwardRmArgs,
};
use crate::connect::peer;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::workspace_text;

/// What `add` saved.
#[derive(Debug, Serialize)]
struct Added<'a> {
    host: &'a str,
    forward: SavedForward,
}

/// The forwards saved for a host, as `ls` lists them.
#[derive(Debug, Serialize)]
struct Listed<'a> {
    host: &'a str,
    forwards: Vec<SavedForward>,
}

/// What `rm` removed.
#[derive(Debug, Serialize)]
struct Removed<'a> {
    host: &'a str,
    local: u16,
}

/// One state change of a restore: `state` is `active`, `port_in_use`, `failed`, `waiting` or `stopped`. `local` and
/// `remote` are absent for a report about the saved list as a whole.
#[derive(Debug, Serialize)]
struct Restored<'a> {
    host: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    local: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<u16>,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

impl From<SavedForwardError> for CliError {
    fn from(error: SavedForwardError) -> Self {
        match error {
            SavedForwardError::Client(error) => Self::from(error),
            SavedForwardError::Refused(message) => {
                CliError::new("forward.invalid", message, exit::USAGE)
            }
            SavedForwardError::Exists { host, local } => CliError::new(
                "forward.exists",
                format!(
                    "host {host} already saves a forward on local port {local}; remove it first with `host saved-forward rm`"
                ),
                exit::ERROR,
            ),
            SavedForwardError::NotSaved { host, local } => CliError::new(
                "forward.not_saved",
                format!("host {host} saves no forward on local port {local}"),
                exit::ERROR,
            ),
        }
    }
}

/// Runs one `host saved-forward` subcommand against the hosts of `profile`.
pub async fn execute(
    profile: &Profile,
    args: &HostSavedForwardArgs,
    output: Output,
) -> Result<(), CliError> {
    let hosts = Hosts::of(profile);
    match &args.action {
        HostSavedForwardCommand::Add(args) => add(&hosts, args, output),
        HostSavedForwardCommand::Ls { name } => list(&hosts, name, output),
        HostSavedForwardCommand::Rm(args) => remove(&hosts, args, output),
        HostSavedForwardCommand::Restore { name } => restore(&hosts, name, output).await,
    }
}

fn add(hosts: &Hosts, args: &HostSavedForwardAddArgs, output: Output) -> Result<(), CliError> {
    let forward = SavedForward {
        local: args.local,
        remote: args.remote,
    };
    hosts.add_saved_forward(&args.name, forward)?;
    let line = format!(
        "saved: 127.0.0.1:{} to port {} on {}; `host saved-forward restore {}` keeps it open",
        forward.local, forward.remote, args.name, args.name
    );
    output.success(
        &Added {
            host: &args.name,
            forward,
        },
        &[line],
    );
    Ok(())
}

fn list(hosts: &Hosts, name: &str, output: Output) -> Result<(), CliError> {
    hosts.get(name)?;
    let forwards = hosts.saved_forwards(name)?.valid;
    let lines = if forwards.is_empty() {
        vec![format!("no forwards saved for {name}")]
    } else {
        workspace_text::table(
            &["LOCAL", "REMOTE"],
            forwards
                .iter()
                .map(|forward| vec![forward.local.to_string(), forward.remote.to_string()])
                .collect(),
        )
    };
    output.success(
        &Listed {
            host: name,
            forwards,
        },
        &lines,
    );
    Ok(())
}

fn remove(hosts: &Hosts, args: &HostSavedForwardRmArgs, output: Output) -> Result<(), CliError> {
    hosts.remove_saved_forward(&args.name, args.local)?;
    let line = format!(
        "removed the saved forward on local port {} of {}",
        args.local, args.name
    );
    output.success(
        &Removed {
            host: &args.name,
            local: args.local,
        },
        &[line],
    );
    Ok(())
}

/// Keeps the saved forwards of host `name` open until Ctrl+C, printing each state change.
async fn restore(hosts: &Hosts, name: &str, output: Output) -> Result<(), CliError> {
    hosts.get(name)?;
    let saved = hosts.saved_forwards(name)?;
    if saved.valid.is_empty() && saved.refused.is_empty() {
        let line = format!("no forwards saved for {name}; nothing to restore");
        output.success(
            &Listed {
                host: name,
                forwards: Vec::new(),
            },
            &[line],
        );
        return Ok(());
    }
    let link = LiveHost::start(
        HostDial::new(hosts.clone(), name, peer()),
        Backoff::default(),
    );
    let interrupted = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    restore_saved_forwards(
        &link,
        name,
        || hosts.saved_forwards(name),
        |report| print_state(report, output),
        interrupted,
    )
    .await
    .map_err(|error| CliError::from(error.duplicate()))
}

fn print_state(report: &ForwardReport, output: Output) {
    let (state, code, message) = match &report.state {
        ForwardState::Active => ("active", None, None),
        ForwardState::PortInUse => (
            "port_in_use",
            None,
            Some("another program holds the local port".to_owned()),
        ),
        ForwardState::Failed { code, message } => {
            ("failed", Some(code.clone()), Some(message.clone()))
        }
        ForwardState::Waiting { reason } => ("waiting", None, Some(reason.clone())),
        ForwardState::Stopped => ("stopped", None, None),
    };
    let target = match report.forward {
        Some(forward) => format!(
            "127.0.0.1:{} -> port {} on {}",
            forward.local, forward.remote, report.host
        ),
        None => format!("the saved forwards of {}", report.host),
    };
    let line = match &report.state {
        ForwardState::Active => format!("active: {target}"),
        ForwardState::PortInUse => format!(
            "port_in_use: {target}: another program holds the local port; the forward stays saved"
        ),
        ForwardState::Failed { code, message } => match report.forward {
            Some(_) => format!(
                "failed: {target}: {code}: {message}; the forward stays saved and opens at the next connection"
            ),
            None => format!(
                "failed: {target}: {code}: {message}; the restore keeps the forwards it has"
            ),
        },
        ForwardState::Waiting { reason } => format!("waiting: {target}: {reason}"),
        ForwardState::Stopped => format!("stopped: {target}"),
    };
    output.success(
        &Restored {
            host: &report.host,
            local: report.forward.map(|forward| forward.local),
            remote: report.forward.map(|forward| forward.remote),
            state,
            code,
            message,
        },
        &[line],
    );
}
