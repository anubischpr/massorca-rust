//! A host `gh` account used per invocation (decision 0262) against a fake `gh` (`tests/support/fake_cli.rs`) copied into
//! a throwaway folder. The fake's token is a placeholder; the real `gh`, the network and the owner's login are never
//! reached. The active account is never switched: no `auth switch` call is ever made.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use massorca_core_git::Git;
use massorca_core_hosted_review::{HostedReviews, ReviewError};
use massorca_process::test_executable::copy_executable;
use massorca_protocol::methods::hosted_review::HostedReviewForBranch;

/// A placeholder, not a real token: the fake prints it and checks it comes back in the environment.
const PLACEHOLDER_TOKEN: &str = "gho_PLACEHOLDER0000000000000000000000000";

/// The fake `gh`, copied with its scenario folder beside it, so every call it gets (in any folder, with any
/// environment) answers from and records to that folder.
struct Host {
    dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a fake host folder");
        let built = Path::new(env!("CARGO_BIN_EXE_fake-gh"));
        fs::create_dir_all(dir.path().join("fake-gh-scenario")).expect("a scenario folder");
        copy_executable(built, dir.path().join(built.file_name().expect("name")))
            .expect("copy the fake");
        Self { dir }
    }

    fn gh(&self) -> PathBuf {
        let built = Path::new(env!("CARGO_BIN_EXE_fake-gh"));
        self.dir.path().join(built.file_name().expect("name"))
    }

    fn scenario(&self) -> PathBuf {
        self.dir.path().join("fake-gh-scenario")
    }

    fn answer(&self, file: &str, contents: &str) {
        fs::write(self.scenario().join(file), contents).expect("write an answer");
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.scenario().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn variable_names(&self) -> Vec<String> {
        fs::read_to_string(self.scenario().join("env.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A signed-in `personal-user` whose token every listed call must carry.
    fn signed_in(&self) {
        self.answer("token.out", &format!("{PLACEHOLDER_TOKEN}\n"));
        self.answer("list.expect-token", PLACEHOLDER_TOKEN);
    }

    fn service(&self) -> HostedReviews {
        HostedReviews::new(self.gh())
    }
}

#[test]
fn the_token_is_asked_for_the_named_account_and_never_by_switching() {
    let host = Host::new();
    host.signed_in();

    let token = host
        .service()
        .account_token("github.com", "personal-user")
        .expect("a token");

    assert_eq!(token.secret(), PLACEHOLDER_TOKEN);
    assert_eq!(token.login(), "personal-user");
    assert!(!format!("{token:?}").contains(PLACEHOLDER_TOKEN));
    assert_eq!(
        host.calls(),
        ["token auth token --hostname github.com --user personal-user"]
    );
}

#[test]
fn an_account_without_a_sign_in_names_the_account_and_not_the_tool_output() {
    let host = Host::new();
    host.answer("token.fail", "");
    host.answer(
        "token.err",
        "no oauth token found for github.com account ghost gho_LEAKED\n",
    );

    let error = host
        .service()
        .account_token("github.com", "ghost")
        .expect_err("no sign-in");

    assert!(
        matches!(&error, ReviewError::AccountUnavailable { host, login } if host == "github.com" && login == "ghost"),
        "{error:?}"
    );
    assert!(!error.to_string().contains("gho_LEAKED"));
}

#[test]
fn a_login_that_reads_as_an_option_runs_nothing() {
    let host = Host::new();
    let service = host.service();
    assert!(service.account_token("github.com", "--user").is_err());
    assert!(service.account_token("--hostname", "u").is_err());
    assert!(host.calls().is_empty());
}

fn git_in(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn a_branch_review_asked_as_an_account_carries_its_token_and_one_without_does_not() {
    let host = Host::new();
    host.signed_in();
    host.answer("list.out", "[]");
    let repo = tempfile::tempdir().expect("a repository folder");
    let dir = repo.path();
    git_in(dir, &["init", "-q", "-b", "main"]);
    git_in(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git_in(
        dir,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widgets.git",
        ],
    );
    let git = Git::discover().expect("git on the test host");
    let service = host.service();
    let token = service
        .account_token("github.com", "personal-user")
        .expect("a token");

    let answer = service
        .for_branch_as(&git, dir, Some(&token))
        .expect("the lookup as the account");
    assert!(
        matches!(answer, HostedReviewForBranch::NoReview { .. }),
        "{answer:?}"
    );
    assert!(host.variable_names().iter().any(|name| name == "GH_TOKEN"));

    fs::remove_file(host.scenario().join("list.expect-token")).expect("drop the check");
    service
        .refresh(&git, dir)
        .expect("the lookup as the host's account");
    assert!(
        !host.variable_names().iter().any(|name| name == "GH_TOKEN"),
        "without an account no token is passed"
    );
}
