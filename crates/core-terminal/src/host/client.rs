//! Multiplexed authenticated RPC client for `terminal-host/1` (decision 0240).

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use massorca_profile::{LocalStream, Profile};
use massorca_protocol::{ErrorBody, Frame, MAX_FRAME_LEN_LOCAL, Message, read_frame, write_frame};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::proxy::HostAttachment;
use super::server::connect_authenticated;
use super::wire::{
    METHOD_CLOSE, METHOD_CREATE, METHOD_INPUT, METHOD_INVENTORY, METHOD_KILL, METHOD_LIST,
    METHOD_LIVE_COUNT, METHOD_MEMBER_PIDS, METHOD_MEMORY, METHOD_PIN, METHOD_QUERY_REPLY,
    METHOD_READINESS, METHOD_RESIZE, METHOD_SET_THEME, METHOD_SHOW, METHOD_STILL_MEMBERS,
    METHOD_TEXT, METHOD_THEME, METHOD_WAIT_EXIT, METHOD_WAIT_READY, WireCreateSpec, WireExitWait,
    WireInputParams, WireInventoryItem, WireKillParams, WirePinParams, WireReadinessState,
    WireReadyWait, WireResizeParams, WireStillMembersParams, WireTerminalInfo, WireTerminalMembers,
    WireTerminalSample, WireTextParams, WireTheme, WireWaitExitParams, body_to_error, encode_bytes,
};
use crate::pty::PtySize;
use crate::readiness::{ReadinessState, ReadyWait, StartupSpec};
use crate::{
    CreateSpec, ExitWait, QueryAnswers, TerminalError, TerminalInfo, TerminalInventoryItem,
    TerminalMembers, TerminalSample, TerminalTheme,
};

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, ErrorBody>>>>>;

struct ClientInner {
    profile: Profile,
    handle: Handle,
    write_tx: mpsc::UnboundedSender<Frame>,
    pending: PendingMap,
    next_id: Mutex<u64>,
    theme_cache: Mutex<TerminalTheme>,
    disconnected: Arc<AtomicBool>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        self.reader_task.abort();
        self.writer_task.abort();
    }
}

/// Multiplexed client for the standalone Terminal Host (`terminal-host/1`). Cheap to clone.
#[derive(Clone)]
pub struct HostTerminalClient {
    inner: Arc<ClientInner>,
}

impl fmt::Debug for HostTerminalClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostTerminalClient")
            .field("profile", &self.inner.profile.name())
            .finish_non_exhaustive()
    }
}

impl HostTerminalClient {
    /// Connects and authenticates to the running terminal host for `profile`.
    pub async fn connect(profile: Profile) -> io::Result<Self> {
        let local = connect_authenticated(&profile).await?;
        let stream = Arc::new(local);
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Frame>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let handle = Handle::current();

        let disconnected = Arc::new(AtomicBool::new(false));
        let w_stream = Arc::clone(&stream);
        let w_disc = Arc::clone(&disconnected);
        let writer_task = handle.spawn(async move {
            let mut w = w_stream.get();
            while let Some(frame) = write_rx.recv().await {
                if write_frame(&mut w, &frame, MAX_FRAME_LEN_LOCAL)
                    .await
                    .is_err()
                {
                    w_disc.store(true, Ordering::Release);
                    break;
                }
            }
        });

        let r_stream = Arc::clone(&stream);
        let r_pending = Arc::clone(&pending);
        let r_disc = Arc::clone(&disconnected);
        let reader_task = handle.spawn(async move {
            read_loop(r_stream, r_pending, r_disc).await;
        });

        Ok(Self {
            inner: Arc::new(ClientInner {
                profile,
                handle,
                write_tx,
                pending,
                next_id: Mutex::new(1),
                theme_cache: Mutex::new(TerminalTheme::Dark),
                disconnected,
                reader_task,
                writer_task,
            }),
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.inner.profile
    }

    pub fn is_connected(&self) -> bool {
        !self.inner.disconnected.load(Ordering::Acquire)
    }

    pub fn cached_theme(&self) -> TerminalTheme {
        *self
            .inner
            .theme_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Runs a client future from a blocking/non-runtime thread (for sync backend adapters).
    pub fn block_on<F: Future>(&self, fut: F) -> F::Output {
        self.inner.handle.block_on(fut)
    }

    /// Sends `set_theme` without waiting for the host reply; safe on any thread.
    pub fn queue_theme(&self, theme: TerminalTheme) {
        *self
            .inner
            .theme_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = theme;
        let params = json!({ "theme": WireTheme::from(theme) });
        let id = self.alloc_id();
        let _ = self.inner.write_tx.send(Frame::Message(Message::Request {
            id,
            method: METHOD_SET_THEME.into(),
            params,
        }));
    }

    fn alloc_id(&self) -> u64 {
        let mut next = self.inner.next_id.lock().unwrap_or_else(|p| p.into_inner());
        let id = *next;
        *next = next.wrapping_add(1).max(1);
        id
    }

    async fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<R, TerminalError> {
        let id = self.alloc_id();
        let params =
            serde_json::to_value(params).map_err(|e| TerminalError::Io(io::Error::other(e)))?;
        let frame = Frame::Message(Message::Request {
            id,
            method: method.into(),
            params,
        });
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        if self.inner.write_tx.send(frame).is_err() {
            self.inner
                .pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            return Err(TerminalError::Io(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "terminal host connection closed",
            )));
        }
        match rx.await {
            Ok(Ok(val)) => {
                serde_json::from_value(val).map_err(|e| TerminalError::Io(io::Error::other(e)))
            }
            Ok(Err(err)) => Err(body_to_error(err)),
            Err(_) => Err(TerminalError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "terminal host connection closed",
            ))),
        }
    }

