//! Refreshing a new workspace's base from its remote before the create (decisions 0008 and 0013).

use massorca_protocol::methods::workspaces::BaseRefresh;
use std::path::{Path, PathBuf};

use massorca_protocol::codes;
use massorca_protocol::methods::projects::{Project, ProjectSetBaseParams};

use crate::fixture::{
    Fixture, commit_file, create_params, expect_code, project_add, run_git, text,
};

/// Makes `<root>/remote.git` from the fixture repository and registers `<root>/clone`, a clone of it,
/// as a git project. Returns the bare remote's path and the project.
fn clone_project(fx: &Fixture) -> (PathBuf, Project) {
    let bare = fx.path("remote.git");
    let (repo_text, bare_text) = (text(&fx.repo()), text(&bare));
    run_git(
        &fx.path(""),
        &["clone", "-q", "--bare", &repo_text, &bare_text],
    );
    let clone = fx.path("clone");
    let clone_text = text(&clone);
    run_git(&fx.path(""), &["clone", "-q", &bare_text, &clone_text]);
    let project = fx
        .workspaces
        .add_project(project_add(&clone))
        .expect("add the clone as a project");
    (bare, project)
}

/// Pushes one commit to `main` of `bare` from a second clone, so the remote is ahead of every local copy.
fn advance_remote(fx: &Fixture, bare: &Path, file: &str) {
    let other = fx.path(&format!("other-{file}"));
    let (bare_text, other_text) = (text(bare), text(&other));
    run_git(&fx.path(""), &["clone", "-q", &bare_text, &other_text]);
    commit_file(&other, file, "remote\n", &format!("remote adds {file}"));
    run_git(&other, &["push", "-q", "origin", "main"]);
}

fn rev(dir: &Path, revision: &str) -> String {
    run_git(dir, &["rev-parse", revision]).trim().to_owned()
}

#[test]
fn a_refresh_starts_from_the_remote_branch_and_a_plain_create_from_the_local_copy() {
    let fx = Fixture::new();
    let (bare, project) = clone_project(&fx);
    let clone = fx.path("clone");
    let local = rev(&clone, "HEAD");
    advance_remote(&fx, &bare, "first.txt");
    let remote = rev(&bare, "refs/heads/main");

    let plain = fx.create(&project.name, "plain");
    assert_eq!(rev(Path::new(&plain.path), "HEAD"), local);

    let mut params = create_params(&project.name, "fresh");
    params.refresh_base = true;
    let fresh = fx
        .workspaces
        .create_workspace(params)
        .expect("refreshing create");
    assert_eq!(rev(Path::new(&fresh.path), "HEAD"), remote);
    assert_eq!(rev(&clone, "refs/remotes/origin/main"), remote);
    assert_eq!(
        fresh.base_refresh,
        Some(BaseRefresh::Fetched { moved: true })
    );
    assert_eq!(plain.base_refresh, None, "only a refresh reports one");
}

#[test]
fn an_unreachable_remote_still_creates_from_the_local_copy() {
    let fx = Fixture::new();
    let (bare, project) = clone_project(&fx);
    let clone = fx.path("clone");
    let local = rev(&clone, "HEAD");
    advance_remote(&fx, &bare, "first.txt");
    let gone = text(&fx.path("gone.git"));
    run_git(&clone, &["remote", "set-url", "origin", &gone]);

    let mut params = create_params(&project.name, "offline");
    params.refresh_base = true;
    let created = fx
        .workspaces
        .create_workspace(params)
        .expect("the create goes on");

    assert_eq!(rev(Path::new(&created.path), "HEAD"), local);
    assert_eq!(created.base_ref.as_deref(), Some("origin/main"));
    assert!(
        matches!(created.base_refresh, Some(BaseRefresh::Failed { .. })),
        "{:?}",
        created.base_refresh
    );
}

