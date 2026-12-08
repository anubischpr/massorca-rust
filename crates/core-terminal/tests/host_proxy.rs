//! Integration tests for `terminal-host/1` proxy protocol, `HostTerminalClient`, and `TerminalBackend`.

mod manager_support;

use std::collections::BTreeMap;
use std::time::Duration;

use manager_support::{SIZE, TIMEOUT, line, marker_command, script_shell, shell, visible};
use massorca_core_terminal::host::wire::{WireCreateSpec, WireInputParams};
use massorca_core_terminal::host::{HostTerminalClient, connect_authenticated, start_host};
use massorca_core_terminal::pty::PtySize;
use massorca_core_terminal::shell::EnvSnapshot;
use massorca_core_terminal::{
    AttachItem, AttachMode, BackendAttachment, CreateSpec, EnvValue, ExitWait, ManagerConfig,
    QueryAnswers, ReadinessState, ReadySignal, ReadyWait, ShellChoice, StartupBarrier, StartupSpec,
    TerminalBackend, TerminalError, TerminalManager, TerminalState, TerminalTheme,
};
use massorca_profile::{Profile, create_home};
use massorca_protocol::methods::terminals::decode_chunk;
use massorca_protocol::{Frame, MAX_FRAME_LEN_LOCAL, Message, read_frame, write_frame};
use serde_json::json;

fn test_profile(dir: &std::path::Path) -> Profile {
    let home = dir.join("h");
    create_home(&home).expect("home");
    Profile::resolve_with(Some(home), Some("proxy-test".into()), |_| None).expect("profile")
}

async fn next_item(att: &mut BackendAttachment) -> Option<AttachItem> {
    tokio::time::timeout(TIMEOUT, att.next())
        .await
        .expect("timed out waiting for attach item")
}

async fn wait_for_output(att: &mut BackendAttachment, needle: &str) -> Vec<u8> {
    let mut collected = Vec::new();
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for output {needle:?}; got: {:?}",
            visible(&collected).as_string()
        );
        let item = tokio::time::timeout(left, att.next())
            .await
            .expect("attach read timed out")
            .expect("attach ended before expected output");
        if let AttachItem::Output { bytes, .. } = item {
            collected.extend_from_slice(&bytes);
            if visible(&collected).contains(needle) {
                return collected;
            }
        }
    }
}

