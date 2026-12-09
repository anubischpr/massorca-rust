//! `massorca team swarm ...` end-to-end tests: fixed roles, lane queue auto-dispatch, ephemeral worker cleanup,
//! non-Git writer serialization, and Git worktree isolation + conflict-checked `bring-back` (decision 0250).

mod harness;

use std::path::{Path, PathBuf};

use harness::{Sandbox, eventually, git, git_repo, single_document, with_json};
use serde_json::{Value, json};

const UNTIL_SECS: &str = "60";

fn declare_fake(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let kind = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "permission_modes": [
            { "id": "default", "label": "Default", "args": ["--mode", "default"] },
            { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] }
        ],
        "default_permission_mode": "default",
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
    std::fs::create_dir_all(&dir).expect("create the kinds directory");
    std::fs::write(dir.join("fake.json"), kind.to_string()).expect("write a kind file");
}

fn team_sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    declare_fake(&sandbox);
    let root = sandbox.home().join("ws");
    let root_text = root.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "config",
            "set",
            "workspaces.default_root",
            root_text.as_str(),
        ],
    );
    sandbox.json_ok("default", &["team", "create", "alpha"]);
    sandbox
}

fn error_of(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure().code(1);
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

fn link_source(sandbox: &Sandbox, path: &Path, folder: bool, name: &str) {
    let text = path.to_string_lossy().into_owned();
    let mut args = vec!["project", "add", text.as_str()];
    if folder {
        args.push("--folder");
    }
    sandbox.json_ok("default", &args);
    sandbox.json_ok(
        "default",
        &["team", "update", "alpha", "--workspaces", "true"],
    );
    sandbox.json_ok(
        "default",
        &[
            "team",
            "project",
            "add",
            "alpha",
            name,
            "--source",
            text.as_str(),
        ],
    );
}

fn finish_fake_session(sandbox: &Sandbox, session: &str) {
    let waiting = sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            session,
            "--until",
            "waiting",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    let terminal = waiting["terminal_id"].as_str().expect("terminal_id");
    sandbox
        .run("default", &["terminal", "send", terminal, "yes"])
        .success();
}

#[test]
fn cli_swarm_roles_config_and_non_deletable_system_roles() {
    let sandbox = team_sandbox();

    let roles = sandbox.json_ok("default", &["team", "swarm", "roles", "alpha"]);
    let role_list = roles["roles"].as_array().expect("roles");
    assert_eq!(role_list.len(), 2, "{roles}");

    let refused = error_of(&sandbox, &["team", "bot", "rm", "alpha", "coordinator"]);
    assert_eq!(refused["code"], "team.system_role_fixed", "{refused}");

    let updated = sandbox.json_ok(
        "default",
        &[
            "team",
            "swarm",
            "role-update",
            "alpha",
            "monitor",
            "--character",
            "blob",
            "--model",
            "sonnet",
        ],
    );
    assert_eq!(updated["character"], "blob");
    assert_eq!(updated["model"], "sonnet");

    let cfg = sandbox.json_ok(
        "default",
        &["team", "swarm", "config", "alpha", "--max-workers", "3"],
    );
    assert_eq!(cfg["max_concurrent_workers"], 3);

    let show = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
    assert_eq!(show["config"]["max_concurrent_workers"], 3);
    assert_eq!(show["monitor_state"], "sleeping");
}

#[test]
fn cli_lane_queue_auto_dispatches_queued_subtask_and_archives_ephemeral_workers() {
    let sandbox = team_sandbox();
    sandbox.json_ok(
        "default",
        &[
            "team",
            "swarm",
            "role-update",
            "alpha",
            "coordinator",
            "--agent",
            "fake",
        ],
    );
    sandbox.json_ok(
        "default",
        &["team", "swarm", "config", "alpha", "--max-workers", "1"],
    );

    // Deterministic Coordinator decomposition runs immediately because `bare` is not used;
    // Wait: Coordinator uses `fake` which echoes the prompt with no `SWARM_DECISION:` after delimiter,
    // so Coordinator settles asynchronously and decomposes the 2 subtasks!
    sandbox.json_ok(
        "default",
        &[
            "team",
            "room",
            "post",
            "alpha",
            "1. Implement feature one\n2. Write tests for two",
        ],
    );

    let first_running = eventually("first lane task running with second queued", || {
        let swarm = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
        let queue = &swarm["queue"];
        if queue["running_count"] == 1 && queue["queued_count"] == 1 {
            let session = swarm["active_workers"][0]["session_id"]
                .as_str()
                .map(str::to_owned)?;
            let first_worker_id = swarm["active_workers"][0]["id"].as_str()?.to_owned();
            Some((session, first_worker_id))
        } else {
            None
        }
    });
    let (session1, worker1_id) = first_running;

    // Finish first worker -> lane queue must automatically dispatch second task without user intervention.
    finish_fake_session(&sandbox, &session1);

    let second_running = eventually("second queued subtask auto-dispatched", || {
        let swarm = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
        let workers = swarm["active_workers"].as_array()?;
        let second = workers
            .iter()
            .find(|w| w["id"] != worker1_id.as_str() && w["status"] == "running")?;
        second["session_id"].as_str().map(str::to_owned)
    });
    finish_fake_session(&sandbox, &second_running);

    let finished = eventually("mission completed and Monitor back asleep", || {
        let missions = sandbox.json_ok("default", &["team", "swarm", "missions", "alpha", "--all"]);
        let m = &missions["missions"][0];
        (m["status"] == "completed").then(|| m.clone())
    });
    assert_eq!(finished["monitor_state"], "sleeping", "{finished}");

    let active_workers = sandbox.json_ok("default", &["team", "swarm", "workers", "alpha"]);
    assert_eq!(
        active_workers["workers"].as_array().map(Vec::len),
        Some(0),
        "ephemeral workers are closed when mission completes: {active_workers}"
    );
    let all_workers = sandbox.json_ok("default", &["team", "swarm", "workers", "alpha", "--all"]);
    assert_eq!(all_workers["workers"].as_array().map(Vec::len), Some(2));
    for w in all_workers["workers"].as_array().expect("workers") {
        assert_eq!(w["status"], "archived", "{w}");
    }
    let user_bots = sandbox.json_ok("default", &["team", "bot", "list", "alpha"]);
    assert_eq!(
        user_bots["bots"].as_array().map(Vec::len),
        Some(0),
        "permanent user roster remains unpolluted"
    );
}

#[test]
fn cli_git_worktree_isolation_and_bring_back_merge_and_conflict() {
    let sandbox = team_sandbox();
    sandbox.json_ok(
        "default",
        &[
            "team",
            "swarm",
            "role-update",
            "alpha",
            "coordinator",
            "--agent",
            "fake",
        ],
    );
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    link_source(&sandbox, &repo, false, "core");

    sandbox.json_ok(
        "default",
        &[
            "team",
            "room",
            "post",
            "alpha",
            "1. Implement file a\n2. Implement file b",
        ],
    );

    let workers = eventually(
        "both parallel writer workers running in git worktrees",
        || {
            let swarm = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
            let active = swarm["active_workers"].as_array()?;
            if active.len() == 2
                && active
                    .iter()
                    .all(|w| w["status"] == "running" && w["workspace_id"].is_string())
            {
                Some((swarm["missions"][0].clone(), active.clone()))
            } else {
                None
            }
        },
    );
    let (mission, active_workers) = workers;
    let w1_ws = active_workers[0]["workspace_id"].as_str().expect("ws1");
    let w2_ws = active_workers[1]["workspace_id"].as_str().expect("ws2");
    assert_ne!(w1_ws, w2_ws, "parallel writers must not share a worktree");

    let ws1 = sandbox.json_ok("default", &["workspace", "show", w1_ws]);
    let ws2 = sandbox.json_ok("default", &["workspace", "show", w2_ws]);
    assert_eq!(ws1["kind"], "worktree");
    assert_eq!(ws2["kind"], "worktree");
    let wt1 = PathBuf::from(ws1["path"].as_str().expect("path1"));
    let wt2 = PathBuf::from(ws2["path"].as_str().expect("path2"));

    // Worker 1 makes a clean non-conflicting commit; finishing triggers `bring-back` merge to `repo`.
    std::fs::write(wt1.join("a.txt"), "from worker 1\n").expect("write a.txt");
    git(&wt1, &["add", "a.txt"]);
    git(&wt1, &["commit", "-q", "-m", "worker 1 change"]);

    let session1 = active_workers[0]["session_id"].as_str().expect("s1");
    finish_fake_session(&sandbox, session1);

    let mt1_id = mission["tasks"][0]["id"].as_str().expect("mt1");
    eventually("worker 1 bring-back merged cleanly", || {
        let shown = sandbox.json_ok(
            "default",
            &[
                "team",
                "swarm",
                "mission",
                mission["id"].as_str().expect("mid"),
            ],
        );
        let mt = shown["tasks"]
            .as_array()?
            .iter()
            .find(|t| t["id"] == mt1_id)?;
        (mt["bring_back"]["status"] == "merged").then_some(())
    });
    assert!(
        repo.join("a.txt").exists(),
        "bring-back must merge worker 1's commit into base repo checkout"
    );

    // Prepare a real merge conflict between `repo` and worker 2 on `README.md`.
    std::fs::write(repo.join("README.md"), "main line\n").expect("write main README");
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "main edit"]);

    std::fs::write(wt2.join("README.md"), "worker 2 line\n").expect("write wt2 README");
    git(&wt2, &["add", "README.md"]);
    git(&wt2, &["commit", "-q", "-m", "worker 2 conflicting edit"]);

    let session2 = active_workers[1]["session_id"].as_str().expect("s2");
    finish_fake_session(&sandbox, session2);

    let mt2_id = mission["tasks"][1]["id"].as_str().expect("mt2");
    let conflict_mt = eventually("worker 2 bring-back detects conflict", || {
        let shown = sandbox.json_ok(
            "default",
            &[
                "team",
                "swarm",
                "mission",
                mission["id"].as_str().expect("mid"),
            ],
        );
        let mt = shown["tasks"]
            .as_array()?
            .iter()
            .find(|t| t["id"] == mt2_id)?;
        (mt["bring_back"]["status"] == "conflict").then(|| mt.clone())
    });
    assert!(
        conflict_mt["bring_back"]["conflicts"]
            .as_array()
            .is_some_and(|c| c.iter().any(|p| p == "README.md")),
        "{conflict_mt}"
    );
    let err = error_of(&sandbox, &["team", "swarm", "bring-back", mt2_id]);
    assert_eq!(err["code"], "team.swarm_bring_back_conflict", "{err}");
}