    pub async fn ping(&self) -> Result<Value, TerminalError> {
        self.call("ping", &json!({})).await
    }

    pub async fn status(&self) -> Result<Value, TerminalError> {
        self.call("status", &json!({})).await
    }

    pub async fn shutdown_if_empty(&self) -> Result<Value, TerminalError> {
        self.call("shutdown_if_empty", &json!({})).await
    }

    pub async fn shutdown_host(&self) -> Result<Value, TerminalError> {
        self.call("shutdown", &json!({})).await
    }

    pub async fn create(&self, spec: &CreateSpec) -> Result<TerminalInfo, TerminalError> {
        self.create_with_startup(spec, None).await
    }

    pub async fn create_with_startup(
        &self,
        spec: &CreateSpec,
        startup: Option<&StartupSpec>,
    ) -> Result<TerminalInfo, TerminalError> {
        let wire: WireTerminalInfo = self
            .call(METHOD_CREATE, &WireCreateSpec::with_startup(spec, startup))
            .await?;
        Ok(wire.into())
    }

    pub async fn list(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<TerminalInfo>, TerminalError> {
        let items: Vec<WireTerminalInfo> = self
            .call(METHOD_LIST, &json!({ "workspace_id": workspace_id }))
            .await?;
        Ok(items.into_iter().map(Into::into).collect())
    }

    pub async fn inventory(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<TerminalInventoryItem>, TerminalError> {
        let items: Vec<WireInventoryItem> = self
            .call(METHOD_INVENTORY, &json!({ "workspace_id": workspace_id }))
            .await?;
        Ok(items.into_iter().map(Into::into).collect())
    }

    pub async fn get(&self, id: &str) -> Result<TerminalInfo, TerminalError> {
        let wire: WireTerminalInfo = self.call(METHOD_SHOW, &json!({ "id": id })).await?;
        Ok(wire.into())
    }

    pub async fn input(&self, id: &str, bytes: &[u8]) -> Result<(), TerminalError> {
        let _: Value = self
            .call(
                METHOD_INPUT,
                &WireInputParams {
                    id: id.to_owned(),
                    data: encode_bytes(bytes),
                },
            )
            .await?;
        Ok(())
    }

    pub async fn query_reply(&self, id: &str, bytes: &[u8]) -> Result<(), TerminalError> {
        let _: Value = self
            .call(
                METHOD_QUERY_REPLY,
                &WireInputParams {
                    id: id.to_owned(),
                    data: encode_bytes(bytes),
                },
            )
            .await?;
        Ok(())
    }

    pub async fn resize(&self, id: &str, size: PtySize) -> Result<TerminalInfo, TerminalError> {
        let wire: WireTerminalInfo = self
            .call(
                METHOD_RESIZE,
                &WireResizeParams {
                    id: id.to_owned(),
                    cols: size.cols,
                    rows: size.rows,
                },
            )
            .await?;
        Ok(wire.into())
    }

    pub async fn kill(&self, id: &str, force: bool) -> Result<TerminalInfo, TerminalError> {
        let wire: WireTerminalInfo = self
            .call(
                METHOD_KILL,
                &WireKillParams {
                    id: id.to_owned(),
                    force,
                },
            )
            .await?;
        Ok(wire.into())
    }

    pub async fn close(&self, id: &str) -> Result<TerminalInfo, TerminalError> {
        let wire: WireTerminalInfo = self.call(METHOD_CLOSE, &json!({ "id": id })).await?;
        Ok(wire.into())
    }

    pub async fn wait_for_exit(
        &self,
        id: &str,
        timeout: Duration,
    ) -> Result<ExitWait, TerminalError> {
        let wire: WireExitWait = self
            .call(
                METHOD_WAIT_EXIT,
                &WireWaitExitParams {
                    id: id.to_owned(),
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                },
            )
            .await?;
        Ok(wire.into())
    }

    pub async fn readiness(&self, id: &str) -> Result<ReadinessState, TerminalError> {
        let wire: WireReadinessState = self.call(METHOD_READINESS, &json!({ "id": id })).await?;
        Ok(wire.into())
    }

    pub async fn wait_for_ready(
        &self,
        id: &str,
        timeout: Duration,
    ) -> Result<ReadyWait, TerminalError> {
        let wire: WireReadyWait = self
            .call(
                METHOD_WAIT_READY,
                &WireWaitExitParams {
                    id: id.to_owned(),
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                },
            )
            .await?;
        Ok(wire.into())
    }

    pub async fn theme(&self) -> Result<TerminalTheme, TerminalError> {
        let wire: WireTheme = self.call(METHOD_THEME, &json!({})).await?;
        let theme = TerminalTheme::from(wire);
        *self
            .inner
            .theme_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = theme;
        Ok(theme)
    }

    pub async fn set_theme(&self, theme: TerminalTheme) -> Result<(), TerminalError> {
        let _: Value = self
            .call(
                METHOD_SET_THEME,
                &json!({ "theme": WireTheme::from(theme) }),
            )
            .await?;
        *self
            .inner
            .theme_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = theme;
        Ok(())
    }

    pub async fn pin(&self, id: &str, pinned: bool) -> Result<(), TerminalError> {
        let _: Value = self
            .call(
                METHOD_PIN,
                &WirePinParams {
                    id: id.to_owned(),
                    pinned,
                },
            )
            .await?;
        Ok(())
    }

    pub async fn text(&self, id: &str) -> Result<String, TerminalError> {
        let v: Value = self
            .call(
                METHOD_TEXT,
                &WireTextParams {
                    id: id.to_owned(),
                    visible_only: false,
                },
            )
            .await?;
        Ok(v["text"].as_str().unwrap_or_default().to_owned())
    }

    pub async fn visible_text(&self, id: &str) -> Result<String, TerminalError> {
        let v: Value = self
            .call(
                METHOD_TEXT,
                &WireTextParams {
                    id: id.to_owned(),
                    visible_only: true,
                },
            )
            .await?;
        Ok(v["text"].as_str().unwrap_or_default().to_owned())
    }

    pub async fn live_count(&self) -> Result<usize, TerminalError> {
        let v: Value = self.call(METHOD_LIVE_COUNT, &json!({})).await?;
        Ok(usize::try_from(v["live_count"].as_u64().unwrap_or(0)).unwrap_or(usize::MAX))
    }

    pub async fn memory(&self) -> Result<Vec<TerminalSample>, TerminalError> {
        let items: Vec<WireTerminalSample> = self.call(METHOD_MEMORY, &json!({})).await?;
        Ok(items.into_iter().map(Into::into).collect())
    }

    pub async fn member_pids(&self) -> Result<Vec<TerminalMembers>, TerminalError> {
        let items: Vec<WireTerminalMembers> = self.call(METHOD_MEMBER_PIDS, &json!({})).await?;
        Ok(items.into_iter().map(Into::into).collect())
    }

    pub async fn still_members(&self, id: &str, pids: &[u32]) -> Result<Vec<u32>, TerminalError> {
        self.call(
            METHOD_STILL_MEMBERS,
            &WireStillMembersParams {
                id: id.to_owned(),
                pids: pids.to_vec(),
            },
        )
        .await
    }

    pub async fn attach(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<HostAttachment, TerminalError> {
        HostAttachment::open(&self.inner.profile, id, since, answers).await
    }
}

async fn read_loop(stream: Arc<LocalStream>, pending: PendingMap, disconnected: Arc<AtomicBool>) {
    let mut r = stream.get();
    while let Ok(Some(frame)) = read_frame(&mut r, MAX_FRAME_LEN_LOCAL).await {
        if let Frame::Message(Message::Response { id, result, error }) = frame
            && let Some(tx) = pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id)
        {
            let reply = match (result, error) {
                (Some(v), None) => Ok(v),
                (_, Some(err)) => Err(err),
                _ => Err(ErrorBody::new("internal", "empty response")),
            };
            let _ = tx.send(reply);
        }
    }
    disconnected.store(true, Ordering::Release);
    pending.lock().unwrap_or_else(|p| p.into_inner()).clear();
}
