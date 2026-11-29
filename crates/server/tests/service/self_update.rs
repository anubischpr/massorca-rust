//! `host.update_*` (decision 0132) against a real in-process service: the installed binary is a fake in a temporary
//! folder, and the restart runs the fake's `restart`, which leaves a marker. Nothing here touches a real install.

use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_client::{Client, ClientError};
use massorca_core_remote::self_update::Supervisor;
use massorca_process::test_executable::copy_executable;
use massorca_protocol::codes as core_codes;
use massorca_protocol::methods::self_update::{
    self as update, MAX_BINARY_BYTES, MAX_CHUNK_BYTES, UpdateBeginParams, UpdateBegun,
    UpdateChunkAccepted, UpdateChunkParams, UpdateFinishParams, UpdateInstalled,
    UpdateRollbackParams, codes,
};
use massorca_server::{RunningService, SelfUpdateOptions, Service, ServiceConfig};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::common::{SERVER_NAME, connect, profile, remote_code, stop, temp_home};
use crate::network::{client_side, offer, pair, start_listening};

/// The fake's default `--version` is 9.9.9, so the service runs an older version than it.
const RUNNING: &str = "1.0.0";
const OLD: &[u8] = b"the installed binary";

/// The fake new binary, built on first use (see `examples/massorca-fake-update.rs`).
fn fake_update() -> PathBuf {
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        let status = massorca_process::command(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "-p",
                "massorca-server",
                "--example",
                "massorca-fake-update",
            ])
            .status()
            .expect("cargo runs");
        assert!(status.success(), "the fake update example builds");
    });
    let test_binary = std::env::current_exe().expect("the test binary");
    let profile_dir = test_binary
        .parent()
        .and_then(Path::parent)
        .expect("the profile folder");
    profile_dir.join("examples").join(format!(
        "massorca-fake-update{}",
        std::env::consts::EXE_SUFFIX
    ))
}

/// The fake's bytes, with a `--version` line of `version_line` when given.
fn fake_bytes(version_line: Option<&str>) -> Vec<u8> {
    let mut bytes = std::fs::read(fake_update()).expect("the fake binary");
    if let Some(line) = version_line {
        bytes.extend_from_slice(format!("\nMASSORCA-FAKE-VERSION:{line}\n").as_bytes());
    }
    bytes
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A service whose updates replace `<dir>/bin/massorca<EXE>`, holding `OLD`, and restart through the fake.
struct Host {
    _dir: TempDir,
    home: crate::common::TempHome,
    installed: PathBuf,
    running: RunningService,
}

impl Host {
    async fn start(with_supervisor: bool) -> Self {
        Self::start_with(with_supervisor, |_| {}).await
    }

    /// A host whose uploads are dropped after `idle` without a chunk.
    async fn start_idle(idle: Duration) -> Self {
        Self::start_options(true, |_| {}, idle).await
    }

    /// `prepare` gets the binary's folder before the service starts.
    async fn start_with(with_supervisor: bool, prepare: impl FnOnce(&Path)) -> Self {
        Self::start_options(
            with_supervisor,
            prepare,
            SelfUpdateOptions::default().idle_timeout,
        )
        .await
    }

    async fn start_options(
        with_supervisor: bool,
        prepare: impl FnOnce(&Path),
        idle_timeout: Duration,
    ) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let installed = bin.join(format!("massorca{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&installed, OLD).expect("the installed binary");
        prepare(&bin);
        let home = temp_home();
        let config = ServiceConfig {
            profile: profile(home.path(), "default"),
            server_name: SERVER_NAME.to_owned(),
            server_version: RUNNING.to_owned(),
        };
        let options = SelfUpdateOptions {
            target: Some(installed.clone()),
            supervisor: with_supervisor.then(|| Supervisor::Program(fake_update())),
            idle_timeout,
        };
        let running = Service::start_with_self_update(config, options)
            .await
            .expect("the service starts");
        Self {
            _dir: dir,
            home,
            installed,
            running,
        }
    }

    async fn client(&self) -> Client {
        connect(self.home.path(), "default").await
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut path = self.installed.clone().into_os_string();
        path.push(suffix);
        PathBuf::from(path)
    }

    fn previous(&self) -> PathBuf {
        let name = format!("massorca.previous{}", std::env::consts::EXE_SUFFIX);
        self.installed.with_file_name(name)
    }

    /// Every staging file beside the installed binary.
    fn staged(&self) -> Vec<PathBuf> {
        let folder = self.installed.parent().expect("the bin folder");
        std::fs::read_dir(folder)
            .expect("the bin folder")
            .map(|entry| entry.expect("an entry").path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("massorca.update"))
            })
            .collect()
    }
}

