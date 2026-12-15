//! `massorca project clone --account`, `project github-account` and `project github-repos` (decision 0262) against a
//! real service. Its `gh` is a stand-in in a throwaway folder that prints a placeholder token and a fixed repository
//! list; the clone is of a local bare repository. Nothing reaches the real tool, the network or a login.

mod harness;

use std::path::{Path, PathBuf};

use harness::{Sandbox, git, git_repo};
use massorca_process::test_executable::write_executable;

const PLACEHOLDER_TOKEN: &str = "gho_PLACEHOLDER0000000000000000000000000";
const REPOS: &str = r#"[{"full_name":"acme/widgets","name":"widgets","owner":{"login":"acme"},"private":true,"clone_url":"https://github.com/acme/widgets.git"}]"#;

/// A stand-in `gh` in `dir`: `auth token` prints `token.txt` (or fails when absent) and appends its
/// arguments to `calls.log`, `api ...` prints `repos.json`, anything else fails, as `auth switch`
/// must never be asked for.
fn stand_in(dir: &Path) -> PathBuf {
    std::fs::write(dir.join("token.txt"), PLACEHOLDER_TOKEN).expect("write the token");
    std::fs::write(dir.join("repos.json"), REPOS).expect("write the repositories");
    if cfg!(windows) {
        let binary = dir.join("gh.cmd");
        let script = "@echo off\r\n\
            >>\"%~dp0calls.log\" echo %*\r\n\
            if \"%~1 %~2\"==\"auth token\" (\r\n\
              if not exist \"%~dp0token.txt\" (\r\n\
                echo no oauth token found 1>&2\r\n\
                exit /b 1\r\n\
              )\r\n\
              type \"%~dp0token.txt\"\r\n\
              exit /b 0\r\n\
            )\r\n\
            if \"%~1\"==\"api\" (\r\n\
              type \"%~dp0repos.json\"\r\n\
              exit /b 0\r\n\
            )\r\n\
            exit /b 1\r\n";
        std::fs::write(&binary, script).expect("write the stand-in");
        binary
    } else {
        let binary = dir.join("gh");
        write_executable(
            &binary,
            "#!/bin/sh\nhere=\"$(dirname \"$0\")\"\nprintf '%s\\n' \"$*\" >> \"$here/calls.log\"\ncase \"$1 $2\" in\n  'auth token') [ -f \"$here/token.txt\" ] && { cat \"$here/token.txt\"; exit 0; } || { echo 'no oauth token found' >&2; exit 1; } ;;\nesac\n[ \"$1\" = api ] && { cat \"$here/repos.json\"; exit 0; }\nexit 1\n",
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

fn configure_https_instead_of(repo: &Path, bare: &Path, https_url: &str) {
    let bare_slash = bare.to_string_lossy().replace('\\', "/");
    let bare_file_url = if bare_slash.starts_with('/') {
        format!("file://{bare_slash}")
    } else {
        format!("file:///{bare_slash}")
    };
    git(repo, &["remote", "set-url", "origin", https_url]);
    git(
        repo,
        &[
            "config",
            &format!("url.{bare_file_url}.insteadOf"),
            https_url,
        ],
    );
}

#[test]
fn workspace_fetch_pull_push_and_base_refresh_use_the_projects_account_and_refuse_signed_out() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    sandbox.set_env("MASSORCA_GH", utf8(&stand_in(gh_dir.path())));
    let bare = bare_origin(&sandbox);
    let dest = sandbox.home().join("clones").join("app");

    // Clone as work-user so the project keeps github.com/work-user.
    sandbox.json_ok(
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
    configure_https_instead_of(&dest, &bare, "https://github.com/acme/widgets.git");

    let ws = sandbox.json_ok(
        "default",
        &["workspace", "create", "app", "feature", "--refresh-base"],
    );
    assert_eq!(ws["base_refresh"]["outcome"], "fetched", "{ws}");

    let pushed = sandbox.json_ok("default", &["git", "push", "-w", "feature"]);
    assert_eq!(pushed["outcome"]["kind"], "up_to_date", "{pushed}");

    let fetched = sandbox.json_ok("default", &["git", "fetch", "-w", "feature"]);
    assert!(fetched["updated"].is_array(), "{fetched}");

    let pulled = sandbox.json_ok("default", &["git", "pull", "-w", "feature"]);
    assert_eq!(pulled["outcome"], "up_to_date", "{pulled}");

    let rebased = sandbox.json_ok(
        "default",
        &["git", "rebase-base", "-w", "feature", "--refresh"],
    );
    assert_eq!(rebased["outcome"], "up_to_date", "{rebased}");

    let calls = std::fs::read_to_string(gh_dir.path().join("calls.log")).expect("calls log");
    let token_calls: Vec<&str> = calls
        .lines()
        .filter(|line| line.contains("auth token --hostname github.com --user work-user"))
        .collect();
    // 1 clone + 1 workspace create --refresh-base + 1 push + 1 fetch + 1 pull + 1 rebase-base --refresh.
    assert_eq!(token_calls.len(), 6, "calls:\n{calls}");
    assert!(!calls.contains("auth switch"), "must never switch: {calls}");

    // Sign out the stored account: every matching remote operation must fail clearly rather than
    // silently succeeding against the bare remote.
    std::fs::remove_file(gh_dir.path().join("token.txt")).expect("sign out fake gh");

    for args in [
        &["--json", "git", "fetch", "-w", "feature"][..],
        &["--json", "git", "pull", "-w", "feature"][..],
        &["--json", "git", "push", "-w", "feature"][..],
        &["--json", "git", "rebase-base", "-w", "feature", "--refresh"][..],
    ] {
        let assert = sandbox.run("default", args).failure();
        let output = assert.get_output();
        let err: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("json error on stdout");
        assert_eq!(
            err["error"]["code"], "hosted_review.not_authenticated",
            "{args:?}: {err}"
        );
        let msg = err["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("work-user") && msg.contains("github.com"),
            "{args:?}: {msg}"
        );
    }

    let ws_signed_out = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "app",
            "signed-out-ws",
            "--refresh-base",
        ],
    );
    assert_eq!(
        ws_signed_out["base_refresh"]["outcome"], "failed",
        "{ws_signed_out}"
    );
    let reason = ws_signed_out["base_refresh"]["reason"]
        .as_str()
        .unwrap_or_default();
    assert!(
        reason.contains("work-user") && reason.contains("github.com"),
        "{reason}"
    );
}
