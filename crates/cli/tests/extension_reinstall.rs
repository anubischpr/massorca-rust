//! Reinstalling a tool package's program from the CLI (decision 0155): Git is installed and reinstalled through the fake
//! vendor standing in for winget and brew, in a throwaway profile. No real installer or uninstaller runs. Linux tool
//! packages declare no uninstall command, so these run on Windows and macOS only.
#![cfg(any(windows, target_os = "macos"))]

mod extension_support;
mod harness;

use std::fs;

use extension_support::Host;

const GIT: &str = "catalogue:massorca.git";
const GIT_ID: &str = "massorca.git";

fn install_log(host: &Host) -> String {
    fs::read_to_string(
        host.extensions_dir()
            .join("data")
            .join(GIT_ID)
            .join("install.log"),
    )
    .unwrap_or_default()
}

#[test]
fn git_is_reinstalled_only_after_the_reinstall_review_is_accepted_and_keeps_its_data() {
    let host = Host::new();
    let record = host.json(&["extension", "install", GIT, "--yes", "--yes-run-installer"]);
    assert_eq!(record["cli"][0]["installed_by_package"], true);
    let data = host.extensions_dir().join("data").join(GIT_ID);
    fs::create_dir_all(&data).expect("the package's data folder");
    fs::write(data.join("keep.txt"), "kept").expect("a data file");

    let logged_before = install_log(&host);
    let refused = host.json_error(&["extension", "reinstall", GIT_ID, "git"]);
    assert_eq!(refused["code"], "extension.consent_required");
    assert!(refused["data"]["consent"].is_string(), "{refused}");
    assert_eq!(
        install_log(&host),
        logged_before,
        "nothing ran before the review was accepted"
    );

    let before_reinstall = install_log(&host);
    let reinstalled = host.json(&["extension", "reinstall", GIT_ID, "git", "--yes"]);
    assert_eq!(reinstalled["exit_code"], 0);
    let after_reinstall = install_log(&host);
    assert!(
        after_reinstall.starts_with(&before_reinstall)
            && after_reinstall[before_reinstall.len()..].contains("fake-vendor: installed git"),
        "{after_reinstall}"
    );
    assert!(host.has_cli("git"));
    assert_eq!(
        fs::read_to_string(data.join("keep.txt")).expect("the data stays"),
        "kept"
    );
}

/// With `--yes`, nothing is printed before the reinstall runs: the plan appears only in the result line, after the run.
#[test]
fn with_yes_nothing_is_printed_before_the_reinstall_runs() {
    let host = Host::new();
    host.json(&["extension", "install", GIT, "--yes", "--yes-run-installer"]);
    let run = host
        .run(&["extension", "reinstall", GIT_ID, "git", "--yes"])
        .success();
    let stderr = String::from_utf8_lossy(&run.get_output().stderr).into_owned();
    assert!(!stderr.contains("reinstalls:"), "{stderr}");
}

#[test]
fn a_git_massorca_did_not_install_is_never_reinstalled() {
    let host = Host::new();
    host.put_cli("git");
    let record = host.json(&["extension", "install", GIT, "--yes"]);
    assert_eq!(record["cli"][0]["installed_by_package"], false);

    let refused = host.json_error(&["extension", "reinstall", GIT_ID, "git", "--yes"]);
    assert_eq!(refused["code"], "extension.program_reinstall_refused");
    assert!(host.has_cli("git"), "the user's Git stays");
}
