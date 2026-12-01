//! `massorca review budget` against a real service (decision 0189). The `gh` it runs is a stand-in that answers from a
//! file next to it, in a throwaway folder, so no test reaches the real tool, the network or a login.

mod harness;

use std::path::{Path, PathBuf};

use harness::Sandbox;
use massorca_process::test_executable::write_executable;
use predicates::str::contains;

/// A budget whose buckets reset in 2100, so the kept answer never counts as past its reset.
const BUDGET: &str = r#"{"resources":{"core":{"limit":5000,"used":1,"remaining":4999,"reset":4102444800},"search":{"limit":30,"used":0,"remaining":30,"reset":4102444800},"graphql":{"limit":5000,"used":0,"remaining":5000,"reset":4102444800}},"rate":{"limit":5000,"remaining":4999,"reset":4102444800}}"#;

/// A stand-in `gh` in `dir`: `api rate_limit` prints `answer`, anything else fails.
fn stand_in(dir: &Path, answer: &str) -> PathBuf {
    std::fs::write(dir.join("budget.txt"), answer).expect("write the budget answer");
    if cfg!(windows) {
        let binary = dir.join("gh.cmd");
        let script = "@echo off\r\n\
            if \"%~1 %~2\"==\"api rate_limit\" (\r\n  type \"%~dp0budget.txt\"\r\n  exit /b 0\r\n)\r\n\
            exit /b 1\r\n";
        std::fs::write(&binary, script).expect("write the stand-in");
        binary
    } else {
        let binary = dir.join("gh");
        write_executable(
            &binary,
            "#!/bin/sh\ncase \"$1 $2\" in\n  'api rate_limit') cat \"$(dirname \"$0\")/budget.txt\"; exit 0 ;;\nesac\nexit 1\n",
        );
        binary
    }
}

fn utf8(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

#[test]
fn budget_lists_the_core_search_and_graphql_buckets_of_the_host_gh() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    let gh = stand_in(gh_dir.path(), BUDGET);
    sandbox.set_env("MASSORCA_GH", utf8(&gh));

    let answer = sandbox.json_ok("default", &["review", "budget", "--force"]);

    assert_eq!(answer["provider"], "github", "{answer}");
    assert_eq!(answer["state"], "available", "{answer}");
    assert_eq!(answer["buckets"][0]["name"], "core");
    assert_eq!(answer["buckets"][0]["remaining"], 4999);
    assert_eq!(answer["buckets"][0]["limit"], 5000);
    assert_eq!(answer["buckets"][1]["name"], "search");
    assert_eq!(answer["buckets"][2]["name"], "graphql");
    assert!(answer.get("paused_until").is_none(), "{answer}");

    sandbox
        .run("default", &["review", "budget"])
        .success()
        .stdout(contains("core 4999/5000  resets at unix time 4102444800"))
        .stdout(contains("search 30/30"));
}

#[test]
fn budget_of_a_missing_gh_is_unavailable_and_says_so() {
    let sandbox = Sandbox::new();
    let gh_dir = tempfile::tempdir().expect("temp dir");
    sandbox.set_env("MASSORCA_GH", utf8(&gh_dir.path().join("no-such-gh")));

    let answer = sandbox.json_ok("default", &["review", "budget"]);

    assert_eq!(answer["state"], "unavailable", "{answer}");
    assert_eq!(answer["diagnostic"], "gh is not installed on this host");
    assert!(answer.get("buckets").is_none(), "{answer}");
}