#[test]
fn a_local_branch_base_runs_no_fetch() {
    let fx = Fixture::new();
    let (bare, project) = clone_project(&fx);
    let clone = fx.path("clone");
    let local = rev(&clone, "HEAD");
    advance_remote(&fx, &bare, "first.txt");

    let mut params = create_params(&project.name, "local");
    params.base = Some("main".to_owned());
    params.refresh_base = true;
    let created = fx
        .workspaces
        .create_workspace(params)
        .expect("create from the local branch");

    assert_eq!(rev(Path::new(&created.path), "HEAD"), local);
    assert_eq!(
        rev(&clone, "refs/remotes/origin/main"),
        local,
        "a local base fetched its remote"
    );
    assert_eq!(created.base_refresh, Some(BaseRefresh::NotRemote));
}

#[test]
fn an_explicit_remote_base_and_the_project_base_are_refreshed() {
    let fx = Fixture::new();
    let (bare, project) = clone_project(&fx);
    advance_remote(&fx, &bare, "first.txt");
    fx.workspaces
        .set_project_base(ProjectSetBaseParams {
            project: project.name.clone(),
            base: Some("origin/main".to_owned()),
        })
        .expect("set the project base");

    let mut by_project = create_params(&project.name, "project-base");
    by_project.refresh_base = true;
    let created = fx
        .workspaces
        .create_workspace(by_project)
        .expect("create from the project base");
    assert_eq!(
        rev(Path::new(&created.path), "HEAD"),
        rev(&bare, "refs/heads/main")
    );

    advance_remote(&fx, &bare, "second.txt");
    let mut explicit = create_params(&project.name, "explicit");
    explicit.base = Some("origin/main".to_owned());
    explicit.refresh_base = true;
    let created = fx
        .workspaces
        .create_workspace(explicit)
        .expect("create from the named base");
    assert_eq!(
        rev(Path::new(&created.path), "HEAD"),
        rev(&bare, "refs/heads/main")
    );
}

#[test]
fn a_refresh_is_refused_for_an_existing_branch_and_for_a_folder_project() {
    let fx = Fixture::new();
    let repo_project = fx.repo_project();
    run_git(&fx.repo(), &["branch", "keep"]);
    let mut existing = create_params(&repo_project.name, "keep");
    existing.existing_branch = true;
    existing.refresh_base = true;
    expect_code(
        fx.workspaces.create_workspace(existing),
        codes::REQUEST_INVALID_PARAMS,
    );

    let folder = fx.folder_project("notes");
    let mut params = create_params(&folder.name, "notes");
    params.refresh_base = true;
    expect_code(
        fx.workspaces.create_workspace(params),
        codes::REQUEST_INVALID_PARAMS,
    );
}

fn configure_https_instead_of(repo: &Path, bare: &Path, https_url: &str) {
    let bare_slash = bare.to_string_lossy().replace('\\', "/");
    let bare_file_url = if bare_slash.starts_with('/') {
        format!("file://{bare_slash}")
    } else {
        format!("file:///{bare_slash}")
    };
    run_git(repo, &["remote", "set-url", "origin", https_url]);
    run_git(
        repo,
        &[
            "config",
            &format!("url.{bare_file_url}.insteadOf"),
            https_url,
        ],
    );
}

