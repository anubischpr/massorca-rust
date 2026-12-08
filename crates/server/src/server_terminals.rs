//! Service terminal backend wiring: connects to or spawns the per-profile `terminal-host`
//! (`TerminalBackend::LazyHost`) for real service runs, or runs `TerminalBackend::Embedded`
//! for isolated in-process tests (decisions 0240, 0241).

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use massorca_core_terminal::host::{
    HOST_PROTOCOL_NAME, HostTerminalClient, connect_authenticated_any_protocol, read_manifest,
    send_request,
};
use massorca_core_terminal::pty::PtySize;
use massorca_core_terminal::{
    BackendAttachment, CreateSpec, ExitWait, LazyHostBackend, QueryAnswers, TerminalBackend,
    TerminalError, TerminalInfo, TerminalInventoryItem, TerminalManager, TerminalMembers,
    TerminalSample, TerminalState, TerminalTheme,
};
use massorca_host_stats::ProcessTable;
use massorca_profile::Profile;
use tokio::time::{Instant, sleep, timeout};

use crate::error::ServiceError;

/// Environment override (`embedded` or `host`) for how `massorca-server` hosts terminals.
pub const TERMINAL_HOST_ENV: &str = "MASSORCA_TERMINAL_HOST";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const SPAWN_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const ALREADY_RUNNING_EXIT_CODE: i32 = 3;

/// Selects how the service hosts terminals (decision 0240).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TerminalHostOptions {
    /// Host terminals in-process via `TerminalManager` (isolated tests).
    #[default]
    Embedded,
    /// Connect to the profile's standalone `terminal-host` or spawn `<host_exe> terminal-host serve`.
    HostProxy { host_exe: PathBuf },
}

impl TerminalHostOptions {
    /// Default for `massorca service run` (`Service::start_checked`): uses `HostProxy` with the
    /// current executable unless `MASSORCA_TERMINAL_HOST=embedded` is explicitly requested.
    pub fn for_service_run() -> io::Result<Self> {
        if std::env::var_os(TERMINAL_HOST_ENV).is_some_and(|v| v == "embedded") {
            return Ok(Self::Embedded);
        }
        Ok(Self::HostProxy {
            host_exe: std::env::current_exe()?,
        })
    }

    /// Default for in-process `Service::start*` test entry points: uses `Embedded` unless
    /// `MASSORCA_TERMINAL_HOST=host` is explicitly set.
    #[must_use]
    pub fn for_in_process() -> Self {
        if std::env::var_os(TERMINAL_HOST_ENV).is_some_and(|v| v == "host")
            && let Ok(host_exe) = std::env::current_exe()
        {
            return Self::HostProxy { host_exe };
        }
        Self::Embedded
    }
}

/// The service's terminal facade: wraps a shared [`TerminalBackend`] (`LazyHost` in real service
/// runs, `Embedded` in unit tests) used by both plain terminals and `core-agents`.
///
/// In `HostProxy` mode, startup reattaches eagerly when a live per-profile `terminal-host` is
/// already running, and otherwise spawns it lazily on the first terminal `create`.
#[derive(Debug, Clone)]
pub struct ServerTerminals {
    backend: TerminalBackend,
    reattached_inventory: Arc<Vec<TerminalInventoryItem>>,
}

#[derive(Debug)]
struct LazyHostProxy {
    profile: Profile,
    host_exe: PathBuf,
    runtime: tokio::runtime::Handle,
    /// Serializes first-time host spawn on blocking threads; never acquired on async worker threads.
    spawn_guard: Mutex<()>,
    /// Short-lived lock guarding cached client and deferred theme; never held across I/O or `.await`.
    state: Mutex<LazyHostState>,
}

#[derive(Debug)]
struct LazyHostState {
    client: Option<HostTerminalClient>,
    theme: TerminalTheme,
}

