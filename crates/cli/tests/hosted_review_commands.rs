//! `massorca review ...` against a real service and real repositories. The provider's `gh` is a stand-in that answers from
//! files next to it, so no test reaches GitHub or a real login.

mod harness;

use std::path::{Path, PathBuf};

use harness::{Sandbox, git, git_repo};
use massorca_process::test_executable::write_executable;
use predicates::str::contains;

const GITHUB: &str = "https://github.com/acme/widgets.git";
const GITLAB: &str = "https://gitlab.com/acme/widgets.git";
const OPEN_FAILING: &str = r#"[{"number":7,"title":"Add it","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/7","statusCheckRollup":[{"__typename":"CheckRun","name":"ci","status":"COMPLETED","conclusion":"FAILURE"}]}]"#;

/// A stand-in `gh`: `pr list` prints `list_json`, `pr create` prints the URL of pull request 8, anything else fails.
fn stand_in_gh(dir: &Path, list_json: &str) -> PathBuf {
    std::fs::write(dir.join("list.json"), list_json).expect("write the list answer");
    if cfg!(windows) {
        let binary = dir.join("gh.cmd");
        let script = "@echo off\r\n\
            if \"%~1 %~2\"==\"pr list\" (\r\n  type \"%~dp0list.json\"\r\n  exit /b 0\r\n)\r\n\
            if \"%~1 %~2\"==\"pr create\" (\r\n  echo https://github.com/acme/widgets/pull/8\r\n  exit /b 0\r\n)\r\n\
            exit /b 1\r\n";
        std::fs::write(&binary, script).expect("write the stand-in gh");
        binary
    } else {
        let binary = dir.join("gh");
        write_executable(
            &binary,
            "#!/bin/sh\ncase \"$1 $2\" in\n  'pr list') cat \"$(dirname \"$0\")/list.json\"; exit 0 ;;\n  'pr create') echo https://github.com/acme/widgets/pull/8; exit 0 ;;\nesac\nexit 1\n",
        );
        binary
    }
}

/// A git project with a workspace `feature` whose origin is `remote`. With `publish`, the workspace's branch and the
/// default branch are pushed to a local bare remote first, so the branch has an upstream and the default base exists
/// on the remote. Returns the workspace directory and the default branch's name.
fn project_with_workspace(sandbox: &Sandbox, remote: &str, publish: bool) -> (PathBuf, String) {
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let default_branch = git(&repo, &["symbolic-ref", "--short", "HEAD"])
        .trim()
        .to_owned();
    let bare = sandbox.home().join("remote.git");
    git(sandbox.home(), &["init", "-q", "--bare", "remote.git"]);
    git(&repo, &["remote", "add", "origin", &bare.to_string_lossy()]);
    git(&repo, &["push", "-q", "origin", &default_branch]);
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = sandbox.home().join("ws").to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            &repo_text,
            "--workspaces-root",
            &root_text,
        ],
    );
    let created = sandbox.json_ok("default", &["workspace", "create", "repo", "feature"]);
    let dir = PathBuf::from(created["path"].as_str().expect("workspace path"));
    if publish {
        push_branch(&dir);
    } else {
        // A new workspace may already track the default branch; an unpublished branch has no upstream.
        let _ = massorca_process::command("git")
            .arg("-C")
            .arg(&dir)
            .args(["branch", "--unset-upstream"])
            .output();
    }
    git(&repo, &["remote", "set-url", "origin", remote]);
    (dir, default_branch)
}

/// Pushes the workspace's branch upstream. origin is pointed at the local bare remote for the push only, so the test
/// never reaches the provider's host, then it names the GitHub address again.
fn publish(sandbox: &Sandbox, dir: &Path) {
    let repo = sandbox.home().join("repo");
    git(
        &repo,
        &["remote", "set-url", "origin", &bare_remote(sandbox)],
    );
    push_branch(dir);
    git(&repo, &["remote", "set-url", "origin", GITHUB]);
}

fn bare_remote(sandbox: &Sandbox) -> String {
    sandbox
        .home()
        .join("remote.git")
        .to_string_lossy()
        .into_owned()
}

fn push_branch(dir: &Path) {
    let branch = git(dir, &["symbolic-ref", "--short", "HEAD"])
        .trim()
        .to_owned();
    git(dir, &["push", "-q", "-u", "origin", &branch]);
}

#[test]
fn show_names_the_open_review_of_the_branch_with_its_failing_checks() {
    let sandbox = Sandbox::new();
    let stand_in = tempfile::tempdir().expect("temp dir");
    sandbox.set_env(
        "MASSORCA_GH",
        stand_in_gh(stand_in.path(), OPEN_FAILING)
            .to_str()
            .expect("utf-8 path"),
    );
    project_with_workspace(&sandbox, GITHUB, true);

    let answer = sandbox.json_ok("default", &["review", "show", "--workspace", "feature"]);

    assert_eq!(answer["outcome"], "review");
    assert_eq!(answer["provider"], "github");
    assert_eq!(answer["review"]["number"], 7);
    assert_eq!(answer["review"]["state"], "open");
    assert_eq!(answer["review"]["checks"], "failing");
}