/// Begins with `announced` sha, uploads `bytes` in two chunks, and finishes with `finish`.
async fn upload(
    client: &Client,
    bytes: &[u8],
    announced: &str,
    finish: impl FnOnce(String) -> UpdateFinishParams,
) -> Result<UpdateInstalled, ClientError> {
    let begun: UpdateBegun = client
        .call(
            update::UPDATE_BEGIN,
            &UpdateBeginParams {
                size: bytes.len() as u64,
                sha256: announced.to_owned(),
            },
        )
        .await?;
    send_chunks(client, &begun.upload_id, bytes).await?;
    client
        .call(update::UPDATE_FINISH, &finish(begun.upload_id))
        .await
}

/// Finishes expecting the fake's default version.
/// Sends `bytes` in chunks no larger than the host takes.
async fn send_chunks(client: &Client, upload_id: &str, bytes: &[u8]) -> Result<(), ClientError> {
    for (index, part) in bytes.chunks(MAX_CHUNK_BYTES).enumerate() {
        let offset = (index * MAX_CHUNK_BYTES) as u64;
        let _: UpdateChunkAccepted = client
            .call(
                update::UPDATE_CHUNK,
                &UpdateChunkParams::new(upload_id, offset, part),
            )
            .await?;
    }
    Ok(())
}

/// Writes `bytes` to `path` as an executable, as an install would leave it.
fn write_executable(path: &Path, bytes: &[u8]) {
    let source = path.with_extension("bytes");
    std::fs::write(&source, bytes).expect("the bytes");
    copy_executable(&source, path).expect("the executable");
    std::fs::remove_file(&source).expect("the bytes are removed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    }
}

/// On Unix, the owner may execute `path`.
fn assert_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .expect("the file")
            .permissions()
            .mode();
        assert_ne!(mode & 0o100, 0, "{} has mode {mode:o}", path.display());
    }
    #[cfg(not(unix))]
    assert!(path.is_file(), "{}", path.display());
}

fn plain(upload_id: String) -> UpdateFinishParams {
    UpdateFinishParams {
        upload_id,
        expected_version: Some("9.9.9".to_owned()),
        allow_downgrade: false,
        force: false,
    }
}

fn expecting(version: &str) -> impl FnOnce(String) -> UpdateFinishParams {
    let version = version.to_owned();
    move |id| UpdateFinishParams {
        expected_version: Some(version),
        ..plain(id)
    }
}

async fn begin(client: &Client, bytes: &[u8]) -> Result<UpdateBegun, ClientError> {
    let params = UpdateBeginParams {
        size: bytes.len() as u64,
        sha256: sha256(bytes),
    };
    client.call(update::UPDATE_BEGIN, &params).await
}

async fn wait_for(path: &Path) {
    for _ in 0..100 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{} never appeared", path.display());
}

