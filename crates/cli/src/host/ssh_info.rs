//! `massorca host ssh-info`: which `ssh` program SSH routes and installs run, and where it came from (decision 0135).
//! It spawns nothing and reads no ssh configuration.

use massorca_core_remote::ssh::SshError;
use massorca_core_remote::ssh_program::{SshSource, resolve_ssh};
use serde::Serialize;

use crate::error::CliError;
use crate::output::Output;

/// What `host ssh-info` found: the program and its source, or `found: false` when no ssh is installed.
#[derive(Debug, Serialize)]
pub struct SshInfo {
    pub found: bool,
    pub program: Option<String>,
    pub source: Option<SshSource>,
}

/// `host ssh-info`: prints the `ssh` program and its source, or `not found`. Exits 0 either way, as `service tools`
/// reports a missing tool; a relative `MASSORCA_SSH` is refused with `usage.invalid_ssh_target`.
pub fn execute(output: Output) -> Result<(), CliError> {
    let info = match resolve_ssh() {
        Ok(resolved) => SshInfo {
            found: true,
            program: Some(resolved.program.display().to_string()),
            source: Some(resolved.source),
        },
        Err(SshError::NotFound) => SshInfo {
            found: false,
            program: None,
            source: None,
        },
        Err(error) => return Err(error.into()),
    };
    let lines = info_lines(&info);
    output.success(&info, &lines);
    Ok(())
}

fn info_lines(info: &SshInfo) -> Vec<String> {
    match (&info.program, info.source) {
        (Some(program), Some(source)) => vec![
            format!("program: {program}"),
            format!("source: {}", source_name(source)),
        ],
        _ => vec![
            "not found".to_owned(),
            "install OpenSSH or set MASSORCA_SSH to its absolute path".to_owned(),
        ],
    }
}

fn source_name(source: SshSource) -> &'static str {
    match source {
        SshSource::Env => "MASSORCA_SSH",
        SshSource::FixedPath => "fixed location",
        SshSource::Path => "PATH",
    }
}
