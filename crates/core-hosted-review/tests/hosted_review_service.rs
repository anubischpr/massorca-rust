//! The hosted review service against a fake `gh` (`tests/support/fake_gh.rs`) and throwaway git repositories. The real
//! `gh` and the network are never reached: every provider call goes to the fake, which records what it received.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_core_git::Git;
use massorca_core_hosted_review::{HostedReviews, ReviewError};
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBlockedReason, HostedReviewChecks, HostedReviewCreateParams,
    HostedReviewCreated, HostedReviewForBranch, HostedReviewLookup, HostedReviewState,
};

const GITHUB_REMOTE: &str = "https://github.com/acme/widgets.git";
const OPEN_FAILING: &str = r#"[{"number":7,"title":"Add it","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/7","statusCheckRollup":[{"__typename":"CheckRun","name":"ci","status":"COMPLETED","conclusion":"FAILURE"}]}]"#;

fn git_in(dir: &Path, args: &[&str]) {
    let output = massorca_process::command("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The folder the fake `gh` reads its answers from and writes its record to: inside the repository's `.git`, so git
/// never sees it and the fake runs from the build output without a copy.
fn scenario_of(dir: &Path) -> PathBuf {
    dir.join(".git").join("fake-gh")
}

/// A repository on `feature`, with `origin/main` as the default base and `origin/feature` as its upstream.
struct Fixture {
    repo: tempfile::TempDir,
    gh: PathBuf,
}

impl Fixture {
    fn new(remote: &str) -> Self {
        let repo = tempfile::tempdir().expect("a repository folder");
        let dir = repo.path();
        git_in(dir, &["init", "-q", "-b", "main"]);
        git_in(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git_in(dir, &["remote", "add", "origin", remote]);
        git_in(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git_in(
            dir,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        git_in(dir, &["checkout", "-q", "-b", "feature"]);
        git_in(dir, &["update-ref", "refs/remotes/origin/feature", "HEAD"]);
        git_in(dir, &["branch", "-q", "--set-upstream-to=origin/feature"]);
        fs::create_dir_all(scenario_of(dir)).expect("the fake gh's folder");
        Self {
            repo,
            gh: PathBuf::from(env!("CARGO_BIN_EXE_fake-gh")),
        }
    }

    fn dir(&self) -> &Path {
        self.repo.path()
    }

    fn git(&self) -> Git {
        Git::discover().expect("git on the test host")
    }

    fn service(&self) -> HostedReviews {
        HostedReviews::new(self.gh.clone())
    }

    /// Writes the answer file of one fake call kind: `list`, `create` or `other`.
    fn answer(&self, file: &str, contents: &str) {
        fs::write(scenario_of(self.dir()).join(file), contents).expect("write an answer");
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(scenario_of(self.dir()).join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn list_calls(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.starts_with("list "))
            .count()
    }

    fn variable_names(&self) -> String {
        fs::read_to_string(scenario_of(self.dir()).join("env.log")).unwrap_or_default()
    }
}

fn review_of(for_branch: HostedReviewForBranch) -> (Provider, HostedReview) {
    match for_branch {
        HostedReviewForBranch::Review { provider, review } => (provider, review),
        other => panic!("expected a review, got {other:?}"),
    }
}

#[test]
fn an_open_pr_with_a_failing_check_is_the_review_of_the_branch() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer("list.out", OPEN_FAILING);

    let (provider, review) = review_of(
        fixture
            .service()
            .for_branch(&fixture.git(), fixture.dir())
            .expect("lookup"),
    );

    assert_eq!(provider, Provider::Github);
    assert_eq!(review.number, 7);
    assert_eq!(review.title, "Add it");
    assert_eq!(review.state, HostedReviewState::Open);
    assert_eq!(review.url, "https://github.com/acme/widgets/pull/7");
    assert_eq!(review.checks, HostedReviewChecks::Failing);
}

#[test]
fn the_lookup_is_one_batched_call_that_asks_for_state_url_title_and_checks() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer("list.out", "[]");

    fixture
        .service()
        .for_branch(&fixture.git(), fixture.dir())
        .expect("lookup");

    let calls = fixture.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].starts_with("list pr list --repo=github.com/acme/widgets --head=feature"),
        "{calls:?}"
    );
    assert!(calls[0].contains("statusCheckRollup"), "{calls:?}");
    assert!(
        calls[0].contains("isDraft") && calls[0].contains("url"),
        "{calls:?}"
    );
}

#[test]
fn a_draft_pr_with_passing_checks_is_a_draft() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer(
        "list.out",
        r#"[{"number":9,"title":"Wip","state":"OPEN","isDraft":true,"url":"https://github.com/acme/widgets/pull/9","statusCheckRollup":[{"__typename":"StatusContext","context":"ci","state":"SUCCESS"}]}]"#,
    );

    let (_, review) = review_of(
        fixture
            .service()
            .for_branch(&fixture.git(), fixture.dir())
            .expect("lookup"),
    );

    assert_eq!(review.state, HostedReviewState::Draft);
    assert_eq!(review.checks, HostedReviewChecks::Passing);
}

#[test]
fn a_merged_pr_is_the_review_when_no_open_one_exists() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer(
        "list.out",
        r#"[{"number":3,"title":"Old","state":"MERGED","isDraft":false,"url":"https://github.com/acme/widgets/pull/3","statusCheckRollup":[]}]"#,
    );

    let (_, review) = review_of(
        fixture
            .service()
            .for_branch(&fixture.git(), fixture.dir())
            .expect("lookup"),
    );

    assert_eq!(review.number, 3);
    assert_eq!(review.state, HostedReviewState::Merged);
    assert_eq!(review.checks, HostedReviewChecks::None);
}

