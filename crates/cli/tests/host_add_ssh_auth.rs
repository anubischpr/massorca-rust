//! Batch and interactive logins of `massorca host add-ssh` (decision 0137), through the real binary. `MASSORCA_SSH`
//! names `massorca-fake-ssh`, which prints what OpenSSH prints for each case; PATH and the home folders are throwaway, so
//! no real ssh, config, agent, key or host is ever used.

mod harness;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::assert::Assert;
use harness::{execute, massorca_in, single_document, with_json};
use serde_json::Value;
use tempfile::TempDir;

/// A placeholder askpass the fake only reports: nothing runs it.
const USER_ASKPASS: &str = "/placeholder/bin/askpass";

struct Throwaway {
    _temp: TempDir,
    home: PathBuf,
    path_dir: PathBuf,
    log: PathBuf,
    binary: PathBuf,
}

impl Throwaway {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let home = temp.path().join("home");
        let path_dir = temp.path().join("path");
        fs::create_dir_all(&home).expect("a home");
        fs::create_dir_all(&path_dir).expect("an empty PATH folder");
        let binary = home.join("massorca");
        fs::write(&binary, b"not a real binary").expect("a binary placeholder");
        Self {
            log: temp.path().join("ssh-runs.jsonl"),
            _temp: temp,
            home,
            path_dir,
            binary,
        }
    }

    /// `massorca --json host add-ssh <target> --binary <placeholder> <extra>` against the fake ssh.
    fn add_ssh(&self, target: &str, extra: &[&str]) -> Assert {
        self.add_ssh_with(target, extra, &[])
    }

    /// As `add_ssh`, with `env` set for the run: the probe replies the fake ssh is scripted with, for one.
    fn add_ssh_with(&self, target: &str, extra: &[&str], env: &[(&str, &str)]) -> Assert {
        let binary = self.binary.to_str().expect("a UTF-8 path");
        let mut args = vec!["host", "add-ssh", target, "--binary", binary];
        args.extend_from_slice(extra);
        let mut command: Command = massorca_in(&self.home);
        command
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("PATH", &self.path_dir)
            .env("MASSORCA_SSH", fake_ssh_program())
            .env("FAKE_SSH_LOG", &self.log)
            .env("SSH_ASKPASS", USER_ASKPASS)
            .envs(env.iter().copied())
            .args(with_json(&args));
        execute(&mut command)
    }

    /// Every ssh run the fake logged.
    fn runs(&self) -> Vec<Value> {
        fs::read_to_string(&self.log)
            .expect("the fake ssh logged its runs")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .collect()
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

fn has_batch_mode(run: &Value) -> bool {
    run["args"]
        .as_array()
        .expect("logged args")
        .iter()
        .any(|arg| arg == "BatchMode=yes")
}

fn stderr_of(outcome: &Assert) -> String {
    String::from_utf8_lossy(&outcome.get_output().stderr).into_owned()
}

#[test]
fn a_batch_install_that_needs_a_security_key_touch_fails_fast_with_its_code() {
    let fixture = Throwaway::new();
    let outcome = fixture.add_ssh("sk@ssh-host.example", &[]).code(4);
    let document = single_document(&outcome);
    let error = &document["error"];
    assert_eq!(error["code"], "ssh.security_key_required", "{document}");
    let message = error["message"].as_str().expect("a message");
    assert!(message.contains("--interactive"), "{message}");
    assert!(message.contains("agent refused operation"), "{message}");
    let runs = fixture.runs();
    assert_eq!(runs.len(), 1, "the first refused step stops the install");
    assert!(has_batch_mode(&runs[0]), "{runs:?}");
}

#[test]
fn an_interactive_install_lets_ssh_show_the_touch_notice_on_the_terminal() {
    let fixture = Throwaway::new();
    let outcome = fixture
        .add_ssh_with(
            "sk@ssh-host.example",
            &["--interactive"],
            &[("FAKE_SSH_UNAME", "Linux x86_64")],
        )
        .code(1);
    let document = single_document(&outcome);
    // The login worked on a Linux x86_64 host; its placeholder program fails the ELF check before any upload.
    assert_eq!(
        document["error"]["code"], "host.binary_mismatch",
        "{document}"
    );
    let stderr = stderr_of(&outcome);
    assert!(
        stderr.contains("Confirm user presence for key ED25519-SK"),
        "ssh's own stderr reaches the terminal: {stderr}"
    );
    // The first run is the OpenSSH version probe (decision 0139); the install's own ssh runs follow it.
    let runs = fixture.runs();
    assert_eq!(runs[0]["args"], serde_json::json!(["-V"]), "{runs:?}");
    let install = &runs[1];
    assert!(!has_batch_mode(install), "{runs:?}");
    assert!(
        install["args"]
            .as_array()
            .expect("logged args")
            .iter()
            .any(|arg| arg == "ConnectTimeout=15"),
        "{runs:?}"
    );
    // An interactive install answers its prompts through this binary as askpass, so for it the user's own
    // SSH_ASKPASS is replaced (decision 0139). A batch install has no broker and leaves the user's askpass alone.
    assert!(
        install["askpass"]
            .as_str()
            .is_some_and(|path| path.contains("massorca")),
        "{runs:?}"
    );
    assert_eq!(install["env"]["SSH_ASKPASS_REQUIRE"], "force", "{runs:?}");
}

#[test]
fn each_batch_login_failure_has_its_own_code_and_names_the_interactive_run() {
    for (target, code) in [
        ("krb@ssh-host.example", "ssh.kerberos_failed"),
        ("pw@ssh-host.example", "ssh.login_refused"),
        ("newkey@ssh-host.example", "ssh.host_key_unknown"),
    ] {
        let fixture = Throwaway::new();
        let outcome = fixture.add_ssh(target, &[]).code(4);
        let document = single_document(&outcome);
        assert_eq!(document["error"]["code"], code, "{document}");
        let message = document["error"]["message"].as_str().expect("a message");
        assert!(message.contains("--interactive"), "{message}");
        assert!(has_batch_mode(&fixture.runs()[0]), "{target}");
    }
}

#[test]
fn a_changed_host_key_is_its_own_code_and_never_suggests_accepting_it() {
    let fixture = Throwaway::new();
    let outcome = fixture.add_ssh("changedkey@ssh-host.example", &[]).code(4);
    let document = single_document(&outcome);
    assert_eq!(
        document["error"]["code"], "ssh.host_key_changed",
        "{document}"
    );
    let message = document["error"]["message"].as_str().expect("a message");
    assert!(message.contains("owner"), "{message}");
    assert!(!message.contains("--interactive"), "{message}");
    assert!(has_batch_mode(&fixture.runs()[0]));
}

#[test]
fn a_failure_that_is_not_a_login_is_still_host_unreachable() {
    let fixture = Throwaway::new();
    let outcome = fixture.add_ssh("deploy@ssh-host.example", &[]).code(4);
    let document = single_document(&outcome);
    assert_eq!(document["error"]["code"], "host.unreachable", "{document}");
}

#[test]
fn ssh_info_names_the_options_of_each_mode() {
    let fixture = Throwaway::new();
    let mut command = massorca_in(&fixture.home);
    command
        .env("HOME", &fixture.home)
        .env("USERPROFILE", &fixture.home)
        .env("PATH", &fixture.path_dir)
        .env("MASSORCA_SSH", fake_ssh_program())
        .env("FAKE_SSH_LOG", &fixture.log)
        .args(with_json(&["host", "ssh-info"]));
    let document = single_document(&execute(&mut command).success());
    let result = &document["result"];
    assert_eq!(
        result["batch_options"],
        serde_json::json!(["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"])
    );
    assert_eq!(
        result["interactive_options"],
        serde_json::json!(["-o", "ConnectTimeout=15"])
    );
    assert!(!fixture.log.exists(), "ssh-info must not run ssh");
}
