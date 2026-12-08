//! `massorca prototype list|show|annotate` against temporary workspace prototype folders
//! (PROTO-02, WS-41, decision 0255).

mod harness;

use std::fs;
use std::path::Path;
use std::time::Duration;

use harness::{Sandbox, git_repo, single_document, stdout_text, with_json};
use massorca_client::{Client, ConnectOptions};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_PROTOTYPES_CHANGED};
use serde_json::{Value, json};

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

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
fn prototype_list_show_and_annotate_round_trip_with_temp_folders() {
    let sandbox = Sandbox::new();
    let ws = setup_workspace(&sandbox, "alpha", "feature");
    let ws_id = ws["id"].as_str().expect("workspace id").to_owned();
    let ws_path = Path::new(ws["path"].as_str().expect("workspace path")).to_path_buf();

    // Empty listing returns zero sets and prints `(no prototypes)`.
    let empty = sandbox.json_ok("default", &["prototype", "list"]);
    assert_eq!(empty["active_count"], 0);
    assert_eq!(empty["sets"], json!([]));
    let empty_text = stdout_text(&sandbox.run("default", &["prototype", "list"]).success());
    assert!(empty_text.contains("(no prototypes)"), "{empty_text}");

    // Seed two prototype sets in the temporary workspace.
    let set_id = "20261028-201500-k3f9q2";
    let set_dir = ws_path.join("prototypes").join(set_id);
    write_file(
        &set_dir.join("request.json"),
        &json!({
            "title": "Dashboard Refresh",
            "prompt": "Explore clean dashboard cards",
            "agent": "claude",
            "created_at_ms": 2_000,
            "main_direction": "A"
        })
        .to_string(),
    );
    write_file(
        &set_dir.join("directions.json"),
        &json!({
            "A": { "name": "Grid Summary", "tradeoff": "High scan density" },
            "B": { "name": "Timeline Focus", "tradeoff": "Chronological clarity" }
        })
        .to_string(),
    );
    write_file(&set_dir.join("A.html"), "<html><h1>A</h1></html>");
    write_file(&set_dir.join("B.html"), "<html><h1>B1</h1></html>");
    write_file(&set_dir.join("B-v2.html"), "<html><h1>B2</h1></html>");

    // Subscribe to events to verify `prototypes.changed` is emitted on annotate.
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
                name: "proto-cli-test".to_owned(),
                version: "0.0.0".to_owned(),
            }),
        )
        .await
        .expect("connect");
        client.subscribe_events().await.expect("subscribe")
    });

    // `prototype list` returns the set and prints table columns.
    let listed = sandbox.json_ok("default", &["prototype", "list", "--project", "alpha"]);
    assert_eq!(listed["active_count"], 1);
    assert_eq!(listed["sets"][0]["id"], set_id);
    assert_eq!(listed["sets"][0]["project_name"], "alpha");
    assert_eq!(listed["sets"][0]["agent"], "claude");
    assert_eq!(listed["sets"][0]["direction_count"], 2);

    let list_text = stdout_text(&sandbox.run("default", &["prototype", "list"]).success());
    assert!(list_text.contains(set_id), "{list_text}");
    assert!(list_text.contains("Dashboard Refresh"), "{list_text}");

    // `prototype annotate` creates a pin.
    let created = sandbox.json_ok(
        "default",
        &[
            "prototype",
            "annotate",
            set_id,
            "-w",
            "feature",
            "-d",
            "B",
            "--version",
            "2",
            "-s",
            "h1",
            "--kind",
            "text",
            "--label",
            "Hero title",
            "-n",
            "Tighten tracking",
            "--edit",
            "fontSize=28px",
            "--edit",
            "color=#111827",
            "--viewport",
            "desktop",
            "--x",
            "0.25",
            "--y",
            "0.12",
        ],
    );
    let pin_id = created["pin"]["id"].as_str().expect("pin id").to_owned();
    assert_eq!(pin_id, "pin-1");
    assert_eq!(created["pins"].as_array().map(Vec::len), Some(1));

    // `prototype annotate` updates the existing pin.
    let updated = sandbox.json_ok(
        "default",
        &[
            "prototype",
            "annotate",
            set_id,
            "--pin",
            &pin_id,
            "-d",
            "B",
            "-s",
            "h1",
            "-n",
            "Use tight display tracking",
            "--edit",
            "lineHeight=1.1",
        ],
    );
    assert_eq!(updated["pin"]["note"], "Use tight display tracking");
    assert_eq!(updated["pin"]["edits"]["fontSize"], "28px");
    assert_eq!(updated["pin"]["edits"]["lineHeight"], "1.1");

    // `prototype show --include-html` exposes directions, files, HTML, and persisted pin.
    let shown = sandbox.json_ok("default", &["prototype", "show", set_id, "--include-html"]);
    assert_eq!(shown["set"]["pin_count"], 1);
    assert_eq!(shown["pins"][0]["id"], pin_id);
    assert_eq!(shown["direction_html"]["B"], "<html><h1>B2</h1></html>");
    let show_text = stdout_text(
        &sandbox
            .run("default", &["prototype", "show", set_id])
            .success(),
    );
    assert!(show_text.contains("Grid Summary"), "{show_text}");
    assert!(
        show_text.contains("Use tight display tracking"),
        "{show_text}"
    );

    // `prototype annotate --delete` removes the pin.
    let deleted = sandbox.json_ok(
        "default",
        &[
            "prototype",
            "annotate",
            set_id,
            "--pin",
            &pin_id,
            "--delete",
        ],
    );
    assert_eq!(deleted["pins"], json!([]));

    // Deleting missing pin exits non-zero with `prototype.pin_not_found`.
    let missing = single_document(
        &sandbox
            .run(
                "default",
                &with_json(&[
                    "prototype",
                    "annotate",
                    set_id,
                    "--pin",
                    &pin_id,
                    "--delete",
                ]),
            )
            .failure(),
    );
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["error"]["code"], "prototype.pin_not_found");

    // Verify `prototypes.changed` events fired for create, update, and delete.
    let events = rt.block_on(async {
        let mut seen = Vec::new();
        for _ in 0..3 {
            let item = tokio::time::timeout(Duration::from_secs(5), sub.next())
                .await
                .expect("event arrives")
                .expect("stream open")
                .expect("valid json");
            let ev: ChangeEvent = serde_json::from_value(item).expect("ChangeEvent");
            if ev.topic == TOPIC_PROTOTYPES_CHANGED {
                seen.push(ev);
            }
        }
        seen
    });
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|e| e.id == ws_id));
}
