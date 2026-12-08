//! End-to-end CLI tests for automatic bring-back policies (`ask`, `auto`, `full`) and dry-run
//! conflict pre-check (decision 0251) using `massorca-fake-agent`.

mod harness;

use std::path::{Path, PathBuf};

use harness::{Sandbox, eventually, git, git_repo, single_document, with_json};
use serde_json::{Value, json};

const UNTIL_SECS: &str = "60";

fn declare_fake(sandbox: &Sandbox) {
    let kind = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": {
            "mechanism": "env-command",
            "events": {
                "start": "idle", "prompt": "working", "ask": "waiting",
                "stop": "done", "fail": "done:failure"
            },
            "result_field": "result"
        }
    });
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    std::fs::create_dir_all(&dir).expect("create kinds dir");
    std::fs::write(dir.join("fake.json"), kind.to_string()).expect("write kind file");
}

fn git_sandbox() -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    declare_fake(&sandbox);
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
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
    let lead = sandbox.json_ok("default", &["workspace", "create", "repo", "lead"]);
    let path = PathBuf::from(lead["path"].as_str().expect("workspace path"));
    (sandbox, path)
}

fn until(sandbox: &Sandbox, session: &str, state: &str) -> Value {
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            session,
            "--until",
            state,
            "--timeout",
            UNTIL_SECS,
        ],
    )
}

fn id_of(record: &Value) -> String {
    record["id"].as_str().expect("session id").to_owned()
}

fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn commit_file(dir: &Path, name: &str, content: &str, message: &str) {
    std::fs::write(dir.join(name), content).expect("write file");
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", message]);
}

#[test]
fn launch_policy_inherits_to_delegate_and_dry_run_prechecks_conflicts_cleanly() {
    let (sandbox, lead) = git_sandbox();
    commit_file(&lead, "shared.txt", "base\n", "base shared");

    let launched = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fake",
            "--workspace",
            "lead",
            "--bring-back-policy",
            "auto",
        ],
    );
    let parent = id_of(&launched["session"]);
    assert_eq!(launched["session"]["bring_back_policy"], "auto");
    until(&sandbox, &parent, "idle");

    // Inherit parent policy (`auto`) unless overridden; here override to `ask` for dry-run test.
    let inherited = sandbox.json_ok(
        "default",
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--prompt",
            "look around",
            "--read-only",
        ],
    );
    assert_eq!(inherited["bring_back_policy"], "auto");
    until(&sandbox, &id_of(&inherited), "done");

    let child_rec = sandbox.json_ok(
        "default",
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--prompt",
            "hold then report",
            "--title",
            "DryRun",
            "--bring-back-policy",
            "ask",
        ],
    );
    assert_eq!(child_rec["bring_back_policy"], "ask");
    let child = id_of(&child_rec);
    let child_ws = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "show",
            child_rec["workspace_id"].as_str().unwrap(),
        ],
    );
    let child_path = PathBuf::from(child_ws["path"].as_str().unwrap());
    until(&sandbox, &child, "working");
    commit_file(&child_path, "shared.txt", "child\n", "child shared");
    sandbox.json_ok(
        "default",
        &["agent", "prompt", &child, "release", "--force"],
    );
    until(&sandbox, &child, "done");

    // Dry-run while clean: reports clean without merging or marking brought back.
    let head_before = head(&lead);
    let dry_clean = sandbox.json_ok("default", &["agent", "bring-back", &child, "--dry-run"]);
    assert_eq!(dry_clean["merged"], false);
    assert!(dry_clean["child"]["brought_back_at_ms"].is_null());
    assert_eq!(head(&lead), head_before);

    // Introduce conflicting commit on parent's branch; dry-run detects conflict without dirtying tree.
    commit_file(&lead, "shared.txt", "parent\n", "parent shared");
    let head_conflict = head(&lead);
    let outcome = sandbox
        .run(
            "default",
            &with_json(&["agent", "bring-back", &child, "--dry-run"]),
        )
        .failure();
    let doc = single_document(&outcome);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["error"]["code"], "agent.merge_conflict", "{doc}");
    assert_eq!(doc["error"]["data"]["paths"], json!(["shared.txt"]));
    assert_eq!(head(&lead), head_conflict);
    assert!(git(&lead, &["status", "--porcelain"]).trim().is_empty());

    sandbox.json_ok("default", &["agent", "stop", &parent, "--force"]);
}

