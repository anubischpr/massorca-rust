//! Updating a host program (decisions 0151, 0265): both package-installed and pre-installed CLIs (including adopted
//! built-in agents) update with the reviewed vendor command after provenance review, while active-session guards block
//! updates and pre-installed CLIs remain untouched on uninstall. Every test runs on the fake host, so no vendor
//! command runs.

use std::collections::BTreeSet;

use massorca_core_extensions::removal::CliAction;
use massorca_core_extensions::run_log::{RunAction, RunOutcome};
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{HookError, codes};
use massorca_ext_package::manifest::agent::CliOs;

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

fn busy(_: &str) -> Result<(), HookError> {
    Err(HookError::new("agent.busy", "an agent session is live"))
}

#[test]
fn a_tool_massorca_installed_updates_with_the_reviewed_vendor_command() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");

    let review = s
        .service
        .review_program_update("massorca.git", "git")
        .expect("review");
    assert!(review.installed_by_package);
    assert_eq!(
        review.command,
        ["winget", "upgrade", "--id", "Git.Git", "-e"]
    );
    let refused = s
        .service
        .update_program("massorca.git", "git", None)
        .expect_err("needs consent");
    assert_eq!(refused.code(), codes::CONSENT_REQUIRED);
    let updated = s
        .service
        .update_program("massorca.git", "git", Some(&review.consent))
        .expect("updates");

    assert_eq!(updated.exit_code, Some(0));
    assert_eq!(
        s.host.runs()[2..],
        [
            vec!["winget", "upgrade", "--id", "Git.Git", "-e"],
            vec!["git", "--version"],
        ]
    );
    let newest = s
        .service
        .runs("massorca.git")
        .expect("runs")
        .pop()
        .expect("a run");
    assert_eq!(newest.action, RunAction::Update);
    assert_eq!(newest.outcome, RunOutcome::Ok);
    assert_eq!(
        newest.from_version, None,
        "a CLI update never records a package rollback target"
    );
    assert_eq!(newest.to_version, None);
}

#[test]
fn a_preinstalled_tool_updates_with_provenance_and_uninstall_still_leaves_it_alone() {
    let s = windows(FakeHost::new().with_program("git"));
    s.install(&git(), false).expect("registers");

    let review = s
        .service
        .review_program_update("massorca.git", "git")
        .expect("pre-installed CLI can be reviewed for update");
    assert!(!review.installed_by_package);
    assert_eq!(
        review.command,
        ["winget", "upgrade", "--id", "Git.Git", "-e"]
    );

    let updated = s
        .service
        .update_program("massorca.git", "git", Some(&review.consent))
        .expect("updates pre-installed CLI");
    assert_eq!(updated.exit_code, Some(0));
    assert_eq!(
        s.host.runs(),
        [
            vec!["winget", "upgrade", "--id", "Git.Git", "-e"],
            vec!["git", "--version"],
        ]
    );

    // Updating a pre-installed CLI never transfers uninstall ownership to MassOrca (decision 0265).
    let before = s.host.runs().len();
    let removed = s
        .service
        .remove("massorca.git", false, true, None)
        .expect("removes package without uninstalling host CLI");
    assert_eq!(removed.cli[0].action, CliAction::LeftAlone);
    assert_eq!(s.host.runs().len(), before, "no uninstall ran");
}

