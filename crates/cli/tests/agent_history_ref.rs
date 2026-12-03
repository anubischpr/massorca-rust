//! A terminal run of a kind that names its conversation in a history file learns that conversation as it ends (decision
//! 0054, amended), and a resume passes it with `--conversation`. The fake agent plays the vendor CLI; the test writes the
//! history file the vendor would write, under a fake home.

mod harness;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use harness::{ChildGuard, Sandbox, eventually, massorca_in, single_document, with_json};
use serde_json::{Value, json};

/// Conversation ids in the form the vendor uses (a UUID).
const FIRST: &str = "6f1d2c3a-4b5c-4d6e-8f70-123456789abc";
const SECOND: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";
const OTHER: &str = "b2c3d4e5-f6a7-4b8c-9d0e-1f2a3b4c5d6e";
const OLD: &str = "c3d4e5f6-a7b8-4c9d-8e0f-2a3b4c5d6e7f";

/// Declares `kind` as the fake agent with Antigravity's resume form and its history source.
fn declare_agy(sandbox: &Sandbox, kind: &str) {
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    let declared = json!({
        "id": kind,
        "name": "Antigravity test",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "resume": ["--conversation", "{ref}"],
        "session_ref": {
            "history": {
                "dir": "{home}/.gemini/antigravity-cli",
                "file": "history.jsonl",
                "folder": "workspace",
                "time": "timestamp",
                "conversation": "conversationId"
            }
        },
        "status": { "mechanism": "none" }
    });
    fs::write(dir.join(format!("{kind}.json")), declared.to_string()).expect("write a kind");
}

/// A fake user home, with the Windows known folders the service resolves below `USERPROFILE`.
fn fake_user_home(sandbox: &Sandbox) -> PathBuf {
    let home = sandbox.home().join("user");
    for known in [["AppData", "Roaming"], ["AppData", "Local"]] {
        fs::create_dir_all(home.join(known[0]).join(known[1])).expect("create a known folder");
    }
    home
}

/// Starts the service with its home at `user_home`, and waits until it serves.
fn spawn_service(sandbox: &Sandbox, user_home: &Path) -> ChildGuard {
    sandbox.track("default");
    let mut command = massorca_in(sandbox.home());
    command
        .args(["--profile", "default", "service", "run"])
        .env("HOME", user_home)
        .env("USERPROFILE", user_home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let guard = ChildGuard::new(command.spawn().expect("the service starts"));
    sandbox.wait_for_running("default", true);
    guard
}

/// A folder project and workspace `main`; returns the folder path as the service stores it.
fn add_workspace(sandbox: &Sandbox) -> String {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).expect("create the folder");
    let notes_text = notes.to_str().expect("a UTF-8 path");
    sandbox.json_ok("default", &["project", "add", notes_text, "--folder"]);
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
    sandbox.json_ok("default", &["workspace", "show", "main"])["path"]
        .as_str()
        .expect("the workspace's path")
        .to_owned()
}

/// Starts `kind` in `main`; returns the session as the start reports it.
fn start(sandbox: &Sandbox, kind: &str) -> Value {
    let started = sandbox.json_ok("default", &["agent", "start", kind, "--workspace", "main"]);
    let terminal = started["terminal_id"]
        .as_str()
        .expect("a terminal")
        .to_owned();
    wait_for_line(sandbox, &terminal, "fake-agent: ready");
    started
}

fn status(sandbox: &Sandbox, session: &str) -> Value {
    sandbox.json_ok("default", &["agent", "status", session])
}

/// The session once its run has exited.
fn exited(sandbox: &Sandbox, session: &str) -> Value {
    eventually("the run to exit", || {
        let shown = status(sandbox, session);
        (shown["execution"]["state"] == "exited").then_some(shown)
    })
}

