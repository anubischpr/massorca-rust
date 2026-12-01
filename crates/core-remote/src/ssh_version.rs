//! The OpenSSH version of the system `ssh`, and whether SSH_ASKPASS brokering can run on it (decision 0139).

use std::fmt;
use std::path::Path;
use std::time::Duration;

use crate::process::{self, CaptureError};
use crate::ssh::SshError;

/// The first OpenSSH release with `SSH_ASKPASS_REQUIRE`: the 8.4 release notes, 2020-09-27 (decision 0139).
pub const MIN_ASKPASS_REQUIRE: SshVersion = SshVersion { major: 8, minor: 4 };
/// `ssh -V` answers at once; a program that takes longer is not one to trust with a prompt.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most characters of the version banner that a report carries.
const BANNER_CHARS: usize = 120;

/// An OpenSSH version: `9.6` for `OpenSSH_9.6p1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SshVersion {
    pub major: u32,
    pub minor: u32,
}

impl fmt::Display for SshVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Whether SSH_ASKPASS brokering can run on a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskpassBrokering {
    /// 8.4 or later: `SSH_ASKPASS_REQUIRE=force` is honoured.
    Available,
    /// Older than 8.4: the variable is not read, so a prompt would go to the terminal or nowhere.
    TooOld,
    /// The banner names no OpenSSH version. Refused, never assumed to be new enough.
    Unknown,
}

impl AskpassBrokering {
    /// The name `host ssh-info --json` prints.
    pub fn name(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::TooOld => "too_old",
            Self::Unknown => "unknown",
        }
    }
}

/// What `ssh -V` said, and what that means for askpass brokering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReport {
    /// The first line of the banner, with control characters replaced by spaces.
    pub banner: String,
    pub version: Option<SshVersion>,
    pub brokering: AskpassBrokering,
}

/// The version in a banner such as `OpenSSH_9.6p1, OpenSSL 3.0.13` or `OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2`.
pub fn parse_banner(text: &str) -> Option<SshVersion> {
    let after = text.split_once("OpenSSH_")?.1;
    let after = after.strip_prefix("for_Windows_").unwrap_or(after);
    let (major, rest) = take_number(after)?;
    let (minor, _) = take_number(rest.strip_prefix('.')?)?;
    Some(SshVersion { major, minor })
}

/// The leading decimal number of `text` and the text after it; `None` when there is no digit.
fn take_number(text: &str) -> Option<(u32, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let number = text.get(..digits)?.parse().ok()?;
    Some((number, &text[digits..]))
}

/// The brokering a version allows. An unreadable version is refused, not assumed.
pub fn brokering_for(version: Option<SshVersion>) -> AskpassBrokering {
    match version {
        Some(version) if version >= MIN_ASKPASS_REQUIRE => AskpassBrokering::Available,
        Some(_) => AskpassBrokering::TooOld,
        None => AskpassBrokering::Unknown,
    }
}

/// Runs `ssh -V` and reads its banner. Nothing else runs: no connection and no prompt.
pub fn probe(program: &Path) -> Result<VersionReport, SshError> {
    let mut command = massorca_process::command(program);
    command.arg("-V");
    let captured =
        process::run_captured(command, None, PROBE_TIMEOUT).map_err(|error| match error {
            CaptureError::Spawn(error) | CaptureError::Wait(error) => SshError::Spawn(error),
            CaptureError::TimedOut => SshError::TimedOut(PROBE_TIMEOUT),
        })?;
    // OpenSSH prints its banner on stderr; stdout is read too, in case a build prints it there.
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&captured.stderr),
        String::from_utf8_lossy(&captured.stdout)
    );
    let version = parse_banner(&text);
    Ok(VersionReport {
        banner: first_line(&text),
        version,
        brokering: brokering_for(version),
    })
}

/// The first non-empty line, safe to print: control characters become spaces and the line is cut short.
fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(BANNER_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(major: u32, minor: u32) -> Option<SshVersion> {
        Some(SshVersion { major, minor })
    }

    #[test]
    fn the_version_of_each_known_banner_is_read() {
        for (banner, expected) in [
            ("OpenSSH_9.6p1, OpenSSL 3.0.13 30 Jan 2024", version(9, 6)),
            ("OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2", version(9, 5)),
            ("OpenSSH_8.4", version(8, 4)),
            ("OpenSSH_10.0p2, OpenSSL 3.5.0", version(10, 0)),
            ("ssh version unknown", None),
            ("OpenSSH_", None),
            ("OpenSSH_8", None),
            ("OpenSSH_8.x", None),
        ] {
            assert_eq!(parse_banner(banner), expected, "{banner}");
        }
    }

    #[test]
    fn only_8_4_and_later_allow_askpass_brokering() {
        assert_eq!(brokering_for(version(8, 3)), AskpassBrokering::TooOld);
        assert_eq!(brokering_for(version(7, 9)), AskpassBrokering::TooOld);
        assert_eq!(brokering_for(version(8, 4)), AskpassBrokering::Available);
        assert_eq!(brokering_for(version(9, 6)), AskpassBrokering::Available);
        assert_eq!(brokering_for(None), AskpassBrokering::Unknown);
    }

    #[test]
    fn the_first_banner_line_is_shown_without_control_characters() {
        assert_eq!(
            first_line("\n\u{1b}[31mOpenSSH_9.6p1\u{7}\nmore"),
            " [31mOpenSSH_9.6p1 "
        );
        assert_eq!(first_line("   \n"), "");
    }

    #[cfg(unix)]
    #[test]
    fn the_probe_runs_only_ssh_dash_v_and_reads_its_banner() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let program = dir.path().join("ssh");
        massorca_process::test_executable::write_executable(
            &program,
            "#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = \"-V\" ] || exit 9\necho \"OpenSSH_8.9p1, OpenSSL 3.0.0\" >&2\n",
        );
        let report = probe(&program).expect("the probe runs");
        assert_eq!(report.version, version(8, 9));
        assert_eq!(report.brokering, AskpassBrokering::Available);
        assert_eq!(report.banner, "OpenSSH_8.9p1, OpenSSL 3.0.0");
    }

    #[cfg(unix)]
    #[test]
    fn a_banner_that_names_no_version_is_unknown_not_assumed_new() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let program = dir.path().join("ssh");
        massorca_process::test_executable::write_executable(
            &program,
            "#!/bin/sh\necho \"not openssh\" >&2\n",
        );
        let report = probe(&program).expect("the probe runs");
        assert_eq!(report.version, None);
        assert_eq!(report.brokering, AskpassBrokering::Unknown);
    }
}
