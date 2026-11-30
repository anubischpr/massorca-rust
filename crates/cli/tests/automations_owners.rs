//! `massorca automations` and owners end to end (AUTO-08): `show` names the owner and its token, `list` names the
//! orphans with their reasons, and `run`, `edit`, `enable`, `disable` and `remove` take `--expect-owner`, refused with a
//! typed conflict when it is not the owner now; an orphan is never enabled. The orphan is seeded in the store: registering SSH targets from a client belongs to AUTO-09.

mod harness;

use harness::{Sandbox, single_document, stdout_text, with_json};
use massorca_core_store::{OwnerHost, Store};
use serde_json::Value;

/// Folder project `app` and a daily automation `Morning PRs` in it; returns the automation as created.
fn automation(sandbox: &Sandbox) -> Value {
    let folder = sandbox.home().join("app");
    std::fs::create_dir_all(&folder).expect("create the folder");
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            folder.to_str().expect("utf-8 path"),
            "--name",
            "app",
            "--folder",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "automations",
            "create",
            "Morning PRs",
            "--project",
            "app",
            "--prompt",
            "Summarise the open pull requests",
            "--time",
            "09:00",
            "--zone",
            "UTC",
        ],
    )
}

fn error_code(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure();
    single_document(&outcome)["error"]["code"].clone()
}

fn token_of(automation: &Value) -> String {
    let owner = &automation["owner"]["owner"];
    format!(
        "{}/this_host/{}",
        owner["authority"].as_str().expect("an authority"),
        owner["revision"]
    )
}

#[test]
fn show_names_the_owner_and_its_token_and_list_names_no_orphans() {
    let sandbox = Sandbox::new();
    let created = automation(&sandbox);
    assert_eq!(created["owner"]["state"], "owned");
    assert_eq!(created["owner"]["owner"]["host"]["kind"], "this_host");
    let token = token_of(&created);

    let shown = stdout_text(
        &sandbox
            .run("default", &["automations", "show", "Morning PRs"])
            .success(),
    );
    assert!(shown.contains("owner: this host, revision 1\n"), "{shown}");
    assert!(
        shown.contains(&format!("owner token: {token}\n")),
        "{shown}"
    );

    let listed = stdout_text(&sandbox.run("default", &["automations", "list"]).success());
    assert!(listed.contains("Morning PRs"), "{listed}");
    assert!(!listed.contains("orphan"), "no orphan lines: {listed}");
    let listed = sandbox.json_ok("default", &["automations", "list"]);
    assert_eq!(listed["orphan_count"], 0);
}

#[test]
fn run_and_edit_with_another_owner_are_refused_and_the_seen_owner_is_accepted() {
    let sandbox = Sandbox::new();
    let created = automation(&sandbox);
    let token = token_of(&created);
    let stale = token.replace("/this_host/1", "/this_host/9");

    assert_eq!(
        error_code(
            &sandbox,
            &[
                "automations",
                "run",
                "Morning PRs",
                "--now",
                "--expect-owner",
                &stale
            ]
        ),
        "automation.owner_changed"
    );
    assert_eq!(
        error_code(
            &sandbox,
            &[
                "automations",
                "edit",
                "Morning PRs",
                "--name",
                "Renamed",
                "--expect-owner",
                &stale
            ]
        ),
        "automation.owner_changed"
    );
    let runs = sandbox.json_ok("default", &["automations", "runs", "Morning PRs"]);
    assert_eq!(
        runs["runs"].as_array().map(Vec::len),
        Some(0),
        "nothing ran"
    );

    let edited = sandbox.json_ok(
        "default",
        &[
            "automations",
            "edit",
            "Morning PRs",
            "--name",
            "Renamed",
            "--expect-owner",
            &token,
        ],
    );
    assert_eq!(edited["name"], "Renamed");

    let outcome = sandbox
        .run(
            "default",
            &[
                "automations",
                "run",
                "Renamed",
                "--now",
                "--expect-owner",
                "not-a-token",
            ],
        )
        .failure()
        .code(2);
    let text = String::from_utf8_lossy(&outcome.get_output().stderr).into_owned();
    assert!(text.contains("--expect-owner"), "{text}");
}

#[test]
fn list_names_an_orphan_with_its_reason_and_run_refuses_it() {
    let sandbox = Sandbox::new();
    let created = automation(&sandbox);
    let id = created["id"].as_str().expect("an id").to_owned();
    let store =
        Store::open(sandbox.profile_dir("default").join("store.sqlite3")).expect("the store");
    store
        .set_automation_owner(
            &id,
            &OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: None,
            },
        )
        .unwrap();

    let listed = stdout_text(&sandbox.run("default", &["automations", "list"]).success());
    assert!(listed.contains("orphans: 1\n"), "{listed}");
    assert!(
        listed.contains(&format!(
            "orphan Morning PRs ({id}): its SSH target build-box is not registered, so it never runs"
        )),
        "{listed}"
    );
    let shown = stdout_text(
        &sandbox
            .run("default", &["automations", "show", &id])
            .success(),
    );
    assert!(
        shown.contains("owner: SSH target build-box, revision 2\n"),
        "{shown}"
    );
    assert!(
        shown.contains(
            "owner state: orphan (its SSH target build-box is not registered, so it never runs)\n"
        ),
        "{shown}"
    );

    assert_eq!(
        error_code(&sandbox, &["automations", "run", &id, "--now"]),
        "automation.ssh_target_removed"
    );
}

#[test]
fn enable_disable_and_remove_take_the_owner_seen_and_an_orphan_is_never_enabled() {
    let sandbox = Sandbox::new();
    let created = automation(&sandbox);
    let id = created["id"].as_str().expect("an id").to_owned();
    let token = token_of(&created);
    let stale = token.replace("/this_host/1", "/this_host/9");

    for verb in ["disable", "remove"] {
        assert_eq!(
            error_code(
                &sandbox,
                &["automations", verb, &id, "--expect-owner", &stale]
            ),
            "automation.owner_changed"
        );
    }
    let disabled = sandbox.json_ok(
        "default",
        &["automations", "disable", &id, "--expect-owner", &token],
    );
    assert_eq!(disabled["enabled"], false);
    assert_eq!(
        error_code(
            &sandbox,
            &["automations", "enable", &id, "--expect-owner", &stale]
        ),
        "automation.owner_changed"
    );
    let enabled = sandbox.json_ok(
        "default",
        &["automations", "enable", &id, "--expect-owner", &token],
    );
    assert_eq!(enabled["enabled"], true);

    let store =
        Store::open(sandbox.profile_dir("default").join("store.sqlite3")).expect("the store");
    store
        .set_automation_owner(
            &id,
            &OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: None,
            },
        )
        .unwrap();
    sandbox.json_ok("default", &["automations", "disable", &id]);
    assert_eq!(
        error_code(&sandbox, &["automations", "enable", &id]),
        "automation.ssh_target_removed"
    );
    let shown = sandbox.json_ok("default", &["automations", "show", &id]);
    assert_eq!(shown["enabled"], false, "the refused enable wrote nothing");
    let removed = sandbox.json_ok("default", &["automations", "remove", &id]);
    assert_eq!(removed["id"], id.as_str());
}
