//! A kind's standing launch settings (decision 0174) through the real binary, with the fake agent declared as kind
//! `fake`: `agent settings set|show|clear`, the standing program, arguments and variables of every run, and `agent start
//! --env`, whose values win over the standing ones. Every value here is a placeholder.

mod harness;

use std::fs;
use std::path::Path;
use std::process::Stdio;

use harness::{ChildGuard, Sandbox, eventually, massorca_in, single_document, with_json};
use serde_json::{Value, json};

/// Kept secret: given on stdin, reported by the fake agent as set or unset only, and searched for in the profile.
const SECRET_VALUE: &str = "placeholder-standing-secret-2c9a";

/// Declares kind `fake` running `program`.
fn declare_fake(sandbox: &Sandbox, program: &str) {
    sandbox.prepare_profile("default");
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    let fake = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [program],
        "prompt": { "mode": "argv" }
    });
    fs::write(dir.join("fake.json"), fake.to_string()).expect("write the fake kind");
}

fn fake_agent() -> &'static str {
    env!("CARGO_BIN_EXE_massorca-fake-agent")
}

/// The service at trace level, with the fake agent told which variables to report on and which to show.
fn spawn_service(sandbox: &Sandbox) -> ChildGuard {
    sandbox.track("default");
    let child = massorca_in(sandbox.home())
        .args(["--profile", "default", "service", "run"])
        .env("MASSORCA_LOG", "trace")
        .env("FAKE_AGENT_PROBE_ENV", "STANDING_SECRET,ANTHROPIC_BASE_URL")
        .env("FAKE_AGENT_SHOW_ENV", "SHARED,STANDING_ONLY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the service starts");
    let guard = ChildGuard::new(child);
    sandbox.wait_for_running("default", true);
    guard
}

fn project(sandbox: &Sandbox) {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).expect("the project folder");
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            notes.to_str().expect("a UTF-8 path"),
            "--folder",
        ],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
}

/// `agent start fake` in workspace `main` with `extra` arguments; returns the terminal id.
fn start_fake(sandbox: &Sandbox, extra: &[&str]) -> String {
    let mut args = vec![
        "agent",
        "start",
        "fake",
        "--workspace",
        "main",
        "--read-only",
    ];
    args.extend_from_slice(extra);
    let started = sandbox.json_ok("default", &args);
    started["terminal_id"]
        .as_str()
        .expect("a terminal id")
        .to_owned()
}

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

