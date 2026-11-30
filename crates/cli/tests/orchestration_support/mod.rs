//! Shared support of the `massorca orchestration` tests (decision 0190): runs inside or outside a MassOrca terminal, and
//! a live terminal to bind.
#![allow(dead_code)] // each test binary uses a different subset of these helpers

use assert_cmd::assert::Assert;
use serde_json::Value;

use crate::harness::{Sandbox, single_document, with_json};

/// The variable the service sets to a terminal's id in every terminal it starts.
pub const TERMINAL_ENV: &str = "MASSORCA_TERMINAL_ID";

/// Runs `--json <args>` as if inside terminal `terminal` of the `default` profile's service, which sets the terminal's
/// id, home and profile, or outside any MassOrca terminal.
pub fn run_in(sandbox: &Sandbox, terminal: Option<&str>, args: &[&str]) -> Assert {
    run_in_profile(sandbox, terminal, "default", args)
}

/// As [`run_in`], inside a terminal whose service runs profile `terminal_profile`.
pub fn run_in_profile(
    sandbox: &Sandbox,
    terminal: Option<&str>,
    terminal_profile: &str,
    args: &[&str],
) -> Assert {
    let args = with_json(args);
    let mut command = sandbox.command("default");
    command.args(&args);
    match terminal {
        Some(id) => command
            .env(TERMINAL_ENV, id)
            .env("MASSORCA_PROFILE", terminal_profile),
        None => command.env_remove(TERMINAL_ENV),
    };
    sandbox.run_prepared("default", &args, &mut command)
}

/// The `result` of a run that must succeed.
pub fn ok_in(sandbox: &Sandbox, terminal: Option<&str>, args: &[&str]) -> Value {
    let outcome = run_in(sandbox, terminal, args)
        .try_success()
        .unwrap_or_else(|error| panic!("{error}"));
    single_document(&outcome)["result"].clone()
}

/// The `error` of a run that must fail with exit code 1.
pub fn error_in(sandbox: &Sandbox, terminal: Option<&str>, args: &[&str]) -> Value {
    let outcome = run_in(sandbox, terminal, args).failure().code(1);
    single_document(&outcome)["error"].clone()
}

/// The `result` of a run outside any terminal, which must succeed.
pub fn outside(sandbox: &Sandbox, args: &[&str]) -> Value {
    ok_in(sandbox, None, args)
}

/// Runs `args` in text mode outside any terminal, without `--json`.
pub fn text_run(sandbox: &Sandbox, args: &[&str]) -> Assert {
    let mut command = sandbox.command("default");
    command.args(args).env_remove(TERMINAL_ENV);
    sandbox.run_prepared("default", args, &mut command)
}

/// A live terminal in a folder workspace; returns its id.
pub fn coordinator_terminal(sandbox: &Sandbox) -> String {
    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create folder");
    let notes_text = notes.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", notes_text.as_str(), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
    let terminal = sandbox.json_ok("default", &["terminal", "create", "main"]);
    terminal["id"].as_str().expect("terminal id").to_owned()
}

pub fn id_of(value: &Value) -> String {
    value["id"].as_str().expect("an id").to_owned()
}

/// How many entries the array `value[key]` holds.
pub fn count(value: &Value, key: &str) -> Option<usize> {
    value[key].as_array().map(Vec::len)
}
