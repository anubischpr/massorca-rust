//! Unified terminal backend: embedded in-process [`TerminalManager`] or remote [`HostTerminalClient`].

use std::time::Duration;

use massorca_host_stats::ProcessTable;

use crate::attach::{AttachItem, Attachment, QueryAnswers};
use crate::host::{HostAttachment, HostTerminalClient};
use crate::manager::{
    CreateSpec, ExitWait, Result, TerminalInfo, TerminalInventoryItem, TerminalManager,
    TerminalMembers, TerminalSample, TerminalTheme,
};
use crate::pty::PtySize;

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

/// Terminal backend exposed to the service (`Embedded` for fast unit tests, `HostProxy` for host IPC).
#[derive(Debug, Clone)]
pub enum TerminalBackend {
    Embedded(TerminalManager),
    HostProxy(HostTerminalClient),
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

impl TerminalBackend {
    pub fn embedded(manager: TerminalManager) -> Self {
        Self::Embedded(manager)
    }

    pub fn host_proxy(client: HostTerminalClient) -> Self {
        Self::HostProxy(client)
    }

    pub fn as_embedded(&self) -> Option<&TerminalManager> {
        match self {
            Self::Embedded(m) => Some(m),
            Self::HostProxy(_) => None,
        }
    }

    pub fn as_host_proxy(&self) -> Option<&HostTerminalClient> {
        match self {
            Self::Embedded(_) => None,
            Self::HostProxy(c) => Some(c),
        }
    }

    pub fn is_host_proxy(&self) -> bool {
        matches!(self, Self::HostProxy(_))
    }

    // ---- Sync API (safe from non-async / `spawn_blocking` threads) ----

    pub fn theme(&self) -> TerminalTheme {
        match self {
            Self::Embedded(m) => m.theme(),
            Self::HostProxy(c) => c.block_on(c.theme()).unwrap_or_else(|_| c.cached_theme()),
        }
    }

    pub fn set_theme(&self, theme: TerminalTheme) {
        match self {
            Self::Embedded(m) => m.set_theme(theme),
            Self::HostProxy(c) => c.queue_theme(theme),
        }
    }