#[tokio::test]
async fn host_proxy_full_lifecycle_attach_resume_inventory_and_close() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let profile = test_profile(dir.path());
    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0-test");
    let host = start_host(profile.clone(), cfg).await.expect("start_host");

    let client = HostTerminalClient::connect(profile)
        .await
        .expect("connect HostTerminalClient");
    assert_eq!(
        client.ping().await.expect("ping")["pid"],
        std::process::id()
    );
    assert_eq!(client.status().await.expect("status")["live_terminals"], 0);

    let backend = TerminalBackend::HostProxy(client.clone());
    assert!(backend.is_host_proxy());

    assert_eq!(
        backend.theme_async().await.expect("theme"),
        TerminalTheme::Dark
    );
    backend
        .set_theme_async(TerminalTheme::Light)
        .await
        .expect("set_theme");
    assert_eq!(
        backend.theme_async().await.expect("theme"),
        TerminalTheme::Light
    );

    let mut env = BTreeMap::new();
    env.insert(
        "PROXY_SECRET".to_owned(),
        EnvValue::new("top-secret-value".to_owned()),
    );
    let spec = CreateSpec {
        workspace_id: "ws-proxy".into(),
        cwd: dir.path().into(),
        shell: Some(shell()),
        env,
        size: SIZE,
        title: Some("Proxy Shell".into()),
        request_id: Some("req-idempotent-1".into()),
        holds_secrets: true,
    };
    let created = backend.create_async(spec.clone()).await.expect("create");
    assert_eq!(created.workspace_id, "ws-proxy");
    assert_eq!(created.title.as_deref(), Some("Proxy Shell"));
    assert!(created.holds_secrets);
    assert_eq!(created.state, TerminalState::Live);

    // Repeated request_id returns the exact same terminal.
    let deduped = backend.create_async(spec).await.expect("dedup create");
    assert_eq!(deduped.id, created.id);

    let listed = backend.list_async(Some("ws-proxy")).await.expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);
    assert_eq!(
        backend.get_async(&created.id).await.expect("show").id,
        created.id
    );

    let mut att = backend
        .attach_async(&created.id, None, QueryAnswers::Service)
        .await
        .expect("attach");
    assert!(matches!(
        next_item(&mut att).await,
        Some(AttachItem::Attached {
            mode: AttachMode::Snapshot,
            ..
        })
    ));
    assert!(matches!(
        next_item(&mut att).await,
        Some(AttachItem::Snapshot { cols, rows, .. }) if cols == SIZE.cols && rows == SIZE.rows
    ));

    let (cmd1, exp1) = marker_command("first");
    backend
        .input_async(&created.id, &cmd1)
        .await
        .expect("input");
    wait_for_output(&mut att, &exp1).await;
    let since = att.offset();
    assert!(since > 0);

    let new_size = PtySize {
        cols: 100,
        rows: 30,
    };
    let resized_info = backend
        .resize_async(&created.id, new_size)
        .await
        .expect("resize");
    assert_eq!(resized_info.cols, 100);
    assert_eq!(resized_info.rows, 30);

    // Wait for Resized event on attach stream.
    let mut saw_resize = false;
    for _ in 0..16 {
        match next_item(&mut att).await {
            Some(AttachItem::Resized {
                cols: 100,
                rows: 30,
            }) => {
                saw_resize = true;
                break;
            }
            Some(AttachItem::Output { .. }) => continue,
            other => panic!("unexpected item while waiting for resize: {other:?}"),
        }
    }
    assert!(saw_resize, "expected Resized attach event");

    let inv = backend
        .inventory_async(Some("ws-proxy"))
        .await
        .expect("inventory");
    assert_eq!(inv.len(), 1);
    assert_eq!(inv[0].info.workspace_id, "ws-proxy");
    assert!(inv[0].info.holds_secrets);
    assert_eq!(inv[0].info.cols, 100);
    assert_eq!(inv[0].info.rows, 30);
    assert_eq!(inv[0].info.title.as_deref(), Some("Proxy Shell"));
    assert_eq!(inv[0].request_id.as_deref(), Some("req-idempotent-1"));
    assert!(inv[0].offsets.end >= since);

    assert_eq!(client.live_count().await.expect("live_count"), 1);
    assert!(
        client
            .text(&created.id)
            .await
            .expect("text")
            .contains(&exp1)
    );
    assert!(
        client
            .visible_text(&created.id)
            .await
            .expect("visible_text")
            .contains(&exp1)
    );
    assert_eq!(client.memory().await.expect("memory").len(), 1);
    let members = client.member_pids().await.expect("member_pids");
    assert_eq!(members.len(), 1);
    if let Some(pid) = created.pid {
        assert_eq!(
            client
                .still_members(&created.id, &[pid])
                .await
                .expect("still_members"),
            vec![pid]
        );
    }
    client.pin(&created.id, true).await.expect("pin");
    client.pin(&created.id, false).await.expect("unpin");

    // Verify sync TerminalBackend adapter from a blocking pool thread.
    let sync_backend = backend.clone();
    let sync_id = created.id.clone();
    tokio::task::spawn_blocking(move || {
        assert_eq!(sync_backend.get(&sync_id).expect("sync get").id, sync_id);
        assert_eq!(sync_backend.live_count(), 1);
    })
    .await
    .expect("spawn_blocking");

    // Detach, produce output while detached, then re-attach with `since`.
    drop(att);
    let (cmd2, exp2) = marker_command("missed");
    backend
        .input_async(&created.id, &cmd2)
        .await
        .expect("input2");
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut resumed = backend
        .attach_async(&created.id, Some(since), QueryAnswers::Client)
        .await
        .expect("re-attach");
    assert!(matches!(
        next_item(&mut resumed).await,
        Some(AttachItem::Attached { mode: AttachMode::Resume, offset, .. }) if offset == since
    ));
    wait_for_output(&mut resumed, &exp2).await;

    // Exercise query_reply on both the attach stream and RPC client.
    let BackendAttachment::HostProxy(ref host_att) = resumed else {
        panic!("expected HostProxy attachment");
    };
    host_att
        .query_reply(b"\x1b[1;1R")
        .await
        .expect("stream query_reply");
    backend
        .query_reply_async(&created.id, b"\x1b[2;2R")
        .await
        .expect("rpc query_reply");

    // Kill and verify Exited + stream termination + wait_for_exit + close.
    let killed = backend.kill_async(&created.id, false).await.expect("kill");
    assert_eq!(killed.state, TerminalState::Exited);
    loop {
        match next_item(&mut resumed).await {
            Some(AttachItem::Exited { info }) => {
                assert_eq!(info.state, TerminalState::Exited);
                break;
            }
            Some(AttachItem::Output { .. } | AttachItem::Resized { .. }) => continue,
            other => panic!("unexpected item before Exited: {other:?}"),
        }
    }
    assert!(next_item(&mut resumed).await.is_none());

    let wait = backend
        .wait_for_exit_async(&created.id, Duration::from_secs(2))
        .await
        .expect("wait_for_exit");
    assert!(matches!(wait, ExitWait::Exited(_)));

    backend.close_async(&created.id).await.expect("close");
    assert!(matches!(
        backend.get_async(&created.id).await,
        Err(TerminalError::NotFound)
    ));

    // Embedded shutdown must NOT apply to HostProxy, and explicit shutdown_host stops the host.
    backend.shutdown();
    assert_eq!(
        client.status().await.expect("still alive")["live_terminals"],
        0
    );
    let _ = client.shutdown_host().await.expect("shutdown_host");
    drop(client);
    tokio::time::timeout(Duration::from_secs(5), host.wait())
        .await
        .expect("host wait")
        .expect("host ok");
}

