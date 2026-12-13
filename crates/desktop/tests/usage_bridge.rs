//! This computer's agent usage through a real service in a temporary profile, driven headlessly (desktop track A, the
//! usage sidebar for ACC-09, ACC-10 and ACC-15): the usage answer comes back on connect, a home with no agent account has
//! no usage entries, and a refresh of an account that does not exist shows no account. No window opens.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_core_agents::antigravity_usage::host_programs;
use massorca_desktop::model::shell::UsageStatus;
use massorca_desktop::model::usage::{now_ms, rings};
use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::methods::usage::{HOST_ACCOUNT, UsageParams, UsageState};
use massorca_server::{RunningService, Service, ServiceConfig};
use tempfile::TempDir;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

/// Serializes tests in this binary because `host_programs::register_program` is process-global.
static SERIAL: AsyncMutex<()> = AsyncMutex::const_new(());

/// A private home below a temporary folder; the temporary folder itself may be shared with other users (ADR 0073).
struct TempHome {
    _temp: TempDir,
    path: PathBuf,
}

impl TempHome {
    fn path(&self) -> &Path {
        &self.path
    }
}

fn temp_home() -> TempHome {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let path = temp.path().join("home");
    massorca_profile::create_home(&path).expect("a private home");
    TempHome { _temp: temp, path }
}

const WAIT: Duration = Duration::from_secs(30);

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

async fn start_service(home: &Path) -> RunningService {
    Service::start(ServiceConfig {
        profile: profile(home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("the service starts")
}

async fn stop_service(running: RunningService) {
    running.shutdown_handle().shutdown();
    timeout(WAIT, running.wait())
        .await
        .expect("the service stops in time")
        .expect("the service stops cleanly");
}

/// Folds the bridge's updates into a store state until `done` holds.
async fn until(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    what: &str,
    done: impl Fn(&StoreState) -> bool,
) {
    let folded = timeout(WAIT, async {
        while !done(state) {
            let update = updates.recv().await.expect("the bridge is alive");
            state.apply(update, Instant::now());
        }
    })
    .await;
    assert!(folded.is_ok(), "timed out waiting for {what}: {state:?}");
}

fn bridge_for(home: &Path) -> (ServiceBridge, ServiceHandle, UnboundedReceiver<StoreUpdate>) {
    let mut bridge =
        ServiceBridge::start(profile(home), connect_options(None)).expect("the bridge starts");
    let updates = bridge.take_updates().expect("the updates are there");
    let handle = bridge.handle();
    (bridge, handle, updates)
}

#[tokio::test]
async fn usage_is_read_on_connect_and_an_unknown_account_shows_no_account() {
    let _serial = SERIAL.lock().await;
    let home = temp_home();
    let service = start_service(home.path()).await;

    let (bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();
    until(
        &mut updates,
        &mut state,
        "the service offers usage and answers its state on connect",
        |s| s.connection.is_connected() && s.loaded && s.usage_offered && s.usage.is_some(),
    )
    .await;
    let usage = state.usage.clone().expect("usage is read on connect");
    assert!(
        usage.accounts.is_empty(),
        "a home with no agent account has no usage entries"
    );

    // The host refuses an account id it does not know, rather than answering with an empty list.
    let refused = handle
        .usage_refresh(UsageParams {
            kind: None,
            account: Some("no-such-account".to_owned()),
        })
        .await
        .expect_err("an account id the host does not know is refused");
    assert!(
        matches!(&refused, massorca_desktop::service::Refusal::Failed { code, .. } if code == "request.invalid_params"),
        "got {refused:?}"
    );

    drop(bridge);
    stop_service(service).await;
}

const FAKE_AGY_USAGE: &str = r#"{"conversation_id":"","status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.4,"reset_time":"2026-10-07T08:08:35Z"}]}]}}}"#;

fn write_switchable_agy(folder: &Path, offline_flag: &Path) -> PathBuf {
    let flag = offline_flag.display().to_string();
    if cfg!(windows) {
        let path = folder.join("agy-bridge-switchable.cmd");
        let body = format!(
            "@echo off\r\nif \"%~1\"==\"--version\" (\r\necho agy version 1.2.11\r\nexit /b 0\r\n)\r\nif exist \"{flag}\" (\r\necho network unreachable 1>&2\r\nexit /b 1\r\n)\r\necho {usage}\r\n",
            usage = FAKE_AGY_USAGE
        );
        fs::write(&path, body).expect("write switchable fake agy");
        path
    } else {
        let path = folder.join("agy-bridge-switchable");
        let body = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'agy version 1.2.11'; exit 0; fi\nif [ -f '{flag}' ]; then echo 'network unreachable' >&2; exit 1; fi\necho '{usage}'\n",
            usage = FAKE_AGY_USAGE
        );
        fs::write(&path, body).expect("write switchable fake agy");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod +x");
        }
        path
    }
}

#[tokio::test]
async fn manual_usage_refresh_recovers_from_offline_error_through_real_service_bridge() {
    let _serial = SERIAL.lock().await;
    let script_dir = tempfile::tempdir().expect("temp dir for fake agy");
    let offline_flag = script_dir.path().join("offline");
    fs::write(&offline_flag, b"offline").expect("set offline flag");
    let fake_agy = write_switchable_agy(script_dir.path(), &offline_flag);
    let _registration = host_programs::register_program("antigravity", &fake_agy);

    let home = temp_home();
    let service = start_service(home.path()).await;
    let (bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();

    // Connect and trigger offline refresh -> bridge store shows Error state.
    until(
        &mut updates,
        &mut state,
        "bridge connected with usage offered",
        |s| s.connection.is_connected() && s.loaded && s.usage_offered && s.usage.is_some(),
    )
    .await;

    let params = UsageParams {
        kind: Some("antigravity".to_owned()),
        account: Some(HOST_ACCOUNT.to_owned()),
    };
    let errored = handle
        .usage_refresh(params.clone())
        .await
        .expect("offline refresh answers with error snapshot");
    assert_eq!(errored.accounts[0].state, UsageState::Error);
    until(
        &mut updates,
        &mut state,
        "store observes antigravity error state",
        |s| {
            s.usage.as_ref().is_some_and(|list| {
                list.accounts
                    .iter()
                    .any(|row| row.kind == "antigravity" && row.state == UsageState::Error)
            })
        },
    )
    .await;
    let err_rings = rings(true, true, state.usage.as_ref(), now_ms());
    assert!(matches!(err_rings[0].status, UsageStatus::Failed { .. }));

    // Internet returns: immediate manual refresh bypasses backoff and interval, clears error, and updates ring.
    fs::remove_file(&offline_flag).expect("clear offline flag");
    let recovered = handle
        .usage_refresh(params)
        .await
        .expect("online refresh answers with ok snapshot");
    assert_eq!(recovered.accounts[0].state, UsageState::Ok);
    assert_eq!(recovered.accounts[0].error, None);

    until(
        &mut updates,
        &mut state,
        "store observes antigravity recovered state",
        |s| {
            s.usage.as_ref().is_some_and(|list| {
                list.accounts.iter().any(|row| {
                    row.kind == "antigravity" && row.state == UsageState::Ok && row.error.is_none()
                })
            })
        },
    )
    .await;
    let ok_rings = rings(true, true, state.usage.as_ref(), now_ms());
    assert_eq!(ok_rings[0].status, UsageStatus::Percent(40));
    assert_eq!(ok_rings[0].error, None);
    assert_eq!(ok_rings[0].read_text, "just now");

    drop(bridge);
    stop_service(service).await;
}