#[test]
fn create_and_rebase_refresh_use_stored_project_account_when_remote_host_matches_and_refuse_signed_out()
 {
    use std::sync::Mutex;

    let fx = Fixture::new();
    let (bare, project) = clone_project(&fx);
    let clone = fx.path("clone");
    configure_https_instead_of(&clone, &bare, "https://github.com/acme/app.git");
    fx.store
        .set_project_github_account(&project.id, "github.com", "work-user", 1)
        .expect("store project account");

    // 1. Signed-in matching account: resolver is invoked and create --refresh-base advances.
    advance_remote(&fx, &bare, "first.txt");
    let tip_one = rev(&bare, "refs/heads/main");
    let seen = Mutex::new(Vec::<(String, String)>::new());
    let mut create_ok = create_params(&project.name, "signed-in");
    create_ok.refresh_base = true;
    let created = fx
        .workspaces
        .create_workspace_once_with_token_resolver(create_ok, &|host, login| {
            seen.lock()
                .unwrap()
                .push((host.to_owned(), login.to_owned()));
            Ok("placeholder-token-0000".to_owned())
        })
        .expect("create succeeds");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![("github.com".to_owned(), "work-user".to_owned())]
    );
    assert_eq!(rev(Path::new(&created.workspace.path), "HEAD"), tip_one);
    assert_eq!(
        created.workspace.base_refresh,
        Some(BaseRefresh::Fetched { moved: true })
    );

    // 2. Signed-out matching account: create reports clear BaseRefresh::Failed without falling back;
    //    rebase refuses with HOSTED_REVIEW_NOT_AUTHENTICATED and does not advance origin/main.
    advance_remote(&fx, &bare, "second.txt");
    let mut create_signed_out = create_params(&project.name, "signed-out");
    create_signed_out.refresh_base = true;
    let signed_out = fx
        .workspaces
        .create_workspace_once_with_token_resolver(create_signed_out, &|host, login| {
            Err((
                codes::HOSTED_REVIEW_NOT_AUTHENTICATED,
                format!("gh on this host has no usable sign-in for {login} on {host}"),
            ))
        })
        .expect("create keeps local copy on failed refresh");
    assert!(
        matches!(
            &signed_out.workspace.base_refresh,
            Some(BaseRefresh::Failed { reason })
                if reason.contains("work-user") && reason.contains("github.com")
        ),
        "{:?}",
        signed_out.workspace.base_refresh
    );
    assert_eq!(
        rev(&clone, "refs/remotes/origin/main"),
        tip_one,
        "signed-out account must never silently fetch with another credential"
    );

    let rebase_err = fx
        .workspaces
        .rebase_workspace_base_with_token_resolver(&created.workspace.name, true, &|host, login| {
            Err((
                codes::HOSTED_REVIEW_NOT_AUTHENTICATED,
                format!("gh on this host has no usable sign-in for {login} on {host}"),
            ))
        })
        .expect_err("rebase with signed-out account must refuse");
    assert_eq!(rebase_err.code(), codes::HOSTED_REVIEW_NOT_AUTHENTICATED);
    assert!(rebase_err.message().contains("work-user"));
    assert_eq!(rev(&clone, "refs/remotes/origin/main"), tip_one);

    // 3. Signed-in matching account on rebase: resolver is invoked and rebase advances.
    let tip_two = rev(&bare, "refs/heads/main");
    let rebased = fx
        .workspaces
        .rebase_workspace_base_with_token_resolver(&created.workspace.name, true, &|_, _| {
            Ok("placeholder-token-0000".to_owned())
        })
        .expect("rebase succeeds with signed-in account");
    assert!(
        matches!(rebased, massorca_core_git::RebaseOutcome::Rebased { .. }),
        "{rebased:?}"
    );
    assert_eq!(rev(Path::new(&created.workspace.path), "HEAD"), tip_two);

    // 4. Non-matching remote host: resolver is NOT called even if it would fail, and refresh succeeds.
    configure_https_instead_of(&clone, &bare, "https://gitlab.com/acme/app.git");
    advance_remote(&fx, &bare, "third.txt");
    let tip_three = rev(&bare, "refs/heads/main");
    let rebased_other_host = fx
        .workspaces
        .rebase_workspace_base_with_token_resolver(&created.workspace.name, true, &|_, _| {
            panic!("resolver must not be called when remote host does not match")
        })
        .expect("non-matching remote host falls back to normal behaviour");
    assert!(
        matches!(
            rebased_other_host,
            massorca_core_git::RebaseOutcome::Rebased { .. }
        ),
        "{rebased_other_host:?}"
    );
    assert_eq!(rev(Path::new(&created.workspace.path), "HEAD"), tip_three);
}
