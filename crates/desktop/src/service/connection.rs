//! The connection states the shell shows, and the backoff between attempts (decision 0028).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub use massorca_client::Backoff;
use massorca_client::{ClientError, Welcome};
use massorca_protocol::capabilities;

/// The first pause after a failed attempt. It doubles up to [`BACKOFF_MAX`].
pub const BACKOFF_START: Duration = Duration::from_millis(250);
pub const BACKOFF_MAX: Duration = Duration::from_secs(5);

/// Where the link to the service stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    /// The first attempt of this run is under way.
    Connecting,
    Connected {
        server: String,
        version: String,
    },
    /// The connection was lost; attempt `attempt` runs at `retry_at`.
    Reconnecting {
        attempt: u32,
        retry_at: Instant,
    },
    /// The first attempt failed. The bridge keeps trying, and "Retry now" tries at once.
    Unreachable {
        reason: String,
    },
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

/// The desktop's pauses between attempts: 250 ms, doubling up to 5 s. A success or "Retry now" starts it over.
pub fn backoff() -> Backoff {
    Backoff::new(BACKOFF_START, BACKOFF_MAX)
}

/// The state after a connected link dropped, and the pause before the first retry.
pub fn after_loss(backoff: &mut Backoff, now: Instant) -> (ConnectionState, Duration) {
    backoff.reset();
    let delay = backoff.next_delay();
    let state = ConnectionState::Reconnecting {
        attempt: backoff.failures(),
        retry_at: now + delay,
    };
    (state, delay)
}

/// The state after an attempt failed. Before the link was ever up the shell says the service is
/// unreachable; after a loss it keeps counting reconnect attempts.
pub fn after_failed_attempt(
    link_was_up: bool,
    error: &ClientError,
    backoff: &mut Backoff,
    now: Instant,
) -> (ConnectionState, Duration) {
    let delay = backoff.next_delay();
    let state = if link_was_up {
        ConnectionState::Reconnecting {
            attempt: backoff.failures(),
            retry_at: now + delay,
        }
    } else {
        ConnectionState::Unreachable {
            reason: reason_text(error),
        }
    };
    (state, delay)
}

/// Capabilities this desktop build expects from a matching local daemon.
pub const REQUIRED_LOCAL_CAPABILITIES: &[&str] = &[
    capabilities::SERVICE,
    capabilities::TEAM_ROOM_ROUTING,
    capabilities::TEAM_SWARM,
];

/// Grace window when comparing the sibling `massorca` binary mtime to the daemon start time.
const SIBLING_BUILD_SKEW_MS: i64 = 2_000;

/// Why a connected local daemon does not match this desktop build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalDaemonMismatch {
    MissingCapabilities(Vec<String>),
    VersionMismatch { running: String, expected: String },
    NewerSiblingBinary { sibling_path: PathBuf },
}

impl LocalDaemonMismatch {
    /// Short description of the mismatch.
    pub fn describe(&self) -> String {
        match self {
            Self::MissingCapabilities(missing) => {
                format!("missing required capabilities: {}", missing.join(", "))
            }
            Self::VersionMismatch { running, expected } => {
                format!("running daemon version {running} does not match desktop build {expected}")
            }
            Self::NewerSiblingBinary { sibling_path } => format!(
                "the running local service predates the current {} binary",
                sibling_path.display()
            ),
        }
    }

    /// Actionable reason shown when `--no-autostart` (or missing autostart binary) prevents restarting.
    pub fn no_autostart_reason(&self) -> String {
        format!(
            "The running local MassOrca service is outdated or mismatched ({}). \
             Restart the local `massorca` service with the matching build (automatic restart is disabled).",
            self.describe()
        )
    }

    /// Actionable reason shown when automatic bounded restart fails or the restarted daemon is still mismatched.
    pub fn restart_failed_reason(&self, detail: &str) -> String {
        format!(
            "The running local MassOrca service is outdated or mismatched ({}) and could not be replaced ({detail}). \
             Stop and restart the local `massorca` service manually.",
            self.describe()
        )
    }
}

/// Test fixtures pass `"0.0.0-*"` versions while running the full in-process server capabilities.
pub fn is_test_server_version(version: &str) -> bool {
    version.starts_with("0.0.0-")
}

/// Checks a local daemon's `welcome` handshake against the capabilities and version expected by this build.
pub fn check_local_welcome(
    welcome: &Welcome,
    desktop_version: &str,
) -> Result<(), LocalDaemonMismatch> {
    check_local_handshake(
        &welcome.capabilities,
        &welcome.server.version,
        desktop_version,
    )
}

/// Checks offered capabilities and server version against the requirements of this desktop build.
pub fn check_local_handshake(
    offered_capabilities: &[String],
    server_version: &str,
    desktop_version: &str,
) -> Result<(), LocalDaemonMismatch> {
    let missing: Vec<String> = REQUIRED_LOCAL_CAPABILITIES
        .iter()
        .filter(|required| {
            !offered_capabilities
                .iter()
                .any(|offered| offered == *required)
        })
        .map(|cap| (*cap).to_owned())
        .collect();
    if !missing.is_empty() {
        return Err(LocalDaemonMismatch::MissingCapabilities(missing));
    }
    if server_version != desktop_version && !is_test_server_version(server_version) {
        return Err(LocalDaemonMismatch::VersionMismatch {
            running: server_version.to_owned(),
            expected: desktop_version.to_owned(),
        });
    }
    Ok(())
}

