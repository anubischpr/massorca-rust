//! `massorca browser open|list|switch|close` and worktree localhost preview URLs (CLI-15, BRW-07, decision 0254).

mod harness;

use std::time::Duration;

use harness::{Sandbox, git_repo, single_document, stdout_text, with_json};
use massorca_client::{Client, ConnectOptions};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_BROWSER_TABS_CHANGED};
use serde_json::Value;

fn setup_workspace(sandbox: &Sandbox, project_name: &str, ws_name: &str) -> Value {
    let repo = sandbox.home().join(project_name);
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = sandbox
        .home()
        .join(format!("ws-{project_name}"))
        .to_string_lossy()
        .into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            &repo_text,
            "--name",
            project_name,
            "--workspaces-root",
            &root_text,
        ],
    );
    sandbox.json_ok("default", &["workspace", "create", project_name, ws_name])
}

#[test]
fn browser_open_list_switch_close_and_events_work_end_to_end() {
    let sandbox = Sandbox::new();
    let ws = setup_workspace(&sandbox, "alpha", "feature");
    let ws_id = ws["id"].as_str().expect("workspace id").to_owned();

    // Start subscriber before opening tabs so we observe every browser.tabs_changed event.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let prof = Profile::resolve_with(
        Some(sandbox.home().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile");
    let mut sub = rt.block_on(async {
        let client = Client::connect(
            &prof,
            ConnectOptions::new(PeerInfo {
                name: "test-sub".to_owned(),
                version: "0.0.0".to_owned(),
            }),
        )
        .await
        .expect("connect subscriber");
        client.subscribe_events().await.expect("subscribe events")
    });

    // Open first tab.
    let tab1 = sandbox.json_ok(
        "default",
        &[
            "browser",
            "open",
            "https://example.com/docs",
            "-w",
            "feature",
            "--title",
            "Docs",
        ],
    );
    let id1 = tab1["id"].as_str().expect("tab1 id").to_owned();
    assert_eq!(tab1["workspace_id"], ws_id);
    assert_eq!(tab1["url"], "https://example.com/docs");
    assert_eq!(tab1["title"], "Docs");
    assert_eq!(tab1["active"], true);

    // Open second tab without activating (--no-focus).
    let tab2 = sandbox.json_ok(
        "default",
        &[
            "browser",
            "open",
            "https://example.com/api",
            "-w",
            "feature",
            "--no-focus",
        ],
    );
    let id2 = tab2["id"].as_str().expect("tab2 id").to_owned();
    assert_ne!(id1, id2);
    assert_eq!(tab2["active"], serde_json::Value::Null);

    let listed = sandbox.json_ok("default", &["browser", "list", "-w", "feature"]);
    assert_eq!(listed["active_tab_id"], id1);
    assert_eq!(listed["tabs"].as_array().map(Vec::len), Some(2));

    // Text table prints headers and both tabs.
    let text = stdout_text(
        &sandbox
            .run("default", &["browser", "list", "-w", "feature"])
            .success(),
    );
    assert!(text.contains("ID"), "{text}");
    assert!(text.contains(&id1), "{text}");
    assert!(text.contains("https://example.com/api"), "{text}");

    // Switch to tab2.
    let switched = sandbox.json_ok("default", &["browser", "switch", &id2, "-w", "feature"]);
    assert_eq!(switched["id"], id2);
    assert_eq!(switched["active"], true);

    let listed_after_switch = sandbox.json_ok("default", &["browser", "list", "-w", "feature"]);
    assert_eq!(listed_after_switch["active_tab_id"], id2);

    // Close active tab2 -> tab1 becomes active again.
    let closed = sandbox.json_ok("default", &["browser", "close", &id2, "-w", "feature"]);
    assert_eq!(closed["tab_id"], id2);
    assert_eq!(closed["active_tab_id"], id1);

    // Closing an already closed tab fails with browser.tab_not_found.
    let missing = single_document(
        &sandbox
            .run("default", &with_json(&["browser", "close", &id2]))
            .failure(),
    );
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["error"]["code"], "browser.tab_not_found");

    // Verify we received browser.tabs_changed events for open, open, switch, close.
    let events = rt.block_on(async {
        let mut seen = Vec::new();
        for _ in 0..4 {
            let item = tokio::time::timeout(Duration::from_secs(5), sub.next())
                .await
                .expect("event arrives in time")
                .expect("stream stays open")
                .expect("valid event item");
            let ev: ChangeEvent = serde_json::from_value(item).expect("ChangeEvent");
            if ev.topic == TOPIC_BROWSER_TABS_CHANGED {
                seen.push(ev);
            }
        }
        seen
    });
    assert_eq!(events.len(), 4, "{events:?}");
    assert!(events.iter().all(|e| e.id == ws_id), "{events:?}");

    // Removing the workspace cleans up its remaining tabs.
    sandbox.json_ok("default", &["workspace", "rm", "feature", "--force"]);
    let all_after_rm = sandbox.json_ok("default", &["browser", "list"]);
    assert_eq!(all_after_rm["tabs"], serde_json::json!([]));
}