impl LazyHostProxy {
    fn new(profile: Profile, host_exe: PathBuf, client: Option<HostTerminalClient>) -> Self {
        Self {
            profile,
            host_exe,
            runtime: tokio::runtime::Handle::current(),
            spawn_guard: Mutex::new(()),
            state: Mutex::new(LazyHostState {
                client,
                theme: TerminalTheme::Dark,
            }),
        }
    }
}

impl LazyHostBackend for LazyHostProxy {
    fn current_client(&self) -> Option<HostTerminalClient> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.client.as_ref().is_some_and(|c| !c.is_connected()) {
            state.client = None;
        }
        state.client.clone()
    }

    fn cached_theme(&self) -> TerminalTheme {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .theme
    }

    fn set_theme(&self, theme: TerminalTheme) {
        let client = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.theme = theme;
            if state.client.as_ref().is_some_and(|c| !c.is_connected()) {
                state.client = None;
            }
            state.client.clone()
        };
        if let Some(client) = client {
            client.queue_theme(theme);
        }
    }

    fn ensure_connected(&self) -> std::result::Result<HostTerminalClient, TerminalError> {
        if let Some(client) = self.current_client() {
            return Ok(client);
        }
        let _guard = self
            .spawn_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(client) = self.current_client() {
            return Ok(client);
        }
        let (client, _inventory) = self
            .runtime
            .block_on(connect_or_spawn_host(&self.profile, &self.host_exe))
            .map_err(|error| TerminalError::Spawn(error.to_string()))?;
        let theme = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.client = Some(client.clone());
            state.theme
        };
        client.queue_theme(theme);
        Ok(client)
    }
}

impl ServerTerminals {
    /// Builds an in-process embedded terminal backend (shared with `core-agents`).
    #[must_use]
    pub fn embedded(manager: TerminalManager) -> Self {
        Self {
            backend: TerminalBackend::Embedded(manager),
            reattached_inventory: Arc::new(Vec::new()),
        }
    }

    /// Reattaches immediately if a live compatible `terminal-host` already exists for `profile`,
    /// or configures lazy spawn via `massorca_process` on the first terminal `create`.
    pub async fn connect_or_spawn(
        profile: &Profile,
        host_exe: &Path,
    ) -> std::result::Result<Self, ServiceError> {
        let (client, inventory) =
            if let Some((client, inventory)) = try_connect_live(profile, None).await {
                log_reattached(profile, &inventory);
                prune_windows_runtime_dirs(profile, None).await;
                (Some(client), inventory)
            } else {
                (None, Vec::new())
            };
        Ok(Self {
            backend: TerminalBackend::lazy_host(Arc::new(LazyHostProxy::new(
                profile.clone(),
                host_exe.to_path_buf(),
                client,
            ))),
            reattached_inventory: Arc::new(inventory),
        })
    }

    #[must_use]
    pub fn backend(&self) -> &TerminalBackend {
        &self.backend
    }

    #[must_use]
    pub fn is_host_proxy(&self) -> bool {
        self.backend.is_host_proxy()
    }

    #[must_use]
    pub fn reattached_inventory(&self) -> &[TerminalInventoryItem] {
        &self.reattached_inventory
    }

    // ---- Sync API (safe from non-async / `spawn_blocking` threads) ----

    pub fn create(&self, spec: CreateSpec) -> std::result::Result<TerminalInfo, TerminalError> {
        self.backend.create(spec)
    }

    pub fn set_theme(&self, theme: TerminalTheme) {
        self.backend.set_theme(theme);
    }

    pub fn list(&self, workspace_id: Option<&str>) -> Vec<TerminalInfo> {
        self.backend.list(workspace_id)
    }

    pub fn inventory(
        &self,
        workspace_id: Option<&str>,
    ) -> std::result::Result<Vec<TerminalInventoryItem>, TerminalError> {
        self.backend.inventory(workspace_id)
    }

    pub fn get(&self, id: &str) -> std::result::Result<TerminalInfo, TerminalError> {
        self.backend.get(id)
    }

