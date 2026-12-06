//! `massorca host ssh-info`: which `ssh` program SSH routes and installs run, and where it came from (decision 0135).
//! It spawns nothing and reads no ssh configuration, unless `--version` asks for `ssh -V` (decision 0139).

use massorca_core_remote::ssh::{SshError, SshMode, mode_options};
use massorca_core_remote::ssh_program::{ResolvedSsh, SshSource, resolve_ssh};
use massorca_core_remote::ssh_version::{MIN_ASKPASS_REQUIRE, VersionReport, probe};
use serde::Serialize;

use crate::error::CliError;
use crate::output::Output;

/// What `host ssh-info` found: the program and its source, or `found: false` when no ssh is installed, and the options
/// each mode puts first (decision 0137).
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SshInfo {
    pub found: bool,
    pub program: Option<String>,
    pub source: Option<SshSource>,
    /// Every ssh run but an interactive install: it never asks and fails fast.
    pub batch_options: Vec<&'static str>,
    /// `host add-ssh --interactive`: ssh may ask on the terminal.
    pub interactive_options: Vec<&'static str>,
    /// Only with `--version`: the `ssh -V` banner and the askpass brokering it allows (decision 0139).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openssh: Option<OpensshInfo>,
}

/// The answer of `ssh -V`: its banner, its version (`null` when unreadable) and whether brokering is available.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct OpensshInfo {
    pub banner: String,
    pub version: Option<String>,
    pub askpass_brokering: &'static str,
}

impl From<VersionReport> for OpensshInfo {
    fn from(report: VersionReport) -> Self {
        Self {
            banner: report.banner,
            version: report.version.map(|version| version.to_string()),
            askpass_brokering: report.brokering.name(),
        }
    }
}

impl SshInfo {
    fn new(program: Option<String>, source: Option<SshSource>) -> Self {
        Self {
            found: program.is_some(),
            program,
            source,
            batch_options: mode_options(SshMode::Batch).to_vec(),
            interactive_options: mode_options(SshMode::Interactive).to_vec(),
            openssh: None,
        }
    }
}

/// `host ssh-info`: prints the `ssh` program and its source, or `not found`. Exits 0 either way, as `service tools`
/// reports a missing tool; a relative `MASSORCA_SSH` is refused with `usage.invalid_ssh_target`. `version` also runs
/// `ssh -V` on a program that was found.
pub fn execute(version: bool, output: Output) -> Result<(), CliError> {
    let resolved = resolve_ssh();
    let openssh = match (&resolved, version) {
        (Ok(resolved), true) => Some(OpensshInfo::from(probe(&resolved.program)?)),
        _ => None,
    };
    let mut info = info_from(resolved)?;
    info.openssh = openssh;
    let lines = info_lines(&info);
    output.success(&info, &lines);
    Ok(())
}

/// The answer for a resolution. Not found is an answer, so only a refused `MASSORCA_SSH` is an error.
fn info_from(resolved: Result<ResolvedSsh, SshError>) -> Result<SshInfo, CliError> {
    match resolved {
        Ok(resolved) => Ok(SshInfo::new(
            Some(resolved.program.display().to_string()),
            Some(resolved.source),
        )),
        Err(SshError::NotFound) => Ok(SshInfo::new(None, None)),
        Err(error) => Err(error.into()),
    }
}

fn info_lines(info: &SshInfo) -> Vec<String> {
    let mut lines = match (&info.program, info.source) {
        (Some(program), Some(source)) => vec![
            format!("program: {program}"),
            format!("source: {}", source_name(source)),
        ],
        _ => vec![
            "not found".to_owned(),
            "install OpenSSH or set MASSORCA_SSH to its absolute path".to_owned(),
        ],
    };
    lines.push(format!(
        "batch: {} (never asks; fails fast)",
        info.batch_options.join(" ")
    ));
    lines.push(format!(
        "interactive: {} (host add-ssh --interactive; ssh may ask on this terminal)",
        info.interactive_options.join(" ")
    ));
    if let Some(openssh) = &info.openssh {
        lines.push(format!(
            "openssh: {} (askpass brokering: {}; needs OpenSSH {MIN_ASKPASS_REQUIRE} or later)",
            openssh.banner, openssh.askpass_brokering
        ));
    }
    lines
}

fn source_name(source: SshSource) -> &'static str {
    match source {
        SshSource::Env => "MASSORCA_SSH",
        SshSource::FixedPath => "fixed location",
        SshSource::Path => "PATH",
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;

    fn found() -> SshInfo {
        SshInfo::new(Some("/usr/bin/ssh".to_owned()), Some(SshSource::Path))
    }

    fn missing() -> SshInfo {
        SshInfo::new(None, None)
    }

    const BATCH: [&str; 4] = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"];
    const INTERACTIVE: [&str; 2] = ["-o", "ConnectTimeout=15"];

    #[test]
    fn found_lines_name_the_program_and_its_source() {
        let lines = info_lines(&found());
        assert_eq!(lines[..2], ["program: /usr/bin/ssh", "source: PATH"]);
    }

    #[test]
    fn the_lines_name_the_options_of_each_mode() {
        let lines = info_lines(&found());
        assert_eq!(
            lines[2..],
            [
                "batch: -o BatchMode=yes -o ConnectTimeout=15 (never asks; fails fast)",
                "interactive: -o ConnectTimeout=15 (host add-ssh --interactive; ssh may ask on this terminal)",
            ]
        );
    }

    #[test]
    fn not_found_lines_say_so_and_name_the_fix() {
        let lines = info_lines(&missing());
        assert_eq!(lines[0], "not found");
        assert!(lines[1].contains("MASSORCA_SSH"), "{lines:?}");
    }

    #[test]
    fn found_json_names_the_program_its_source_and_the_mode_options() {
        assert_eq!(
            serde_json::to_value(found()).expect("serialises"),
            json!({"found": true, "program": "/usr/bin/ssh", "source": "path",
                "batch_options": BATCH, "interactive_options": INTERACTIVE})
        );
    }

    #[test]
    fn not_found_json_has_null_program_and_source() {
        assert_eq!(
            serde_json::to_value(missing()).expect("serialises"),
            json!({"found": false, "program": null, "source": null,
                "batch_options": BATCH, "interactive_options": INTERACTIVE})
        );
    }

    #[test]
    fn not_found_is_an_answer_so_the_command_exits_zero() {
        let info = info_from(Err(SshError::NotFound)).expect("an answer, not an error");
        assert_eq!(info, missing());
    }

    #[test]
    fn a_found_program_keeps_its_path_and_source() {
        let info = info_from(Ok(ResolvedSsh {
            program: PathBuf::from("/usr/bin/ssh"),
            source: SshSource::FixedPath,
        }))
        .expect("found");
        assert_eq!(info.program.as_deref(), Some("/usr/bin/ssh"));
        assert_eq!(info.source, Some(SshSource::FixedPath));
        assert!(info.found);
    }

    #[test]
    fn a_refused_massorca_ssh_is_a_usage_error_with_exit_two() {
        let error = info_from(Err(SshError::Refused(
            "MASSORCA_SSH must be an absolute path, not bin/ssh".to_owned(),
        )))
        .expect_err("refused");
        assert_eq!(error.code, "usage.invalid_ssh_target");
        assert_eq!(error.exit_code, crate::error::exit::USAGE);
    }
}