fn files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn standing_settings_reach_every_run_and_a_start_wins_over_them() {
    let sandbox = Sandbox::new();
    declare_fake(&sandbox, fake_agent());
    let service = spawn_service(&sandbox);
    project(&sandbox);

    let set = sandbox.json_ok(
        "default",
        &[
            "agent",
            "settings",
            "set",
            "fake",
            "--arg",
            "--model",
            "--arg",
            "standing",
            "--env",
            "SHARED=standing",
            "--env",
            "STANDING_ONLY=only",
        ],
    );
    assert_eq!(set["kind"], "fake");
    assert_eq!(set["args"], json!(["--model", "standing"]));
    assert_eq!(set["env_names"], json!(["SHARED", "STANDING_ONLY"]));
    assert!(set.get("env").is_none(), "no value comes back: {set}");

    // A secret value comes from stdin, never from an argument.
    let secret = sandbox
        .run_with_input(
            "default",
            &with_json(&[
                "agent",
                "settings",
                "set",
                "fake",
                "--secret-env",
                "STANDING_SECRET",
            ]),
            format!("{SECRET_VALUE}\n").as_bytes(),
        )
        .success();
    let secret = single_document(&secret)["result"].clone();
    assert_eq!(
        secret["env_names"],
        json!(["SHARED", "STANDING_ONLY", "STANDING_SECRET"])
    );

    let shown = sandbox
        .run("default", &["agent", "settings", "show", "fake"])
        .success();
    let text = String::from_utf8_lossy(&shown.get_output().stdout).into_owned();
    assert!(text.contains("arguments: --model standing"), "{text}");
    assert!(text.contains("STANDING_SECRET"), "{text}");
    assert!(
        !text.contains(SECRET_VALUE) && !text.contains("only"),
        "{text}"
    );

    let plain = start_fake(&sandbox, &[]);
    wait_for_line(&sandbox, &plain, "fake-agent: model standing");
    wait_for_line(&sandbox, &plain, "fake-agent: value SHARED [standing]");
    wait_for_line(&sandbox, &plain, "fake-agent: value STANDING_ONLY [only]");
    wait_for_line(&sandbox, &plain, "fake-agent: env STANDING_SECRET set");

    // The start's own arguments come later and its variables replace the standing ones of the same name.
    let own = start_fake(
        &sandbox,
        &["--env", "SHARED=caller", "--", "--model", "caller"],
    );
    wait_for_line(&sandbox, &own, "fake-agent: model caller");
    wait_for_line(&sandbox, &own, "fake-agent: value SHARED [caller]");
    wait_for_line(&sandbox, &own, "fake-agent: value STANDING_ONLY [only]");

    // Removing a variable and the arguments leaves the rest.
    let changed = sandbox.json_ok(
        "default",
        &[
            "agent",
            "settings",
            "set",
            "fake",
            "--no-args",
            "--unset-env",
            "SHARED",
        ],
    );
    assert!(changed.get("args").is_none(), "{changed}");
    assert_eq!(
        changed["env_names"],
        json!(["STANDING_ONLY", "STANDING_SECRET"])
    );
    let after = start_fake(&sandbox, &[]);
    wait_for_line(&sandbox, &after, "fake-agent: value SHARED unset");
    wait_for_line(&sandbox, &after, "fake-agent: value STANDING_ONLY [only]");

    let cleared = sandbox.json_ok("default", &["agent", "settings", "clear", "fake"]);
    assert_eq!(cleared, json!({ "kind": "fake", "removed": true }));
    let none = sandbox.json_ok("default", &["agent", "settings", "show", "fake"]);
    assert_eq!(none, json!({ "kind": "fake" }));

    drop(service);
    sandbox.run("default", &["service", "stop"]).success();
    let mut files = Vec::new();
    files_under(&sandbox.profile_dir("default"), &mut files);
    for path in &files {
        let bytes = fs::read(path).unwrap_or_default();
        let found = bytes
            .windows(SECRET_VALUE.len())
            .any(|window| window == SECRET_VALUE.as_bytes());
        assert!(!found, "{} holds the secret value", path.display());
    }
}

#[test]
fn a_standing_program_runs_a_kind_whose_own_program_is_missing() {
    let sandbox = Sandbox::new();
    declare_fake(&sandbox, "massorca-test-no-such-agent");
    let _service = spawn_service(&sandbox);
    project(&sandbox);

    let refused = |sandbox: &Sandbox| -> Value {
        let outcome = sandbox
            .run(
                "default",
                &with_json(&[
                    "agent",
                    "start",
                    "fake",
                    "--workspace",
                    "main",
                    "--read-only",
                ]),
            )
            .failure();
        single_document(&outcome)["error"].clone()
    };
    assert_eq!(refused(&sandbox)["code"], "agent.not_installed");

    let set = sandbox.json_ok(
        "default",
        &[
            "agent",
            "settings",
            "set",
            "fake",
            "--program",
            fake_agent(),
        ],
    );
    // The CLI sends the path made absolute, which on Windows also turns its separators into backslashes.
    let absolute = std::path::absolute(fake_agent()).expect("an absolute path");
    assert_eq!(set["program"], absolute.to_str().expect("a UTF-8 path"));
    let run = start_fake(&sandbox, &[]);
    wait_for_line(&sandbox, &run, "fake-agent: ready");

    // A program that does not resolve is refused and never repeated.
    let missing = sandbox
        .run(
            "default",
            &with_json(&[
                "agent",
                "settings",
                "set",
                "fake",
                "--program",
                "massorca-test-no-such-wrapper",
            ]),
        )
        .failure();
    let error = single_document(&missing)["error"].clone();
    assert_eq!(error["code"], "agent.not_installed", "{error}");
    assert!(
        !error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("massorca-test-no-such-wrapper"),
        "{error}"
    );

    sandbox.json_ok(
        "default",
        &["agent", "settings", "set", "fake", "--no-program"],
    );
    assert_eq!(refused(&sandbox)["code"], "agent.not_installed");
}

