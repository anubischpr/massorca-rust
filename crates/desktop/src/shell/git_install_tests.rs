//! Element tests of the Git install (GIT-31): the service reviews the package when the install opens, one sentence
//! says what Install does, a vendor installer runs only after its tick, Install sends the review's consent, the Git
//! tool is detected again after the install, and a refusal names the person who has to run it. A scripted handle
//! stands in for the service, so no window opens.

use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::codes;
use massorca_protocol::methods::extensions::{CliPlan, CliPlanState, ExtensionReview};

use super::git_install::{GitInstall, may_install};
use super::service_tests::{Rig, click, draw, rig};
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

/// Opens the Git install on the rig and answers its review; the dialog is drawn afterwards.
fn open_review(rig: &mut Rig, cx: &mut VisualTestContext) {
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
}

#[gpui::test]
fn the_install_reads_the_review_installs_with_its_consent_and_refreshes_the_tools(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_review(&mut rig, cx);
    assert!(
        cx.debug_bounds("git-install-sentence").is_some(),
        "the one sentence is drawn"
    );
    assert!(
        cx.debug_bounds("git-install-run-installer").is_some(),
        "the vendor installer's tick is drawn"
    );

    click(cx, "git-install-run-installer");
    click(cx, "dialog-action");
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
    assert!(params.run_installer, "the ticked installer runs");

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
fn install_stays_off_until_the_vendor_installer_is_ticked(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_review(&mut rig, cx);
    click(cx, "dialog-action");
    assert!(
        rig.script.next().is_none(),
        "Install is off until the installer is ticked"
    );
    click(cx, "git-install-run-installer");
    let ticked = rig.shell.read_with(cx, |shell, _| {
        shell
            .git_install
            .as_ref()
            .is_some_and(|install| install.run_installer)
    });
    assert!(ticked, "the tick is held on the dialog");
}

#[gpui::test]
fn a_refused_install_names_the_person_who_has_to_run_it(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_review(&mut rig, cx);
    click(cx, "git-install-run-installer");
    click(cx, "dialog-action");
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

#[test]
fn install_waits_for_the_tick_only_when_the_review_runs_an_installer() {
    let mut install = GitInstall {
        review: Some(review()),
        details_open: false,
        sending: false,
        run_installer: false,
        error: None,
    };
    assert!(
        !may_install(&install),
        "a vendor installer needs its tick first"
    );
    install.run_installer = true;
    assert!(may_install(&install), "ticked, Install may be sent");
    install.sending = true;
    assert!(
        !may_install(&install),
        "no second install while one is on its way"
    );
    install.sending = false;
    if let Some(review) = install.review.as_mut() {
        review.runs_installer = false;
    }
    install.run_installer = false;
    assert!(
        may_install(&install),
        "a review that runs no installer needs no tick"
    );
    install.review = None;
    assert!(
        !may_install(&install),
        "nothing is installed before the review is read"
    );
}
