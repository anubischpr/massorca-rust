//! Parent links through the CLI (decision 0202): `workspace parent set` and `clear`, `workspace list --parent`, and the
//! parent line of `workspace show`. A refusal of the service comes back with its protocol code.

mod harness;

use harness::{Sandbox, git_repo, single_document, with_json};
use predicates::str::contains;
use serde_json::{Value, json};

/// Registers `<home>/repo` as a git project whose workspaces go under `<home>/ws`, and creates `base` and `kid` in it.
fn base_and_kid(sandbox: &Sandbox) {
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = sandbox.home().join("ws").to_string_lossy().into_owned();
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
    sandbox.json_ok("default", &["workspace", "create", "repo", "base"]);
    sandbox.json_ok("default", &["workspace", "create", "repo", "kid"]);
}

/// Runs `--json <args>`, which must fail; returns the error body.
fn error_of(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure();
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

/// The names of the workspaces in a `workspace list` result, in the order it gives them.
fn names_of(listed: &Value) -> Vec<&str> {
    listed["workspaces"]
        .as_array()
        .expect("a list of workspaces")
        .iter()
        .map(|workspace| workspace["name"].as_str().expect("a name"))
        .collect()
}

#[test]
fn a_parent_is_set_listed_shown_and_cleared() {
    let sandbox = Sandbox::new();
    base_and_kid(&sandbox);
    let base = sandbox.json_ok("default", &["workspace", "show", "base"]);

    let linked = sandbox.json_ok("default", &["workspace", "parent", "set", "kid", "base"]);

    assert_eq!(
        linked["parent"],
        json!({ "id": base["id"], "origin": "manual" })
    );
    assert_eq!(
        names_of(&sandbox.json_ok("default", &["workspace", "list", "--parent", "base"])),
        ["kid"]
    );
    assert_eq!(
        sandbox.json_ok("default", &["workspace", "show", "kid"])["parent"]["id"],
        base["id"]
    );
    sandbox
        .run("default", &["workspace", "show", "kid"])
        .success()
        .stdout(contains("parent:"))
        .stdout(contains("(manual)"));

    let cleared = sandbox.json_ok("default", &["workspace", "parent", "clear", "kid"]);

    assert!(cleared.get("parent").is_none(), "{cleared}");
    assert!(
        names_of(&sandbox.json_ok("default", &["workspace", "list", "--parent", "base"]))
            .is_empty()
    );
}

#[test]
fn a_self_parent_and_an_unknown_parent_are_refused_with_their_codes() {
    let sandbox = Sandbox::new();
    base_and_kid(&sandbox);

    let own = error_of(&sandbox, &["workspace", "parent", "set", "kid", "kid"]);
    assert_eq!(own["code"], "workspace.parent_cycle", "{own}");
    let unknown = error_of(&sandbox, &["workspace", "parent", "set", "kid", "nowhere"]);
    assert_eq!(unknown["code"], "workspace.not_found", "{unknown}");

    let shown = sandbox.json_ok("default", &["workspace", "show", "kid"]);
    assert!(
        shown.get("parent").is_none(),
        "a refused link changes nothing: {shown}"
    );
}

#[test]
fn a_folder_workspace_can_be_the_parent() {
    let sandbox = Sandbox::new();
    base_and_kid(&sandbox);
    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create folder");
    let notes_text = notes.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", notes_text.as_str(), "--folder"],
    );
    let main = sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);

    let linked = sandbox.json_ok("default", &["workspace", "parent", "set", "kid", "main"]);

    assert_eq!(linked["parent"]["id"], main["id"]);
    assert_eq!(
        names_of(&sandbox.json_ok("default", &["workspace", "list", "--parent", "main"])),
        ["kid"]
    );
}
