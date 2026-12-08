//! Authenticated local IPC server wrapping [`TerminalManager`] using `massorca-protocol` framing.

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(unix))]
use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::tokio::{Listener, Stream};
use interprocess::local_socket::traits::tokio::{Listener as _, Stream as _};
use massorca_profile::{LocalStream, Profile, ensure_dir, secure_root};
use massorca_protocol::methods::terminals::{ChunkKind, MAX_CHUNK_BYTES, encode_chunk};
use massorca_protocol::{
    Auth, ErrorBody, Frame, MAX_FRAME_LEN_LOCAL, Message, PeerInfo, ProtocolRange, read_frame,
    read_message, write_frame, write_message,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use super::auth::{HostToken, read_token, write_token};
use super::manifest::{HOST_PROTOCOL_NAME, HostManifest, write_manifest};
use super::unix_socket::EndpointGuard;
use super::wire::{
    self, WireAttachEvent, WireAttachParams, WireCreateSpec, WireExitWait, WireInputParams,
    WireInventoryItem, WireKillParams, WirePinParams, WireReadinessState, WireReadyWait,
    WireResizeParams, WireStillMembersParams, WireTerminalInfo, WireTerminalMembers,
    WireTerminalSample, WireTextParams, WireTheme, WireWaitExitParams, decode_bytes, error_to_body,
};
use super::{HostError, endpoint_string, local_socket_name};
use crate::{
    AttachItem, ManagerConfig, QueryAnswers, TerminalError, TerminalManager, pty::PtySize,
};

const POLL: Duration = Duration::from_millis(25);
const RANGE: ProtocolRange = ProtocolRange { min: 1, max: 1 };

#[derive(Debug)]
pub struct RunningHost {
    pub manifest: HostManifest,
    pub manager: TerminalManager,
    pub shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl RunningHost {
    pub async fn wait(self) -> io::Result<()> {
        self.task.await.map_err(io::Error::other)
    }
}

struct State {
    token: HostToken,
    manager: TerminalManager,
    manifest: HostManifest,
    started: Instant,
    shutdown: watch::Sender<bool>,
}

pub async fn start_host(profile: Profile, cfg: ManagerConfig) -> Result<RunningHost, HostError> {
    let _ = secure_root(&profile)?;
    ensure_dir(&profile)?;
    let lock = acquire_lock(&profile)?;
    let token = HostToken::generate()?;
    write_token(&profile, &token)?;
    let (listener, endpoint_guard) = bind_endpoint(&profile).await?;
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let executable = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let manifest = HostManifest {
        schema: "orca_terminal_host".into(),
        schema_version: 1,
        instance_id: uuid::Uuid::now_v7().to_string(),
        pid: std::process::id(),
        version: cfg.service_version.clone(),
        protocol: HOST_PROTOCOL_NAME.into(),
        profile: profile.name().into(),
        endpoint: endpoint_string(&profile),
        started_at_ms: ms,
        executable,
    };
    write_manifest(&profile, &manifest)?;
    let manager = TerminalManager::new(cfg);
    let (shutdown, rx) = watch::channel(false);
    let st = Arc::new(State {
        token,
        manager: manager.clone(),
        manifest: manifest.clone(),
        started: Instant::now(),
        shutdown: shutdown.clone(),
    });
    let task = tokio::spawn(accept_loop(listener, endpoint_guard, st, lock, rx));
    Ok(RunningHost {
        manifest,
        manager,
        shutdown,
        task,
    })
}

async fn tx(io: &mut &Stream, m: &Message) -> io::Result<()> {
    write_message(io, m, MAX_FRAME_LEN_LOCAL)
        .await
        .map_err(io::Error::other)
}

async fn rx(io: &mut &Stream) -> io::Result<Option<Message>> {
    read_message(io, MAX_FRAME_LEN_LOCAL)
        .await
        .map_err(io::Error::other)
}

async fn accept_loop(
    listener: Listener,
    endpoint_guard: EndpointGuard,
    st: Arc<State>,
    _lock: File,
    mut stop: watch::Receiver<bool>,
) {
    let mut conns = JoinSet::new();
    while !*stop.borrow_and_update() {
        tokio::select! {
            biased;
            r = stop.changed() => if r.is_err() { break; },
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
            res = listener.accept() => match res {
                Ok(s) => { conns.spawn(serve_conn(LocalStream::new(s), Arc::clone(&st))); }
                Err(error) => { tracing::warn!(%error, "accept failed"); tokio::time::sleep(POLL).await; }
            }
        }
    }
    drop(listener);
    drop(endpoint_guard);
    let drain = async { while conns.join_next().await.is_some() {} };
    if tokio::time::timeout(Duration::from_secs(2), drain)
        .await
        .is_err()
    {
        conns.shutdown().await;
    }
    let mgr = st.manager.clone();
    let _ = tokio::task::spawn_blocking(move || mgr.shutdown()).await;
}

async fn serve_conn(stream: LocalStream, st: Arc<State>) {
    #[cfg(unix)]
    if super::unix_socket::verify_unix_peer_uid(stream.get()).is_err() {
        return;
    }
    {
        let mut io = stream.get();
        let auth = tokio::time::timeout(Duration::from_secs(10), auth_conn(&mut io, &st)).await;
        if !matches!(auth, Ok(true)) {
            return;
        }
    }
    let stream = Arc::new(stream);
    let (writer_tx, mut writer_rx) = mpsc::channel::<Frame>(64);
    let writer_stream = Arc::clone(&stream);
    let writer_task = tokio::spawn(async move {
        let mut w = writer_stream.get();
        while let Some(frame) = writer_rx.recv().await {
            if write_frame(&mut w, &frame, MAX_FRAME_LEN_LOCAL)
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let mut r = stream.get();
    let mut rpc_tasks = JoinSet::new();
    let mut attaches: HashMap<u64, oneshot::Sender<()>> = HashMap::new();
    let mut next_stream = 1_u64;
    let input_gate = Arc::new(AsyncMutex::new(()));

    loop {
        tokio::select! {
            Some(_) = rpc_tasks.join_next(), if !rpc_tasks.is_empty() => {}
            frame = read_frame(&mut r, MAX_FRAME_LEN_LOCAL) => match frame {
                Ok(Some(Frame::Message(Message::Request { id, method, params }))) => {
                    if method == wire::METHOD_ATTACH {
                        let stream_id = next_stream;
                        next_stream = next_stream.wrapping_add(1).max(1);
                        handle_attach(id, stream_id, params, &st, &writer_tx, &mut attaches).await;
                    } else {
                        let st = Arc::clone(&st);
                        let tx = writer_tx.clone();
                        let gate = Arc::clone(&input_gate);
                        rpc_tasks.spawn(async move {
                            let reply = dispatch_rpc(id, &method, params, &st, &gate).await;
                            let _ = tx.send(Frame::Message(reply)).await;
                        });
                    }
                }
                Ok(Some(Frame::Message(Message::Cancel { stream }))) => {
                    attaches.remove(&stream);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
    }

    attaches.clear();
    rpc_tasks.abort_all();
    drop(writer_tx);
    let _ = writer_task.await;
}

fn parse_params<T: DeserializeOwned>(params: Value) -> Result<T, ErrorBody> {
    serde_json::from_value(params)
        .map_err(|e| ErrorBody::new("request.invalid_params", e.to_string()))
}

fn str_field(params: &Value, key: &str) -> Result<String, ErrorBody> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ErrorBody::new("request.invalid_params", format!("missing `{key}`")))
}

fn opt_str_field(params: &Value, key: &str) -> Option<String> {
    params.get(key).and_then(Value::as_str).map(str::to_owned)
}

async fn run_blocking<T, F>(f: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, TerminalError> + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(error_to_body(&e)),
        Err(e) => Err(ErrorBody::new("internal", e.to_string())),
    }
}

async fn run_blocking_infallible<T, F>(f: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ErrorBody::new("internal", e.to_string()))
}

async fn dispatch_rpc(
    id: u64,
    method: &str,
    params: Value,
    st: &Arc<State>,
    input_gate: &Arc<AsyncMutex<()>>,
) -> Message {
    let res = dispatch_inner(method, params, st, input_gate).await;
    match res {
        Ok(v) => Message::response_ok(id, v),
        Err(err) => Message::response_err(id, err),
    }
}

async fn dispatch_inner(
    method: &str,
    params: Value,
    st: &Arc<State>,
    input_gate: &Arc<AsyncMutex<()>>,
) -> Result<Value, ErrorBody> {
    let mgr = &st.manager;
    match method {
        "ping" | "status" => {
            let up = i64::try_from(st.started.elapsed().as_millis()).unwrap_or(i64::MAX);
            let live = mgr.live_count();
            let mut b = serde_json::to_value(&st.manifest).unwrap_or_default();
            b["live_terminals"] = json!(live);
            b["uptime_ms"] = json!(up);
            if method == "status" {
                b["total_terminals"] = json!(mgr.list(None).len());
            }
            Ok(b)
        }
        "shutdown_if_empty" | "shutdown" => {
            let live = mgr.live_count();
            let shut = method == "shutdown" || live == 0;
            if shut {
                let _ = st.shutdown.send(true);
            }
            Ok(json!({ "shutting_down": shut, "live_terminals": live }))
        }
        wire::METHOD_CREATE => {
            let mut spec: WireCreateSpec = parse_params(params)?;
            let startup = spec
                .startup_command
                .take()
                .map(|cmd| cmd.try_into_domain())
                .transpose()?;
            let m = mgr.clone();
            let info = run_blocking(move || m.create_with_startup(spec.into(), startup)).await?;
            to_json(WireTerminalInfo::from(info))
        }
        wire::METHOD_LIST => {
            let ws = opt_str_field(&params, "workspace_id");
            let m = mgr.clone();
            let items: Vec<WireTerminalInfo> =
                run_blocking_infallible(move || m.list(ws.as_deref()))
                    .await?
                    .into_iter()
                    .map(Into::into)
                    .collect();
            to_json(items)
        }
        wire::METHOD_INVENTORY => {
            let ws = opt_str_field(&params, "workspace_id");
            let m = mgr.clone();
            let items: Vec<WireInventoryItem> =
                run_blocking_infallible(move || m.inventory(ws.as_deref()))
                    .await?
                    .into_iter()
                    .map(Into::into)
                    .collect();
            to_json(items)
        }
        wire::METHOD_SHOW => {
            let id = str_field(&params, "id")?;
            let m = mgr.clone();
            let info = run_blocking(move || m.get(&id)).await?;
            to_json(WireTerminalInfo::from(info))
        }
        wire::METHOD_INPUT | wire::METHOD_QUERY_REPLY => {
            let p: WireInputParams = parse_params(params)?;
            let bytes = decode_bytes(&p.data)?;
            let _guard = input_gate.lock().await;
            let m = mgr.clone();
            run_blocking(move || m.input(&p.id, &bytes)).await?;
            Ok(Value::Null)
        }
        wire::METHOD_RESIZE => {
            let p: WireResizeParams = parse_params(params)?;
            let m = mgr.clone();
            let size = PtySize {
                cols: p.cols,
                rows: p.rows,
            };
            let info = run_blocking(move || m.resize(&p.id, size)).await?;
            to_json(WireTerminalInfo::from(info))
        }
        wire::METHOD_KILL => {
            let p: WireKillParams = parse_params(params)?;
            let m = mgr.clone();
            let info = run_blocking(move || m.kill(&p.id, p.force)).await?;
            to_json(WireTerminalInfo::from(info))
        }
        wire::METHOD_CLOSE => {
            let id = str_field(&params, "id")?;
            let m = mgr.clone();
            let info = run_blocking(move || m.close(&id)).await?;
            to_json(WireTerminalInfo::from(info))
        }
        wire::METHOD_WAIT_EXIT => {
            let p: WireWaitExitParams = parse_params(params)?;
            let m = mgr.clone();
            let timeout = Duration::from_millis(p.timeout_ms);
            let wait = run_blocking(move || m.wait_for_exit(&p.id, timeout)).await?;
            to_json(WireExitWait::from(wait))
        }
        wire::METHOD_READINESS => {
            let id = str_field(&params, "id")?;
            let m = mgr.clone();
            let state = run_blocking(move || m.readiness(&id)).await?;
            to_json(WireReadinessState::from(state))
        }
        wire::METHOD_WAIT_READY => {
            let p: WireWaitExitParams = parse_params(params)?;
            let m = mgr.clone();
            let timeout = Duration::from_millis(p.timeout_ms);
            let wait = run_blocking(move || m.wait_for_ready(&p.id, timeout)).await?;
            to_json(WireReadyWait::from(wait))
        }
        wire::METHOD_THEME => to_json(WireTheme::from(mgr.theme())),
        wire::METHOD_SET_THEME => {
            let theme: WireTheme = parse_params(
                params
                    .get("theme")
                    .cloned()
                    .ok_or_else(|| ErrorBody::new("request.invalid_params", "missing `theme`"))?,
            )?;
            mgr.set_theme(theme.into());
            Ok(Value::Null)
        }
        wire::METHOD_PIN => {
            let p: WirePinParams = parse_params(params)?;
            let m = mgr.clone();
            run_blocking(move || m.pin(&p.id, p.pinned)).await?;
            Ok(Value::Null)
        }
        wire::METHOD_TEXT => {
            let p: WireTextParams = parse_params(params)?;
            let m = mgr.clone();
            let text = run_blocking(move || {
                if p.visible_only {
                    m.visible_text(&p.id)
                } else {
                    m.text(&p.id)
                }
            })
            .await?;
            Ok(json!({ "text": text }))
        }
        wire::METHOD_LIVE_COUNT => Ok(json!({ "live_count": mgr.live_count() })),
        wire::METHOD_MEMORY => {
            let m = mgr.clone();
            let samples: Vec<WireTerminalSample> = run_blocking_infallible(move || {
                let table = massorca_host_stats::processes();
                m.memory(&table)
            })
            .await?
            .into_iter()
            .map(Into::into)
            .collect();
            to_json(samples)
        }
        wire::METHOD_MEMBER_PIDS => {
            let m = mgr.clone();
            let members: Vec<WireTerminalMembers> = run_blocking_infallible(move || {
                let table = massorca_host_stats::processes();
                m.member_pids(&table)
            })
            .await?
            .into_iter()
            .map(Into::into)
            .collect();
            to_json(members)
        }
        wire::METHOD_STILL_MEMBERS => {
            let p: WireStillMembersParams = parse_params(params)?;
            let m = mgr.clone();
            let pids = run_blocking_infallible(move || m.still_members(&p.id, &p.pids)).await?;
            to_json(pids)
        }
        other => Err(ErrorBody::new(
            "method_not_found",
            format!("unknown method: {other}"),
        )),
    }
}

fn to_json<T: Serialize>(value: T) -> Result<Value, ErrorBody> {
    serde_json::to_value(value).map_err(|e| ErrorBody::new("internal", e.to_string()))
}

async fn handle_attach(
    id: u64,
    stream_id: u64,
    params: Value,
    st: &Arc<State>,
    writer_tx: &mpsc::Sender<Frame>,
    attaches: &mut HashMap<u64, oneshot::Sender<()>>,
) {
    let p: WireAttachParams = match parse_params(params) {
        Ok(p) => p,
        Err(err) => {
            let _ = writer_tx
                .send(Frame::Message(Message::response_err(id, err)))
                .await;
            return;
        }
    };
    let answers = if p.answers_queries {
        QueryAnswers::Client
    } else {
        QueryAnswers::Service
    };
    let m = st.manager.clone();
    let attachment = match run_blocking(move || m.attach(&p.id, p.since, answers)).await {
        Ok(a) => a,
        Err(err) => {
            let _ = writer_tx
                .send(Frame::Message(Message::response_err(id, err)))
                .await;
            return;
        }
    };
    let started = Message::response_ok(id, json!({ "stream": stream_id }));
    if writer_tx.send(Frame::Message(started)).await.is_err() {
        return;
    }
    let (cancel_tx, cancel_rx) = oneshot::channel();
    attaches.insert(stream_id, cancel_tx);
    let tx = writer_tx.clone();
    tokio::spawn(forward_attach(stream_id, attachment, tx, cancel_rx));
}

async fn forward_attach(
    stream_id: u64,
    mut attachment: crate::Attachment,
    writer_tx: mpsc::Sender<Frame>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    loop {
        let item = tokio::select! {
            _ = &mut cancel_rx => return,
            item = attachment.next() => item,
        };
        let Some(item) = item else {
            let _ = writer_tx
                .send(Frame::Message(Message::End {
                    stream: stream_id,
                    error: None,
                }))
                .await;
            return;
        };
        if !send_attach_item(stream_id, item, &writer_tx).await {
            return;
        }
    }
}

async fn send_attach_item(
    stream_id: u64,
    item: AttachItem,
    writer_tx: &mpsc::Sender<Frame>,
) -> bool {
    match item {
        AttachItem::Attached { info, mode, offset } => {
            send_attach_event(
                stream_id,
                &WireAttachEvent::Attached {
                    info: info.into(),
                    mode: mode.into(),
                    offset,
                },
                writer_tx,
            )
            .await
        }
        AttachItem::Snapshot {
            offset,
            cols,
            rows,
            bytes,
        } => {
            let ev = WireAttachEvent::Snapshot {
                offset,
                cols,
                rows,
                len: bytes.len() as u64,
            };
            if !send_attach_event(stream_id, &ev, writer_tx).await {
                return false;
            }
            for part in bytes.chunks(MAX_CHUNK_BYTES) {
                let payload = encode_chunk(ChunkKind::Snapshot, offset, part);
                if writer_tx
                    .send(Frame::StreamBytes {
                        stream: stream_id,
                        payload,
                    })
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            true
        }
        AttachItem::Output { offset, bytes } => {
            for (index, part) in bytes.chunks(MAX_CHUNK_BYTES).enumerate() {
                let part_offset = offset.saturating_add((index * MAX_CHUNK_BYTES) as u64);
                let payload = encode_chunk(ChunkKind::Output, part_offset, part);
                if writer_tx
                    .send(Frame::StreamBytes {
                        stream: stream_id,
                        payload,
                    })
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            true
        }
        AttachItem::Resized { cols, rows } => {
            send_attach_event(
                stream_id,
                &WireAttachEvent::Resized { cols, rows },
                writer_tx,
            )
            .await
        }
        AttachItem::Exited { info } => {
            let _ = send_attach_event(
                stream_id,
                &WireAttachEvent::Exited { info: info.into() },
                writer_tx,
            )
            .await;
            let _ = writer_tx
                .send(Frame::Message(Message::End {
                    stream: stream_id,
                    error: None,
                }))
                .await;
            false
        }
    }
}

async fn send_attach_event(
    stream_id: u64,
    event: &WireAttachEvent,
    writer_tx: &mpsc::Sender<Frame>,
) -> bool {
    let Ok(data) = serde_json::to_value(event) else {
        return false;
    };
    writer_tx
        .send(Frame::Message(Message::Event {
            stream: stream_id,
            data,
        }))
        .await
        .is_ok()
}

async fn auth_conn(io: &mut &Stream, st: &State) -> bool {
    let rej = |c: &str, m: &str| Message::Rejected {
        error: ErrorBody::new(c, m),
        supported: RANGE,
    };
    let Some(Message::Hello { auth, .. }) = rx(io).await.ok().flatten() else {
        let _ = tx(io, &rej("protocol.handshake", "hello required")).await;
        return false;
    };
    let tok = auth
        .as_ref()
        .and_then(|a| a.as_value().get("token"))
        .and_then(Value::as_str);
    if !st.token.verify(tok.unwrap_or_default()) {
        let _ = tx(io, &rej("auth.unauthorized", "invalid token")).await;
        return false;
    }
    let srv = PeerInfo {
        name: "terminal-host".into(),
        version: st.manifest.version.clone(),
    };
    let id = uuid::Uuid::now_v7().to_string();
    let caps = vec![HOST_PROTOCOL_NAME.into()];
    let msg = Message::Welcome {
        protocol: 1,
        server: srv,
        capabilities: caps,
        connection_id: id,
        max_frame_len: Some(MAX_FRAME_LEN_LOCAL),
    };
    tx(io, &msg).await.is_ok()
}

pub async fn connect_authenticated(profile: &Profile) -> io::Result<LocalStream> {
    connect_authenticated_inner(profile, true).await
}

/// Connects and authenticates without requiring the `terminal-host/1` capability so an incompatible
/// host can still be asked to shut down cleanly (Q7).
pub async fn connect_authenticated_any_protocol(profile: &Profile) -> io::Result<LocalStream> {
    connect_authenticated_inner(profile, false).await
}

async fn connect_authenticated_inner(
    profile: &Profile,
    require_protocol: bool,
) -> io::Result<LocalStream> {
    #[cfg(unix)]
    super::unix_socket::verify_unix_endpoint_before_connect(profile)?;
    let token = read_token(profile)?;
    let stream = Stream::connect(local_socket_name(profile)?).await?;
    #[cfg(unix)]
    super::unix_socket::verify_unix_peer_uid(&stream)?;
    let local = LocalStream::new(stream);
    let mut io = local.get();
    let cli = PeerInfo {
        name: "massorca".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    };
    let auth = Some(Auth::from(json!({ "token": token.as_str() })));
    let hello = Message::Hello {
        protocol: RANGE,
        client: cli,
        capabilities: vec![],
        auth,
    };
    tx(&mut io, &hello).await?;
    match rx(&mut io).await? {
        Some(Message::Welcome { capabilities, .. }) => {
            if !require_protocol || capabilities.iter().any(|c| c == HOST_PROTOCOL_NAME) {
                Ok(local)
            } else {
                Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "host missing terminal-host/1 capability",
                ))
            }
        }
        Some(Message::Rejected { error, .. }) => {
            Err(io::Error::new(ErrorKind::PermissionDenied, error.message))
        }
        _ => Err(io::Error::new(
            ErrorKind::InvalidData,
            "unexpected handshake",
        )),
    }
}

pub async fn send_request(stream: &mut LocalStream, method: &str) -> io::Result<Value> {
    let mut io = stream.get();
    let req = Message::Request {
        id: 1,
        method: method.into(),
        params: json!({}),
    };
    tx(&mut io, &req).await?;
    match rx(&mut io).await? {
        Some(Message::Response {
            result: Some(v), ..
        }) => Ok(v),
        Some(Message::Response { error: Some(e), .. }) => Err(io::Error::other(e.message)),
        _ => Err(io::Error::new(ErrorKind::UnexpectedEof, "closed")),
    }
}

fn acquire_lock(profile: &Profile) -> Result<File, HostError> {
    let p = profile.dir().join("terminal-host.lock");
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(p)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => Err(HostError::AlreadyRunning),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

#[cfg(windows)]
async fn bind_endpoint(profile: &Profile) -> Result<(Listener, EndpointGuard), HostError> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let opts = ListenerOptions::new().name(local_socket_name(profile)?);
        let sd = massorca_profile::owner_only_security_descriptor()?;
        match opts.security_descriptor(sd).create_tokio() {
            Ok(listener) => return Ok((listener, EndpointGuard::none())),
            Err(e) if e.kind() == ErrorKind::PermissionDenied && Instant::now() < deadline => {
                tokio::time::sleep(POLL).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(unix)]
async fn bind_endpoint(profile: &Profile) -> Result<(Listener, EndpointGuard), HostError> {
    super::unix_socket::bind_and_publish(profile)
}

#[cfg(not(any(windows, unix)))]
async fn bind_endpoint(profile: &Profile) -> Result<(Listener, EndpointGuard), HostError> {
    let listener = ListenerOptions::new()
        .name(local_socket_name(profile)?)
        .create_tokio()?;
    Ok((listener, EndpointGuard::none()))
}
