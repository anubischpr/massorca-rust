//! Vendor commands that keep user data (decision 0155). Gentle Shell reinstalls over its existing install, so its
//! self-uninstall, which deletes its isolated home, never runs. The Antigravity uninstall removes only the binary its
//! installer wrote; it runs with a fake home, so no real file is touched.

use std::fs;
use std::path::{Path, PathBuf};

use massorca_core_extensions::catalogue;
use massorca_core_extensions::source::Source;
use massorca_ext_package::manifest::agent::CliOs;

use crate::fakes::FakeHost;
use crate::service::{Setup, setup};

fn windows(host: FakeHost) -> Setup {
    let mut s = setup(host);
    s.service = s.service.with_os(Some(CliOs::Windows));
    s
}

#[test]
fn gentle_shell_is_reinstalled_over_its_existing_install_and_never_self_uninstalled() {
    let s = windows(FakeHost::new());
    s.install(&Source::Catalogue("massorca.gentle-shell".to_owned()), true)
        .expect("installs");

    let review = s
        .service
        .review_program_reinstall("massorca.gentle-shell", "gentle-shell")
        .expect("review");
    assert!(
        review.over_install,
        "its uninstall would delete its isolated home"
    );
    assert!(review.uninstall.is_empty());
    s.service
        .reinstall_program(
            "massorca.gentle-shell",
            "gentle-shell",
            Some(&review.consent),
        )
        .expect("reinstalls");

    let runs = s.host.runs();
    assert!(
        runs.iter()
            .all(|argv| !argv.iter().any(|part| part == "self-uninstall")),
        "{runs:?}"
    );
    assert_eq!(
        runs[2..],
        [
            vec!["npm", "install", "-g", "gentle-pi"],
            vec!["gentle-shell", "--version"],
        ]
    );
}

/// The uninstall command the Antigravity manifest declares for `os`, read from the built-in catalogue.
fn antigravity_uninstall(os: CliOs) -> Vec<String> {
    let entry = catalogue::find("massorca.antigravity").expect("the catalogue has Antigravity");
    let manifest =
        massorca_ext_package::manifest::load(entry.file("extension.json").expect("its manifest"))
            .expect("the manifest parses");
    manifest
        .cli_of("antigravity")
        .expect("its CLI")
        .uninstall
        .iter()
        .find(|step| step.os == os)
        .expect("an uninstall for this system")
        .command
        .clone()
}

/// Where the installer writes the binary: `%LOCALAPPDATA%\agy\bin\agy.exe` on Windows, `~/.local/bin/agy` elsewhere.
fn binary_in(home: &Path, os: CliOs) -> PathBuf {
    match os {
        CliOs::Windows => home
            .join("AppData")
            .join("Local")
            .join("agy")
            .join("bin")
            .join("agy.exe"),
        CliOs::Linux | CliOs::Macos => home.join(".local").join("bin").join("agy"),
    }
}

fn current_os() -> CliOs {
    if cfg!(windows) {
        CliOs::Windows
    } else if cfg!(target_os = "macos") {
        CliOs::Macos
    } else {
        CliOs::Linux
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
    fs::write(path, text).expect("the file");
}

/// Runs an uninstall command with the fake home as the user's home, so only that folder can be touched.
fn run_in_fake_home(argv: &[String], home: &Path) -> std::process::ExitStatus {
    massorca_process::command(&argv[0])
        .args(&argv[1..])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .status()
        .expect("the uninstall command starts")
}

#[test]
fn antigravity_declares_an_uninstall_for_every_system_its_installer_runs_on() {
    for os in [CliOs::Windows, CliOs::Linux, CliOs::Macos] {
        assert!(!antigravity_uninstall(os).is_empty(), "{os:?}");
    }
}

#[test]
fn the_antigravity_uninstall_removes_only_its_binary_in_a_fake_home() {
    let os = current_os();
    let home = tempfile::tempdir().expect("a fake home");
    let binary = binary_in(home.path(), os);
    let config = home.path().join(".antigravity").join("settings.json");
    let neighbour = binary.with_file_name("other-tool");
    write(&binary, "agy");
    write(&config, "{\"theme\":\"dark\"}");
    write(&neighbour, "kept");
    let argv = antigravity_uninstall(os);

    let status = run_in_fake_home(&argv, home.path());

    assert!(status.success(), "{argv:?} exited with {status}");
    assert!(!binary.exists(), "the binary is removed");
    assert_eq!(
        fs::read_to_string(&config).expect("the config stays"),
        "{\"theme\":\"dark\"}"
    );
    assert!(
        neighbour.exists(),
        "nothing else beside the binary is removed"
    );
    let again = run_in_fake_home(&argv, home.path());
    assert!(
        again.success(),
        "{argv:?} succeeds when the binary is already gone"
    );
}