#[test]
fn an_unknown_kind_and_a_reserved_name_are_refused() {
    let sandbox = Sandbox::new();
    declare_fake(&sandbox, fake_agent());
    let _service = spawn_service(&sandbox);

    let error = |args: &[&str]| -> Value {
        let outcome = sandbox.run("default", &with_json(args)).failure();
        single_document(&outcome)["error"].clone()
    };
    assert_eq!(
        error(&["agent", "settings", "set", "no-such-kind", "--arg", "-x"])["code"],
        "agent.kind_not_found"
    );
    let reserved = error(&[
        "agent",
        "settings",
        "set",
        "fake",
        "--env",
        "MASSORCA_SESSION_ID=placeholder-reserved",
    ]);
    assert_eq!(reserved["code"], "request.invalid_params", "{reserved}");
    assert!(
        !reserved["message"]
            .as_str()
            .unwrap_or_default()
            .contains("placeholder-reserved"),
        "{reserved}"
    );
    // An `--env` without `=` is refused before anything is sent.
    let malformed = sandbox
        .run("default", &["agent", "start", "fake", "--env", "NOVALUE"])
        .failure();
    let stderr = String::from_utf8_lossy(&malformed.get_output().stderr).into_owned();
    assert!(stderr.contains("KEY=VALUE"), "{stderr}");
}

/// A value given to `--env` is never repeated: not by a refused option, nor by a refusal of the name it sets.
#[test]
fn an_env_value_is_never_echoed_and_a_dangerous_name_is_refused_when_set() {
    const VALUE: &str = "placeholder-echo-check-71e4";
    let sandbox = Sandbox::new();
    declare_fake(&sandbox, fake_agent());
    let _service = spawn_service(&sandbox);

    let without_name = format!("={VALUE}");
    let without_equals = VALUE.to_owned();
    for text in [&without_name, &without_equals] {
        for args in [
            vec!["agent", "start", "fake", "--env", text.as_str()],
            vec!["agent", "settings", "set", "fake", "--env", text.as_str()],
        ] {
            let outcome = sandbox.run("default", &args).failure();
            let output = outcome.get_output();
            let shown = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(shown.contains("KEY=VALUE"), "{args:?}: {shown}");
            assert!(!shown.contains(VALUE), "{args:?} echoed the value: {shown}");
        }
    }

    // A name that loads code is refused when it is set, naming the name only.
    for name in ["NODE_OPTIONS", "LD_PRELOAD"] {
        let pair = format!("{name}={VALUE}");
        let outcome = sandbox
            .run(
                "default",
                &with_json(&["agent", "settings", "set", "fake", "--env", &pair]),
            )
            .failure();
        let error = single_document(&outcome)["error"].clone();
        assert_eq!(error["code"], "request.invalid_params", "{error}");
        let message = error["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(name) && !message.contains(VALUE),
            "{error}"
        );
    }
    let none = sandbox.json_ok("default", &["agent", "settings", "show", "fake"]);
    assert_eq!(none, json!({ "kind": "fake" }), "nothing was stored");
}

/// A standing endpoint override (decision 0174, amendment A5) is accepted, shown by name wherever the settings are
/// shown, reaches a host-admin run that holds secrets because of it, and never appears by value. A start's own `--env`
/// of the same class is still refused in a run holding secrets. The endpoint is a loopback port nothing listens on.
/// Declares kind `fake` with a model that has an Orchestrator-like choice, and the launch settings a start of that model
/// passes as one `--settings` argument (decision 0211).
fn declare_orchestrator(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    let fake = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [fake_agent()],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "model": {
            "flag": "--model",
            "choices": [
                { "id": "fake-orch-neon", "label": "Orchestrator (Neon)" },
                { "id": "fake-other", "label": "Other" }
            ]
        },
        "launch_settings": {
            "flag": "--settings",
            "json_path": "orchestrator",
            "when_model_prefix": "fake-orch",
            "fields": [
                { "id": "planner", "label": "Orchestrator model", "help": "Plans the work." },
                { "id": "executor", "label": "Executor model", "help": "Carries out the plan." }
            ]
        }
    });
    fs::write(dir.join("fake.json"), fake.to_string()).expect("write the fake kind");
}

