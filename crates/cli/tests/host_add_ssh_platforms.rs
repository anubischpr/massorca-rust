//! `massorca host add-ssh` on the hosts the probe names (REM-23), through the real binary. `MASSORCA_SSH` names
//! `massorca-fake-ssh`, which answers the probes on this computer and never contacts a host. Its log lists every command
//! asked, so a refused install proves that nothing was uploaded.

mod harness;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use harness::{capture, massorca_in, with_json};
use serde_json::Value;
use tempfile::TempDir;

const TARGET: &str = "deploy@100.64.0.10";
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const MH_EXECUTE: u32 = 2;

/// The example `massorca-fake-ssh`, built on demand the way `host_ssh_info.rs` does it.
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

/// A throwaway home and an empty PATH, with the fake ssh named by `MASSORCA_SSH` and the log it appends to.
struct Throwaway {
    temp: TempDir,
    program: PathBuf,
    home: PathBuf,
    path_dir: PathBuf,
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
            temp,
            program: fake_ssh_program(),
            home,
            path_dir,
            log,
        }
    }

    /// Writes a program file for the host to install, and returns its path.
    fn program_file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.temp.path().join(name);
        fs::write(&path, bytes).expect("write the program");
        path
    }

    /// `massorca --json host add-ssh TARGET --binary <program>`, with the fake answering the probes with `replies`.
    fn add_ssh(&self, program: &Path, replies: &[(&str, &str)]) -> Output {
        let program = program.to_str().expect("a UTF-8 path");
        let mut command = massorca_in(&self.home);
        command
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("PATH", &self.path_dir)
            .env("MASSORCA_SSH", &self.program)
            .env("FAKE_SSH_LOG", &self.log)
            .args(with_json(&["host", "add-ssh", TARGET, "--binary", program]));
        for (name, value) in replies {
            command.env(name, value);
        }
        capture(&mut command, Duration::from_secs(120)).expect("massorca finishes")
    }

    /// Each command the fake ssh was asked to run, in order: the last argument of every run.
    fn remote_commands(&self) -> Vec<String> {
        let Ok(text) = fs::read_to_string(&self.log) else {
            return Vec::new();
        };
        text.lines()
            .map(|line| {
                let run: Value = serde_json::from_str(line).expect("a JSON line");
                run["args"]
                    .as_array()
                    .and_then(|args| args.last())
                    .and_then(Value::as_str)
                    .expect("a remote command")
                    .to_owned()
            })
            .collect()
    }
}

/// The error of a failed `--json` run: its code and message.
fn error_of(output: &Output) -> (String, String) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let document: Value = serde_json::from_slice(&output.stdout).expect("a JSON error document");
    assert_eq!(document["ok"], Value::Bool(false), "{document}");
    let code = document["error"]["code"].as_str().expect("a code");
    let message = document["error"]["message"].as_str().expect("a message");
    (code.to_owned(), message.to_owned())
}

/// A 64-bit little-endian Mach-O header for `cpu_type` and `file_type`, then a payload.
fn macho_program(cpu_type: u32, file_type: u32) -> Vec<u8> {
    let mut bytes = vec![0_u8; 32];
    bytes[..4].copy_from_slice(&[0xCF, 0xFA, 0xED, 0xFE]);
    bytes[4..8].copy_from_slice(&cpu_type.to_le_bytes());
    bytes[12..16].copy_from_slice(&file_type.to_le_bytes());
    bytes
}

