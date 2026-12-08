//! Streaming attach proxy for `terminal-host/1` (decision 0240).

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::{Arc, Mutex};

use massorca_profile::{LocalStream, Profile};
use massorca_protocol::methods::terminals::{ChunkKind, decode_chunk};
use massorca_protocol::{ErrorBody, Frame, MAX_FRAME_LEN_LOCAL, Message, read_frame, write_frame};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::server::connect_authenticated;
use super::wire::{
    METHOD_ATTACH, METHOD_QUERY_REPLY, WireAttachEvent, WireAttachParams, WireInputParams,
    body_to_error, encode_bytes,
};
use crate::{AttachItem, QueryAnswers, TerminalError};

const ATTACH_QUEUE_LEN: usize = 128;

struct PendingSnapshot {
    offset: u64,
    cols: u16,
    rows: u16,
    expected: usize,
    buf: Vec<u8>,
}

type ReplyMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<(), TerminalError>>>>>;

/// A live proxied attachment to a terminal inside the standalone host. Dropping it detaches.
pub struct HostAttachment {
    terminal_id: String,
    offset: u64,
    ended: bool,
    items: mpsc::Receiver<AttachItem>,
    write_tx: mpsc::Sender<Frame>,
    replies: ReplyMap,
    next_id: Arc<Mutex<u64>>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl fmt::Debug for HostAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostAttachment")
            .field("terminal_id", &self.terminal_id)
            .field("offset", &self.offset)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl HostAttachment {
    pub(crate) async fn open(
        profile: &Profile,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<Self, TerminalError> {
        let local = connect_authenticated(profile)
            .await
            .map_err(TerminalError::Io)?;
        let params = WireAttachParams {
            id: id.to_owned(),
            since,
            answers_queries: answers == QueryAnswers::Client,
        };
        let req = Frame::Message(Message::Request {
            id: 1,
            method: METHOD_ATTACH.into(),
            params: serde_json::to_value(&params)
                .map_err(|e| TerminalError::Io(io::Error::other(e)))?,
        });
        let stream_id = {
            let mut io = local.get();
            write_frame(&mut io, &req, MAX_FRAME_LEN_LOCAL)
                .await
                .map_err(|e| TerminalError::Io(io::Error::other(e)))?;
            match read_frame(&mut io, MAX_FRAME_LEN_LOCAL)
                .await
                .map_err(|e| TerminalError::Io(io::Error::other(e)))?
            {
                Some(Frame::Message(Message::Response {
                    result: Some(v), ..
                })) => v
                    .get("stream")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| TerminalError::Io(io::Error::other("missing stream id")))?,
                Some(Frame::Message(Message::Response {
                    error: Some(err), ..
                })) => return Err(body_to_error(err)),
                _ => {
                    return Err(TerminalError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "attach handshake closed",
                    )));
                }
            }
        };

        let stream = Arc::new(local);
        let (items_tx, items) = mpsc::channel(ATTACH_QUEUE_LEN);
        let (write_tx, mut write_rx) = mpsc::channel::<Frame>(32);
        let replies: ReplyMap = Arc::new(Mutex::new(HashMap::new()));

        let w_stream = Arc::clone(&stream);
        let writer_task = tokio::spawn(async move {
            let mut w = w_stream.get();
            while let Some(frame) = write_rx.recv().await {
                if write_frame(&mut w, &frame, MAX_FRAME_LEN_LOCAL)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let r_stream = Arc::clone(&stream);
        let r_replies = Arc::clone(&replies);
        let reader_task = tokio::spawn(async move {
            read_loop(r_stream, stream_id, items_tx, r_replies).await;
        });

        Ok(Self {
            terminal_id: id.to_owned(),
            offset: 0,
            ended: false,
            items,
            write_tx,
            replies,
            next_id: Arc::new(Mutex::new(2)),
            reader_task,
            writer_task,
        })
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Cancel-safe: returns `None` after `Exited` or stream end.
    pub async fn next(&mut self) -> Option<AttachItem> {
        if self.ended {
            return None;
        }
        let item = self.items.recv().await?;
        match &item {
            AttachItem::Attached { offset, .. } | AttachItem::Snapshot { offset, .. } => {
                self.offset = *offset;
            }
            AttachItem::Output { offset, bytes } => {
                self.offset = offset + bytes.len() as u64;
            }
            AttachItem::Resized { .. } => {}
            AttachItem::Exited { .. } => {
                self.ended = true;
            }
        }
        Some(item)
    }

    /// Sends a client cursor-query reply (`ESC [ row ; col R`) over the attach connection.
    pub async fn query_reply(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        let req_id = {
            let mut next = self.next_id.lock().unwrap_or_else(|p| p.into_inner());
            let id = *next;
            *next = next.wrapping_add(1).max(2);
            id
        };
        let params = WireInputParams {
            id: self.terminal_id.clone(),
            data: encode_bytes(bytes),
        };
        let frame = Frame::Message(Message::Request {
            id: req_id,
            method: METHOD_QUERY_REPLY.into(),
            params: serde_json::to_value(&params)
                .map_err(|e| TerminalError::Io(io::Error::other(e)))?,
        });
        let (tx, rx) = oneshot::channel();
        self.replies
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(req_id, tx);
        if self.write_tx.send(frame).await.is_err() {
            self.replies
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&req_id);
            return Err(TerminalError::Io(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "attach stream closed",
            )));
        }
        rx.await.unwrap_or_else(|_| {
            Err(TerminalError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "attach stream closed",
            )))
        })
    }
}