#[test]
fn an_orchestrator_start_passes_its_chosen_settings_and_a_model_the_kind_does_not_list_is_refused()
{
    let sandbox = Sandbox::new();
    declare_orchestrator(&sandbox);
    let _service = spawn_service(&sandbox);
    project(&sandbox);

    let set = sandbox.json_ok(
        "default",
        &[
            "agent",
            "settings",
            "set",
            "fake",
            "--set",
            "planner=fake-orch-neon",
        ],
    );
    assert_eq!(set["options"]["planner"], "fake-orch-neon", "{set}");
    assert_eq!(set["launch_fields"][0]["id"], "planner", "{set}");

    sandbox
        .run(
            "default",
            &[
                "agent",
                "settings",
                "set",
                "fake",
                "--set",
                "executor=fake-unlisted",
            ],
        )
        .failure();
    let shown = sandbox.json_ok("default", &["agent", "settings", "show", "fake"]);
    assert_eq!(
        shown["options"],
        json!({ "planner": "fake-orch-neon" }),
        "{shown}"
    );

    let terminal = start_fake(&sandbox, &["--model", "fake-orch-neon"]);
    wait_for_line(
        &sandbox,
        &terminal,
        r#"fake-agent: settings {"orchestrator":{"planner":"fake-orch-neon"}}"#,
    );

    // The vendor keeps `--settings` for one run only, so a resume passes it again (decision 0211, amendment of
    // 2026-12-03).
    let session = sandbox.json_ok("default", &["agent", "list"])["sessions"][0]["id"]
        .as_str()
        .expect("the session")
        .to_owned();
    sandbox.json_ok("default", &["agent", "stop", &session, "--force"]);
    let resumed = sandbox.json_ok("default", &["agent", "resume", &session]);
    let resumed_terminal = resumed["terminal_id"].as_str().expect("a terminal id");
    wait_for_line(
        &sandbox,
        resumed_terminal,
        r#"fake-agent: settings {"orchestrator":{"planner":"fake-orch-neon"}}"#,
    );

    let cleared = sandbox.json_ok(
        "default",
        &["agent", "settings", "set", "fake", "--clear", "planner"],
    );
    assert!(cleared.get("options").is_none(), "{cleared}");
}

#[test]
fn a_standing_endpoint_override_is_accepted_shown_by_name_and_reaches_the_run() {
    const ENDPOINT: &str = "http://127.0.0.1:9/placeholder-endpoint-5d1c";
    let sandbox = Sandbox::new();
    declare_fake(&sandbox, fake_agent());
    let _service = spawn_service(&sandbox);
    project(&sandbox);

    let pair = format!("ANTHROPIC_BASE_URL={ENDPOINT}");
    let set = sandbox.json_ok(
        "default",
        &[
            "agent",
            "settings",
            "set",
            "fake",
            "--env",
            &pair,
            "--env",
            "STANDING_ONLY=only",
        ],
    );
    assert_eq!(
        set["env_names"],
        json!(["ANTHROPIC_BASE_URL", "STANDING_ONLY"])
    );
    assert_eq!(
        set["endpoint_overrides"],
        json!(["ANTHROPIC_BASE_URL"]),
        "{set}"
    );
    assert!(!set.to_string().contains(ENDPOINT), "{set}");

    let shown = sandbox
        .run("default", &["agent", "settings", "show", "fake"])
        .success();
    let text = String::from_utf8_lossy(&shown.get_output().stdout).into_owned();
    assert!(
        text.lines()
            .any(|line| line.trim() == "endpoint override: ANTHROPIC_BASE_URL"),
        "{text}"
    );
    assert!(!text.contains("127.0.0.1"), "{text}");

    let run = start_fake(&sandbox, &[]);
    wait_for_line(&sandbox, &run, "fake-agent: value STANDING_ONLY [only]");
    wait_for_line(&sandbox, &run, "fake-agent: env ANTHROPIC_BASE_URL set");

    let refused = sandbox
        .run(
            "default",
            &with_json(&[
                "agent",
                "start",
                "fake",
                "--workspace",
                "main",
                "--read-only",
                "--env",
                "OTHER_BASE_URL=http://127.0.0.1:9/",
            ]),
        )
        .failure();
    let error = single_document(&refused)["error"].clone();
    assert_eq!(error["code"], "request.invalid_params", "{error}");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("OTHER_BASE_URL") && !message.contains("127.0.0.1"),
        "{error}"
    );
}
