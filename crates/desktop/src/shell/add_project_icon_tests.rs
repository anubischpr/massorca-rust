//! The Add a project dialog's icon: the grid chooses a bundled icon, Reset leaves the icon to the service, and an upload
//! is kept as the icon or refused with its reason under the grid. A fake picker answers in place of the system's dialog.

use gpui::{Focusable, TestAppContext, VisualTestContext};
use massorca_protocol::methods::hosted_review::{HostedReviewProgram, HostedReviewSignedIn};
use massorca_protocol::methods::hosted_services::{
    GhAccount, GhAccountsStatus, GhRepo, GhRepoList, GhReposParams,
};
use massorca_protocol::methods::projects::{GithubAccountRef, ProjectIcon, ProjectKind};
use massorca_ui::components::picker::PickerEvent;

use super::path_field::{PickKind, answering};
use super::service_tests::{Rig, click, draw, inspection, rig};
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
    github_repo_named("acme/rocket")
}

/// A repository with a chosen `owner/name`, so answers the test tells apart stay apart.
fn github_repo_named(full_name: &str) -> GhRepo {
    let (owner, name) = full_name.split_once('/').expect("owner/name");
    GhRepo {
        full_name: full_name.into(),
        owner: owner.into(),
        name: name.into(),
        private: false,
        fork: false,
        archived: false,
        description: Some("A repository".into()),
        default_branch: Some("main".into()),
        clone_url: format!("https://github.com/{full_name}.git"),
        ssh_url: None,
        pushed_at: None,
    }
}

/// Opens the Add a project dialog on the GitHub source and answers its account load (SW-10).
fn github_add_project_dialog(rig: &mut Rig, cx: &mut VisualTestContext, logins: &[&str]) {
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
            let _ = reply.send(Ok(github_accounts(
                logins
                    .iter()
                    .map(|login| github_account(login, HostedReviewSignedIn::Yes))
                    .collect(),
            )));
        }
        _ => panic!("expected gh accounts"),
    }
    cx.run_until_parked();
}

/// Chooses the account `key` in the dialog's account picker.
fn choose_add_account(rig: &Rig, cx: &mut VisualTestContext, key: &str) {
    rig.shell.update(cx, |shell, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog
            .account
            .update(cx, |_, cx| cx.emit(PickerEvent::Chosen(key.into())));
    });
    cx.run_until_parked();
}

/// The dialog's next repository request, checking the account and query it asks for.
fn next_repo_request(
    rig: &mut Rig,
    login: &str,
    query: Option<&str>,
) -> tokio::sync::oneshot::Sender<Result<GhRepoList, Refusal>> {
    match rig.script.next() {
        Some(Command::HostedServices {
            command: ServicesCommand::GhRepos { params, reply },
            ..
        }) => {
            assert_eq!(params.login, login);
            assert_eq!(params.query.as_deref(), query);
            reply
        }
        _ => panic!("expected a gh repos request for {login}"),
    }
}

/// Types `query` into the repository search, without waiting out its debounce.
fn type_repo_query(rig: &Rig, cx: &mut VisualTestContext, query: &str) {
    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog
            .repo_search
            .update(cx, |field, cx| field.set_text(query, window, cx));
    });
    cx.run_until_parked();
}