impl Drop for HostAttachment {
    fn drop(&mut self) {
        self.reader_task.abort();
        self.writer_task.abort();
    }
}

async fn read_loop(
    stream: Arc<LocalStream>,
    stream_id: u64,
    items_tx: mpsc::Sender<AttachItem>,
    replies: ReplyMap,
) {
    let mut r = stream.get();
    let mut pending_snap: Option<PendingSnapshot> = None;

    while let Ok(Some(frame)) = read_frame(&mut r, MAX_FRAME_LEN_LOCAL).await {
        match frame {
            Frame::Message(Message::Response { id, result, error }) => {
                if let Some(tx) = replies
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id)
                {
                    let res = match (result, error) {
                        (Some(_), None) => Ok(()),
                        (_, Some(err)) => Err(body_to_error(err)),
                        _ => Err(TerminalError::Io(io::Error::other("empty response"))),
                    };
                    let _ = tx.send(res);
                }
            }
            Frame::Message(Message::Event { stream, data }) if stream == stream_id => {
                if !handle_event(data, &mut pending_snap, &items_tx).await {
                    break;
                }
            }
            Frame::StreamBytes { stream, payload } if stream == stream_id => {
                if !handle_chunk(&payload, &mut pending_snap, &items_tx).await {
                    break;
                }
            }
            Frame::Message(Message::End { stream, .. }) if stream == stream_id => break,
            _ => {}
        }
    }
    replies.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

async fn handle_event(
    data: Value,
    pending_snap: &mut Option<PendingSnapshot>,
    items_tx: &mpsc::Sender<AttachItem>,
) -> bool {
    let Ok(ev) = serde_json::from_value::<WireAttachEvent>(data) else {
        return true;
    };
    match ev {
        WireAttachEvent::Attached { info, mode, offset } => items_tx
            .send(AttachItem::Attached {
                info: info.into(),
                mode: mode.into(),
                offset,
            })
            .await
            .is_ok(),
        WireAttachEvent::Snapshot {
            offset,
            cols,
            rows,
            len,
        } => {
            if len == 0 {
                items_tx
                    .send(AttachItem::Snapshot {
                        offset,
                        cols,
                        rows,
                        bytes: Vec::new(),
                    })
                    .await
                    .is_ok()
            } else {
                let expected = usize::try_from(len).unwrap_or(usize::MAX);
                *pending_snap = Some(PendingSnapshot {
                    offset,
                    cols,
                    rows,
                    expected,
                    buf: Vec::with_capacity(expected.min(1024 * 1024)),
                });
                true
            }
        }
        WireAttachEvent::Resized { cols, rows } => items_tx
            .send(AttachItem::Resized { cols, rows })
            .await
            .is_ok(),
        WireAttachEvent::Exited { info } => {
            let _ = items_tx
                .send(AttachItem::Exited { info: info.into() })
                .await;
            false
        }
    }
}

async fn handle_chunk(
    payload: &[u8],
    pending_snap: &mut Option<PendingSnapshot>,
    items_tx: &mpsc::Sender<AttachItem>,
) -> bool {
    let Some(chunk) = decode_chunk(payload) else {
        return true;
    };
    match chunk.kind {
        ChunkKind::Output => items_tx
            .send(AttachItem::Output {
                offset: chunk.offset,
                bytes: chunk.bytes.to_vec(),
            })
            .await
            .is_ok(),
        ChunkKind::Snapshot => {
            let Some(snap) = pending_snap.as_mut() else {
                return true;
            };
            snap.buf.extend_from_slice(chunk.bytes);
            if snap.buf.len() >= snap.expected {
                let snap = pending_snap.take().expect("just checked");
                return items_tx
                    .send(AttachItem::Snapshot {
                        offset: snap.offset,
                        cols: snap.cols,
                        rows: snap.rows,
                        bytes: snap.buf,
                    })
                    .await
                    .is_ok();
            }
            true
        }
        ChunkKind::Unknown(_) => true,
    }
}

/// Maps an IPC [`ErrorBody`] into [`TerminalError`] (re-exported for client use).
#[allow(dead_code, reason = "used across host modules")]
pub(crate) fn map_error(body: ErrorBody) -> TerminalError {
    body_to_error(body)
}
