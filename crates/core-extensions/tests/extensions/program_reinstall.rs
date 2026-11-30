//! Reinstalling a host program (decision 0155): only one MassOrca installed, only with the reviewed commands, and the
//! package, its data and its record stay. Every test runs on the fake host, so no vendor command runs.

use massorca_core_extensions::codes;
use massorca_core_extensions::run_log::{RunAction, RunOutcome};
use massorca_core_extensions::source::Source;
use massorca_ext_package::manifest::agent::CliOs;
use serde_json::json;

use crate::fakes::FakeHost;
use crate::service::{Setup, setup};

fn windows(host: FakeHost) -> Setup {
    let mut s = setup(host);
    s.service = s.service.with_os(Some(CliOs::Windows));
    s
}

fn git() -> Source {
    Source::Catalogue("massorca.git".to_owned())
}

#[test]
fn a_tool_massorca_installed_is_reinstalled_with_its_reviewed_vendor_commands() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");

    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("review");
    assert_eq!(
        review.uninstall,
        ["winget", "uninstall", "--id", "Git.Git", "-e"]
    );
    assert_eq!(
        review.install,
        ["winget", "install", "--id", "Git.Git", "-e"]
    );
    let refused = s
        .service
        .reinstall_program("massorca.git", "git", None)
        .expect_err("needs consent");
    assert_eq!(refused.code(), codes::CONSENT_REQUIRED);
    let done = s
        .service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect("reinstalls");

    assert_eq!(done.exit_code, Some(0));
    assert_eq!(
        s.host.runs()[2..],
        [
            vec!["winget", "uninstall", "--id", "Git.Git", "-e"],
            vec!["winget", "install", "--id", "Git.Git", "-e"],
            vec!["git", "--version"],
        ]
    );
    let lock = s.lock_json().expect("the package stays");
    assert_eq!(
        lock["packages"][0]["cli"][0]["installer"]["command"],
        json!(["winget", "install", "--id", "Git.Git", "-e"])
    );
}

#[test]
fn a_reinstall_keeps_the_package_its_data_and_its_record() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let data = s.service.layout().data_dir("massorca.git");
    std::fs::create_dir_all(&data).expect("data folder");
    std::fs::write(data.join("keep.txt"), "kept").expect("data file");
    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("review");

    s.service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect("reinstalls");

    assert_eq!(
        std::fs::read_to_string(data.join("keep.txt")).expect("kept"),
        "kept"
    );
    let lock = s.lock_json().expect("lock");
    assert_eq!(lock["packages"][0]["id"], "massorca.git");
    assert_eq!(lock["packages"][0]["cli"][0]["installed_by_package"], true);
}

#[test]
fn a_reinstall_is_logged_as_a_reinstall_and_moves_no_version() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("review");

    s.service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect("reinstalls");

    let newest = s
        .service
        .runs("massorca.git")
        .expect("runs")
        .pop()
        .expect("a run");
    assert_eq!(newest.action, RunAction::Reinstall);
    assert_eq!(newest.outcome, RunOutcome::Ok);
    assert_eq!(newest.from_version.as_deref(), Some("1.0.0"));
    assert_eq!(newest.to_version.as_deref(), Some("1.0.0"));
}

#[test]
fn a_tool_massorca_did_not_install_is_never_reinstalled() {
    let s = windows(FakeHost::new().with_program("git"));
    s.install(&git(), false).expect("registers");

    let error = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect_err("not ours");

    assert_eq!(error.code(), codes::PROGRAM_REINSTALL_REFUSED);
    assert!(error.to_string().contains("did not install"), "{error}");
    assert!(s.host.runs().is_empty(), "nothing runs");
}

#[test]
fn a_failed_uninstall_stops_the_reinstall_and_keeps_the_package() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("review");
    s.host.set_exit("uninstall", 1);

    let error = s
        .service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect_err("the uninstall failed");

    assert_eq!(error.code(), codes::PROGRAM_REINSTALL_FAILED);
    assert!(
        error.to_string().contains("uninstall step failed"),
        "{error}"
    );
    assert_eq!(
        s.host.runs()[2..],
        [vec!["winget", "uninstall", "--id", "Git.Git", "-e"]]
    );
    let lock = s.lock_json().expect("lock");
    assert_eq!(lock["packages"][0]["id"], "massorca.git");
}

#[test]
fn a_failed_install_after_the_uninstall_says_the_program_may_be_missing_and_keeps_the_record() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("review");
    s.host.set_exit("install", 1);

    let error = s
        .service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect_err("the install failed");

    assert_eq!(error.code(), codes::PROGRAM_REINSTALL_FAILED);
    assert!(error.to_string().contains("may be missing"), "{error}");
    let lock = s.lock_json().expect("lock");
    assert_eq!(lock["packages"][0]["id"], "massorca.git");
    assert_eq!(
        lock["packages"][0]["cli"][0]["installer"]["exit_code"], 0,
        "the failed install is not recorded"
    );
}

#[test]
fn a_reinstall_whose_verify_fails_says_so() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("review");
    s.host.set_exit("--version", 1);

    let error = s
        .service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect_err("verify failed");

    assert_eq!(error.code(), codes::PROGRAM_REINSTALL_FAILED);
    assert!(error.to_string().contains("verify step failed"), "{error}");
}

#[test]
fn a_tool_with_no_uninstall_command_for_this_system_is_not_reinstalled() {
    let mut s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    s.service = s.service.with_os(Some(CliOs::Linux));

    let error = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect_err("no uninstall on linux");

    assert_eq!(error.code(), codes::PROGRAM_REINSTALL_REFUSED);
    assert!(
        error
            .to_string()
            .contains("no uninstall command for this system"),
        "{error}"
    );
}
