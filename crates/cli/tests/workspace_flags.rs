//! Archive and pin of workspaces through the CLI (decision 0187): an archived workspace is left out of `workspace list`
//! until `--archived` asks for it, and each flag command prints the workspace it changed.

mod harness;

use harness::{Sandbox, git_repo};
use predicates::str::contains;

/// Adds `<home>/repo` as a git project whose workspaces go under `<home>/ws`.
fn add_repo_project(sandbox: &Sandbox) {
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let root = sandbox.home().join("ws");
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = root.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            repo_text.as_str(),
            "--workspaces-root",
            root_text.as_str(),
        ],
    );
}

#[test]
fn archive_hides_a_workspace_until_list_asks_for_archived_ones() {
    let sandbox = Sandbox::new();
    add_repo_project(&sandbox);
    sandbox.json_ok("default", &["workspace", "create", "repo", "kept"]);
    sandbox.json_ok("default", &["workspace", "create", "repo", "old"]);

    let archived = sandbox.json_ok("default", &["workspace", "archive", "old"]);
    assert_eq!(archived["name"], "old");
    assert_eq!(archived["archived"], true);

    let plain = sandbox.json_ok("default", &["workspace", "list"]);
    assert_eq!(plain["workspaces"].as_array().map(Vec::len), Some(1));
    assert_eq!(plain["workspaces"][0]["name"], "kept");
    sandbox
        .run("default", &["workspace", "list"])
        .success()
        .stdout(contains("kept"));

    let everything = sandbox.json_ok("default", &["workspace", "list", "--archived"]);
    assert_eq!(everything["workspaces"].as_array().map(Vec::len), Some(2));

    let unarchived = sandbox.json_ok("default", &["workspace", "unarchive", "old"]);
    assert!(unarchived.get("archived").is_none(), "{unarchived}");
    let back = sandbox.json_ok("default", &["workspace", "list"]);
    assert_eq!(back["workspaces"].as_array().map(Vec::len), Some(2));
}

#[test]
fn pin_and_unpin_print_the_workspace_and_an_unknown_one_is_refused() {
    let sandbox = Sandbox::new();
    add_repo_project(&sandbox);
    sandbox.json_ok("default", &["workspace", "create", "repo", "feature"]);

    let pinned = sandbox.json_ok("default", &["workspace", "pin", "feature"]);
    assert_eq!(pinned["name"], "feature");
    assert_eq!(pinned["pinned"], true);
    let unpinned = sandbox.json_ok("default", &["workspace", "unpin", "feature"]);
    assert!(unpinned.get("pinned").is_none(), "{unpinned}");

    sandbox
        .run("default", &["workspace", "archive", "no-such-workspace"])
        .failure()
        .stderr(contains("workspace.not_found"));
}
