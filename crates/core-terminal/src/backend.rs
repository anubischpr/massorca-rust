//! Unified terminal backend: embedded in-process [`TerminalManager`], connected
//! [`HostTerminalClient`], or lazy [`LazyHostBackend`] connector.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use massorca_host_stats::ProcessTable;

use crate::attach::{AttachItem, Attachment, QueryAnswers};
use crate::host::{HostAttachment, HostTerminalClient};
use crate::manager::{
    CreateSpec, ExitWait, Result, TerminalError, TerminalInfo, TerminalInventoryItem,
    TerminalManager, TerminalMembers, TerminalSample, TerminalTheme,
};
use crate::pty::PtySize;
use crate::readiness::{ReadinessState, ReadyWait, StartupSpec};

/// Lazy host proxy connector used by [`TerminalBackend::LazyHost`] so `terminal-host` is
/// attached eagerly when already live and spawned lazily on the first `create`.
pub trait LazyHostBackend: fmt::Debug + Send + Sync {
    /// Returns the active host client when connected, or `None` if no host has been spawned yet.
    fn current_client(&self) -> Option<HostTerminalClient>;
    /// Connects to a live host or spawns one on demand (sync/blocking thread safe).
    fn ensure_connected(&self) -> Result<HostTerminalClient>;
    /// Returns the last requested or observed theme before any host connection exists.
    fn cached_theme(&self) -> TerminalTheme;
    /// Stores the theme and forwards it immediately when a host connection exists.
    fn set_theme(&self, theme: TerminalTheme);
}

/// Attachment stream over either an embedded [`TerminalManager`] or a proxied host connection.
#[derive(Debug)]
pub enum BackendAttachment {
    Embedded(Attachment),
    HostProxy(HostAttachment),
}

impl BackendAttachment {
    pub fn offset(&self) -> u64 {
        match self {
            Self::Embedded(a) => a.offset(),
            Self::HostProxy(a) => a.offset(),
        }
    }

    /// Cancel-safe: yields `None` after `Exited` or end of stream.
    pub async fn next(&mut self) -> Option<AttachItem> {
        match self {
            Self::Embedded(a) => a.next().await,
            Self::HostProxy(a) => a.next().await,
        }
    }
}

/// Terminal backend exposed to the service and core-agents (`Embedded` for fast unit tests,
/// `HostProxy` / `LazyHost` for host IPC).
#[derive(Debug, Clone)]
pub enum TerminalBackend {
    Embedded(TerminalManager),
    HostProxy(HostTerminalClient),
    LazyHost(Arc<dyn LazyHostBackend>),
}

impl From<TerminalManager> for TerminalBackend {
    fn from(manager: TerminalManager) -> Self {
        Self::Embedded(manager)
    }
}

impl From<HostTerminalClient> for TerminalBackend {
    fn from(client: HostTerminalClient) -> Self {
        Self::HostProxy(client)
    }
}

enum ResolvedBackend<'a> {
    Embedded(&'a TerminalManager),
    Host(HostTerminalClient),
    Disconnected,
}

impl TerminalBackend {
    pub fn embedded(manager: TerminalManager) -> Self {
        Self::Embedded(manager)
    }

    pub fn host_proxy(client: HostTerminalClient) -> Self {
        Self::HostProxy(client)
    }

    pub fn lazy_host(connector: Arc<dyn LazyHostBackend>) -> Self {
        Self::LazyHost(connector)
    }

    pub fn as_embedded(&self) -> Option<&TerminalManager> {
        match self {
            Self::Embedded(m) => Some(m),
            Self::HostProxy(_) | Self::LazyHost(_) => None,
        }
    }

    pub fn as_host_proxy(&self) -> Option<&HostTerminalClient> {
        match self {
            Self::HostProxy(c) => Some(c),
            Self::Embedded(_) | Self::LazyHost(_) => None,
        }
    }