/// Waits out the repository search's debounce, so its request goes out.
fn wait_out_debounce(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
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
    click(cx, "add-project-repo-row-0");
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

/// SW-10: a chosen account keeps the typed query — the query belongs to the search, not to one
/// account — and the requests of the account before cannot become the new account's answers.
#[gpui::test]
fn choosing_another_account_keeps_the_query_and_drops_its_stale_repo_answers(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    github_add_project_dialog(&mut rig, cx, &["octocat", "hubot"]);

    // octocat's repositories are asked for and stay unanswered while hubot is chosen.
    choose_add_account(&rig, cx, "github.com/octocat");
    let octocat_reply = next_repo_request(&mut rig, "octocat", None);

    // The typed query is preserved across the switch: hubot's request carries it, and the
    // visible field and the form agree on what it is.
    type_repo_query(&rig, cx, "rocket");
    assert!(rig.script.next().is_none(), "the search is still debounced");
    choose_add_account(&rig, cx, "github.com/hubot");
    let hubot_reply = next_repo_request(&mut rig, "hubot", Some("rocket"));
    rig.shell.read_with(cx, |shell, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        assert_eq!(dialog.form.repo_query, "rocket");
        assert_eq!(dialog.repo_search.read(cx).text(), "rocket");
        assert!(dialog.form.repos_loading, "hubot's request is out");
    });

    // The account switch cancelled the pending debounce: no duplicate request follows it.
    wait_out_debounce(cx);
    assert!(
        rig.script.next().is_none(),
        "the debounce was cancelled by the account switch"
    );

    // octocat's late answer must not become hubot's repositories.
    let _ = octocat_reply.send(Ok(GhRepoList {
        repos: vec![github_repo_named("octocat/spoon-knife")],
        next_page: None,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("dialog open")
            .form;
        assert!(form.repos.is_empty(), "octocat's stale answer is dropped");
        assert!(form.repos_loading, "hubot's request is still out");
    });

    let _ = hubot_reply.send(Ok(GhRepoList {
        repos: vec![github_repo_named("hubot/hubot.io")],
        next_page: None,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("dialog open")
            .form;
        assert_eq!(
            form.repos
                .iter()
                .map(|repo| repo.full_name.clone())
                .collect::<Vec<_>>(),
            vec!["hubot/hubot.io".to_owned()],
            "hubot's answer is the one that counts"
        );
        assert!(!form.repos_loading);
    });
}

/// SW-10: a query that has been replaced cannot put its repositories back, and a repository
/// request that outlives its dialog answers into nothing.
#[gpui::test]
fn a_stale_query_answer_cannot_win_and_a_late_answer_after_close_is_harmless(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    github_add_project_dialog(&mut rig, cx, &["hubot"]);
    choose_add_account(&rig, cx, "github.com/hubot");
    let first = next_repo_request(&mut rig, "hubot", None);
    let _ = first.send(Ok(GhRepoList {
        repos: vec![github_repo_named("hubot/hubot.io")],
        next_page: None,
    }));
    cx.run_until_parked();

    // Query Q1 goes out, then Q2 replaces it while Q1 is still unanswered.
    type_repo_query(&rig, cx, "git");
    assert!(rig.script.next().is_none(), "still debounced");
    wait_out_debounce(cx);
    let q1 = next_repo_request(&mut rig, "hubot", Some("git"));
    type_repo_query(&rig, cx, "admin");
    assert!(rig.script.next().is_none(), "still debounced");
    wait_out_debounce(cx);
    let q2 = next_repo_request(&mut rig, "hubot", Some("admin"));

    // Q1's answer arrives after Q2 was sent: it must not replace the current repositories.
    let _ = q1.send(Ok(GhRepoList {
        repos: vec![github_repo_named("hubot/git-flux")],
        next_page: None,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("dialog open")
            .form;
        assert_eq!(
            form.repos,
            vec![github_repo_named("hubot/hubot.io")],
            "Q1's stale answer is dropped"
        );
        assert!(form.repos_loading, "Q2's request is still out");
    });

    let _ = q2.send(Ok(GhRepoList {
        repos: vec![github_repo_named("hubot/admin-console")],
        next_page: None,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let form = &shell
            .dialogs
            .add_project
            .as_ref()
            .expect("dialog open")
            .form;
        assert_eq!(
            form.repos,
            vec![github_repo_named("hubot/admin-console")],
            "Q2's answer wins"
        );
        assert!(!form.repos_loading);
    });

    // A request still out when the dialog closes answers into nothing: no clone is out, so the
    // dialog closes, and the late answer changes no state.
    type_repo_query(&rig, cx, "final");
    wait_out_debounce(cx);
    let in_flight = next_repo_request(&mut rig, "hubot", Some("final"));
    rig.shell
        .update(cx, |shell, cx| shell.close_add_project(cx));
    cx.run_until_parked();
    rig.shell
        .read_with(cx, |shell, _| assert!(shell.dialogs.add_project.is_none()));
    let _ = in_flight.send(Ok(GhRepoList {
        repos: vec![github_repo_named("hubot/late-answer")],
        next_page: None,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.dialogs.add_project.is_none(),
            "the late answer changes nothing"
        );
    });
}

/// Switches the Add a project dialog's source.
fn set_source(rig: &Rig, cx: &mut VisualTestContext, source: AddProjectSource) {
    rig.shell
        .update(cx, |shell, cx| shell.set_add_project_source(source, cx));
    cx.run_until_parked();
}

/// The dialog's next account request.
fn next_accounts_request(
    rig: &mut Rig,
) -> tokio::sync::oneshot::Sender<Result<GhAccountsStatus, Refusal>> {
    match rig.script.next() {
        Some(Command::HostedServices {
            command: ServicesCommand::GhAccounts { reply, .. },
            ..
        }) => reply,
        _ => panic!("expected a gh accounts request"),
    }
}

/// Reads the open dialog's form.
fn add_form<R>(
    rig: &Rig,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&crate::model::project_add::AddProjectForm) -> R,
) -> R {
    rig.shell.read_with(cx, |shell, _| {
        read(
            &shell
                .dialogs
                .add_project
                .as_ref()
                .expect("dialog open")
                .form,
        )
    })
}

fn signed_in(logins: &[&str]) -> GhAccountsStatus {
    github_accounts(
        logins
            .iter()
            .map(|login| github_account(login, HostedReviewSignedIn::Yes))
            .collect(),
    )
}

/// SW-10: leaving GitHub while its account load, its repository search, or a debounced search is
/// out never leaves the picker stuck on loading copy; coming back starts a fresh load, and the
/// answers of the abandoned requests are dropped.
#[gpui::test]
fn leaving_github_mid_load_never_leaves_it_stuck_and_coming_back_loads_again(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));

    // The account load is out when the person goes back to Local.
    set_source(&rig, cx, AddProjectSource::GitHub);
    let abandoned_accounts = next_accounts_request(&mut rig);
    set_source(&rig, cx, AddProjectSource::Local);
    assert!(!add_form(&rig, cx, |form| form.accounts_loading));
    set_source(&rig, cx, AddProjectSource::GitHub);
    let accounts = next_accounts_request(&mut rig);
    let _ = abandoned_accounts.send(Ok(signed_in(&["stale"])));
    cx.run_until_parked();
    assert!(
        add_form(&rig, cx, |form| form.accounts_loading
            && form.accounts.is_empty()),
        "the abandoned answer is dropped"
    );
    let _ = accounts.send(Ok(signed_in(&["octocat"])));
    cx.run_until_parked();
    add_form(&rig, cx, |form| {
        assert!(!form.accounts_loading);
        assert_eq!(
            form.accounts,
            vec![github_account("octocat", HostedReviewSignedIn::Yes)]
        );
    });

    // The repository search is out when the person goes back to Local.
    choose_add_account(&rig, cx, "github.com/octocat");
    let abandoned_repos = next_repo_request(&mut rig, "octocat", None);
    set_source(&rig, cx, AddProjectSource::Local);
    assert!(!add_form(&rig, cx, |form| form.repos_loading));
    set_source(&rig, cx, AddProjectSource::GitHub);
    let repos = next_repo_request(&mut rig, "octocat", None);
    assert!(
        rig.script.next().is_none(),
        "the accounts are not read again"
    );
    let _ = abandoned_repos.send(Ok(GhRepoList {
        repos: vec![github_repo_named("octocat/stale")],
        next_page: None,
    }));
    cx.run_until_parked();
    assert!(
        add_form(&rig, cx, |form| form.repos_loading && form.repos.is_empty()),
        "the abandoned answer is dropped"
    );
    let _ = repos.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    add_form(&rig, cx, |form| {
        assert!(!form.repos_loading);
        assert_eq!(form.repos, vec![github_repo()]);
    });

    // A search still waiting out its debounce is cancelled by Local and sent again on return.
    type_repo_query(&rig, cx, "rocket");
    set_source(&rig, cx, AddProjectSource::Local);
    wait_out_debounce(cx);
    assert!(rig.script.next().is_none(), "no search goes out on Local");
    set_source(&rig, cx, AddProjectSource::GitHub);
    let repos = next_repo_request(&mut rig, "octocat", Some("rocket"));
    assert!(add_form(&rig, cx, |form| form.repos_loading));
    let _ = repos.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    assert!(!add_form(&rig, cx, |form| form.repos_loading));
}

/// SW-10: while a new search waits out its debounce or is out, the previous list cannot be
/// chosen from, so "Clone and add" never points at a repository the dialog does not show.
#[gpui::test]
fn the_previous_repo_list_cannot_be_chosen_while_a_search_is_pending(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    github_add_project_dialog(&mut rig, cx, &["octocat"]);
    choose_add_account(&rig, cx, "github.com/octocat");
    let reply = next_repo_request(&mut rig, "octocat", None);
    let _ = reply.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog
            .path
            .update(cx, |field, cx| field.set_text("/repos/rocket", window, cx));
    });
    cx.run_until_parked();

    // The query changed, its search waits out the debounce: the old row is not a choice.
    type_repo_query(&rig, cx, "other");
    click(cx, "add-project-repo-row-0");
    assert_eq!(add_form(&rig, cx, |form| form.repo.clone()), None);

    // The search is out: the old row is still not a choice.
    wait_out_debounce(cx);
    let reply = next_repo_request(&mut rig, "octocat", Some("other"));
    click(cx, "add-project-repo-row-0");
    assert_eq!(add_form(&rig, cx, |form| form.repo.clone()), None);

    let _ = reply.send(Ok(GhRepoList {
        repos: vec![github_repo_named("acme/other")],
        next_page: None,
    }));
    cx.run_until_parked();
    add_form(&rig, cx, |form| {
        assert_eq!(form.repo, None);
        assert!(
            !form.can_submit(),
            "Clone and add waits for a shown repository"
        );
    });
    click(cx, "add-project-repo-row-0");
    assert_eq!(
        add_form(&rig, cx, |form| form.repo.clone()),
        Some(github_repo_named("acme/other")),
        "the new list's rows are choices"
    );
}