    pub fn input(&self, id: &str, bytes: &[u8]) -> std::result::Result<(), TerminalError> {
        self.backend.input(id, bytes)
    }

    pub fn resize(
        &self,
        id: &str,
        size: PtySize,
    ) -> std::result::Result<TerminalInfo, TerminalError> {
        self.backend.resize(id, size)
    }

    pub fn kill(&self, id: &str, force: bool) -> std::result::Result<TerminalInfo, TerminalError> {
        self.backend.kill(id, force)
    }

    pub fn close(&self, id: &str) -> std::result::Result<TerminalInfo, TerminalError> {
        self.backend.close(id)
    }

    pub fn wait_for_exit(
        &self,
        id: &str,
        duration: Duration,
    ) -> std::result::Result<ExitWait, TerminalError> {
        self.backend.wait_for_exit(id, duration)
    }

    pub fn attach(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> std::result::Result<BackendAttachment, TerminalError> {
        self.backend.attach(id, since, answers)
    }

    pub fn text(&self, id: &str) -> std::result::Result<String, TerminalError> {
        self.backend.text(id)
    }

    pub fn live_count(&self) -> usize {
        self.backend.live_count()
    }

    pub fn memory(&self, table: &ProcessTable) -> Vec<TerminalSample> {
        self.backend.memory(table)
    }

    pub fn member_pids(&self, table: &ProcessTable) -> Vec<TerminalMembers> {
        self.backend.member_pids(table)
    }

    pub fn still_members(&self, terminal_id: &str, pids: &[u32]) -> Vec<u32> {
        self.backend.still_members(terminal_id, pids)
    }

    /// Shuts down an embedded terminal manager; leaves a `HostProxy` external host untouched.
    pub fn shutdown(&self) {
        self.backend.shutdown();
    }

    // ---- Async API (safe from tokio runtime worker threads) ----

    pub async fn list_async(
        &self,
        workspace_id: Option<&str>,
    ) -> std::result::Result<Vec<TerminalInfo>, TerminalError> {
        self.backend.list_async(workspace_id).await
    }

    pub async fn get_async(&self, id: &str) -> std::result::Result<TerminalInfo, TerminalError> {
        self.backend.get_async(id).await
    }

    pub async fn live_count_async(&self) -> usize {
        self.backend.live_count_async().await
    }

    /// On shutdown: in `HostProxy` mode, calls `shutdown_if_empty` when attached so idle hosts exit
    /// cleanly while hosts with live terminals stay alive across `service restart`; embedded
    /// managers still shut down in-process terminals.
    pub async fn shutdown_async(&self) {
        if let Some(client) = self.backend.current_host_client() {
            match timeout(SHUTDOWN_TIMEOUT, client.shutdown_if_empty()).await {
                Ok(Ok(reply)) => {
                    tracing::info!(%reply, "terminal host shutdown_if_empty completed");
                }
                Ok(Err(error)) => {
                    tracing::warn!(%error, "terminal host shutdown_if_empty failed");
                }
                Err(_) => {
                    tracing::warn!("terminal host shutdown_if_empty timed out");
                }
            }
        }
        let this = self.clone();
        let _ = tokio::task::spawn_blocking(move || this.shutdown()).await;
    }
}

async fn connect_or_spawn_host(
    profile: &Profile,
    host_exe: &Path,
) -> std::result::Result<(HostTerminalClient, Vec<TerminalInventoryItem>), ServiceError> {
    if let Some((client, inventory)) = try_connect_live(profile, None).await {
        log_reattached(profile, &inventory);
        prune_windows_runtime_dirs(profile, None).await;
        return Ok((client, inventory));
    }

    let (launch_exe, staged_dir) = prepare_host_executable(profile, host_exe).await?;
    let deadline = Instant::now() + SPAWN_TIMEOUT;
    loop {
        let mut child = spawn_terminal_host(profile, &launch_exe)?;
        let child_pid = child.id();
        let mut already_running = false;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.code() == Some(ALREADY_RUNNING_EXIT_CODE) {
                        already_running = true;
                        break;
                    }
                    return Err(ServiceError::Io(io::Error::other(format!(
                        "terminal-host exited before accepting connections ({status})"
                    ))));
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(ServiceError::Io(io::Error::other(format!(
                        "failed polling terminal-host child: {error}"
                    ))));
                }
            }