#[test]
fn an_adopted_built_in_agent_updates_when_its_binary_is_present_on_host() {
    let s = windows(FakeHost::new().with_program("claude").with_program("agy"));
    let used = BTreeSet::from(["claude".to_owned(), "antigravity".to_owned()]);
    let adopted = s.service.adopt_builtin_agents(&used).expect("adopts");
    assert_eq!(adopted, ["massorca.claude", "massorca.antigravity"]);
    let lock = s.lock_json().expect("lockfile");
    assert!(
        lock["packages"][0]["cli"]
            .as_array()
            .expect("cli array")
            .is_empty(),
        "adoption leaves lockfile cli list empty"
    );

    let claude_review = s
        .service
        .review_program_update("massorca.claude", "claude")
        .expect("adopted claude reviews");
    assert!(!claude_review.installed_by_package);
    assert_eq!(
        claude_review.command,
        ["winget", "upgrade", "--id", "Anthropic.ClaudeCode", "-e"]
    );
    s.service
        .update_program("massorca.claude", "claude", Some(&claude_review.consent))
        .expect("adopted claude updates");

    let agy_review = s
        .service
        .review_program_update("massorca.antigravity", "antigravity")
        .expect("adopted antigravity reviews");
    assert!(!agy_review.installed_by_package);
    assert_eq!(agy_review.command, ["agy", "update"]);
    s.service
        .update_program(
            "massorca.antigravity",
            "antigravity",
            Some(&agy_review.consent),
        )
        .expect("adopted antigravity updates");

    assert_eq!(
        s.host.runs(),
        [
            vec!["winget", "upgrade", "--id", "Anthropic.ClaudeCode", "-e"],
            vec!["claude", "--version"],
            vec!["agy", "update"],
            vec!["agy", "--version"],
        ]
    );
}

#[test]
fn a_missing_binary_is_still_refused_for_preinstalled_and_adopted_packages() {
    // Adopted agent whose binary is absent on PATH.
    let s = windows(FakeHost::new());
    s.service
        .adopt_builtin_agents(&BTreeSet::from(["claude".to_owned()]))
        .expect("adopts");
    let error = s
        .service
        .review_program_update("massorca.claude", "claude")
        .expect_err("binary missing");
    assert_eq!(error.code(), codes::PROGRAM_UPDATE_REFUSED);
    assert!(error.to_string().contains("not installed"), "{error}");

    // Pre-installed tool whose binary disappeared from PATH.
    let s = windows(FakeHost::new().with_program("git"));
    s.install(&git(), false).expect("registers");
    s.host.remove_program("git");
    let error = s
        .service
        .review_program_update("massorca.git", "git")
        .expect_err("binary missing");
    assert_eq!(error.code(), codes::PROGRAM_UPDATE_REFUSED);
    assert!(s.host.runs().is_empty(), "nothing runs");
}

#[test]
fn a_program_update_is_refused_while_a_guard_reports_the_agent_busy() {
    let s = windows(FakeHost::new().with_program("claude"));
    s.service
        .adopt_builtin_agents(&BTreeSet::from(["claude".to_owned()]))
        .expect("adopts");
    let review = s
        .service
        .review_program_update("massorca.claude", "claude")
        .expect("review");
    let _guard = s.service.register_remove_guard("agents", busy);

    let refused = s
        .service
        .update_program("massorca.claude", "claude", Some(&review.consent))
        .expect_err("busy");

    assert_eq!(refused.code(), "agent.busy", "{refused}");
    assert!(s.host.runs().is_empty(), "no update command ran while busy");
}

#[test]
fn program_update_consent_binds_to_installed_by_package_provenance() {
    let installed = windows(FakeHost::new());
    installed.install(&git(), true).expect("installs");
    let installed_review = installed
        .service
        .review_program_update("massorca.git", "git")
        .expect("review");

    let preinstalled = windows(FakeHost::new().with_program("git"));
    preinstalled.install(&git(), false).expect("registers");
    let preinstalled_review = preinstalled
        .service
        .review_program_update("massorca.git", "git")
        .expect("review");

    assert!(installed_review.installed_by_package);
    assert!(!preinstalled_review.installed_by_package);
    assert_ne!(
        installed_review.consent, preinstalled_review.consent,
        "consent fingerprint must bind to installed_by_package provenance"
    );
}

#[test]
fn a_failed_update_says_so_and_keeps_the_package() {
    let s = windows(FakeHost::new().exit_for("upgrade", 1));
    s.install(&git(), true).expect("installs");
    let review = s
        .service
        .review_program_update("massorca.git", "git")
        .expect("review");

    let error = s
        .service
        .update_program("massorca.git", "git", Some(&review.consent))
        .expect_err("the vendor command failed");

    assert_eq!(error.code(), codes::INSTALLER_FAILED);
    let lock = s.lock_json().expect("the package stays");
    assert_eq!(lock["packages"][0]["cli"][0]["installed_by_package"], true);
}