/// SW-10: a request a closed dialog left out answers into nothing, even once the dialog is opened
/// again and its own requests stand at the same place.
#[gpui::test]
fn a_closed_dialogs_late_answers_cannot_reach_the_reopened_one(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let reopen = |rig: &Rig, cx: &mut VisualTestContext| {
        rig.shell
            .update(cx, |shell, cx| shell.close_add_project(cx));
        rig.shell
            .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
        set_source(rig, cx, AddProjectSource::GitHub);
    };

    // The first dialog's account load is out when it closes.
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    set_source(&rig, cx, AddProjectSource::GitHub);
    let closed_accounts = next_accounts_request(&mut rig);
    reopen(&rig, cx);
    let accounts = next_accounts_request(&mut rig);
    let _ = closed_accounts.send(Ok(signed_in(&["stale"])));
    cx.run_until_parked();
    assert!(
        add_form(&rig, cx, |form| form.accounts_loading
            && form.accounts.is_empty()),
        "the closed dialog's answer is dropped"
    );
    let _ = accounts.send(Ok(signed_in(&["octocat"])));
    cx.run_until_parked();

    // The second dialog's repository search is out when it closes.
    choose_add_account(&rig, cx, "github.com/octocat");
    let closed_repos = next_repo_request(&mut rig, "octocat", None);
    reopen(&rig, cx);
    let _ = next_accounts_request(&mut rig).send(Ok(signed_in(&["octocat"])));
    cx.run_until_parked();
    choose_add_account(&rig, cx, "github.com/octocat");
    let repos = next_repo_request(&mut rig, "octocat", None);
    let _ = closed_repos.send(Ok(GhRepoList {
        repos: vec![github_repo_named("octocat/stale")],
        next_page: None,
    }));
    cx.run_until_parked();
    assert!(
        add_form(&rig, cx, |form| form.repos_loading && form.repos.is_empty()),
        "the closed dialog's answer is dropped"
    );
    let _ = repos.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    assert_eq!(
        add_form(&rig, cx, |form| form.repos.clone()),
        vec![github_repo()]
    );
}