            if let Some((client, inventory)) = try_connect_live(profile, Some(child_pid)).await {
                release_child(child);
                prune_windows_runtime_dirs(profile, staged_dir.as_deref()).await;
                tracing::info!(
                    profile = %profile.name(),
                    host_pid = child_pid,
                    host_exe = %launch_exe.display(),
                    terminals = inventory.len(),
                    "started and attached to terminal host"
                );
                return Ok((client, inventory));
            }
            sleep(POLL_INTERVAL).await;
        }

        if already_running {
            if let Some((client, inventory)) = try_connect_live(profile, None).await {
                log_reattached(profile, &inventory);
                prune_windows_runtime_dirs(profile, staged_dir.as_deref()).await;
                return Ok((client, inventory));
            }
            if Instant::now() < deadline {
                sleep(POLL_INTERVAL).await;
                continue;
            }
        }

        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
        return Err(ServiceError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for terminal-host to become ready",
        )));
    }
}

#[cfg(windows)]
async fn prepare_host_executable(
    profile: &Profile,
    host_exe: &Path,
) -> std::result::Result<(PathBuf, Option<PathBuf>), ServiceError> {
    let (p, src) = (profile.clone(), host_exe.to_path_buf());
    let staged = tokio::task::spawn_blocking(move || {
        massorca_core_terminal::host::windows_relocate::stage_host_binary(
            &p,
            &src,
            env!("CARGO_PKG_VERSION"),
        )
    })
    .await
    .map_err(io::Error::other)?;
    match staged {
        Ok(rel) => Ok((rel.executable, Some(rel.runtime_dir))),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(ServiceError::Io(e)),
        Err(e) => {
            tracing::warn!(%e, "Windows host relocation failed; using installed binary");
            Ok((host_exe.to_path_buf(), None))
        }
    }
}

#[cfg(not(windows))]
async fn prepare_host_executable(
    _: &Profile,
    host_exe: &Path,
) -> std::result::Result<(PathBuf, Option<PathBuf>), ServiceError> {
    Ok((host_exe.to_path_buf(), None))
}

#[cfg(windows)]
async fn prune_windows_runtime_dirs(profile: &Profile, staged_dir: Option<&Path>) {
    let (p, keep) = (profile.clone(), staged_dir.map(Path::to_path_buf));
    if let Ok(Err(e)) = tokio::task::spawn_blocking(move || {
        let refs: Vec<&Path> = keep.as_deref().into_iter().collect();
        massorca_core_terminal::host::windows_relocate::prune_unused_runtime_dirs(&p, &refs)
    })
    .await
    {
        tracing::warn!(%e, "failed pruning terminal-host runtime dirs");
    }
}

#[cfg(not(windows))]
async fn prune_windows_runtime_dirs(_: &Profile, _: Option<&Path>) {}

