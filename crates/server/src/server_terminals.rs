//! Service terminal backend wiring: connects to or spawns the per-profile `terminal-host`
//! (`TerminalBackend::HostProxy`) for real service runs, or runs `TerminalBackend::Embedded`
//! for isolated in-process tests (decision 0240).

use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use massorca_core_terminal::host::{HOST_PROTOCOL_NAME, HostTerminalClient, read_manifest};
use massorca_core_terminal::pty::PtySize;
use massorca_core_terminal::{
    BackendAttachment, CreateSpec, ExitWait, QueryAnswers, TerminalBackend, TerminalError,
    TerminalInfo, TerminalInventoryItem, TerminalManager, TerminalMembers, TerminalSample,
    TerminalTheme,
};
use massorca_host_stats::ProcessTable;
use massorca_profile::Profile;
use tokio::time::{Instant, sleep, timeout};

use crate::error::ServiceError;

/// Environment override (`embedded` or `host`) for how `massorca-server` hosts plain terminals.
pub const TERMINAL_HOST_ENV: &str = "MASSORCA_TERMINAL_HOST";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const SPAWN_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const ALREADY_RUNNING_EXIT_CODE: i32 = 3;

/// Selects how the service hosts plain terminals (decision 0240).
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

/// The service's terminal facade: delegates plain terminals to [`TerminalBackend`] (`HostProxy` in
/// real service runs, `Embedded` in unit tests) while keeping an optional embedded
/// [`TerminalManager`] for `core-agents` until `I5-6` migrates agents onto `TerminalBackend`.
///
/// In `HostProxy` mode, startup reattaches eagerly when a live per-profile `terminal-host` is
/// already running, and otherwise spawns it lazily on the first terminal `create`.
#[derive(Debug, Clone)]
pub struct ServerTerminals {
    primary: PrimaryBackend,
    agent_embedded: Option<TerminalManager>,
    reattached_inventory: Arc<Vec<TerminalInventoryItem>>,
}

#[derive(Debug, Clone)]
enum PrimaryBackend {
    Embedded(TerminalManager),
    HostProxy(Arc<LazyHostProxy>),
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
    theme: Option<TerminalTheme>,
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
                theme: None,
            }),
        }
    }

    fn current_client(&self) -> Option<HostTerminalClient> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .client
            .clone()
    }

    fn set_theme(&self, theme: TerminalTheme) {
        let client = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.theme = Some(theme);
            state.client.clone()
        };
        if let Some(client) = client {
            TerminalBackend::HostProxy(client).set_theme(theme);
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
        if let Some(theme) = theme {
            TerminalBackend::HostProxy(client.clone()).set_theme(theme);
        }
        Ok(client)
    }
}

impl ServerTerminals {
    /// Builds an in-process embedded terminal backend (shared with `core-agents`).
    #[must_use]
    pub fn embedded(manager: TerminalManager) -> Self {
        Self {
            primary: PrimaryBackend::Embedded(manager),
            agent_embedded: None,
            reattached_inventory: Arc::new(Vec::new()),
        }
    }

