//! The Add a project dialog's icon: the grid chooses a bundled icon, Reset leaves the icon to the service, and an upload
//! is kept as the icon or refused with its reason under the grid. A fake picker answers in place of the system's dialog.

use gpui::TestAppContext;
use massorca_protocol::methods::hosted_review::{HostedReviewProgram, HostedReviewSignedIn};
use massorca_protocol::methods::hosted_services::{
    GhAccount, GhAccountsStatus, GhRepo, GhRepoList, GhReposParams,
};
use massorca_protocol::methods::projects::{GithubAccountRef, ProjectIcon, ProjectKind};
use massorca_ui::components::picker::PickerEvent;

use super::path_field::{PickKind, answering};
use super::service_tests::{click, draw, inspection, rig};
use crate::model::project_add::AddProjectSource;
use crate::model::workspace_flow::ProjectChoice;
use crate::service::fixtures::project;
use crate::service::{Command, Refusal, ServicesCommand};

/// A PNG's signature padded to `len` bytes: the icon checks read the format and the size only.
fn png(len: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(len, 0);
    bytes
}

fn lucide(name: &str) -> ProjectIcon {
    ProjectIcon::Lucide {
        name: name.to_owned(),
        color: None,
    }
}

fn github_account(login: &str, signed_in: HostedReviewSignedIn) -> GhAccount {
    GhAccount {
        host: "github.com".into(),
        login: login.into(),
        protocol: Some("https".into()),
        active: false,
        signed_in,
        scopes: Vec::new(),
    }
}

fn github_accounts(accounts: Vec<GhAccount>) -> GhAccountsStatus {
    GhAccountsStatus {
        program: HostedReviewProgram::Found,
        version: None,
        signed_in: HostedReviewSignedIn::Yes,
        accounts,
        diagnostic: String::new(),
    }
}

fn github_repo() -> GhRepo {
    GhRepo {
        full_name: "acme/rocket".into(),
        owner: "acme".into(),
        name: "rocket".into(),
        private: false,
        fork: false,
        archived: false,
        description: Some("A repository".into()),
        default_branch: Some("main".into()),
        clone_url: "https://github.com/acme/rocket.git".into(),
        ssh_url: None,
        pushed_at: None,
    }
}

#[gpui::test]
fn github_source_lists_only_signed_in_accounts_and_renders_its_fields(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    draw(cx);
    assert!(cx.debug_bounds("add-project-github-account").is_none());
    rig.shell.update(cx, |shell, cx| {
        shell.set_add_project_source(AddProjectSource::GitHub, cx);
    });
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::HostedServices {
            host: None,
            command:
                ServicesCommand::GhAccounts {
                    refresh: false,
                    reply,
                },
        }) => {
            let _ = reply.send(Ok(github_accounts(vec![
                github_account("octocat", HostedReviewSignedIn::Yes),
                github_account("signed-out", HostedReviewSignedIn::No),
            ])));
        }
        _ => panic!("expected gh accounts"),
    }
    cx.run_until_parked();
    draw(cx);

    for selector in [
        "add-project-github-account",
        "add-project-repo-search",
        "add-project-repo-list",
        "add-project-field",
        "add-project-icon",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
    }
    rig.shell.read_with(cx, |shell, _| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        assert_eq!(
            dialog.form.accounts,
            vec![github_account("octocat", HostedReviewSignedIn::Yes)]
        );
    });
}

#[gpui::test]
fn github_source_without_accounts_points_to_github_cli_connection(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    rig.shell.update(cx, |shell, cx| {
        shell.set_add_project_source(AddProjectSource::GitHub, cx);
    });
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::HostedServices {
            command: ServicesCommand::GhAccounts { reply, .. },
            ..
        }) => {
            let _ = reply.send(Ok(github_accounts(Vec::new())));
        }
        _ => panic!("expected gh accounts"),
    }
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("add-project-no-accounts").is_some());
}