/// SW-10: while the clone is out, the source switch, the account picker, the repository search
/// and list, and the destination with its Browse are locked, so the progress and any refusal stay
/// on the GitHub tab with the choices they were made with.
#[gpui::test]
fn a_running_clone_locks_the_source_account_repository_and_destination(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let (asked, picker) = answering(Some("/repos/elsewhere"));
    rig.shell
        .update(cx, |shell, _| shell.set_path_picker(picker));
    github_add_project_dialog(&mut rig, cx, &["octocat", "hubot"]);
    choose_add_account(&rig, cx, "github.com/octocat");
    let _ = next_repo_request(&mut rig, "octocat", None).send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    click(cx, "add-project-repo-row-0");
    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog
            .path
            .update(cx, |field, cx| field.set_text("/repos/rocket", window, cx));
    });
    cx.run_until_parked();
    click(cx, "dialog-action");
    let reply = match rig.script.next() {
        Some(Command::CloneProject { reply, .. }) => reply,
        _ => panic!("expected project clone"),
    };
    cx.run_until_parked();

    let fields_disabled = |rig: &Rig, cx: &mut VisualTestContext| {
        rig.shell.read_with(cx, |shell, cx| {
            let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
            [&dialog.path, &dialog.repo_search]
                .map(|field| format!("{:?}", field.read(cx)).contains("disabled: true"))
        })
    };
    assert_eq!(fields_disabled(&rig, cx), [true, true]);
    set_source(&rig, cx, AddProjectSource::Local);
    choose_add_account(&rig, cx, "github.com/hubot");
    click(cx, "add-project-github-account");
    click(cx, "button:add-project-browse");
    rig.shell.read_with(cx, |shell, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        assert_eq!(dialog.form.source, AddProjectSource::GitHub);
        assert_eq!(
            dialog
                .form
                .account
                .as_ref()
                .map(|account| account.login.as_str()),
            Some("octocat")
        );
        assert!(!dialog.account.read(cx).is_open(), "the picker is locked");
        assert_eq!(dialog.form.path, "/repos/rocket");
    });
    assert!(asked.borrow().is_empty(), "Browse is locked");
    assert!(rig.script.next().is_none(), "no request goes out");

    // A refusal shows on the GitHub tab and unlocks everything.
    let _ = reply.send(Err(Refusal::Failed {
        code: "project.clone_failed".into(),
        message: "Could not clone. Nothing was added.".into(),
    }));
    cx.run_until_parked();
    assert_eq!(fields_disabled(&rig, cx), [false, false]);
    add_form(&rig, cx, |form| {
        assert_eq!(form.source, AddProjectSource::GitHub);
        assert_eq!(
            form.error.as_deref(),
            Some("Could not clone. Nothing was added.")
        );
    });
    click(cx, "add-project-github-account");
    rig.shell.read_with(cx, |shell, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        assert!(dialog.account.read(cx).is_open(), "the picker opens again");
    });
}