    pub fn create(&self, spec: CreateSpec) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.create(spec),
            Self::HostProxy(c) => c.block_on(c.create(&spec)),
        }
    }

    pub fn list(&self, workspace_id: Option<&str>) -> Vec<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.list(workspace_id),
            Self::HostProxy(c) => c.block_on(c.list(workspace_id)).unwrap_or_default(),
        }
    }

    pub fn try_list(&self, workspace_id: Option<&str>) -> Result<Vec<TerminalInfo>> {
        match self {
            Self::Embedded(m) => Ok(m.list(workspace_id)),
            Self::HostProxy(c) => c.block_on(c.list(workspace_id)),
        }
    }

    pub fn inventory(&self, workspace_id: Option<&str>) -> Result<Vec<TerminalInventoryItem>> {
        match self {
            Self::Embedded(m) => Ok(m.inventory(workspace_id)),
            Self::HostProxy(c) => c.block_on(c.inventory(workspace_id)),
        }
    }

    pub fn get(&self, id: &str) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.get(id),
            Self::HostProxy(c) => c.block_on(c.get(id)),
        }
    }

    pub fn input(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Embedded(m) => m.input(id, bytes),
            Self::HostProxy(c) => c.block_on(c.input(id, bytes)),
        }
    }

    pub fn query_reply(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Embedded(m) => m.input(id, bytes),
            Self::HostProxy(c) => c.block_on(c.query_reply(id, bytes)),
        }
    }

    pub fn resize(&self, id: &str, size: PtySize) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.resize(id, size),
            Self::HostProxy(c) => c.block_on(c.resize(id, size)),
        }
    }

    pub fn kill(&self, id: &str, force: bool) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.kill(id, force),
            Self::HostProxy(c) => c.block_on(c.kill(id, force)),
        }
    }

    pub fn pin(&self, id: &str, pinned: bool) -> Result<()> {
        match self {
            Self::Embedded(m) => m.pin(id, pinned),
            Self::HostProxy(c) => c.block_on(c.pin(id, pinned)),
        }
    }

    pub fn text(&self, id: &str) -> Result<String> {
        match self {
            Self::Embedded(m) => m.text(id),
            Self::HostProxy(c) => c.block_on(c.text(id)),
        }
    }

    pub fn visible_text(&self, id: &str) -> Result<String> {
        match self {
            Self::Embedded(m) => m.visible_text(id),
            Self::HostProxy(c) => c.block_on(c.visible_text(id)),
        }
    }

    pub fn close(&self, id: &str) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.close(id),
            Self::HostProxy(c) => c.block_on(c.close(id)),
        }
    }

    pub fn wait_for_exit(&self, id: &str, timeout: Duration) -> Result<ExitWait> {
        match self {
            Self::Embedded(m) => m.wait_for_exit(id, timeout),
            Self::HostProxy(c) => c.block_on(c.wait_for_exit(id, timeout)),
        }
    }

    pub fn attach(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<BackendAttachment> {
        match self {
            Self::Embedded(m) => m
                .attach(id, since, answers)
                .map(BackendAttachment::Embedded),
            Self::HostProxy(c) => c
                .block_on(c.attach(id, since, answers))
                .map(BackendAttachment::HostProxy),
        }
    }

    /// Shuts down an embedded manager; leaves an external host alive so terminals survive service restarts.
    pub fn shutdown(&self) {
        if let Self::Embedded(m) = self {
            m.shutdown();
        }
    }

    pub fn live_count(&self) -> usize {
        match self {
            Self::Embedded(m) => m.live_count(),
            Self::HostProxy(c) => c.block_on(c.live_count()).unwrap_or(0),
        }
    }

    pub fn memory(&self, table: &ProcessTable) -> Vec<TerminalSample> {
        match self {
            Self::Embedded(m) => m.memory(table),
            Self::HostProxy(c) => c.block_on(c.memory()).unwrap_or_default(),
        }
    }

    pub fn member_pids(&self, table: &ProcessTable) -> Vec<TerminalMembers> {
        match self {
            Self::Embedded(m) => m.member_pids(table),
            Self::HostProxy(c) => c.block_on(c.member_pids()).unwrap_or_default(),
        }
    }

    pub fn still_members(&self, terminal_id: &str, pids: &[u32]) -> Vec<u32> {
        match self {
            Self::Embedded(m) => m.still_members(terminal_id, pids),
            Self::HostProxy(c) => c
                .block_on(c.still_members(terminal_id, pids))
                .unwrap_or_default(),
        }
    }

    // ---- Async API (non-blocking on async runtime threads) ----

    pub async fn create_async(&self, spec: CreateSpec) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => {
                let m = m.clone();
                on_blocking(move || m.create(spec)).await
            }
            Self::HostProxy(c) => c.create(&spec).await,
        }
    }

    pub async fn list_async(&self, workspace_id: Option<&str>) -> Result<Vec<TerminalInfo>> {
        match self {
            Self::Embedded(m) => Ok(m.list(workspace_id)),
            Self::HostProxy(c) => c.list(workspace_id).await,
        }
    }

    pub async fn inventory_async(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<TerminalInventoryItem>> {
        match self {
            Self::Embedded(m) => Ok(m.inventory(workspace_id)),
            Self::HostProxy(c) => c.inventory(workspace_id).await,
        }
    }

    pub async fn get_async(&self, id: &str) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => m.get(id),
            Self::HostProxy(c) => c.get(id).await,
        }
    }

    pub async fn input_async(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Embedded(m) => {
                let (m, id, bytes) = (m.clone(), id.to_owned(), bytes.to_vec());
                on_blocking(move || m.input(&id, &bytes)).await
            }
            Self::HostProxy(c) => c.input(id, bytes).await,
        }
    }

    pub async fn query_reply_async(&self, id: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Embedded(m) => {
                let (m, id, bytes) = (m.clone(), id.to_owned(), bytes.to_vec());
                on_blocking(move || m.input(&id, &bytes)).await
            }
            Self::HostProxy(c) => c.query_reply(id, bytes).await,
        }
    }

    pub async fn resize_async(&self, id: &str, size: PtySize) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.resize(&id, size)).await
            }
            Self::HostProxy(c) => c.resize(id, size).await,
        }
    }

    pub async fn kill_async(&self, id: &str, force: bool) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.kill(&id, force)).await
            }
            Self::HostProxy(c) => c.kill(id, force).await,
        }
    }

    pub async fn close_async(&self, id: &str) -> Result<TerminalInfo> {
        match self {
            Self::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.close(&id)).await
            }
            Self::HostProxy(c) => c.close(id).await,
        }
    }

    pub async fn wait_for_exit_async(&self, id: &str, timeout: Duration) -> Result<ExitWait> {
        match self {
            Self::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.wait_for_exit(&id, timeout)).await
            }
            Self::HostProxy(c) => c.wait_for_exit(id, timeout).await,
        }
    }

    pub async fn theme_async(&self) -> Result<TerminalTheme> {
        match self {
            Self::Embedded(m) => Ok(m.theme()),
            Self::HostProxy(c) => c.theme().await,
        }
    }

    pub async fn set_theme_async(&self, theme: TerminalTheme) -> Result<()> {
        match self {
            Self::Embedded(m) => {
                m.set_theme(theme);
                Ok(())
            }
            Self::HostProxy(c) => c.set_theme(theme).await,
        }
    }

    pub async fn attach_async(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<BackendAttachment> {
        match self {
            Self::Embedded(m) => {
                let (m, id) = (m.clone(), id.to_owned());
                on_blocking(move || m.attach(&id, since, answers))
                    .await
                    .map(BackendAttachment::Embedded)
            }
            Self::HostProxy(c) => c
                .attach(id, since, answers)
                .await
                .map(BackendAttachment::HostProxy),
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