#[test]
fn a_branch_without_a_pr_has_no_review() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer("list.out", "[]");

    let answer = fixture
        .service()
        .for_branch(&fixture.git(), fixture.dir())
        .expect("lookup");

    assert_eq!(
        answer,
        HostedReviewForBranch::NoReview {
            provider: Provider::Github
        }
    );
}

#[test]
fn pending_checks_mark_pending_unless_one_failed() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer(
        "list.out",
        r#"[{"number":4,"title":"Run","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/4","statusCheckRollup":[{"__typename":"CheckRun","name":"a","status":"COMPLETED","conclusion":"SUCCESS"},{"__typename":"CheckRun","name":"b","status":"IN_PROGRESS","conclusion":""}]}]"#,
    );

    let (_, review) = review_of(
        fixture
            .service()
            .for_branch(&fixture.git(), fixture.dir())
            .expect("lookup"),
    );

    assert_eq!(review.checks, HostedReviewChecks::Pending);
}

#[test]
fn create_returns_the_pr_named_by_gh_and_sends_the_body_as_a_file() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer("list.out", "[]");
    fixture.answer("create.out", "https://github.com/acme/widgets/pull/8\n");
    let body = "Line one\n\n\"quoted\" and $HOME and `ticks`\n";
    let params = HostedReviewCreateParams {
        workspace: "feature".to_owned(),
        base: "main".to_owned(),
        title: "Add the thing".to_owned(),
        body: body.to_owned(),
        draft: true,
    };

    let created = fixture
        .service()
        .create(&fixture.git(), fixture.dir(), &params)
        .expect("create");

    assert_eq!(
        created,
        HostedReviewCreated::Created {
            review: HostedReview {
                number: 8,
                title: "Add the thing".to_owned(),
                state: HostedReviewState::Draft,
                url: "https://github.com/acme/widgets/pull/8".to_owned(),
                checks: HostedReviewChecks::None,
            }
        }
    );
    let create_call = fixture
        .calls()
        .into_iter()
        .find(|call| call.starts_with("create "))
        .expect("a create call");
    assert!(create_call.contains("--base=main"), "{create_call}");
    assert!(
        create_call.contains("--repo=github.com/acme/widgets"),
        "{create_call}"
    );
    assert!(
        create_call.contains("--title=Add the thing"),
        "{create_call}"
    );
    assert!(create_call.contains("--draft"), "{create_call}");
    assert!(create_call.contains("--body-file"), "{create_call}");
    assert!(
        !create_call.contains("quoted"),
        "the body never goes on the command line: {create_call}"
    );
    let received =
        fs::read_to_string(scenario_of(fixture.dir()).join("body.copy")).expect("the body file");
    assert_eq!(received, body);
}

#[test]
fn create_is_refused_with_the_existing_review_when_one_already_exists() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer("list.out", OPEN_FAILING);
    fixture.answer("create.fail", "");
    fixture.answer(
        "create.err",
        "a pull request for branch \"feature\" into branch \"main\" already exists:\nhttps://github.com/acme/widgets/pull/7\n",
    );
    let params = HostedReviewCreateParams {
        workspace: "feature".to_owned(),
        base: "main".to_owned(),
        title: "Again".to_owned(),
        body: String::new(),
        draft: false,
    };

    let answer = fixture
        .service()
        .create(&fixture.git(), fixture.dir(), &params)
        .expect("create");

    match answer {
        HostedReviewCreated::Refused { reason, review } => {
            assert_eq!(reason, HostedReviewBlockedReason::ExistingReview);
            assert_eq!(review.expect("the existing review").number, 7);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn eligibility_for_a_pushed_feature_branch_with_no_review_can_create() {
    let fixture = Fixture::new(GITHUB_REMOTE);
    fixture.answer("list.out", "[]");

    let eligibility = fixture
        .service()
        .creation_eligibility(&fixture.git(), fixture.dir())
        .expect("eligibility");

    assert!(eligibility.can_create, "{eligibility:?}");
    assert_eq!(eligibility.blocked_reason, None);
    assert_eq!(eligibility.lookup, HostedReviewLookup::NotFound);
    assert_eq!(eligibility.default_base.as_deref(), Some("origin/main"));
    assert_eq!(eligibility.head.as_deref(), Some("feature"));
}

fn blocked_by(fixture: &Fixture) -> Option<HostedReviewBlockedReason> {
    fixture
        .service()
        .creation_eligibility(&fixture.git(), fixture.dir())
        .expect("eligibility")
        .blocked_reason
}

