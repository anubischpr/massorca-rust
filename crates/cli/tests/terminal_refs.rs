//! Cross-workspace terminal references through the CLI (decision 0231): `terminal ref add`, `terminal list --workspace`,
//! `terminal ref rm`, and refusal on same-workspace or missing targets.

mod harness;

use harness::{Sandbox, single_document, stdout_text, with_json};
use predicates::str::contains;
use serde_json::Value;

fn setup_two_workspaces(sandbox: &Sandbox) -> (Value, Value) {
    let proj_dir = sandbox.home().join("proj");
    let ws_a_dir = sandbox.home().join("ws-a");
    let ws_b_dir = sandbox.home().join("ws-b");
    std::fs::create_dir_all(&proj_dir).expect("create project folder");
    std::fs::create_dir_all(&ws_a_dir).expect("create ws-a folder");
    std::fs::create_dir_all(&ws_b_dir).expect("create ws-b folder");
    let proj_text = proj_dir.to_string_lossy().into_owned();
    let ws_a_text = ws_a_dir.to_string_lossy().into_owned();
    let ws_b_text = ws_b_dir.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", proj_text.as_str(), "--folder"],
    );
    let ws_a = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "proj",
            "ws-a",
            "--path",
            ws_a_text.as_str(),
        ],
    );
    let ws_b = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "proj",
            "ws-b",
            "--path",
            ws_b_text.as_str(),
        ],
    );
    (ws_a, ws_b)
}

#[test]
fn terminal_ref_add_list_rm_keeps_terminal_live_and_formats_text_and_json() {
    let sandbox = Sandbox::new();
    let (ws_a, _ws_b) = setup_two_workspaces(&sandbox);
    let ws_a_id = ws_a["id"].as_str().expect("ws-a id").to_owned();

    let created = sandbox.json_ok("default", &["terminal", "create", "ws-a"]);
    let tid = created["id"].as_str().expect("terminal id").to_owned();

    // Same-workspace reference is refused cleanly.
    let same_err = single_document(
        &sandbox
            .run(
                "default",
                &with_json(&["terminal", "ref", "add", "ws-a", &tid]),
            )
            .failure(),
    );
    assert_eq!(same_err["ok"], false);
    assert_eq!(same_err["error"]["code"], "request.invalid_params");

    // Reference into ws-b.
    let added = sandbox.json_ok("default", &["terminal", "ref", "add", "ws-b", &tid]);
    assert_eq!(added["terminal"]["id"], tid);
    assert_eq!(added["referenced_from"], ws_a_id);

    // JSON list for ws-b shows `references` with `referenced_from`.
    let listed = sandbox.json_ok("default", &["terminal", "list", "--workspace", "ws-b"]);
    assert_eq!(listed["terminals"].as_array().map(Vec::len), Some(0));
    assert_eq!(listed["references"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["references"][0]["terminal"]["id"], tid);
    assert_eq!(listed["references"][0]["referenced_from"], ws_a_id);

    // Human table for ws-b prints the referenced terminals section and source workspace id.
    let text = stdout_text(
        &sandbox
            .run("default", &["terminal", "list", "--workspace", "ws-b"])
            .success(),
    );
    assert!(text.contains("referenced terminals:"), "{text}");
    assert!(text.contains("REFERENCED FROM"), "{text}");
    assert!(text.contains(&tid), "{text}");
    assert!(text.contains(&ws_a_id), "{text}");

    // Remove reference and confirm terminal stays live.
    let removed = sandbox.json_ok("default", &["terminal", "ref", "rm", "ws-b", &tid]);
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["terminal_id"], tid);

    let shown = sandbox.json_ok("default", &["terminal", "show", &tid]);
    assert_eq!(shown["id"], tid);
    assert_eq!(shown["state"], "live");

    let listed_after = sandbox.json_ok("default", &["terminal", "list", "--workspace", "ws-b"]);
    assert!(listed_after.get("references").is_none());

    sandbox
        .run("default", &["terminal", "ref", "rm", "ws-b", &tid])
        .success()
        .stdout(contains("no reference for terminal"));
}