#[test]
fn browser_open_preview_maps_stable_non_colliding_worktree_localhost_urls_and_refuses_unsafe_schemes()
 {
    let sandbox = Sandbox::new();
    let ws_a = setup_workspace(&sandbox, "proj-a", "main");
    let ws_b = setup_workspace(&sandbox, "proj-b", "main");
    let ws_a_id = ws_a["id"].as_str().expect("ws_a id");
    let ws_b_id = ws_b["id"].as_str().expect("ws_b id");

    let preview_a1 = sandbox.json_ok(
        "default",
        &[
            "browser",
            "open",
            "-w",
            ws_a_id,
            "--port",
            "5173",
            "--preview",
        ],
    );
    assert_eq!(preview_a1["preview"], true);
    assert_eq!(preview_a1["preview_host"], "main.orca.localhost");
    assert_eq!(preview_a1["url"], "http://main.orca.localhost:5173/");
    assert_eq!(preview_a1["target_url"], "http://localhost:5173/");

    // Same worktree keeps its host across ports and localhost URL rewrites.
    let preview_a2 = sandbox.json_ok(
        "default",
        &[
            "browser",
            "open",
            "http://127.0.0.1:8443/app",
            "-w",
            ws_a_id,
            "--preview",
        ],
    );
    assert_eq!(preview_a2["preview_host"], "main.orca.localhost");
    assert_eq!(preview_a2["url"], "http://main.orca.localhost:8443/app");
    assert_eq!(preview_a2["target_url"], "http://127.0.0.1:8443/app");

    // Second worktree with the same name gets a distinct non-colliding host.
    let preview_b = sandbox.json_ok(
        "default",
        &[
            "browser",
            "open",
            "-w",
            ws_b_id,
            "--port",
            "5173",
            "--preview",
        ],
    );
    let host_b = preview_b["preview_host"]
        .as_str()
        .expect("preview_host for ws_b");
    assert_ne!(host_b, "main.orca.localhost");
    assert!(host_b.starts_with("main-"), "{host_b}");
    assert!(host_b.ends_with(".orca.localhost"), "{host_b}");

    // Remote URLs with --preview and unsafe schemes are refused.
    for bad in [
        vec![
            "browser",
            "open",
            "https://example.com",
            "-w",
            ws_a_id,
            "--preview",
        ],
        vec!["browser", "open", "file:///etc/passwd", "-w", ws_a_id],
        vec!["browser", "open", "javascript:alert(1)", "-w", ws_a_id],
    ] {
        let err = single_document(&sandbox.run("default", &with_json(&bad)).failure());
        assert_eq!(err["ok"], false);
        assert_eq!(err["error"]["code"], "request.invalid_params", "{bad:?}");
    }
}