#[tokio::test]
async fn raw_binary_frames_redacted_debug_and_embedded_parity() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let profile = test_profile(dir.path());
    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0-test");
    let host = start_host(profile.clone(), cfg.clone())
        .await
        .expect("start_host");

    // 1. Verify Debug redaction on wire types carrying env or input bytes.
    let mut env = BTreeMap::new();
    env.insert(
        "VAULT_TOKEN".to_owned(),
        "super-secret-token-xyz".to_owned(),
    );
    let wire_spec = WireCreateSpec {
        workspace_id: "ws".into(),
        cwd: dir.path().into(),
        shell: None,
        env,
        cols: 80,
        rows: 24,
        title: None,
        request_id: None,
        holds_secrets: true,
        startup_command: None,
    };
    let spec_dbg = format!("{wire_spec:?}");
    assert!(spec_dbg.contains("VAULT_TOKEN"));
    assert!(!spec_dbg.contains("super-secret-token-xyz"));

    let wire_in = WireInputParams {
        id: "t1".into(),
        data: "c2VjcmV0LWJ5dGVz".into(),
    };
    assert!(!format!("{wire_in:?}").contains("c2VjcmV0LWJ5dGVz"));

    // 2. Verify raw 0x01 (snapshot) and 0x00 (output) binary frame tags on attach stream.
    let created = host
        .manager
        .create(CreateSpec {
            workspace_id: "ws".into(),
            cwd: dir.path().into(),
            shell: Some(script_shell("echo BINARY_OK")),
            env: BTreeMap::new(),
            size: SIZE,
            title: None,
            request_id: None,
            holds_secrets: false,
        })
        .expect("create");

    let raw = connect_authenticated(&profile).await.expect("connect");
    let mut io = raw.get();
    write_frame(
        &mut io,
        &Frame::Message(Message::Request {
            id: 1,
            method: "attach".into(),
            params: json!({ "id": created.id, "answers_queries": false }),
        }),
        MAX_FRAME_LEN_LOCAL,
    )
    .await
    .expect("write attach");

    let mut saw_snap_tag = false;
    let mut saw_out_or_exit = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while tokio::time::Instant::now() < deadline {
        let Some(frame) = read_frame(&mut io, MAX_FRAME_LEN_LOCAL)
            .await
            .expect("read")
        else {
            break;
        };
        match frame {
            Frame::StreamBytes { payload, .. } => {
                let chunk = decode_chunk(&payload).expect("chunk");
                if payload[0] == 0x01 {
                    saw_snap_tag = true;
                    assert_eq!(
                        chunk.kind,
                        massorca_protocol::methods::terminals::ChunkKind::Snapshot
                    );
                } else if payload[0] == 0x00 {
                    saw_out_or_exit = true;
                    assert_eq!(
                        chunk.kind,
                        massorca_protocol::methods::terminals::ChunkKind::Output
                    );
                }
            }
            Frame::Message(Message::End { .. }) => {
                saw_out_or_exit = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_snap_tag && saw_out_or_exit);
    drop(raw);

    // 3. Embedded TerminalBackend parity smoke check.
    let embedded = TerminalBackend::Embedded(TerminalManager::new(cfg));
    assert!(!embedded.is_host_proxy());
    let emb_term = embedded
        .create_async(CreateSpec {
            workspace_id: "ws-emb".into(),
            cwd: dir.path().into(),
            shell: Some(script_shell("echo EMB_OK")),
            env: BTreeMap::new(),
            size: SIZE,
            title: Some("Emb".into()),
            request_id: Some("emb-req".into()),
            holds_secrets: false,
        })
        .await
        .expect("emb create");
    assert_eq!(
        embedded.inventory_async(Some("ws-emb")).await.expect("inv")[0]
            .request_id
            .as_deref(),
        Some("emb-req")
    );
    let _ = embedded
        .wait_for_exit_async(&emb_term.id, TIMEOUT)
        .await
        .expect("wait");
    embedded.close_async(&emb_term.id).await.expect("close");
    embedded.shutdown();

    let _ = host.shutdown.send(true);
    tokio::time::timeout(Duration::from_secs(5), host.wait())
        .await
        .expect("host wait")
        .expect("host ok");
}

#[tokio::test]
async fn host_proxy_propagates_startup_readiness_and_osc7_cwd() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let target_dir = dir.path().join("tracked");
    std::fs::create_dir_all(&target_dir).expect("tracked dir");
    let raw_target = target_dir.to_string_lossy().replace('\\', "/");
    let osc7_uri = if raw_target.starts_with('/') {
        format!("file://localhost{raw_target}")
    } else {
        format!("file:///{raw_target}")
    };
    let payload_file = dir.path().join("proxy_ready.bin");
    std::fs::write(&payload_file, format!("\x1b[?2004h\x1b]7;{osc7_uri}\x07"))
        .expect("write payload");

    let shell_choice = if cfg!(windows) {
        let script = dir.path().join("proxy_ready.cmd");
        let body = format!(
            "@echo off\r\ntype \"{}\"\r\nset /p cmd=\r\necho PROXY_GOT:%cmd%\r\n",
            payload_file.display()
        );
        std::fs::write(&script, body).expect("write cmd");
        ShellChoice {
            program: "cmd.exe".to_owned(),
            args: vec![
                "/d".to_owned(),
                "/c".to_owned(),
                script.display().to_string(),
            ],
        }
    } else {
        let script = dir.path().join("proxy_ready.sh");
        let body = format!(
            "cat '{}'\nIFS= read -r cmd\nprintf 'PROXY_GOT:%s\\n' \"$cmd\"\n",
            payload_file.display()
        );
        std::fs::write(&script, body).expect("write sh");
        ShellChoice {
            program: "sh".to_owned(),
            args: vec![script.display().to_string()],
        }
    };

    let profile = test_profile(dir.path());
    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0-test");
    let host = start_host(profile.clone(), cfg).await.expect("start_host");
    let client = HostTerminalClient::connect(profile)
        .await
        .expect("connect HostTerminalClient");
    let backend = TerminalBackend::HostProxy(client.clone());

    let startup = StartupSpec {
        bytes: line("hello-proxy"),
        barrier: StartupBarrier::WaitForSignal,
        timeout: Some(Duration::from_secs(10)),
    };
    let created = backend
        .create_with_startup_async(
            CreateSpec {
                workspace_id: "ws-proxy-ready".into(),
                cwd: dir.path().into(),
                shell: Some(shell_choice),
                env: BTreeMap::new(),
                size: SIZE,
                title: None,
                request_id: None,
                holds_secrets: false,
            },
            Some(startup),
        )
        .await
        .expect("create_with_startup_async");

    let mut att = backend
        .attach_async(&created.id, Some(0), QueryAnswers::Service)
        .await
        .expect("attach");
    assert_eq!(
        backend
            .wait_for_ready_async(&created.id, TIMEOUT)
            .await
            .expect("wait_for_ready_async"),
        ReadyWait::Ready(ReadySignal::BracketedPaste)
    );
    assert_eq!(
        backend
            .readiness_async(&created.id)
            .await
            .expect("readiness_async"),
        ReadinessState::Ready(ReadySignal::BracketedPaste)
    );
    wait_for_output(&mut att, "PROXY_GOT:hello-proxy").await;
    assert_eq!(
        backend.get_async(&created.id).await.expect("get").cwd,
        target_dir.display().to_string()
    );

    drop(att);
    let _ = backend.close_async(&created.id).await;
    let _ = client.shutdown_host().await;
    drop(client);
    tokio::time::timeout(Duration::from_secs(5), host.wait())
        .await
        .expect("host wait")
        .expect("host ok");
}