#[test]
fn cli_non_git_folder_serializes_parallel_writers_one_at_a_time() {
    let sandbox = team_sandbox();
    sandbox.json_ok(
        "default",
        &[
            "team",
            "swarm",
            "role-update",
            "alpha",
            "coordinator",
            "--agent",
            "fake",
        ],
    );
    let folder = sandbox.home().join("plain-folder");
    std::fs::create_dir_all(&folder).expect("create plain folder");
    std::fs::write(folder.join("notes.txt"), "hello\n").expect("write file");
    link_source(&sandbox, &folder, true, "docs");

    sandbox.json_ok(
        "default",
        &[
            "team",
            "room",
            "post",
            "alpha",
            "1. Implement section one\n2. Write section two",
        ],
    );

    let (mission_id, s1) = eventually(
        "non-git folder mission has 1 running writer and 1 queued",
        || {
            let swarm = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
            let q = &swarm["queue"];
            if swarm["missions"].as_array().is_some_and(|m| !m.is_empty())
                && q["running_count"] == 1
                && q["queued_count"] == 1
            {
                let mid = swarm["missions"][0]["id"].as_str()?.to_owned();
                let session = swarm["active_workers"]
                    .as_array()?
                    .iter()
                    .find(|w| w["status"] == "running")
                    .and_then(|w| w["session_id"].as_str())
                    .map(str::to_owned)?;
                assert_eq!(swarm["config"]["max_concurrent_workers"], 5);
                Some((mid, session))
            } else {
                None
            }
        },
    );
    finish_fake_session(&sandbox, &s1);

    // Wait for second writer to auto-dispatch, then finish it.
    let s2 = eventually("second folder writer starts after first finishes", || {
        let swarm = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
        let w = swarm["active_workers"]
            .as_array()?
            .iter()
            .find(|w| w["status"] == "running" && w["session_id"] != s1.as_str())?;
        w["session_id"].as_str().map(str::to_owned)
    });
    finish_fake_session(&sandbox, &s2);

    eventually("folder mission completes cleanly", || {
        let shown = sandbox.json_ok("default", &["team", "swarm", "mission", &mission_id]);
        (shown["status"] == "completed").then_some(())
    });
}
