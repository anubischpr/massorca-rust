//! `massorca review providers` against a real service (decision 0188). The `gh` and `glab` it runs are stand-ins that
//! answer from files next to them, in throwaway folders, so no test reaches the real tools, the network or a login.

mod harness;

use std::path::{Path, PathBuf};

use harness::Sandbox;
use massorca_process::test_executable::write_executable;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;

const GH_STATUS: &str = "github.com\n  - Logged in to github.com account octo-user (keyring)\n  - Active account: true\n  - Token: gho_FAKEFRAGMENT****\n  - Token scopes: 'read:org', 'repo'\n";
const GLAB_SIGNED_OUT: &str =
    "x No token found (checked config file, keyring, and environment variables).\n";

/// A stand-in tool named `name` in `dir`: `--version` prints `version`, `auth status` prints `status`, anything else
/// fails.
fn stand_in(dir: &Path, name: &str, version: &str, status: &str) -> PathBuf {
    std::fs::write(dir.join("version.txt"), version).expect("write the version answer");
    std::fs::write(dir.join("status.txt"), status).expect("write the status answer");
    if cfg!(windows) {
        let binary = dir.join(format!("{name}.cmd"));
        let script = "@echo off\r\n\
            if \"%~1\"==\"--version\" (\r\n  type \"%~dp0version.txt\"\r\n  exit /b 0\r\n)\r\n\
            if \"%~1 %~2\"==\"auth status\" (\r\n  type \"%~dp0status.txt\"\r\n  exit /b 0\r\n)\r\n\
            exit /b 1\r\n";
        std::fs::write(&binary, script).expect("write the stand-in");
        binary
    } else {
        let binary = dir.join(name);
        write_executable(
            &binary,
            "#!/bin/sh\ncase \"$1 $2\" in\n  '--version '*) cat \"$(dirname \"$0\")/version.txt\"; exit 0 ;;\n  'auth status') cat \"$(dirname \"$0\")/status.txt\"; exit 0 ;;\nesac\nexit 1\n",
        );
        binary
    }
}

fn utf8(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

#[test]
fn providers_reports_a_signed_in_gh_and_a_missing_glab_without_the_token() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    let gh = stand_in(
        gh_dir.path(),
        "gh",
        "gh version 2.40.0 (2023-12-07)\n",
        GH_STATUS,
    );
    sandbox.set_env("MASSORCA_GH", utf8(&gh));
    sandbox.set_env("MASSORCA_GLAB", utf8(&gh_dir.path().join("no-such-glab")));

    let answer = sandbox.json_ok("default", &["review", "providers"]);

    assert!(!answer.to_string().contains("FAKEFRAGMENT"), "{answer}");
    let github = &answer["providers"][0];
    assert_eq!(github["provider"], "github");
    assert_eq!(github["program"], "found");
    assert_eq!(github["version"], "2.40.0");
    assert_eq!(github["signed_in"], "yes");
    assert_eq!(github["accounts"][0]["host"], "github.com");
    assert_eq!(github["accounts"][0]["account"], "octo-user");
    assert_eq!(
        github["accounts"][0]["scopes"],
        serde_json::json!(["read:org", "repo"])
    );
    let gitlab = &answer["providers"][1];
    assert_eq!(gitlab["provider"], "gitlab");
    assert_eq!(gitlab["program"], "missing");
    assert_eq!(gitlab["diagnostic"], "glab not found on PATH");

    sandbox
        .run("default", &["review", "providers"])
        .success()
        .stdout(contains(
            "github  signed in  gh 2.40.0  octo-user@github.com",
        ))
        .stdout(contains("gitlab  sign-in unknown  glab missing"))
        .stdout(contains("FAKEFRAGMENT").not());
}

#[test]
fn providers_says_how_to_sign_in_a_signed_out_glab() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    let glab_dir = tempfile::tempdir().expect("temp dir");
    let glab = stand_in(
        glab_dir.path(),
        "glab",
        "glab 1.36.0 (2024-01-01)\n",
        GLAB_SIGNED_OUT,
    );
    sandbox.set_env("MASSORCA_GH", utf8(&gh_dir.path().join("no-such-gh")));
    sandbox.set_env("MASSORCA_GLAB", utf8(&glab));

    let answer = sandbox.json_ok("default", &["review", "providers"]);

    let gitlab = &answer["providers"][1];
    assert_eq!(gitlab["program"], "found");
    assert_eq!(gitlab["version"], "1.36.0");
    assert_eq!(gitlab["signed_in"], "no");
    assert_eq!(
        gitlab["diagnostic"],
        "not signed in: run `glab auth login` on this host"
    );
    assert_eq!(answer["providers"][0]["program"], "missing");
}

/// A folder workspace has no remote, so the rows keep the default order instead of being refused.
#[test]
fn providers_of_a_folder_workspace_answer_in_the_default_order() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    let glab_dir = tempfile::tempdir().expect("temp dir");
    let gh = stand_in(gh_dir.path(), "gh", "gh version 2.40.0\n", GH_STATUS);
    let glab = stand_in(glab_dir.path(), "glab", "glab 1.36.0\n", GLAB_SIGNED_OUT);
    sandbox.set_env("MASSORCA_GH", utf8(&gh));
    sandbox.set_env("MASSORCA_GLAB", utf8(&glab));
    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create the folder");
    sandbox.json_ok("default", &["project", "add", utf8(&notes), "--folder"]);
    let workspace = sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
    let id = workspace["id"].as_str().expect("the workspace id");

    let answer = sandbox.json_ok("default", &["review", "providers", "-w", id]);

    assert_eq!(answer["providers"][0]["provider"], "github", "{answer}");
    assert_eq!(answer["providers"][0]["signed_in"], "yes", "{answer}");
    assert_eq!(answer["providers"][1]["provider"], "gitlab", "{answer}");
    assert_eq!(answer["providers"][1]["signed_in"], "no", "{answer}");
}
