//! `massorca host ssh-info`: which `ssh` program SSH routes and installs run, and where it came from (decision 0135).
//! It spawns nothing and reads no ssh configuration.

use massorca_core_remote::ssh::SshError;
use massorca_core_remote::ssh_program::{ResolvedSsh, SshSource, resolve_ssh};
use serde::Serialize;

use crate::error::CliError;
use crate::output::Output;

/// What `host ssh-info` found: the program and its source, or `found: false` when no ssh is installed.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SshInfo {
    pub found: bool,
    pub program: Option<String>,
    pub source: Option<SshSource>,
}

/// `host ssh-info`: prints the `ssh` program and its source, or `not found`. Exits 0 either way, as `service tools`
/// reports a missing tool; a relative `MASSORCA_SSH` is refused with `usage.invalid_ssh_target`.
pub fn execute(output: Output) -> Result<(), CliError> {
    let info = info_from(resolve_ssh())?;
    let lines = info_lines(&info);
    output.success(&info, &lines);
    Ok(())
}

/// The answer for a resolution. Not found is an answer, so only a refused `MASSORCA_SSH` is an error.
fn info_from(resolved: Result<ResolvedSsh, SshError>) -> Result<SshInfo, CliError> {
    match resolved {
        Ok(resolved) => Ok(SshInfo {
            found: true,
            program: Some(resolved.program.display().to_string()),
            source: Some(resolved.source),
        }),
        Err(SshError::NotFound) => Ok(SshInfo {
            found: false,
            program: None,
            source: None,
        }),
        Err(error) => Err(error.into()),
    }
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;

    fn found() -> SshInfo {
        SshInfo {
            found: true,
            program: Some("/usr/bin/ssh".to_owned()),
            source: Some(SshSource::Path),
        }
    }

    fn missing() -> SshInfo {
        SshInfo {
            found: false,
            program: None,
            source: None,
        }
    }

    #[test]
    fn found_lines_name_the_program_and_its_source() {
        assert_eq!(
            info_lines(&found()),
            ["program: /usr/bin/ssh", "source: PATH"]
        );
    }

    #[test]
    fn not_found_lines_say_so_and_name_the_fix() {
        let lines = info_lines(&missing());
        assert_eq!(lines[0], "not found");
        assert!(lines[1].contains("MASSORCA_SSH"), "{lines:?}");
    }

    #[test]
    fn found_json_names_the_program_and_its_source() {
        assert_eq!(
            serde_json::to_value(found()).expect("serialises"),
            json!({"found": true, "program": "/usr/bin/ssh", "source": "path"})
        );
    }

    #[test]
    fn not_found_json_has_null_program_and_source() {
        assert_eq!(
            serde_json::to_value(missing()).expect("serialises"),
            json!({"found": false, "program": null, "source": null})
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