#[gpui::test]
fn clone_waits_for_choices_reports_progress_and_errors_then_adds(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    rig.shell.update(cx, |shell, cx| {
        shell.set_add_project_source(AddProjectSource::GitHub, cx);
    });
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::HostedServices {
            command: ServicesCommand::GhAccounts { reply, .. },
            ..
        }) => {
            let _ = reply.send(Ok(github_accounts(vec![github_account(
                "octocat",
                HostedReviewSignedIn::Yes,
            )])));
        }
        _ => panic!("expected gh accounts"),
    }
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog.account.update(cx, |_, cx| {
            cx.emit(PickerEvent::Chosen("github.com/octocat".into()));
        });
    });
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::HostedServices {
            host: None,
            command: ServicesCommand::GhRepos { params, reply },
        }) => {
            assert_eq!(
                params,
                GhReposParams {
                    host: "github.com".into(),
                    login: "octocat".into(),
                    query: None,
                    limit: Some(100),
                    page: Some(1),
                }
            );
            let _ = reply.send(Ok(GhRepoList {
                repos: vec![github_repo()],
                next_page: None,
            }));
        }
        _ => panic!("expected gh repos"),
    }
    cx.run_until_parked();
    draw(cx);

    // Repository searches wait for the last keystroke, then ask the service asynchronously.
    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog.repo_search.update(cx, |field, cx| {
            field.set_text("rocket", window, cx);
        });
    });
    cx.run_until_parked();
    assert!(rig.script.next().is_none(), "search is debounced");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(249));
    cx.run_until_parked();
    assert!(rig.script.next().is_none(), "debounce has not elapsed");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    match rig.script.next() {
        Some(Command::HostedServices {
            command: ServicesCommand::GhRepos { params, reply },
            ..
        }) => {
            assert_eq!(params.query.as_deref(), Some("rocket"));
            let _ = reply.send(Ok(GhRepoList {
                repos: vec![github_repo()],
                next_page: None,
            }));
        }
        _ => panic!("expected debounced gh repos search"),
    }
    cx.run_until_parked();
    draw(cx);
    click(cx, "button:add-project-repo-0");
    click(cx, "dialog-action");
    assert!(
        rig.script.next().is_none(),
        "no clone without a destination"
    );

    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog.path.update(cx, |field, cx| {
            field.set_text("/repos/rocket", window, cx);
        });
    });
    cx.run_until_parked();
    click(cx, "dialog-action");
    let reply = match rig.script.next() {
        Some(Command::CloneProject { params, reply }) => {
            assert_eq!(params.url, "https://github.com/acme/rocket.git");
            assert_eq!(params.path, "/repos/rocket");
            assert_eq!(
                params.account,
                Some(GithubAccountRef {
                    host: "github.com".into(),
                    login: "octocat".into(),
                })
            );
            reply
        }
        _ => panic!("expected project clone"),
    };
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("add-project-clone-progress").is_some());
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .dialogs
                .add_project
                .as_ref()
                .expect("dialog open")
                .form
                .busy,
            "clone is in progress"
        );
    });

    let _ = reply.send(Err(Refusal::Failed {
        code: "project.clone_failed".into(),
        message: "Could not clone. Nothing was added.".into(),
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("dialog open")
            .form;
        assert!(!form.busy);
        assert_eq!(
            form.error.as_deref(),
            Some("Could not clone. Nothing was added.")
        );
    });

    click(cx, "dialog-action");
    let reply = match rig.script.next() {
        Some(Command::CloneProject { reply, .. }) => reply,
        _ => panic!("expected clone retry"),
    };
    let _ = reply.send(Ok(project("p2", "rocket")));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.dialogs.add_project.is_none(), "success closes dialog");
        assert_eq!(
            shell.home_project,
            Some(ProjectChoice::Project("p2".into())),
            "clone success behaves like add success"
        );
    });
}

#[gpui::test]
fn a_grid_icon_chosen_in_add_a_project_is_the_form_icon(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    click(cx, "project-icon-button");
    click(cx, "project-icon-cell-star");
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("the dialog is open")
            .form;
        assert_eq!(form.icon, Some(lucide("star")));
        assert!(!form.icon_open, "the grid closes once an icon is chosen");
    });
}

#[gpui::test]
fn reset_in_add_a_project_leaves_the_icon_to_the_service(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    click(cx, "project-icon-button");
    click(cx, "project-icon-cell-star");
    click(cx, "project-icon-button");
    click(cx, "project-icon-reset");
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("the dialog is open")
            .form;
        assert_eq!(form.icon, None);
    });
}

#[gpui::test]
fn the_icon_chosen_in_add_a_project_travels_with_the_add(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let (_, picker) = answering(Some("/repos/gamma"));
    rig.shell
        .update(cx, |shell, _| shell.set_path_picker(picker));
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    click(cx, "button:add-project-browse");
    click(cx, "project-icon-button");
    click(cx, "project-icon-cell-star");
    rig.shell
        .update(cx, |shell, cx| shell.submit_add_project(cx));
    cx.run_until_parked();
    // The dialog asks the service what the path is first; a repository goes on to the add.
    let params = loop {
        match rig.script.next() {
            Some(Command::InspectProject { reply, .. }) => {
                let _ = reply.send(Ok(inspection(ProjectKind::Git, "/repos/gamma", None)));
                cx.run_until_parked();
            }
            Some(Command::AddProject { params, .. }) => break params,
            Some(_) => {}
            None => panic!("a project.add call was expected"),
        }
    };
    assert_eq!(params.path, "/repos/gamma");
    assert_eq!(params.icon, Some(lucide("star")));
}

#[gpui::test]
fn an_uploaded_png_becomes_the_add_a_project_icon(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let image = folder.path().join("badge.png");
    std::fs::write(&image, png(64)).expect("the image file");
    let (asked, picker) = answering(image.to_str());
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update(cx, |shell, _| shell.set_path_picker(picker));
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    click(cx, "project-icon-button");
    click(cx, "project-icon-upload");
    assert_eq!(*asked.borrow(), [PickKind::File]);
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("the dialog is open")
            .form;
        assert!(
            matches!(form.icon, Some(ProjectIcon::Image { .. })),
            "the PNG is the icon"
        );
        assert!(!form.icon_open, "the grid closes once the icon is read");
    });
}

#[gpui::test]
fn an_upload_that_is_not_a_png_keeps_the_grid_open_with_its_reason(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let notes = folder.path().join("notes.txt");
    std::fs::write(&notes, b"not an image").expect("the text file");
    let (_, picker) = answering(notes.to_str());
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update(cx, |shell, _| shell.set_path_picker(picker));
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    click(cx, "project-icon-button");
    click(cx, "project-icon-upload");
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("the dialog is open")
            .form;
        assert_eq!(form.icon, None, "a refused file is not the icon");
        assert!(form.icon_open, "the grid stays open for another choice");
        assert!(
            form.icon_refusal
                .as_deref()
                .is_some_and(|reason| reason.starts_with("The icon was not set:")),
            "the refusal says why: {:?}",
            form.icon_refusal
        );
    });
}