    pub fn current_host_client(&self) -> Option<HostTerminalClient> {
        match self {
            Self::Embedded(_) => None,
            Self::HostProxy(c) => Some(c.clone()),
            Self::LazyHost(l) => l.current_client(),
        }
    }

    pub fn is_host_proxy(&self) -> bool {
        matches!(self, Self::HostProxy(_) | Self::LazyHost(_))
    }

    /// Whether a `HostProxy` / `LazyHost` backend currently holds a live connection to the host.
    pub fn has_live_host(&self) -> bool {
        match self {
            Self::Embedded(_) => true,
            Self::HostProxy(c) => c.is_connected(),
            Self::LazyHost(l) => l.current_client().is_some_and(|c| c.is_connected()),
        }
    }

    fn resolve(&self) -> ResolvedBackend<'_> {
        match self {
            Self::Embedded(m) => ResolvedBackend::Embedded(m),
            Self::HostProxy(c) => ResolvedBackend::Host(c.clone()),
            Self::LazyHost(l) => l
                .current_client()
                .map_or(ResolvedBackend::Disconnected, ResolvedBackend::Host),
        }
    }

    fn ensure_host_client(&self) -> Result<Option<HostTerminalClient>> {
        match self {
            Self::Embedded(_) => Ok(None),
            Self::HostProxy(c) => Ok(Some(c.clone())),
            Self::LazyHost(l) => l.ensure_connected().map(Some),
        }
    }

    // ---- Sync API (safe from non-async / `spawn_blocking` threads) ----

    pub fn theme(&self) -> TerminalTheme {
        match self {
            Self::Embedded(m) => m.theme(),
            Self::HostProxy(c) => c.block_on(c.theme()).unwrap_or_else(|_| c.cached_theme()),
            Self::LazyHost(l) => l
                .current_client()
                .and_then(|c| c.block_on(c.theme()).ok())
                .unwrap_or_else(|| l.cached_theme()),
        }
    }

    pub fn set_theme(&self, theme: TerminalTheme) {
        match self {
            Self::Embedded(m) => m.set_theme(theme),
            Self::HostProxy(c) => c.queue_theme(theme),
            Self::LazyHost(l) => l.set_theme(theme),
        }
    }

    pub fn create(&self, spec: CreateSpec) -> Result<TerminalInfo> {
        self.create_with_startup(spec, None)
    }

    pub fn create_with_startup(
        &self,
        spec: CreateSpec,
        startup: Option<StartupSpec>,
    ) -> Result<TerminalInfo> {
        match self.ensure_host_client()? {
            None => match self {
                Self::Embedded(m) => m.create_with_startup(spec, startup),
                _ => Err(TerminalError::NotFound),
            },
            Some(c) => c.block_on(c.create_with_startup(&spec, startup.as_ref())),
        }
    }

    pub fn list(&self, workspace_id: Option<&str>) -> Vec<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.list(workspace_id),
            ResolvedBackend::Host(c) => c.block_on(c.list(workspace_id)).unwrap_or_default(),
            ResolvedBackend::Disconnected => Vec::new(),
        }
    }

    pub fn try_list(&self, workspace_id: Option<&str>) -> Result<Vec<TerminalInfo>> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => Ok(m.list(workspace_id)),
            ResolvedBackend::Host(c) => c.block_on(c.list(workspace_id)),
            ResolvedBackend::Disconnected => Ok(Vec::new()),
        }
    }

    pub fn inventory(&self, workspace_id: Option<&str>) -> Result<Vec<TerminalInventoryItem>> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => Ok(m.inventory(workspace_id)),
            ResolvedBackend::Host(c) => c.block_on(c.inventory(workspace_id)),
            ResolvedBackend::Disconnected => Ok(Vec::new()),
        }
    }

    pub fn get(&self, id: &str) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.get(id),
            ResolvedBackend::Host(c) => c.block_on(c.get(id)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn input(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.input(id, bytes),
            ResolvedBackend::Host(c) => c.block_on(c.input(id, bytes)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn query_reply(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.input(id, bytes),
            ResolvedBackend::Host(c) => c.block_on(c.query_reply(id, bytes)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn resize(&self, id: &str, size: PtySize) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.resize(id, size),
            ResolvedBackend::Host(c) => c.block_on(c.resize(id, size)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn kill(&self, id: &str, force: bool) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.kill(id, force),
            ResolvedBackend::Host(c) => c.block_on(c.kill(id, force)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn pin(&self, id: &str, pinned: bool) -> Result<()> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.pin(id, pinned),
            ResolvedBackend::Host(c) => c.block_on(c.pin(id, pinned)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn text(&self, id: &str) -> Result<String> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.text(id),
            ResolvedBackend::Host(c) => c.block_on(c.text(id)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn visible_text(&self, id: &str) -> Result<String> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.visible_text(id),
            ResolvedBackend::Host(c) => c.block_on(c.visible_text(id)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn close(&self, id: &str) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.close(id),
            ResolvedBackend::Host(c) => c.block_on(c.close(id)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn wait_for_exit(&self, id: &str, timeout: Duration) -> Result<ExitWait> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.wait_for_exit(id, timeout),
            ResolvedBackend::Host(c) => c.block_on(c.wait_for_exit(id, timeout)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn readiness(&self, id: &str) -> Result<ReadinessState> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.readiness(id),
            ResolvedBackend::Host(c) => c.block_on(c.readiness(id)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn wait_for_ready(&self, id: &str, timeout: Duration) -> Result<ReadyWait> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.wait_for_ready(id, timeout),
            ResolvedBackend::Host(c) => c.block_on(c.wait_for_ready(id, timeout)),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub fn attach(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<BackendAttachment> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m
                .attach(id, since, answers)
                .map(BackendAttachment::Embedded),
            ResolvedBackend::Host(c) => c
                .block_on(c.attach(id, since, answers))
                .map(BackendAttachment::HostProxy),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    /// Shuts down an embedded manager; leaves an external host alive so terminals survive service restarts.
    pub fn shutdown(&self) {
        if let Self::Embedded(m) = self {
            m.shutdown();
        }
    }

    pub fn live_count(&self) -> usize {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.live_count(),
            ResolvedBackend::Host(c) => c.block_on(c.live_count()).unwrap_or(0),
            ResolvedBackend::Disconnected => 0,
        }
    }

    pub fn memory(&self, table: &ProcessTable) -> Vec<TerminalSample> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.memory(table),
            ResolvedBackend::Host(c) => c.block_on(c.memory()).unwrap_or_default(),
            ResolvedBackend::Disconnected => Vec::new(),
        }
    }

    pub fn member_pids(&self, table: &ProcessTable) -> Vec<TerminalMembers> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.member_pids(table),
            ResolvedBackend::Host(c) => c.block_on(c.member_pids()).unwrap_or_default(),
            ResolvedBackend::Disconnected => Vec::new(),
        }
    }

    pub fn still_members(&self, terminal_id: &str, pids: &[u32]) -> Vec<u32> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.still_members(terminal_id, pids),
            ResolvedBackend::Host(c) => c
                .block_on(c.still_members(terminal_id, pids))
                .unwrap_or_default(),
            ResolvedBackend::Disconnected => Vec::new(),
        }
    }

    // ---- Async API (non-blocking on async runtime threads) ----

    pub async fn create_async(&self, spec: CreateSpec) -> Result<TerminalInfo> {
        self.create_with_startup_async(spec, None).await
    }

    pub async fn create_with_startup_async(
        &self,
        spec: CreateSpec,
        startup: Option<StartupSpec>,
    ) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => {
                let m = m.clone();
                on_blocking(move || m.create_with_startup(spec, startup)).await
            }
            Self::HostProxy(c) => c.create_with_startup(&spec, startup.as_ref()).await,
            Self::LazyHost(l) => {
                let l = Arc::clone(l);
                let c = on_blocking(move || l.ensure_connected()).await?;
                c.create_with_startup(&spec, startup.as_ref()).await
            }
        }
    }

    pub async fn list_async(&self, workspace_id: Option<&str>) -> Result<Vec<TerminalInfo>> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => Ok(m.list(workspace_id)),
            ResolvedBackend::Host(c) => c.list(workspace_id).await,
            ResolvedBackend::Disconnected => Ok(Vec::new()),
        }
    }

    pub async fn inventory_async(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<TerminalInventoryItem>> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => Ok(m.inventory(workspace_id)),
            ResolvedBackend::Host(c) => c.inventory(workspace_id).await,
            ResolvedBackend::Disconnected => Ok(Vec::new()),
        }
    }

    pub async fn get_async(&self, id: &str) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.get(id),
            ResolvedBackend::Host(c) => c.get(id).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn input_async(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id, bytes) = (m.clone(), id.to_owned(), bytes.to_vec());
                on_blocking(move || m.input(&id, &bytes)).await
            }
            ResolvedBackend::Host(c) => c.input(id, bytes).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn query_reply_async(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id, bytes) = (m.clone(), id.to_owned(), bytes.to_vec());
                on_blocking(move || m.input(&id, &bytes)).await
            }
            ResolvedBackend::Host(c) => c.query_reply(id, bytes).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn resize_async(&self, id: &str, size: PtySize) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.resize(&id, size)).await
            }
            ResolvedBackend::Host(c) => c.resize(id, size).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn kill_async(&self, id: &str, force: bool) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.kill(&id, force)).await
            }
            ResolvedBackend::Host(c) => c.kill(id, force).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn close_async(&self, id: &str) -> Result<TerminalInfo> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.close(&id)).await
            }
            ResolvedBackend::Host(c) => c.close(id).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn wait_for_exit_async(&self, id: &str, timeout: Duration) -> Result<ExitWait> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.wait_for_exit(&id, timeout)).await
            }
            ResolvedBackend::Host(c) => c.wait_for_exit(id, timeout).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn readiness_async(&self, id: &str) -> Result<ReadinessState> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.readiness(id),
            ResolvedBackend::Host(c) => c.readiness(id).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn wait_for_ready_async(&self, id: &str, timeout: Duration) -> Result<ReadyWait> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.wait_for_ready(&id, timeout)).await
            }
            ResolvedBackend::Host(c) => c.wait_for_ready(id, timeout).await,
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn theme_async(&self) -> Result<TerminalTheme> {
        match self {
            Self::Embedded(m) => Ok(m.theme()),
            Self::HostProxy(c) => c.theme().await,
            Self::LazyHost(l) => match l.current_client() {
                Some(c) => c.theme().await,
                None => Ok(l.cached_theme()),
            },
        }
    }

    pub async fn set_theme_async(&self, theme: TerminalTheme) -> Result<()> {
        match self {
            Self::Embedded(m) => {
                m.set_theme(theme);
                Ok(())
            }
            Self::HostProxy(c) => c.set_theme(theme).await,
            Self::LazyHost(l) => {
                l.set_theme(theme);
                if let Some(c) = l.current_client() {
                    c.set_theme(theme).await?;
                }
                Ok(())
            }
        }
    }

    pub async fn attach_async(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<BackendAttachment> {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.attach(&id, since, answers))
                    .await
                    .map(BackendAttachment::Embedded)
            }
            ResolvedBackend::Host(c) => c
                .attach(id, since, answers)
                .await
                .map(BackendAttachment::HostProxy),
            ResolvedBackend::Disconnected => Err(TerminalError::NotFound),
        }
    }

    pub async fn live_count_async(&self) -> usize {
        match self.resolve() {
            ResolvedBackend::Embedded(m) => m.live_count(),
            ResolvedBackend::Host(c) => c.live_count().await.unwrap_or(0),
            ResolvedBackend::Disconnected => 0,
        }
    }
}

async fn on_blocking<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| crate::TerminalError::Io(std::io::Error::other(e)))?
}