    /// Reattaches immediately if a live `terminal-host` already exists for `profile`, or configures
    /// lazy spawn via `massorca_process` on the first terminal `create`.
    pub async fn connect_or_spawn(
        profile: &Profile,
        host_exe: &Path,
        agent_embedded: TerminalManager,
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
            primary: PrimaryBackend::HostProxy(Arc::new(LazyHostProxy::new(
                profile.clone(),
                host_exe.to_path_buf(),
                client,
            ))),
            agent_embedded: Some(agent_embedded),
            reattached_inventory: Arc::new(inventory),
        })
    }

    #[must_use]
    pub fn is_host_proxy(&self) -> bool {
        matches!(self.primary, PrimaryBackend::HostProxy(_))
    }

    #[must_use]
    pub fn reattached_inventory(&self) -> &[TerminalInventoryItem] {
        &self.reattached_inventory
    }

    fn primary_backend(&self) -> Option<TerminalBackend> {
        match &self.primary {
            PrimaryBackend::Embedded(mgr) => Some(TerminalBackend::Embedded(mgr.clone())),
            PrimaryBackend::HostProxy(lazy) => {
                lazy.current_client().map(TerminalBackend::HostProxy)
            }
        }
    }

    // ---- Sync API (safe from non-async / `spawn_blocking` threads) ----

    pub fn create(&self, spec: CreateSpec) -> std::result::Result<TerminalInfo, TerminalError> {
        let backend = match &self.primary {
            PrimaryBackend::Embedded(mgr) => TerminalBackend::Embedded(mgr.clone()),
            PrimaryBackend::HostProxy(lazy) => TerminalBackend::HostProxy(lazy.ensure_connected()?),
        };
        backend.create(spec)
    }

    pub fn set_theme(&self, theme: TerminalTheme) {
        match &self.primary {
            PrimaryBackend::Embedded(mgr) => mgr.set_theme(theme),
            PrimaryBackend::HostProxy(lazy) => lazy.set_theme(theme),
        }
        if let Some(mgr) = &self.agent_embedded {
            mgr.set_theme(theme);
        }
    }

    pub fn list(&self, workspace_id: Option<&str>) -> Vec<TerminalInfo> {
        let mut items = self
            .primary_backend()
            .map_or_else(Vec::new, |backend| backend.list(workspace_id));
        if let Some(mgr) = &self.agent_embedded {
            items.extend(mgr.list(workspace_id));
            items.sort_by(|a, b| {
                a.created_at_ms
                    .cmp(&b.created_at_ms)
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        items
    }

    pub fn inventory(
        &self,
        workspace_id: Option<&str>,
    ) -> std::result::Result<Vec<TerminalInventoryItem>, TerminalError> {
        let mut items = match self.primary_backend() {
            Some(backend) => backend.inventory(workspace_id)?,
            None => Vec::new(),
        };
        if let Some(mgr) = &self.agent_embedded {
            items.extend(mgr.inventory(workspace_id));
            items.sort_by(|a, b| {
                a.info
                    .created_at_ms
                    .cmp(&b.info.created_at_ms)
                    .then_with(|| a.info.id.cmp(&b.info.id))
            });
        }
        Ok(items)
    }

    pub fn get(&self, id: &str) -> std::result::Result<TerminalInfo, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && let Ok(info) = mgr.get(id)
        {
            return Ok(info);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .get(id)
    }

    pub fn input(&self, id: &str, bytes: &[u8]) -> std::result::Result<(), TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr.input(id, bytes);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .input(id, bytes)
    }

    pub fn resize(
        &self,
        id: &str,
        size: PtySize,
    ) -> std::result::Result<TerminalInfo, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr.resize(id, size);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .resize(id, size)
    }

    pub fn kill(&self, id: &str, force: bool) -> std::result::Result<TerminalInfo, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr.kill(id, force);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .kill(id, force)
    }

    pub fn close(&self, id: &str) -> std::result::Result<TerminalInfo, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr.close(id);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .close(id)
    }

    pub fn wait_for_exit(
        &self,
        id: &str,
        duration: Duration,
    ) -> std::result::Result<ExitWait, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr.wait_for_exit(id, duration);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .wait_for_exit(id, duration)
    }

    pub fn attach(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> std::result::Result<BackendAttachment, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr
                .attach(id, since, answers)
                .map(BackendAttachment::Embedded);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .attach(id, since, answers)
    }

    pub fn text(&self, id: &str) -> std::result::Result<String, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(id).is_ok()
        {
            return mgr.text(id);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .text(id)
    }

    pub fn live_count(&self) -> usize {
        self.primary_backend()
            .map_or(0, |backend| backend.live_count())
            + self
                .agent_embedded
                .as_ref()
                .map_or(0, TerminalManager::live_count)
    }

    pub fn memory(&self, table: &ProcessTable) -> Vec<TerminalSample> {
        let mut samples = self
            .primary_backend()
            .map_or_else(Vec::new, |backend| backend.memory(table));
        if let Some(mgr) = &self.agent_embedded {
            samples.extend(mgr.memory(table));
        }
        samples
    }

    pub fn member_pids(&self, table: &ProcessTable) -> Vec<TerminalMembers> {
        let mut members = self
            .primary_backend()
            .map_or_else(Vec::new, |backend| backend.member_pids(table));
        if let Some(mgr) = &self.agent_embedded {
            members.extend(mgr.member_pids(table));
        }
        members
    }

    pub fn still_members(&self, terminal_id: &str, pids: &[u32]) -> Vec<u32> {
        if let Some(mgr) = &self.agent_embedded
            && mgr.get(terminal_id).is_ok()
        {
            return mgr.still_members(terminal_id, pids);
        }
        self.primary_backend()
            .map_or_else(Vec::new, |backend| backend.still_members(terminal_id, pids))
    }

    /// Shuts down embedded terminal managers; leaves a `HostProxy` external host untouched.
    pub fn shutdown(&self) {
        if let PrimaryBackend::Embedded(mgr) = &self.primary {
            mgr.shutdown();
        }
        if let Some(mgr) = &self.agent_embedded {
            mgr.shutdown();
        }
    }

    // ---- Async API (safe from tokio runtime worker threads) ----

    pub async fn list_async(
        &self,
        workspace_id: Option<&str>,
    ) -> std::result::Result<Vec<TerminalInfo>, TerminalError> {
        let mut items = match self.primary_backend() {
            Some(backend) => backend.list_async(workspace_id).await?,
            None => Vec::new(),
        };
        if let Some(mgr) = &self.agent_embedded {
            items.extend(mgr.list(workspace_id));
            items.sort_by(|a, b| {
                a.created_at_ms
                    .cmp(&b.created_at_ms)
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        Ok(items)
    }

    pub async fn get_async(&self, id: &str) -> std::result::Result<TerminalInfo, TerminalError> {
        if let Some(mgr) = &self.agent_embedded
            && let Ok(info) = mgr.get(id)
        {
            return Ok(info);
        }
        self.primary_backend()
            .ok_or(TerminalError::NotFound)?
            .get_async(id)
            .await
    }

    pub async fn live_count_async(&self) -> usize {
        let primary = match self.primary_backend() {
            Some(TerminalBackend::Embedded(mgr)) => mgr.live_count(),
            Some(TerminalBackend::HostProxy(client)) => client.live_count().await.unwrap_or(0),
            None => 0,
        };
        primary
            + self
                .agent_embedded
                .as_ref()
                .map_or(0, TerminalManager::live_count)
    }

    /// On shutdown: in `HostProxy` mode, calls `shutdown_if_empty` when attached so idle hosts exit
    /// cleanly while hosts with live terminals stay alive across `service restart`; embedded
    /// managers still shut down in-process terminals.
    pub async fn shutdown_async(&self) {
        if let PrimaryBackend::HostProxy(lazy) = &self.primary
            && let Some(client) = lazy.current_client()
        {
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
    Some((client, inventory))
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
