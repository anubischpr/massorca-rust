//! `massorca project clone --account`, `project github-account` and `project github-repos` (decision 0262) against a
//! real service. Its `gh` is a stand-in in a throwaway folder that prints a placeholder token and a fixed repository
//! list; the clone is of a local bare repository. Nothing reaches the real tool, the network or a login.

mod harness;

use std::path::{Path, PathBuf};

use harness::{Sandbox, git, git_repo};
use massorca_process::test_executable::write_executable;

const PLACEHOLDER_TOKEN: &str = "gho_PLACEHOLDER0000000000000000000000000";
const REPOS: &str = r#"[{"full_name":"acme/widgets","name":"widgets","owner":{"login":"acme"},"private":true,"clone_url":"https://github.com/acme/widgets.git"}]"#;

/// A stand-in `gh` in `dir`: `auth token` prints the placeholder token, `api ...` the repository list, anything else
/// fails, as `auth switch` must never be asked for.
fn stand_in(dir: &Path) -> PathBuf {
    std::fs::write(dir.join("token.txt"), PLACEHOLDER_TOKEN).expect("write the token");
    std::fs::write(dir.join("repos.json"), REPOS).expect("write the repositories");
    if cfg!(windows) {
        let binary = dir.join("gh.cmd");
        let script = "@echo off\r\n\
            if \"%~1 %~2\"==\"auth token\" (\r\n  type \"%~dp0token.txt\"\r\n  exit /b 0\r\n)\r\n\
            if \"%~1\"==\"api\" (\r\n  type \"%~dp0repos.json\"\r\n  exit /b 0\r\n)\r\n\
            exit /b 1\r\n";
        std::fs::write(&binary, script).expect("write the stand-in");
        binary
    } else {
        let binary = dir.join("gh");
        write_executable(
            &binary,
            "#!/bin/sh\nhere=\"$(dirname \"$0\")\"\ncase \"$1 $2\" in\n  'auth token') cat \"$here/token.txt\"; exit 0 ;;\nesac\n[ \"$1\" = api ] && { cat \"$here/repos.json\"; exit 0; }\nexit 1\n",
        );
        binary
    }
}

fn utf8(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

/// A bare repository with one commit on `main`.
fn bare_origin(sandbox: &Sandbox) -> PathBuf {
    let source = sandbox.home().join("source");
    git_repo(&source);
    let bare = sandbox.home().join("app.git");
    std::fs::create_dir_all(&bare).expect("create bare dir");
    git(&bare, &["init", "-q", "--bare"]);
    let bare_text = bare.to_string_lossy().into_owned();
    git(
        &source,
        &["push", "-q", bare_text.as_str(), "HEAD:refs/heads/main"],
    );
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    bare
}

#[test]
fn a_clone_as_an_account_keeps_it_and_the_account_can_be_shown_and_cleared() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    sandbox.set_env("MASSORCA_GH", utf8(&stand_in(gh_dir.path())));
    let bare = bare_origin(&sandbox);
    let dest = sandbox.home().join("clones").join("app");

    let cloned = sandbox.json_ok(
        "default",
        &[
            "project",
            "clone",
            utf8(&bare),
            utf8(&dest),
            "--account",
            "github.com/work-user",
        ],
    );
    assert_eq!(cloned["kind"], "git", "{cloned}");
    assert!(dest.join("README.md").is_file());
    let config = std::fs::read_to_string(dest.join(".git").join("config")).expect("config");
    assert!(!config.contains(PLACEHOLDER_TOKEN), "the token is not kept");

    let shown = sandbox.json_ok("default", &["project", "github-account", "show", "app"]);
    assert_eq!(shown["account"]["host"], "github.com", "{shown}");
    assert_eq!(shown["account"]["login"], "work-user", "{shown}");

    let set = sandbox.json_ok(
        "default",
        &["project", "github-account", "set", "app", "oss-user"],
    );
    assert_eq!(set["account"]["login"], "oss-user", "{set}");

    let cleared = sandbox.json_ok("default", &["project", "github-account", "clear", "app"]);
    assert!(cleared.get("account").is_none(), "{cleared}");
}

#[test]
fn the_repositories_of_an_account_are_listed_without_a_token() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    sandbox.set_env("MASSORCA_GH", utf8(&stand_in(gh_dir.path())));

    let list = sandbox.json_ok(
        "default",
        &[
            "project",
            "github-repos",
            "--account",
            "github.com/work-user",
        ],
    );

    assert_eq!(list["repos"][0]["full_name"], "acme/widgets", "{list}");
    assert_eq!(list["repos"][0]["private"], true, "{list}");
    assert!(!list.to_string().contains(PLACEHOLDER_TOKEN));
}
