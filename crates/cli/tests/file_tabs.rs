//! `massorca file open|diff|tabs` and HTML `--preview` browser pane integration (CLI-09, decision 0254).

mod harness;

use std::path::PathBuf;
use std::time::Duration;

use harness::{Sandbox, git_repo, single_document, stdout_text, with_json};
use massorca_client::{Client, ConnectOptions};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_BROWSER_TABS_CHANGED, TOPIC_FILE_TABS_CHANGED,
};

fn setup_worktree(sandbox: &Sandbox) -> (String, PathBuf) {
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = sandbox.home().join("ws").to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            &repo_text,
            "--workspaces-root",
            &root_text,
        ],
    );
    let created = sandbox.json_ok("default", &["workspace", "create", "repo", "feature"]);
    (
        created["id"].as_str().expect("ws id").to_owned(),
        PathBuf::from(created["path"].as_str().expect("ws path")),
    )
}

#[test]
fn file_open_preview_and_file_diff_manage_tabs_and_publish_events() {
    let sandbox = Sandbox::new();
    let (ws_id, dir) = setup_worktree(&sandbox);
    std::fs::create_dir_all(dir.join("out")).expect("create out dir");
    std::fs::write(dir.join("out").join("report.html"), "<h1>Preview</h1>\n").expect("write html");
    std::fs::write(dir.join("README.md"), "# Updated\n").expect("update readme");

    // Subscribe to events before opening tabs.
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

    // `file open` defaults to focus=false.
    let opened = sandbox.json_ok("default", &["file", "open", "README.md", "-w", "feature"]);
    assert_eq!(opened["kind"], "file");
    assert_eq!(opened["path"], "README.md");
    assert_eq!(opened["workspace_id"], ws_id);
    assert!(opened["preview"].is_null());
    assert!(opened["focus"].is_null());

    // Re-opening with --focus reuses the same tab id and activates it.
    let focused = sandbox.json_ok(
        "default",
        &["file", "open", "README.md", "-w", "feature", "--focus"],
    );
    assert_eq!(focused["id"], opened["id"]);
    assert_eq!(focused["focus"], true);
    assert_eq!(focused["active"], true);

    // `file open --preview` on HTML opens both a preview file tab and a linked browser preview tab.
    let html_preview = sandbox.json_ok(
        "default",
        &[
            "file",
            "open",
            "out/report.html",
            "-w",
            "feature",
            "--preview",
        ],
    );
    assert_eq!(html_preview["kind"], "file");
    assert_eq!(html_preview["path"], "out/report.html");
    assert_eq!(html_preview["preview"], true);
    let linked_btab = html_preview["browser_tab_id"]
        .as_str()
        .expect("linked browser tab id")
        .to_owned();
    let preview_url = html_preview["preview_url"].as_str().expect("preview url");
    assert!(preview_url.starts_with("file:///"), "{preview_url}");

    let browser_list = sandbox.json_ok("default", &["browser", "list", "-w", "feature"]);
    assert_eq!(browser_list["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(browser_list["tabs"][0]["id"], linked_btab);
    assert_eq!(browser_list["tabs"][0]["source_path"], "out/report.html");

    // `file diff --staged --preview` opens a diff tab.
    let diff = sandbox.json_ok(
        "default",
        &[
            "file",
            "diff",
            "README.md",
            "-w",
            "feature",
            "--staged",
            "--preview",
        ],
    );
    assert_eq!(diff["kind"], "diff");
    assert_eq!(diff["path"], "README.md");
    assert_eq!(diff["preview"], true);
    assert_eq!(diff["diff_target"]["mode"], "staged");

    // `file tabs` lists all three tabs (README file, report.html preview, README diff).
    let tabs = sandbox.json_ok("default", &["file", "tabs", "-w", "feature"]);
    assert_eq!(tabs["tabs"].as_array().map(Vec::len), Some(3));
    assert_eq!(tabs["active_tab_id"], opened["id"]);

    let text = stdout_text(
        &sandbox
            .run("default", &["file", "tabs", "-w", "feature"])
            .success(),
    );
    assert!(text.contains("out/report.html"), "{text}");
    assert!(text.contains("staged"), "{text}");

    // Running `file open` from inside the workspace cwd without `-w` resolves the current workspace.
    let mut cwd_cmd = sandbox.command("default");
    cwd_cmd.current_dir(&dir);
    let cwd_args = with_json(&["file", "open", "README.md"]);
    cwd_cmd.args(&cwd_args);
    let cwd_assert = sandbox
        .run_prepared("default", &cwd_args, &mut cwd_cmd)
        .success();
    let cwd_doc = single_document(&cwd_assert);
    assert_eq!(cwd_doc["ok"], true);
    assert_eq!(cwd_doc["result"]["id"], opened["id"]);

    // Verify we observed both file.tabs_changed and browser.tabs_changed events.
    let (file_events, browser_events) = rt.block_on(async {
        let mut f = 0usize;
        let mut b = 0usize;
        for _ in 0..6 {
            let item = tokio::time::timeout(Duration::from_secs(5), sub.next())
                .await
                .expect("event arrives")
                .expect("stream open")
                .expect("valid item");
            let ev: ChangeEvent = serde_json::from_value(item).expect("ChangeEvent");
            if ev.topic == TOPIC_FILE_TABS_CHANGED && ev.id == ws_id {
                f += 1;
            } else if ev.topic == TOPIC_BROWSER_TABS_CHANGED && ev.id == ws_id {
                b += 1;
            }
        }
        (f, b)
    });
    assert!(
        file_events >= 4,
        "expected file.tabs_changed events, got {file_events}"
    );
    assert!(
        browser_events >= 1,
        "expected browser.tabs_changed event, got {browser_events}"
    );
}

#[test]
fn file_open_and_diff_enforce_containment_and_git_repo_rules() {
    let sandbox = Sandbox::new();
    let (_ws_id, _dir) = setup_worktree(&sandbox);

    let folder = sandbox.home().join("plain-folder");
    std::fs::create_dir_all(&folder).expect("create plain folder");
    std::fs::write(folder.join("note.txt"), "hi\n").expect("write note");
    let folder_text = folder.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", folder_text.as_str(), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "plain-folder", "notes"]);

    // Folder workspace allows `file open` but refuses `file diff`.
    let folder_open = sandbox.json_ok("default", &["file", "open", "note.txt", "-w", "notes"]);
    assert_eq!(folder_open["kind"], "file");

    let folder_diff = single_document(
        &sandbox
            .run(
                "default",
                &with_json(&["file", "diff", "note.txt", "-w", "notes"]),
            )
            .failure(),
    );
    assert_eq!(folder_diff["ok"], false);
    assert_eq!(folder_diff["error"]["code"], "git.not_a_repository");

    // Path traversal and .git paths are refused.
    let outside = single_document(
        &sandbox
            .run(
                "default",
                &with_json(&["file", "open", "../secret.txt", "-w", "feature"]),
            )
            .failure(),
    );
    assert_eq!(outside["error"]["code"], "file.outside_workspace");

    let git_file = single_document(
        &sandbox
            .run(
                "default",
                &with_json(&["file", "diff", ".git/config", "-w", "feature"]),
            )
            .failure(),
    );
    assert_eq!(git_file["error"]["code"], "file.git_folder");
}