#[test]
fn show_of_a_gitlab_remote_answers_unsupported_and_runs_no_gh() {
    let sandbox = Sandbox::new();
    let stand_in = tempfile::tempdir().expect("temp dir");
    sandbox.set_env(
        "MASSORCA_GH",
        stand_in_gh(stand_in.path(), OPEN_FAILING)
            .to_str()
            .expect("utf-8 path"),
    );
    project_with_workspace(&sandbox, GITLAB, true);

    let answer = sandbox.json_ok("default", &["review", "show", "--workspace", "feature"]);

    assert_eq!(answer["outcome"], "unsupported");
    assert_eq!(answer["provider"], "gitlab");
}

#[test]
fn show_with_no_gh_on_the_host_is_refused_with_its_code() {
    let sandbox = Sandbox::new();
    let stand_in = tempfile::tempdir().expect("temp dir");
    sandbox.set_env(
        "MASSORCA_GH",
        stand_in
            .path()
            .join("no-such-gh")
            .to_str()
            .expect("utf-8 path"),
    );
    project_with_workspace(&sandbox, GITHUB, true);

    sandbox
        .run("default", &["review", "show", "-w", "feature"])
        .code(1)
        .stderr(contains("hosted_review.provider_cli_missing"));
}

#[test]
fn can_create_names_the_missing_upstream_and_then_allows_it_once_published() {
    let sandbox = Sandbox::new();
    let stand_in = tempfile::tempdir().expect("temp dir");
    sandbox.set_env(
        "MASSORCA_GH",
        stand_in_gh(stand_in.path(), "[]")
            .to_str()
            .expect("utf-8 path"),
    );
    let (dir, _) = project_with_workspace(&sandbox, GITHUB, false);

    let before = sandbox.json_ok("default", &["review", "can-create", "-w", "feature"]);
    assert_eq!(before["can_create"], false);
    assert_eq!(before["blocked_reason"], "no_upstream");

    publish(&sandbox, &dir);
    let after = sandbox.json_ok("default", &["review", "can-create", "-w", "feature"]);
    assert_eq!(after["can_create"], true, "{after}");
}

#[test]
fn create_opens_the_review_of_a_published_branch_and_refuses_an_unpublished_one() {
    let sandbox = Sandbox::new();
    let stand_in = tempfile::tempdir().expect("temp dir");
    sandbox.set_env(
        "MASSORCA_GH",
        stand_in_gh(stand_in.path(), "[]")
            .to_str()
            .expect("utf-8 path"),
    );
    let (dir, default_branch) = project_with_workspace(&sandbox, GITHUB, false);
    let arguments = [
        "review",
        "create",
        "--workspace",
        "feature",
        "--base",
        default_branch.as_str(),
        "--title",
        "Add it",
        "--body",
        "Why and how",
    ];

    let refused = sandbox.json_ok("default", &arguments);
    assert_eq!(refused["outcome"], "refused");
    assert_eq!(refused["reason"], "no_upstream");

    publish(&sandbox, &dir);
    let created = sandbox.json_ok("default", &arguments);
    assert_eq!(created["outcome"], "created", "{created}");
    assert_eq!(created["review"]["number"], 8);
    assert_eq!(
        created["review"]["url"],
        "https://github.com/acme/widgets/pull/8"
    );
}

#[test]
fn refresh_now_asks_the_provider_again_and_refresh_queues_the_workspace() {
    let sandbox = Sandbox::new();
    let stand_in = tempfile::tempdir().expect("temp dir");
    sandbox.set_env(
        "MASSORCA_GH",
        stand_in_gh(stand_in.path(), "[]")
            .to_str()
            .expect("utf-8 path"),
    );
    project_with_workspace(&sandbox, GITHUB, true);
    let before = sandbox.json_ok("default", &["review", "show", "-w", "feature"]);
    assert_eq!(before["outcome"], "no_review", "{before}");

    std::fs::write(stand_in.path().join("list.json"), OPEN_FAILING).expect("a new answer");
    let now = sandbox.json_ok("default", &["review", "refresh-now", "-w", "feature"]);
    assert_eq!(now["outcome"], "review", "{now}");
    assert_eq!(now["review"]["number"], 7);

    let queued = sandbox.json_ok(
        "default",
        &["review", "refresh", "-w", "feature", "--active"],
    );
    assert_eq!(queued["queued"], true, "{queued}");
    assert!(
        queued["waiting"]
            .as_u64()
            .is_some_and(|waiting| waiting >= 1),
        "{queued}"
    );
    sandbox
        .run("default", &["review", "refresh", "-w", "feature"])
        .success()
        .stdout(contains("refresh queued"));
}