#[test]
fn auto_policy_merges_clean_child_and_aborts_conflicting_child_cleanly() {
    let (sandbox, lead) = git_sandbox();
    commit_file(&lead, "shared.txt", "base\n", "base shared");

    let parent_rec = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", "lead"],
    );
    let parent = id_of(&parent_rec);
    until(&sandbox, &parent, "idle");

    // 1) Clean child under `auto` merges automatically when done.
    let clean_rec = sandbox.json_ok(
        "default",
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--prompt",
            "hold clean",
            "--title",
            "AutoClean",
            "--bring-back-policy",
            "auto",
        ],
    );
    let clean_id = id_of(&clean_rec);
    let clean_ws = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "show",
            clean_rec["workspace_id"].as_str().unwrap(),
        ],
    );
    let clean_path = PathBuf::from(clean_ws["path"].as_str().unwrap());
    until(&sandbox, &clean_id, "working");
    commit_file(&clean_path, "auto_file.txt", "from child\n", "child commit");
    sandbox.json_ok(
        "default",
        &["agent", "prompt", &clean_id, "release", "--force"],
    );

    eventually("auto policy brings clean child back automatically", || {
        let shown = sandbox.json_ok("default", &["agent", "status", &clean_id]);
        (shown["brought_back_at_ms"].is_number()
            && shown["bring_back_state"] == "merged"
            && lead.join("auto_file.txt").is_file())
        .then_some(())
    });
    // `clean_id`'s prompt included `hold`, so `bring_back_prompt` quotes it back to the fake parent;
    // release the parent so it is idle again before testing the conflicting child under `auto`.
    until(&sandbox, &parent, "working");
    sandbox.json_ok(
        "default",
        &["agent", "prompt", &parent, "release", "--force"],
    );
    until(&sandbox, &parent, "done");

    // 2) Conflicting child under `auto` aborts cleanly and records conflict paths.
    let conflict_rec = sandbox.json_ok(
        "default",
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--prompt",
            "hold conflict",
            "--title",
            "AutoConflict",
            "--bring-back-policy",
            "auto",
        ],
    );
    let conflict_id = id_of(&conflict_rec);
    let conflict_ws = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "show",
            conflict_rec["workspace_id"].as_str().unwrap(),
        ],
    );
    let conflict_path = PathBuf::from(conflict_ws["path"].as_str().unwrap());
    until(&sandbox, &conflict_id, "working");
    commit_file(&conflict_path, "shared.txt", "child edit\n", "child edit");
    commit_file(&lead, "shared.txt", "parent edit\n", "parent edit");
    let head_before = head(&lead);

    sandbox.json_ok(
        "default",
        &["agent", "prompt", &conflict_id, "release", "--force"],
    );

    eventually(
        "auto policy records conflict without dirtying parent",
        || {
            let shown = sandbox.json_ok("default", &["agent", "status", &conflict_id]);
            (shown["bring_back_state"] == "conflict"
                && shown["bring_back_conflicts"] == json!(["shared.txt"]))
            .then_some(())
        },
    );
    assert!(
        sandbox.json_ok("default", &["agent", "status", &conflict_id])["brought_back_at_ms"]
            .is_null()
    );
    assert_eq!(head(&lead), head_before);
    assert!(git(&lead, &["status", "--porcelain"]).trim().is_empty());

    sandbox.json_ok("default", &["agent", "stop", &parent, "--force"]);
}

#[test]
fn full_policy_waits_for_working_parent_and_merges_when_parent_finishes() {
    let (sandbox, lead) = git_sandbox();

    let parent_rec = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", "lead"],
    );
    let parent = id_of(&parent_rec);
    until(&sandbox, &parent, "idle");

    let child_rec = sandbox.json_ok(
        "default",
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--prompt",
            "hold full",
            "--title",
            "FullChild",
            "--bring-back-policy",
            "full",
        ],
    );
    let child_id = id_of(&child_rec);
    let child_ws = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "show",
            child_rec["workspace_id"].as_str().unwrap(),
        ],
    );
    let child_path = PathBuf::from(child_ws["path"].as_str().unwrap());
    until(&sandbox, &child_id, "working");
    commit_file(
        &child_path,
        "full_file.txt",
        "from full child\n",
        "full commit",
    );

    // Put parent into `working` state before child finishes.
    sandbox.json_ok("default", &["agent", "prompt", &parent, "hold on"]);
    until(&sandbox, &parent, "working");

    sandbox.json_ok(
        "default",
        &["agent", "prompt", &child_id, "release", "--force"],
    );
    until(&sandbox, &child_id, "done");

    let mid = sandbox.json_ok("default", &["agent", "status", &child_id]);
    assert_eq!(mid["bring_back_state"], "pending");
    assert!(mid["brought_back_at_ms"].is_null());

    // Release parent so its turn ends -> `full` automatically merges the child.
    sandbox.json_ok(
        "default",
        &["agent", "prompt", &parent, "release", "--force"],
    );
    eventually("full policy merges once parent finishes turn", || {
        let shown = sandbox.json_ok("default", &["agent", "status", &child_id]);
        (shown["brought_back_at_ms"].is_number()
            && shown["bring_back_state"] == "merged"
            && lead.join("full_file.txt").is_file())
        .then_some(())
    });

    sandbox.json_ok("default", &["agent", "stop", &parent, "--force"]);
}
