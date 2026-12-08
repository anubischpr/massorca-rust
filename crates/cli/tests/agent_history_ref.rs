//! A terminal run of a kind that names its conversation in a history file learns that conversation as it ends (decision
//! 0054, amended), or at the next service start when the service never saw it end, and a resume passes it with
//! `--conversation`. The fake agent plays the vendor CLI; the test writes the history file the vendor would write, under a
//! fake home.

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

/// The note an automatic resume leaves on its run (decision 0054, amended).
const AUTO_NOTE: &str = "Resumed automatically after the service restarted.";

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
        .env("MASSORCA_TERMINAL_HOST", "embedded")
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

/// Starts `kind` in `main`, and waits until its program has printed that it is ready.
fn start(sandbox: &Sandbox, kind: &str) -> Value {
    let started = sandbox.json_ok("default", &["agent", "start", kind, "--workspace", "main"]);
    let terminal = started["terminal_id"]
        .as_str()
        .expect("a terminal")
        .to_owned();
    wait_for_line(sandbox, &terminal, "fake-agent: ready");
    started
}

fn id_of(session: &Value) -> String {
    session["id"].as_str().expect("a session id").to_owned()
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

fn notes_of(session: &Value) -> Vec<String> {
    session["notes"]
        .as_array()
        .map(|notes| {
            notes
                .iter()
                .filter_map(|note| note.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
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
    let id = id_of(&started);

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
    let first_id = id_of(&start(&sandbox, "agy"));
    let second_id = id_of(&start(&sandbox, "agy"));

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

#[test]
fn a_session_that_ran_in_the_folder_during_the_window_names_no_conversation() {
    // The second session's conversation is recorded before the first's, so the first session's first record in the
    // folder is the second's. The second session ends before the first, so only the overlap of their runs shows it.
    let sandbox = Sandbox::new();
    declare_agy(&sandbox, "agy");
    let user_home = fake_user_home(&sandbox);
    let _service = spawn_service(&sandbox, &user_home);
    let folder = add_workspace(&sandbox);
    let first_id = id_of(&start(&sandbox, "agy"));
    let second_id = id_of(&start(&sandbox, "agy"));

    let now = now_ms();
    write_history(
        &user_home,
        &[
            record(now, &folder, SECOND),
            record(now + 1, &folder, FIRST),
        ],
    );
    sandbox.json_ok("default", &["agent", "stop", &second_id, "--force"]);
    exited(&sandbox, &second_id);
    sandbox.json_ok("default", &["agent", "stop", &first_id, "--force"]);
    let stopped = exited(&sandbox, &first_id);
    assert!(stopped["agent_ref"].is_null(), "{stopped}");
}

#[test]
fn a_run_the_service_never_saw_end_learns_its_conversation_and_resumes_with_it_at_the_next_start() {
    let sandbox = Sandbox::new();
    declare_agy(&sandbox, "agy");
    let user_home = fake_user_home(&sandbox);
    let mut service = spawn_service(&sandbox, &user_home);
    let folder = add_workspace(&sandbox);
    let started = start(&sandbox, "agy");
    let id = id_of(&started);

    // The vendor records the run's conversation, then the service dies without ending the run.
    write_history(&user_home, &[record(now_ms(), &folder, FIRST)]);
    service.kill_now();
    sandbox.wait_for_running("default", false);

    // The next start finds the run live, learns its conversation from the history, and resumes it.
    let _service = spawn_service(&sandbox, &user_home);
    let resumed = eventually("the run to start again", || {
        let shown = status(&sandbox, &id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != started["terminal_id"])
            .then_some(shown)
    });
    assert_eq!(resumed["agent_ref"], FIRST, "{resumed}");
    assert!(
        notes_of(&resumed).contains(&AUTO_NOTE.to_owned()),
        "{resumed}"
    );
    let terminal = resumed["terminal_id"]
        .as_str()
        .expect("a terminal")
        .to_owned();
    wait_for_line(&sandbox, &terminal, &format!("fake-agent: resumed {FIRST}"));
    sandbox.json_ok("default", &["agent", "stop", &id, "--force"]);
}

#[test]
fn a_run_the_service_stopped_gracefully_resumes_with_its_conversation_at_the_next_start() {
    let sandbox = Sandbox::new();
    declare_agy(&sandbox, "agy");
    let user_home = fake_user_home(&sandbox);
    let _service = spawn_service(&sandbox, &user_home);
    let folder = add_workspace(&sandbox);
    let started = start(&sandbox, "agy");
    let id = id_of(&started);

    // The run is live when the service stops on purpose: its end is recorded as the service stops.
    write_history(&user_home, &[record(now_ms(), &folder, FIRST)]);
    sandbox.run("default", &["service", "stop"]).success();
    sandbox.wait_for_running("default", false);

    let _service = spawn_service(&sandbox, &user_home);
    let resumed = eventually("the run to start again", || {
        let shown = status(&sandbox, &id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != started["terminal_id"])
            .then_some(shown)
    });
    assert_eq!(resumed["agent_ref"], FIRST, "{resumed}");
    assert!(
        notes_of(&resumed).contains(&AUTO_NOTE.to_owned()),
        "{resumed}"
    );
    let terminal = resumed["terminal_id"]
        .as_str()
        .expect("a terminal")
        .to_owned();
    wait_for_line(&sandbox, &terminal, &format!("fake-agent: resumed {FIRST}"));
    sandbox.json_ok("default", &["agent", "stop", &id, "--force"]);
}