/// Waits until `line` is on the terminal's screen.
fn wait_for_line(sandbox: &Sandbox, terminal: &str, line: &str) {
    eventually(&format!("`{line}` on the agent's screen"), || {
        let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
        screen["lines"]
            .as_array()
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|shown| shown.as_str().map(str::trim) == Some(line))
            })
            .then_some(())
    });
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after the epoch")
            .as_millis(),
    )
    .expect("a time in range")
}

/// One record of the vendor's history: a prompt in `folder` at `time`, in `conversation`.
fn record(time: i64, folder: &str, conversation: &str) -> String {
    json!({
        "display": "a prompt",
        "timestamp": time,
        "workspace": folder,
        "conversationId": conversation
    })
    .to_string()
}

/// Writes the vendor's history file under the fake home.
fn write_history(user_home: &Path, lines: &[String]) {
    let dir = user_home.join(".gemini").join("antigravity-cli");
    fs::create_dir_all(&dir).expect("create the vendor's folder");
    let mut text = lines.join("\n");
    text.push('\n');
    fs::write(dir.join("history.jsonl"), text).expect("write the history");
}

#[test]
fn a_run_names_the_conversation_its_history_records_and_a_resume_passes_it() {
    let sandbox = Sandbox::new();
    declare_agy(&sandbox, "agy");
    let user_home = fake_user_home(&sandbox);
    let _service = spawn_service(&sandbox, &user_home);
    let folder = add_workspace(&sandbox);
    let started = start(&sandbox, "agy");
    let id = started["id"].as_str().expect("a session id").to_owned();

    // What the vendor writes once the run has a prompt: a record from before the start, one of another folder, a line
    // that is not a record, and two records of the run's own conversation.
    let now = now_ms();
    write_history(
        &user_home,
        &[
            "this line is not json".to_owned(),
            record(1, &folder, OLD),
            record(now, "C:/somewhere/else", OTHER),
            json!({ "timestamp": "soon", "workspace": folder, "conversationId": OTHER })
                .to_string(),
            record(now, &folder, FIRST),
            record(now + 1, &folder, FIRST),
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &id, "--force"]);
    let stopped = exited(&sandbox, &id);
    assert_eq!(stopped["agent_ref"], FIRST, "{stopped}");

    let resumed = sandbox.json_ok("default", &["agent", "resume", &id]);
    assert_eq!(resumed["execution"]["state"], "live", "{resumed}");
    let terminal = resumed["terminal_id"]
        .as_str()
        .expect("a terminal")
        .to_owned();
    wait_for_line(&sandbox, &terminal, &format!("fake-agent: resumed {FIRST}"));
    sandbox.json_ok("default", &["agent", "stop", &id, "--force"]);
}

#[test]
fn two_conversations_in_the_folder_while_another_session_of_the_kind_runs_name_none() {
    let sandbox = Sandbox::new();
    declare_agy(&sandbox, "agy");
    let user_home = fake_user_home(&sandbox);
    let _service = spawn_service(&sandbox, &user_home);
    let folder = add_workspace(&sandbox);
    let first = start(&sandbox, "agy");
    let first_id = first["id"].as_str().expect("a session id").to_owned();
    let second = start(&sandbox, "agy");
    let second_id = second["id"].as_str().expect("a session id").to_owned();

    let now = now_ms();
    write_history(
        &user_home,
        &[
            record(now, &folder, FIRST),
            record(now + 1, &folder, SECOND),
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &first_id, "--force"]);
    let stopped = exited(&sandbox, &first_id);
    assert!(stopped["agent_ref"].is_null(), "{stopped}");

    // Without a ref the session cannot resume, and it says so.
    let outcome = sandbox
        .run("default", &with_json(&["agent", "resume", &first_id]))
        .failure();
    let document = single_document(&outcome);
    assert_eq!(
        document["error"]["code"], "agent.resume_unavailable",
        "{document}"
    );
    assert!(
        document["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("its agent ref is not known")),
        "{document}"
    );
    // The other session is still running.
    assert_eq!(status(&sandbox, &second_id)["execution"]["state"], "live");
    sandbox.json_ok("default", &["agent", "stop", &second_id, "--force"]);
}