/// A 64-bit little-endian x86_64 ELF header, the program a Linux host runs.
fn elf_program() -> Vec<u8> {
    let mut bytes = vec![0_u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[6] = 1;
    bytes[18..20].copy_from_slice(&0x3E_u16.to_le_bytes());
    bytes
}

#[test]
fn macos_on_arm64_without_a_desktop_session_is_refused_and_nothing_is_uploaded() {
    let fake = Throwaway::new();
    let program = fake.program_file(
        "massorca-darwin-aarch64",
        &macho_program(CPU_TYPE_ARM64, MH_EXECUTE),
    );
    let output = fake.add_ssh(
        &program,
        &[
            ("FAKE_SSH_UNAME", "Darwin arm64"),
            ("FAKE_SSH_GUI_SESSION", "no"),
        ],
    );
    let (code, message) = error_of(&output);
    assert_eq!(code, "host.macos_no_gui_session", "{message}");
    assert!(
        message.contains("desktop") && message.contains("system daemon"),
        "{message}"
    );
    let commands = fake.remote_commands();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert_eq!(commands[0], "uname -sm");
    assert!(
        commands[1].starts_with("launchctl print \"gui/"),
        "{commands:?}"
    );
}

#[test]
fn macos_on_arm64_with_a_desktop_session_starts_the_launch_agent_install() {
    let fake = Throwaway::new();
    let program = fake.program_file(
        "massorca-darwin-aarch64",
        &macho_program(CPU_TYPE_ARM64, MH_EXECUTE),
    );
    // The fake answers no install step, so the run ends at the first one it is not scripted for: the log shows it.
    let output = fake.add_ssh(
        &program,
        &[
            ("FAKE_SSH_UNAME", "Darwin arm64"),
            ("FAKE_SSH_GUI_SESSION", "yes"),
        ],
    );
    assert!(!output.status.success(), "the fake answers no upload");
    let commands = fake.remote_commands();
    assert_eq!(commands.len(), 3, "{commands:?}");
    assert_eq!(commands[0], "uname -sm");
    assert!(
        commands[1].starts_with("launchctl print \"gui/"),
        "{commands:?}"
    );
    assert!(
        commands[2].contains("\"$HOME/Library/LaunchAgents\""),
        "{commands:?}"
    );
}

#[test]
fn linux_x86_64_install_asks_for_no_desktop_session() {
    let fake = Throwaway::new();
    let program = fake.program_file("massorca-linux-x86_64", &elf_program());
    let _ = fake.add_ssh(&program, &[("FAKE_SSH_UNAME", "Linux x86_64")]);
    let commands = fake.remote_commands();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert_eq!(commands[0], "uname -sm");
    assert!(commands[1].contains(".config/systemd/user"), "{commands:?}");
    assert!(
        commands
            .iter()
            .all(|command| !command.contains("launchctl")),
        "{commands:?}"
    );
}

#[test]
fn macos_on_x86_64_is_refused_as_not_supported_before_anything_is_uploaded() {
    let fake = Throwaway::new();
    let program = fake.program_file(
        "massorca-darwin-aarch64",
        &macho_program(CPU_TYPE_ARM64, MH_EXECUTE),
    );
    let output = fake.add_ssh(&program, &[("FAKE_SSH_UNAME", "Darwin x86_64")]);
    let (code, message) = error_of(&output);
    assert_eq!(code, "host.unsupported_system", "{message}");
    assert!(message.contains("no x86_64 build"), "{message}");
    assert_eq!(fake.remote_commands(), ["uname -sm"]);
}

#[test]
fn a_program_that_is_not_a_macos_arm64_executable_is_refused_before_upload() {
    let fake = Throwaway::new();
    let linux_program = fake.program_file("massorca-linux-x86_64", &elf_program());
    let output = fake.add_ssh(&linux_program, &[("FAKE_SSH_UNAME", "Darwin arm64")]);
    let (code, message) = error_of(&output);
    assert_eq!(code, "host.binary_mismatch", "{message}");
    assert!(message.contains("Mach-O"), "{message}");
    assert_eq!(fake.remote_commands(), ["uname -sm"]);
}

#[test]
fn an_unidentified_host_is_refused_with_both_probe_replies() {
    let fake = Throwaway::new();
    let program = fake.program_file(
        "massorca-darwin-aarch64",
        &macho_program(CPU_TYPE_ARM64, MH_EXECUTE),
    );
    let output = fake.add_ssh(
        &program,
        &[
            ("FAKE_SSH_UNAME", "FreeBSD amd64"),
            ("FAKE_SSH_POWERSHELL", "Microsoft Windows NT 10.0.26300.0"),
        ],
    );
    let (code, message) = error_of(&output);
    assert_eq!(code, "host.unsupported_system", "{message}");
    assert!(message.contains("FreeBSD amd64"), "{message}");
    assert!(
        message.contains("Microsoft Windows NT 10.0.26300.0"),
        "{message}"
    );
    let commands = fake.remote_commands();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert_eq!(commands[0], "uname -sm");
    assert!(commands[1].starts_with("powershell "), "{commands:?}");
}
