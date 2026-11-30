//! `massorca host ssh-info` (decision 0135) through the real binary. `MASSORCA_SSH` names `massorca-fake-ssh`, and PATH
//! and the home folders are throwaway, so the answer never depends on this computer and no ssh is ever run.

mod harness;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use harness::{execute, massorca_in, single_document, stdout_text, with_json};
use serde_json::Value;
use tempfile::TempDir;

/// Throwaway folders and the fake ssh that `MASSORCA_SSH` names. The fake appends to `log` when it runs.
struct Throwaway {
    _temp: TempDir,
    home: PathBuf,
    path_dir: PathBuf,
    program: PathBuf,
    log: PathBuf,
}

impl Throwaway {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let home = temp.path().join("home");
        let path_dir = temp.path().join("path");
        fs::create_dir_all(&home).expect("a home");
        fs::create_dir_all(&path_dir).expect("an empty PATH folder");
        let log = temp.path().join("ssh-runs.jsonl");
        Self {
            program: fake_ssh_program(),
            _temp: temp,
            home,
            path_dir,
            log,
        }
    }

    /// `massorca <args>` with this computer's ssh settings replaced: the fake, an empty PATH, throwaway homes.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = massorca_in(&self.home);
        command
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("PATH", &self.path_dir)
            .env("MASSORCA_SSH", &self.program)
            .env("FAKE_SSH_LOG", &self.log)
            .args(args);
        command
    }

    fn ssh_ran(&self) -> bool {
        self.log.exists()
    }
}

/// The example `massorca-fake-ssh`, built on demand the way `host_route.rs` does it.
fn fake_ssh_program() -> PathBuf {
    let test_binary = std::env::current_exe().expect("the test binary");
    let program = test_binary
        .parent()
        .and_then(Path::parent)
        .expect("the profile folder")
        .join("examples")
        .join(format!("massorca-fake-ssh{}", std::env::consts::EXE_SUFFIX));
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        if program.is_file() {
            return;
        }
        let status = massorca_process::command(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "-p",
                "massorca-cli",
                "--example",
                "massorca-fake-ssh",
            ])
            .status()
            .expect("cargo runs");
        assert!(status.success(), "the fake ssh example builds");
    });
    program
}

#[test]
fn text_names_the_program_and_its_source_and_runs_no_ssh() {
    let fixture = Throwaway::new();
    let outcome = execute(&mut fixture.command(&["host", "ssh-info"])).success();
    let text = stdout_text(&outcome);
    let program = fixture.program.display().to_string();
    assert!(text.contains(&format!("program: {program}")), "{text}");
    assert!(text.contains("source: MASSORCA_SSH"), "{text}");
    assert!(!fixture.ssh_ran(), "ssh-info must not run ssh");
}

#[test]
fn json_names_the_program_and_its_source_and_runs_no_ssh() {
    let fixture = Throwaway::new();
    let outcome = execute(&mut fixture.command(&with_json(&["host", "ssh-info"]))).success();
    let document = single_document(&outcome);
    let result: &Value = &document["result"];
    assert_eq!(result["found"], true, "{document}");
    assert_eq!(result["program"], fixture.program.display().to_string());
    assert_eq!(result["source"], "env");
    assert!(!fixture.ssh_ran(), "ssh-info must not run ssh");
}

#[test]
fn a_relative_massorca_ssh_is_refused_with_its_code() {
    let fixture = Throwaway::new();
    let mut command = fixture.command(&with_json(&["host", "ssh-info"]));
    command.env("MASSORCA_SSH", "bin/ssh");
    let outcome = execute(&mut command).code(2);
    let document = single_document(&outcome);
    assert_eq!(
        document["error"]["code"], "usage.invalid_ssh_target",
        "{document}"
    );
    assert!(!fixture.ssh_ran(), "ssh-info must not run ssh");
}

#[test]
fn the_ssh_program_that_add_ssh_runs_is_the_one_massorca_ssh_names() {
    // `host add-ssh` reaches ssh through SystemSsh::new: the fake logs the run, and it exits 255 as a refused login does.
    let fixture = Throwaway::new();
    let binary = fixture.home.join("massorca");
    fs::write(&binary, b"not a real binary").expect("a binary placeholder");
    let outcome = execute(&mut fixture.command(&with_json(&[
        "host",
        "add-ssh",
        "deploy@ssh-host.example",
        "--binary",
        binary.to_str().expect("a UTF-8 path"),
    ])))
    .code(4);
    let document = single_document(&outcome);
    assert_eq!(document["error"]["code"], "host.unreachable", "{document}");
    let runs = fs::read_to_string(&fixture.log).expect("the fake ssh logged its run");
    assert!(runs.contains("deploy@ssh-host.example"), "{runs}");
}