async fn try_connect_live(
    profile: &Profile,
    expected_pid: Option<u32>,
) -> Option<(HostTerminalClient, Vec<TerminalInventoryItem>)> {
    let manifest = read_manifest(profile).ok()?;
    if manifest.protocol != HOST_PROTOCOL_NAME {
        if expected_pid.is_none() {
            tracing::info!(
                profile = %profile.name(),
                found_protocol = %manifest.protocol,
                expected_protocol = HOST_PROTOCOL_NAME,
                "shutting down incompatible terminal host"
            );
            shutdown_incompatible_host(profile).await;
        }
        return None;
    }
    if let Some(pid) = expected_pid
        && manifest.pid != pid
    {
        return None;
    }
    let client = timeout(
        CONNECT_TIMEOUT,
        HostTerminalClient::connect(profile.clone()),
    )
    .await
    .ok()?
    .ok()?;
    timeout(CONNECT_TIMEOUT, client.ping()).await.ok()?.ok()?;
    let inventory = timeout(CONNECT_TIMEOUT, client.inventory(None))
        .await
        .ok()?
        .ok()?;
    let has_live = inventory
        .iter()
        .any(|item| item.info.state != TerminalState::Exited);
    if expected_pid.is_none() && !has_live && manifest.version != env!("CARGO_PKG_VERSION") {
        tracing::info!(
            profile = %profile.name(),
            host_version = %manifest.version,
            service_version = env!("CARGO_PKG_VERSION"),
            "replacing empty terminal host from previous version"
        );
        let _ = timeout(SHUTDOWN_TIMEOUT, client.shutdown_host()).await;
        wait_for_host_lock_release(profile).await;
        return None;
    }
    Some((client, inventory))
}

async fn shutdown_incompatible_host(profile: &Profile) {
    if let Ok(Ok(mut stream)) =
        timeout(CONNECT_TIMEOUT, connect_authenticated_any_protocol(profile)).await
    {
        let _ = timeout(SHUTDOWN_TIMEOUT, send_request(&mut stream, "shutdown")).await;
        wait_for_host_lock_release(profile).await;
    }
}

async fn wait_for_host_lock_release(profile: &Profile) {
    let lock_path = profile.dir().join("terminal-host.lock");
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    while Instant::now() < deadline {
        let p = lock_path.clone();
        let free =
            tokio::task::spawn_blocking(move || match OpenOptions::new().read(true).open(p) {
                Ok(file) => file.try_lock().is_ok(),
                Err(_) => true,
            })
            .await
            .unwrap_or(true);
        if free {
            return;
        }
        sleep(POLL_INTERVAL).await;
    }
}

#[cfg(windows)]
fn spawn_terminal_host(
    profile: &Profile,
    host_exe: &Path,
) -> std::result::Result<Child, ServiceError> {
    massorca_core_terminal::host::spawn_windows::spawn_host_detached(profile, host_exe).map_err(
        |error| {
            ServiceError::Io(io::Error::other(format!(
                "failed to spawn terminal-host {}: {error}",
                host_exe.display()
            )))
        },
    )
}

#[cfg(not(windows))]
fn spawn_terminal_host(
    profile: &Profile,
    host_exe: &Path,
) -> std::result::Result<Child, ServiceError> {
    let mut cmd = massorca_process::command(host_exe);
    cmd.args([
        "--json",
        "--profile",
        profile.name(),
        "terminal-host",
        "serve",
    ])
    .env("MASSORCA_HOME", profile.home())
    .current_dir(profile.dir());
    massorca_process::spawn_detached_setsid(&mut cmd).map_err(|error| {
        ServiceError::Io(io::Error::other(format!(
            "failed to spawn terminal-host {}: {error}",
            host_exe.display()
        )))
    })
}

fn log_reattached(profile: &Profile, inventory: &[TerminalInventoryItem]) {
    tracing::info!(
        profile = %profile.name(),
        terminals = inventory.len(),
        "reattached to live terminal host"
    );
    for item in inventory {
        tracing::info!(
            terminal = %item.info.id,
            workspace_id = %item.info.workspace_id,
            holds_secrets = item.info.holds_secrets,
            cols = item.info.cols,
            rows = item.info.rows,
            title = item.info.title.as_deref().unwrap_or(""),
            offset_start = item.offsets.start,
            offset_end = item.offsets.end,
            "reattached terminal inventory item"
        );
    }
}

#[cfg(unix)]
fn release_child(mut child: Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(windows)]
fn release_child(child: Child) {
    drop(child);
}