fn assert_untouched(host: &Host) {
    assert_eq!(std::fs::read(&host.installed).expect("installed"), OLD);
    assert!(!host.previous().exists(), "no backup is made");
    assert_eq!(
        host.staged(),
        Vec::<PathBuf>::new(),
        "the staged file is removed"
    );
    assert!(!host.sibling(".restarted").exists(), "no restart");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_swaps_the_binary_keeps_previous_and_restarts() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let bytes = fake_bytes(None);
    let installed = upload(&client, &bytes, &sha256(&bytes), |id| UpdateFinishParams {
        expected_version: Some("9.9.9".to_owned()),
        ..plain(id)
    })
    .await
    .expect("the update is installed");
    assert_eq!(installed.version, "9.9.9");
    assert_eq!(installed.previous_version, RUNNING);
    assert_eq!(installed.supervisor, "test");
    assert_eq!(std::fs::read(&host.installed).expect("installed"), bytes);
    assert_eq!(std::fs::read(host.previous()).expect("previous"), OLD);
    assert_executable(&host.installed);
    wait_for(&host.sibling(".restarted")).await;
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sha_mismatch_is_refused_and_the_old_binary_stays() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let bytes = fake_bytes(None);
    let error = upload(&client, &bytes, &sha256(b"something else"), plain)
        .await
        .expect_err("refused");
    assert_eq!(remote_code(&error), codes::CHECKSUM_MISMATCH);
    assert_untouched(&host);
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversize_upload_is_refused() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let begin = |size| UpdateBeginParams {
        size,
        sha256: sha256(b"x"),
    };
    let error = client
        .call::<_, UpdateBegun>(update::UPDATE_BEGIN, &begin(MAX_BINARY_BYTES + 1))
        .await
        .expect_err("refused");
    assert_eq!(remote_code(&error), codes::TOO_LARGE);
    let begun: UpdateBegun = client
        .call(update::UPDATE_BEGIN, &begin(4))
        .await
        .expect("begun");
    let error = client
        .call::<_, UpdateChunkAccepted>(
            update::UPDATE_CHUNK,
            &UpdateChunkParams::new(&begun.upload_id, 0, b"12345"),
        )
        .await
        .expect_err("past the announced size");
    assert_eq!(remote_code(&error), codes::TOO_LARGE);
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_executable_or_incompatible_binary_is_refused() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let not_a_program = b"#not a program at all\n".repeat(8);
    let other_protocol = fake_bytes(Some("massorca 9.9.9 (protocol 70..90)"));
    let unreadable = fake_bytes(Some("something 1.2"));
    for bytes in [not_a_program, other_protocol, unreadable] {
        let error = upload(&client, &bytes, &sha256(&bytes), plain)
            .await
            .expect_err("refused");
        assert_eq!(remote_code(&error), codes::INCOMPATIBLE, "{error:?}");
        assert_untouched(&host);
    }
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_refuses_a_downgrade_or_the_same_version_unless_asked() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let older = fake_bytes(Some(&format!(
        "massorca 0.9.0 (protocol 1..{})",
        massorca_protocol::PROTOCOL_VERSION
    )));
    let error = upload(&client, &older, &sha256(&older), expecting("0.9.0"))
        .await
        .expect_err("older");
    assert_eq!(remote_code(&error), codes::DOWNGRADE);
    let same = fake_bytes(Some(&format!(
        "massorca {RUNNING} (protocol 1..{})",
        massorca_protocol::PROTOCOL_VERSION
    )));
    let error = upload(&client, &same, &sha256(&same), expecting(RUNNING))
        .await
        .expect_err("same");
    assert_eq!(remote_code(&error), codes::SAME_VERSION);
    let newer = fake_bytes(None);
    let error = upload(&client, &newer, &sha256(&newer), |id| UpdateFinishParams {
        expected_version: Some("9.9.8".to_owned()),
        ..plain(id)
    })
    .await
    .expect_err("not the confirmed version");
    assert_eq!(remote_code(&error), codes::VERSION_MISMATCH);
    assert_untouched(&host);

    let installed = upload(&client, &older, &sha256(&older), |id| UpdateFinishParams {
        allow_downgrade: true,
        ..expecting("0.9.0")(id)
    })
    .await
    .expect("an explicit downgrade");
    assert_eq!(installed.version, "0.9.0");
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_restores_previous_after_a_dry_run_names_it() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let rollback = |dry_run| UpdateRollbackParams {
        expected_version: None,
        dry_run,
    };
    let error = client
        .call::<_, UpdateInstalled>(update::UPDATE_ROLLBACK, &rollback(true))
        .await
        .expect_err("nothing kept");
    assert_eq!(remote_code(&error), codes::NO_PREVIOUS);

    let kept = fake_bytes(Some(&format!(
        "massorca 1.0.0 (protocol 1..{})",
        massorca_protocol::PROTOCOL_VERSION
    )));
    write_executable(&host.previous(), &kept);
    let named: UpdateInstalled = client
        .call(update::UPDATE_ROLLBACK, &rollback(true))
        .await
        .expect("dry run");
    assert_eq!(named.version, "1.0.0");
    assert_eq!(
        std::fs::read(&host.installed).expect("installed"),
        OLD,
        "a dry run swaps nothing"
    );
    let params = UpdateRollbackParams {
        expected_version: Some(named.version),
        dry_run: false,
    };
    let _: UpdateInstalled = client
        .call(update::UPDATE_ROLLBACK, &params)
        .await
        .expect("rolled back");
    assert_eq!(std::fs::read(&host.installed).expect("installed"), kept);
    wait_for(&host.sibling(".restarted")).await;
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_with_no_supervisor_refuses_before_any_upload() {
    let host = Host::start(false).await;
    let client = host.client().await;
    let error = client
        .call::<_, UpdateBegun>(
            update::UPDATE_BEGIN,
            &UpdateBeginParams {
                size: 4,
                sha256: sha256(b"1234"),
            },
        )
        .await
        .expect_err("refused");
    assert_eq!(remote_code(&error), codes::UNSUPPORTED);
    assert_eq!(host.staged(), Vec::<PathBuf>::new());
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_without_host_admin_is_refused() {
    let home = temp_home();
    let running = start_listening(home.path()).await;
    let (_client_home, hosts) = client_side();
    let (standard, _) = pair(&hosts, &offer(home.path(), false, None).await, "plain")
        .await
        .unwrap();
    let error = standard
        .call::<_, UpdateBegun>(
            update::UPDATE_BEGIN,
            &UpdateBeginParams {
                size: 4,
                sha256: sha256(b"1234"),
            },
        )
        .await
        .expect_err("denied");
    assert_eq!(remote_code(&error), core_codes::PERMISSION_DENIED);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_staged_file_changed_after_its_chunks_is_refused() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let bytes = fake_bytes(None);
    let begun = begin(&client, &bytes).await.expect("begun");
    send_chunks(&client, &begun.upload_id, &bytes)
        .await
        .expect("the chunks");
    for staged in host.staged() {
        assert_executable(&staged);
    }
    for staged in host.staged() {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&staged)
            .expect("the staged file");
        std::io::Write::write_all(&mut file, b"trailing bytes nobody hashed").expect("appended");
    }
    let error = client
        .call::<_, UpdateInstalled>(update::UPDATE_FINISH, &plain(begun.upload_id))
        .await
        .expect_err("refused");
    assert_eq!(remote_code(&error), codes::CHECKSUM_MISMATCH);
    assert_untouched(&host);
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_connection_cannot_take_over_an_upload_until_its_owner_leaves() {
    let host = Host::start(true).await;
    let first = host.client().await;
    let second = host.client().await;
    let bytes = fake_bytes(None);
    let begun = begin(&first, &bytes).await.expect("begun");
    let error = begin(&second, &bytes).await.expect_err("in progress");
    assert_eq!(remote_code(&error), "update.in_progress");
    let error = second
        .call::<_, UpdateChunkAccepted>(
            update::UPDATE_CHUNK,
            &UpdateChunkParams::new(&begun.upload_id, 0, &bytes[..1]),
        )
        .await
        .expect_err("not its upload");
    assert_eq!(remote_code(&error), codes::UNKNOWN_UPLOAD);

    drop(first);
    let mut taken = None;
    for _ in 0..100 {
        if host.staged().is_empty()
            && let Ok(begun) = begin(&second, &bytes).await
        {
            taken = Some(begun);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let taken = taken.expect("the upload ends with its connection");
    assert_ne!(taken.upload_id, begun.upload_id);
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_staging_files_are_removed_at_start() {
    let suffix = std::env::consts::EXE_SUFFIX;
    let ours = format!("massorca.update-0123{suffix}");
    let other = format!("massorca.update{suffix}");
    let host = Host::start_with(true, |bin| {
        std::fs::write(bin.join(&ours), b"old").expect("stale");
        std::fs::write(bin.join(&other), b"not a staging file").expect("other");
    })
    .await;
    assert!(
        !host.installed.with_file_name(&ours).exists(),
        "a stale staging file is deleted"
    );
    assert!(
        host.installed.with_file_name(&other).exists(),
        "only <stem>.update-<id> files are deleted"
    );
    assert_eq!(std::fs::read(&host.installed).expect("installed"), OLD);
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finish_without_the_confirmed_version_is_refused() {
    let host = Host::start(true).await;
    let client = host.client().await;
    let bytes = fake_bytes(None);
    let error = upload(&client, &bytes, &sha256(&bytes), |id| UpdateFinishParams {
        expected_version: None,
        ..plain(id)
    })
    .await
    .expect_err("refused");
    assert_eq!(remote_code(&error), core_codes::REQUEST_INVALID_PARAMS);
    assert_untouched(&host);
    stop(host.running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_upload_is_dropped_after_the_timeout() {
    let host = Host::start_idle(Duration::from_millis(300)).await;
    let owner = host.client().await;
    let other = host.client().await;
    let bytes = fake_bytes(None);
    begin(&owner, &bytes).await.expect("begun");
    assert_eq!(host.staged().len(), 1);
    let mut dropped = false;
    for _ in 0..100 {
        if host.staged().is_empty() {
            dropped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(dropped, "the idle upload's staging file is deleted");
    begin(&other, &bytes)
        .await
        .expect("another connection may begin");
    drop(owner);
    stop(host.running).await;
}
