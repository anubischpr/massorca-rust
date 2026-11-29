//! Element tests of the Git install (GIT-31): the service reviews the package when the install opens, one sentence
//! says what Install does, Install sends the review's consent and runs its installer, the Git tool is detected again
//! after the install, and a refusal names the person who has to run it. A scripted handle stands in for the service,
//! so no window opens.

use gpui::TestAppContext;
use massorca_protocol::codes;
use massorca_protocol::methods::extensions::{CliPlan, CliPlanState, ExtensionReview};

use super::service_tests::{draw, rig};
use crate::service::fixtures::{base_extension_installed, base_extension_review};
use crate::service::{Command, ExtensionCommand, Refusal};

/// The review the service sends for the Git package: a vendor installer that runs winget.
fn review() -> ExtensionReview {
    let mut review = base_extension_review();
    review.name = "Git".to_owned();
    review.runs_installer = true;
    review.consent = "fp-1".to_owned();
    review.cli = vec![CliPlan {
        agent: "git".to_owned(),
        binary: Some("git".to_owned()),
        verify: None,
        uninstall: None,
        state: CliPlanState::WillRun {
            command: vec![
                "winget".to_owned(),
                "install".to_owned(),
                "--id".to_owned(),
                "Git.Git".to_owned(),
            ],
            runs_package_scripts: false,
        },
    }];
    review
}

#[gpui::test]
fn the_install_reads_the_review_installs_with_its_consent_and_refreshes_the_tools(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell.update(cx, |shell, cx| shell.open_git_install(cx));
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::Extension(ExtensionCommand::Inspect { source, reply })) => {
            assert_eq!(
                source, "catalogue:massorca.git",
                "the Git package is reviewed"
            );
            let _ = reply.send(Ok(review()));
        }
        _ => panic!("the review of the Git package was not asked for"),
    }
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("git-install-sentence").is_some(),
        "the one sentence is drawn"
    );
    assert!(
        cx.debug_bounds("dialog-action").is_some(),
        "Install is offered for a review that runs the installer"
    );

    rig.shell
        .update(cx, |shell, cx| shell.confirm_git_install(cx));
    cx.run_until_parked();
    let params = match rig.script.next() {
        Some(Command::Extension(ExtensionCommand::Install { params, reply })) => {
            let _ = reply.send(Ok(base_extension_installed()));
            params
        }
        _ => panic!("the install was not sent"),
    };
    assert_eq!(params.source, "catalogue:massorca.git");
    assert_eq!(
        params.consent.as_deref(),
        Some("fp-1"),
        "the review's consent"
    );
    assert!(
        params.run_installer,
        "Install runs the installer the review lists"
    );

    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::Tools { refresh, .. }) => {
            assert!(refresh, "the tools are detected again after an install");
        }
        _ => panic!("the tools were not detected again"),
    }
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.git_install.is_none(),
            "the dialog closes after an install"
        );
    });
}

#[gpui::test]
fn a_refused_install_names_the_person_who_has_to_run_it(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell.update(cx, |shell, cx| shell.open_git_install(cx));
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::Extension(ExtensionCommand::Inspect { reply, .. })) => {
            let _ = reply.send(Ok(review()));
        }
        _ => panic!("the review of the Git package was not asked for"),
    }
    cx.run_until_parked();

    rig.shell
        .update(cx, |shell, cx| shell.confirm_git_install(cx));
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::Extension(ExtensionCommand::Install { reply, .. })) => {
            let _ = reply.send(Err(Refusal::Failed {
                code: codes::EXTENSION_NEEDS_PERSON.to_owned(),
                message: "an agent sent this install".to_owned(),
            }));
        }
        _ => panic!("the install was not sent"),
    }
    cx.run_until_parked();
    let error = rig.shell.read_with(cx, |shell, _| {
        shell
            .git_install
            .as_ref()
            .and_then(|install| install.error.clone())
    });
    let error = error.expect("the refusal is shown in the dialog");
    assert!(
        error.contains("A person has to do this"),
        "the refusal is mapped to words for the person: {error}"
    );
}