/// SW-10: a path refusal is about the source it was made on; switching source clears it from
/// the form and from the path field's own error.
#[gpui::test]
fn switching_source_clears_the_path_fields_error(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
    rig.shell.update(cx, |shell, cx| {
        shell
            .dialogs
            .add_project
            .as_mut()
            .expect("dialog open")
            .form
            .begin();
        shell.finish_add_project(
            Err(Refusal::PathProblem {
                message: "The folder does not exist.".into(),
            }),
            cx,
        );
    });
    let field_error = |rig: &Rig, cx: &mut VisualTestContext| {
        rig.shell.read_with(cx, |shell, cx| {
            let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
            format!("{:?}", dialog.path.read(cx)).contains("error: Some(")
        })
    };
    assert!(field_error(&rig, cx), "the refusal shows under the path");

    set_source(&rig, cx, AddProjectSource::GitHub);
    let _ = next_accounts_request(&mut rig);
    assert_eq!(add_form(&rig, cx, |form| form.path_error.clone()), None);
    assert!(!field_error(&rig, cx), "the field's error is cleared too");
}

#[gpui::test]
fn searching_indicator_shows_on_initial_load_debounce_and_in_flight_then_clears(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    github_add_project_dialog(&mut rig, cx, &["octocat"]);
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-no-account").is_some(),
        "before choosing an account, the prompt shows"
    );
    assert!(cx.debug_bounds("add-project-repo-searching").is_none());

    // Choosing an account starts the initial load immediately with a visible spinner.
    choose_add_account(&rig, cx, "github.com/octocat");
    let first = next_repo_request(&mut rig, "octocat", None);
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-searching").is_some(),
        "searching indicator appears on initial account load"
    );
    assert!(
        cx.debug_bounds("add-project-repo-spinner").is_some(),
        "spinner is rendered immediately"
    );
    assert!(cx.debug_bounds("add-project-repo-stale").is_none());

    let _ = first.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-searching").is_none(),
        "searching indicator clears once initial results arrive"
    );
    assert!(
        cx.debug_bounds("add-project-repo-browse-header").is_some(),
        "nothing typed yet shows the browse state"
    );

    // Typing shows the searching indicator immediately during the 250 ms debounce while keeping
    // previous results visible and dimmed.
    type_repo_query(&rig, cx, "rocket");
    assert!(rig.script.next().is_none(), "still waiting on debounce");
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-searching").is_some(),
        "searching indicator appears immediately on typing during debounce"
    );
    assert!(cx.debug_bounds("add-project-repo-spinner").is_some());
    assert!(
        cx.debug_bounds("add-project-repo-stale").is_some(),
        "previous results stay visible and dimmed while searching"
    );

    // After the debounce fires, the searching indicator remains while the request is in flight.
    wait_out_debounce(cx);
    let second = next_repo_request(&mut rig, "octocat", Some("rocket"));
    draw(cx);
    assert!(cx.debug_bounds("add-project-repo-searching").is_some());
    assert!(cx.debug_bounds("add-project-repo-stale").is_some());

    // Once the answer arrives, searching clears and search results show.
    let _ = second.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("add-project-repo-searching").is_none());
    assert!(cx.debug_bounds("add-project-repo-stale").is_none());
    assert!(
        cx.debug_bounds("add-project-repo-search-header").is_some(),
        "typed query with results shows the search results state"
    );
}