/// Checks whether the sibling `massorca` binary on disk was modified after the running daemon started.
pub fn check_sibling_binary_freshness(
    sibling_exe: &Path,
    started_at_ms: i64,
) -> Result<(), LocalDaemonMismatch> {
    let Ok(metadata) = std::fs::metadata(sibling_exe) else {
        return Ok(());
    };
    let Ok(modified) = metadata.modified() else {
        return Ok(());
    };
    let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
        return Ok(());
    };
    let mtime_ms = i64::try_from(since_epoch.as_millis()).unwrap_or(i64::MAX);
    if mtime_ms > started_at_ms.saturating_add(SIBLING_BUILD_SKEW_MS) {
        return Err(LocalDaemonMismatch::NewerSiblingBinary {
            sibling_path: sibling_exe.to_path_buf(),
        });
    }
    Ok(())
}

/// A sentence for why the service could not be reached, for the banner and its details.
pub fn reason_text(error: &ClientError) -> String {
    match error {
        ClientError::Unavailable(_) => "The service is not running.".to_owned(),
        ClientError::StartFailed(why) => format!("The service could not be started: {why}"),
        ClientError::UntrustedEndpoint(why) => {
            format!("The service endpoint is not trusted: {why}")
        }
        ClientError::Handshake { error, .. } => {
            format!("The service refused the connection: {}", error.message)
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::SystemTime;

    use super::*;

    fn unavailable() -> ClientError {
        ClientError::Unavailable(io::Error::from(io::ErrorKind::NotFound))
    }

    #[test]
    fn backoff_starts_at_250_ms_doubles_and_stops_at_5_s() {
        let mut backoff = backoff();
        let delays: Vec<u128> = (0..7).map(|_| backoff.next_delay().as_millis()).collect();
        assert_eq!(delays, vec![250, 500, 1000, 2000, 4000, 5000, 5000]);
    }

    #[test]
    fn retry_now_starts_the_backoff_over() {
        let mut backoff = backoff();
        backoff.next_delay();
        backoff.next_delay();
        backoff.reset();
        assert_eq!(backoff.next_delay(), BACKOFF_START);
    }

    #[test]
    fn backoff_never_overflows() {
        let mut backoff = backoff();
        for _ in 0..100 {
            assert!(backoff.next_delay() <= BACKOFF_MAX);
        }
    }

    #[test]
    fn a_failed_first_attempt_is_unreachable_with_a_reason() {
        let mut backoff = backoff();
        let (state, delay) =
            after_failed_attempt(false, &unavailable(), &mut backoff, Instant::now());
        assert_eq!(
            state,
            ConnectionState::Unreachable {
                reason: "The service is not running.".into()
            }
        );
        assert_eq!(delay, BACKOFF_START);
    }

    #[test]
    fn a_lost_link_counts_reconnect_attempts_with_a_retry_time() {
        let mut backoff = backoff();
        let now = Instant::now();
        let (state, delay) = after_loss(&mut backoff, now);
        assert_eq!(
            state,
            ConnectionState::Reconnecting {
                attempt: 1,
                retry_at: now + BACKOFF_START
            }
        );
        assert_eq!(delay, BACKOFF_START);
        let (state, delay) = after_failed_attempt(true, &unavailable(), &mut backoff, now);
        assert_eq!(
            state,
            ConnectionState::Reconnecting {
                attempt: 2,
                retry_at: now + delay
            }
        );
        assert_eq!(delay.as_millis(), 500);
    }

    #[test]
    fn only_a_connected_state_is_connected() {
        let up = ConnectionState::Connected {
            server: "massorca".into(),
            version: "0.1.0".into(),
        };
        assert!(up.is_connected());
        assert!(!ConnectionState::Connecting.is_connected());
    }

    fn caps(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn detects_missing_capabilities_and_version_mismatch_on_local_welcome() {
        assert_eq!(
            check_local_handshake(
                &caps(&[capabilities::SERVICE, capabilities::TEAM_ROOM_ROUTING]),
                "0.1.0",
                "0.1.0"
            ),
            Err(LocalDaemonMismatch::MissingCapabilities(vec![
                capabilities::TEAM_SWARM.to_owned()
            ]))
        );

        assert_eq!(
            check_local_handshake(&caps(REQUIRED_LOCAL_CAPABILITIES), "0.0.9", "0.1.0"),
            Err(LocalDaemonMismatch::VersionMismatch {
                running: "0.0.9".to_owned(),
                expected: "0.1.0".to_owned(),
            })
        );

        assert_eq!(
            check_local_handshake(&caps(REQUIRED_LOCAL_CAPABILITIES), "0.0.0-test", "0.1.0"),
            Ok(())
        );

        assert_eq!(
            check_local_handshake(&caps(REQUIRED_LOCAL_CAPABILITIES), "0.1.0", "0.1.0"),
            Ok(())
        );
    }

    #[test]
    fn detects_sibling_binary_newer_than_running_daemon() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("massorca");
        std::fs::write(&exe, b"bin").expect("write sibling");
        let now_ms = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("epoch")
                .as_millis(),
        )
        .expect("ms");

        assert_eq!(check_sibling_binary_freshness(&exe, now_ms), Ok(()));
        assert_eq!(
            check_sibling_binary_freshness(&exe, now_ms - 10_000),
            Err(LocalDaemonMismatch::NewerSiblingBinary { sibling_path: exe })
        );
    }
}
