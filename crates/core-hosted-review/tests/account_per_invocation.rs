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
use massorca_protocol::methods::hosted_services::GhReposParams;

/// A placeholder, not a real token: the fake prints it and checks it comes back in the environment.
const PLACEHOLDER_TOKEN: &str = "gho_PLACEHOLDER0000000000000000000000000";
const REPOS: &str = r#"[
  {"full_name":"acme/widgets","name":"widgets","owner":{"login":"acme"},"private":true,"fork":false,"archived":false,
   "description":"The widget app","default_branch":"main","clone_url":"https://github.com/acme/widgets.git",
   "ssh_url":"git@github.com:acme/widgets.git","pushed_at":"2026-12-01T10:00:00Z"},
  {"full_name":"personal-user/notes","name":"notes","owner":{"login":"personal-user"},"private":false,
   "description":"","clone_url":"https://github.com/personal-user/notes.git"}
]"#;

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
        self.answer("repos.expect-token", PLACEHOLDER_TOKEN);
        self.answer("list.expect-token", PLACEHOLDER_TOKEN);
    }

    fn service(&self) -> HostedReviews {
        HostedReviews::new(self.gh())
    }
}

fn params(login: &str) -> GhReposParams {
    GhReposParams {
        host: "github.com".to_owned(),
        login: login.to_owned(),
        query: None,
        limit: None,
        page: None,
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
    assert!(service.gh_repos(&params("-x")).is_err());
    assert!(host.calls().is_empty());
}

#[test]
fn repositories_are_listed_as_the_account_with_its_token_in_the_environment() {
    let host = Host::new();
    host.signed_in();
    host.answer("repos.out", REPOS);

    let list = host
        .service()
        .gh_repos(&params("personal-user"))
        .expect("the repositories");

    assert_eq!(list.repos.len(), 2);
    assert_eq!(list.repos[0].full_name, "acme/widgets");
    assert_eq!(list.repos[0].owner, "acme");
    assert!(list.repos[0].private);
    assert_eq!(list.repos[0].default_branch.as_deref(), Some("main"));
    assert_eq!(
        list.repos[1].description, None,
        "an empty description is none"
    );
    assert_eq!(list.next_page, None, "a short page is the last");
    let calls = host.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(
        calls[1].starts_with("repos api user/repos?per_page=30&page=1&sort=pushed"),
        "{calls:?}"
    );
    assert!(calls[1].ends_with("--hostname github.com"), "{calls:?}");
    assert!(host.variable_names().iter().any(|name| name == "GH_TOKEN"));
    assert!(calls.iter().all(|call| !call.contains("switch")));
}

#[test]
fn a_full_page_offers_the_next_and_a_query_keeps_only_matches() {
    let host = Host::new();
    host.signed_in();
    host.answer("repos.out", REPOS);

    let page = host
        .service()
        .gh_repos(&GhReposParams {
            limit: Some(2),
            page: Some(3),
            ..params("personal-user")
        })
        .expect("a page");
    assert_eq!(page.next_page, Some(4));
    assert!(host.calls()[1].contains("per_page=2&page=3"));

    let found = host
        .service()
        .gh_repos(&GhReposParams {
            query: Some("WIDGET".to_owned()),
            ..params("personal-user")
        })
        .expect("a search");
    let names: Vec<&str> = found
        .repos
        .iter()
        .map(|repo| repo.full_name.as_str())
        .collect();
    assert_eq!(names, ["acme/widgets"]);
    assert_eq!(found.next_page, None);
}

#[test]
fn page_at_u32_max_never_overflows_with_or_without_a_query() {
    let host = Host::new();
    host.signed_in();
    host.answer("repos.out", REPOS);

    let full_page = host
        .service()
        .gh_repos(&GhReposParams {
            limit: Some(2),
            page: Some(u32::MAX),
            ..params("personal-user")
        })
        .expect("full page at u32::MAX does not overflow");
    assert_eq!(full_page.repos.len(), 2);
    assert_eq!(full_page.next_page, None);

    let hundred: Vec<String> = (0..100)
        .map(|i| {
            format!(
                r#"{{"full_name":"acme/widget-{i}","name":"widget-{i}","owner":{{"login":"acme"}},"clone_url":"https://github.com/acme/widget-{i}.git"}}"#
            )
        })
        .collect();
    host.answer("repos.out", &format!("[{}]", hundred.join(",")));

    let searched = host
        .service()
        .gh_repos(&GhReposParams {
            query: Some("widget-99".to_owned()),
            limit: Some(10),
            page: Some(u32::MAX),
            ..params("personal-user")
        })
        .expect("queried full page at u32::MAX does not overflow");
    assert_eq!(searched.repos.len(), 1);
    assert_eq!(searched.repos[0].full_name, "acme/widget-99");
    assert_eq!(searched.next_page, None);
}

#[test]
fn a_refused_token_is_the_account_being_unavailable() {
    let host = Host::new();
    host.answer("token.out", "gho_STALE\n");
    host.answer("repos.expect-token", PLACEHOLDER_TOKEN);

    let error = host
        .service()
        .gh_repos(&params("personal-user"))
        .expect_err("the provider refuses the token");

    assert!(
        matches!(error, ReviewError::AccountUnavailable { .. }),
        "{error:?}"
    );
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

#[test]
fn invalidate_caches_drops_cached_and_last_known_branch_reviews() {
    let host = Host::new();
    host.signed_in();
    host.answer(
        "list.out",
        r#"[{"number":1,"title":"First","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/1","statusCheckRollup":[]}]"#,
    );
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

    let first = service
        .for_branch_as(&git, dir, Some(&token))
        .expect("first lookup");
    assert!(
        matches!(&first, HostedReviewForBranch::Review { review, .. } if review.number == 1),
        "{first:?}"
    );
    let list_calls_before = host
        .calls()
        .iter()
        .filter(|call| call.starts_with("list "))
        .count();
    assert_eq!(list_calls_before, 1);

    // Second lookup within TTL hits the cache.
    let cached = service
        .for_branch_as(&git, dir, Some(&token))
        .expect("cached lookup");
    assert_eq!(cached, first);
    assert_eq!(
        host.calls()
            .iter()
            .filter(|call| call.starts_with("list "))
            .count(),
        1
    );

    // After invalidation, the next lookup asks the provider again instead of returning the old answer.
    service.invalidate_caches();
    host.answer(
        "list.out",
        r#"[{"number":2,"title":"Second","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/2","statusCheckRollup":[]}]"#,
    );
    let refreshed = service
        .for_branch_as(&git, dir, Some(&token))
        .expect("lookup after invalidation");
    assert!(
        matches!(&refreshed, HostedReviewForBranch::Review { review, .. } if review.number == 2),
        "{refreshed:?}"
    );
    assert_eq!(
        host.calls()
            .iter()
            .filter(|call| call.starts_with("list "))
            .count(),
        2
    );

    // Last-known fallback is also cleared so a subsequent failure does not return the previous account's review.
    service.invalidate_caches();
    host.answer("list.fail", "");
    host.answer("list.err", "network down\n");
    let err = service
        .for_branch_as(&git, dir, Some(&token))
        .expect_err("no stale fallback after invalidation");
    assert!(matches!(err, ReviewError::Unavailable(_)), "{err:?}");
}