#[gpui::test]
fn empty_and_error_states_render_and_retry_reloads_repositories(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    github_add_project_dialog(&mut rig, cx, &["octocat"]);
    choose_add_account(&rig, cx, "github.com/octocat");
    let first = next_repo_request(&mut rig, "octocat", None);
    let _ = first.send(Ok(GhRepoList {
        repos: Vec::new(),
        next_page: None,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-empty").is_some(),
        "empty results render the empty state"
    );
    assert!(cx.debug_bounds("add-project-repo-searching").is_none());
    assert!(cx.debug_bounds("add-project-repo-error").is_none());

    // A failed search renders the error state with a working Retry action.
    type_repo_query(&rig, cx, "rocket");
    wait_out_debounce(cx);
    let failed = next_repo_request(&mut rig, "octocat", Some("rocket"));
    let _ = failed.send(Err(Refusal::unavailable(
        "GitHub CLI could not reach github.com.",
    )));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-error").is_some(),
        "failed search renders the error state"
    );
    assert!(cx.debug_bounds("add-project-repo-empty").is_none());
    assert!(cx.debug_bounds("add-project-repo-searching").is_none());

    click(cx, "error-retry");
    let retried = next_repo_request(&mut rig, "octocat", Some("rocket"));
    draw(cx);
    assert!(
        cx.debug_bounds("add-project-repo-searching").is_some(),
        "retry transitions back to searching"
    );
    assert!(cx.debug_bounds("add-project-repo-error").is_none());

    let _ = retried.send(Ok(GhRepoList {
        repos: vec![github_repo()],
        next_page: None,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("add-project-repo-searching").is_none());
    assert!(cx.debug_bounds("add-project-repo-error").is_none());
    assert!(cx.debug_bounds("add-project-repo-search-header").is_some());
}

#[gpui::test]
fn repository_results_render_as_list_rows_not_buttons_and_select_on_click_or_keys(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    github_add_project_dialog(&mut rig, cx, &["octocat"]);
    choose_add_account(&rig, cx, "github.com/octocat");

    let mut private_fork = github_repo_named("acme/secret-fork");
    private_fork.private = true;
    private_fork.fork = true;
    private_fork.archived = true;
    private_fork.default_branch = Some("develop".into());
    private_fork.description = Some("Internal service".into());

    let reply = next_repo_request(&mut rig, "octocat", None);
    let _ = reply.send(Ok(GhRepoList {
        repos: vec![github_repo(), private_fork.clone()],
        next_page: None,
    }));
    cx.run_until_parked();
    draw(cx);

    // Results render as list rows with stable selectors, never as buttons.
    assert!(cx.debug_bounds("add-project-repo-row-0").is_some());
    assert!(cx.debug_bounds("add-project-repo-row-1").is_some());
    assert!(cx.debug_bounds("button:add-project-repo-0").is_none());
    assert!(cx.debug_bounds("button:add-project-repo-row-0").is_none());
    assert!(cx.debug_bounds("add-project-repo-row-0-check").is_none());
    assert!(cx.debug_bounds("add-project-repo-row-1-check").is_none());
    assert!(!add_form(&rig, cx, |form| form.can_submit()));

    // Clicking a row selects it and shows its check mark; setting destination enables Clone and add.
    click(cx, "add-project-repo-row-1");
    draw(cx);
    assert_eq!(
        add_form(&rig, cx, |form| form.repo.clone()),
        Some(private_fork.clone())
    );
    assert!(cx.debug_bounds("add-project-repo-row-1-check").is_some());
    assert!(cx.debug_bounds("add-project-repo-row-0-check").is_none());
    assert!(
        !add_form(&rig, cx, |form| form.can_submit()),
        "destination is still required"
    );

    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        dialog
            .path
            .update(cx, |field, cx| field.set_text("/repos/secret", window, cx));
    });
    cx.run_until_parked();
    assert!(
        add_form(&rig, cx, |form| form.can_submit()),
        "selecting a row and setting destination enables Clone and add"
    );

    // Arrow keys and Enter from the repository search field move highlight and select the row.
    rig.shell.update_in(cx, |shell, window, cx| {
        let dialog = shell.dialogs.add_project.as_ref().expect("dialog open");
        let handle = dialog.repo_search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    draw(cx);
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(add_form(&rig, cx, |form| form.repo_active), Some(0));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        add_form(&rig, cx, |form| form.repo.clone()),
        Some(github_repo())
    );
    assert!(cx.debug_bounds("add-project-repo-row-0-check").is_some());
    assert!(cx.debug_bounds("add-project-repo-row-1-check").is_none());
}
