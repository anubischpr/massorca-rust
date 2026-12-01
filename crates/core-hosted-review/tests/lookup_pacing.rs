//! Rate-limit pacing of branch lookups and the request budget (decision 0189) against a fake `gh`
//! (`tests/support/fake_cli.rs`) copied beside its scenario folder, and a throwaway git repository. The real `gh`, the
//! network and the owner's login are never reached.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use massorca_core_git::Git;
use massorca_core_hosted_review::{HostedReviews, ReviewError};
use massorca_process::test_executable::copy_executable;
use massorca_protocol::methods::hosted_review::{
    HostedReviewBucketName, HostedReviewBudgetState, HostedReviewForBranch, HostedReviewLookup,
    HostedReviewStale, HostedReviewStaleReason,
};

const OPEN: &str = r#"[{"number":7,"title":"Add it","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/7","statusCheckRollup":[]}]"#;
const RATE_REFUSAL: &str =
    "HTTP 403: API rate limit exceeded for user ID 1. (https://api.github.com/graphql)\n";

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock after 1970")
        .as_secs()
}

/// A `gh api rate_limit` answer whose GraphQL budget, the one `gh pr list --json` spends, is spent until `reset` while
/// core still has requests left.
fn graphql_spent(reset: u64) -> String {
    format!(
        r#"{{"resources":{{"core":{{"limit":5000,"used":1,"remaining":4999,"reset":{reset}}},"graphql":{{"limit":5000,"used":5000,"remaining":0,"reset":{reset}}}}}}}"#
    )
}

/// A `gh api rate_limit` answer whose core budget has `remaining` requests left until `reset`.
fn budget(remaining: u64, reset: u64) -> String {
    format!(
        r#"{{"resources":{{"core":{{"limit":5000,"used":0,"remaining":{remaining},"reset":{reset}}},"search":{{"limit":30,"used":0,"remaining":30,"reset":{reset}}},"graphql":{{"limit":5000,"used":0,"remaining":5000,"reset":{reset}}}}}}}"#
    )
}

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

/// A repository on `feature` with an upstream, and a copy of the fake `gh` that answers from `fake-gh-scenario` beside
/// it wherever it runs (the budget read runs in the neutral temporary folder).
struct Fixture {
    repo: tempfile::TempDir,
    host: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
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
        git_in(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git_in(dir, &["checkout", "-q", "-b", "feature"]);
        git_in(dir, &["update-ref", "refs/remotes/origin/feature", "HEAD"]);
        git_in(dir, &["branch", "-q", "--set-upstream-to=origin/feature"]);
        let host = tempfile::tempdir().expect("a fake host folder");
        fs::create_dir_all(host.path().join("fake-gh-scenario")).expect("a scenario folder");
        let built = Path::new(env!("CARGO_BIN_EXE_fake-gh"));
        let name = built.file_name().expect("the fake's file name");
        // Not fs::copy: a child another test thread forks could hold the copy open and running it would fail.
        copy_executable(built, host.path().join(name)).expect("copy the fake");
        Self { repo, host }
    }

    fn gh(&self) -> PathBuf {
        let built = Path::new(env!("CARGO_BIN_EXE_fake-gh"));
        self.host
            .path()
            .join(built.file_name().expect("the fake's file name"))
    }

    fn scenario(&self) -> PathBuf {
        self.host.path().join("fake-gh-scenario")
    }

    /// Lookups are never reused, so every one reaches the pacing.
    fn service(&self) -> HostedReviews {
        HostedReviews::with_ttl(self.gh(), Duration::ZERO)
    }

    fn answer(&self, file: &str, contents: &str) {
        fs::write(self.scenario().join(file), contents).expect("write an answer");
    }

    fn calls(&self, kind: &str) -> usize {
        fs::read_to_string(self.scenario().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .filter(|call| call.starts_with(&format!("{kind} ")))
            .count()
    }

    fn for_branch(&self, service: &HostedReviews) -> Result<HostedReviewForBranch, ReviewError> {
        service.for_branch(
            &Git::discover().expect("git on the test host"),
            self.repo.path(),
        )
    }
}

fn stale_of(answer: &HostedReviewForBranch) -> Option<&HostedReviewStale> {
    match answer {
        HostedReviewForBranch::Review { stale, .. }
        | HostedReviewForBranch::NoReview { stale, .. } => stale.as_ref(),
        HostedReviewForBranch::Unsupported { .. } => None,
    }
}

#[test]
fn a_rate_limit_refusal_keeps_the_last_known_review_and_pauses_until_the_core_reset() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.answer("list.out", OPEN);
    let fresh = fixture.for_branch(&service).expect("a fresh lookup");
    assert!(
        matches!(fresh, HostedReviewForBranch::Review { stale: None, .. }),
        "{fresh:?}"
    );

    let reset = unix_now() + 600;
    fixture.answer("list.fail", "");
    fixture.answer("list.err", RATE_REFUSAL);
    fixture.answer("rate.out", &budget(0, reset));
    let limited = fixture.for_branch(&service).expect("the last known review");
    let HostedReviewForBranch::Review { review, stale, .. } = &limited else {
        panic!("expected the last known review, got {limited:?}");
    };
    assert_eq!(review.number, 7);
    let stale = stale.as_ref().expect("a stale mark");
    assert_eq!(stale.reason, HostedReviewStaleReason::RateLimited);
    assert_eq!(stale.retry_at, Some(reset));
    assert!(stale.answered_at <= unix_now());
    assert_eq!(
        fixture.calls("rate"),
        1,
        "one budget read refines the pause"
    );

    let paused = fixture
        .for_branch(&service)
        .expect("the last known review again");
    assert_eq!(
        stale_of(&paused).map(|stale| stale.retry_at),
        Some(Some(reset))
    );
    assert_eq!(fixture.calls("list"), 2, "no lookup runs while paused");

    let budget = service.rate_limit(false);
    assert_eq!(budget.paused_until, Some(reset));
    assert_eq!(budget.state, HostedReviewBudgetState::Available);
    assert_eq!(fixture.calls("rate"), 1, "the kept budget is reused");
}

#[test]
fn a_rate_limit_with_no_earlier_answer_is_refused_and_pauses_for_the_fallback_without_a_budget() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.answer("list.fail", "");
    fixture.answer("list.err", RATE_REFUSAL);
    fixture.answer("rate.fail", "");
    fixture.answer("rate.err", "HTTP 502: Bad Gateway\n");

    let before = unix_now();
    let error = fixture.for_branch(&service).expect_err("no answer to keep");
    assert!(matches!(error, ReviewError::RateLimited), "{error:?}");

    let budget = service.rate_limit(false);
    assert_eq!(budget.state, HostedReviewBudgetState::Unavailable);
    assert!(budget.buckets.is_empty());
    let until = budget.paused_until.expect("a pause");
    assert!(
        (before + 55..=unix_now() + 65).contains(&until),
        "the fallback pause is about a minute: {until} from {before}"
    );
    let again = fixture.for_branch(&service).expect_err("still paused");
    assert!(matches!(again, ReviewError::RateLimited), "{again:?}");
    assert_eq!(fixture.calls("list"), 1, "no lookup runs while paused");
}

#[test]
fn an_unavailable_provider_keeps_the_last_known_answer_without_pausing() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.answer("list.out", "[]");
    let fresh = fixture.for_branch(&service).expect("a fresh lookup");
    assert!(
        matches!(fresh, HostedReviewForBranch::NoReview { stale: None, .. }),
        "{fresh:?}"
    );

    fixture.answer("list.fail", "");
    fixture.answer("list.err", "dial tcp: connection refused\n");
    let failed = fixture.for_branch(&service).expect("the last known answer");
    let stale = stale_of(&failed).expect("a stale mark");
    assert_eq!(stale.reason, HostedReviewStaleReason::Unavailable);
    assert_eq!(stale.retry_at, None);
    fixture
        .for_branch(&service)
        .expect("the last known answer again");
    assert_eq!(
        fixture.calls("list"),
        3,
        "an unavailable provider is asked again"
    );
    assert_eq!(
        fixture.calls("rate"),
        0,
        "only a rate limit reads the budget"
    );

    let eligibility = service
        .creation_eligibility(&Git::discover().expect("git"), fixture.repo.path())
        .expect("eligibility");
    assert_eq!(eligibility.lookup, HostedReviewLookup::Unavailable);
    assert!(
        !eligibility.can_create,
        "a last known 'no review' cannot rule one out"
    );
}

#[test]
fn the_budget_is_kept_for_its_lifetime_a_failed_read_too_and_force_reads_it_again() {
    let fixture = Fixture::new();
    fixture.answer("rate.out", &budget(4999, unix_now() + 600));
    let service = fixture.service();
    let first = service.rate_limit(false);
    assert_eq!(first.state, HostedReviewBudgetState::Available);
    let names: Vec<_> = first.buckets.iter().map(|bucket| bucket.name).collect();
    assert_eq!(
        names,
        [
            HostedReviewBucketName::Core,
            HostedReviewBucketName::Search,
            HostedReviewBucketName::Graphql
        ]
    );
    assert_eq!(first.buckets[0].remaining, 4999);
    assert_eq!(first.paused_until, None);
    assert_eq!(service.rate_limit(false), first);
    assert_eq!(fixture.calls("rate"), 1);
    service.rate_limit(true);
    assert_eq!(fixture.calls("rate"), 2, "force reads the budget again");

    fixture.answer("rate.fail", "");
    let failing = fixture.service();
    assert_eq!(
        failing.rate_limit(false).state,
        HostedReviewBudgetState::Unavailable
    );
    failing.rate_limit(false);
    assert_eq!(fixture.calls("rate"), 3, "a failed read is kept too");
}

#[test]
fn a_budget_whose_reset_has_passed_is_read_again() {
    let fixture = Fixture::new();
    fixture.answer("rate.out", &budget(0, 1));
    let service = fixture.service();
    service.rate_limit(false);
    service.rate_limit(false);
    assert_eq!(fixture.calls("rate"), 2);
}

#[test]
fn a_missing_gh_reports_an_unavailable_budget_without_a_token_or_its_output() {
    let missing = tempfile::tempdir()
        .expect("a folder")
        .path()
        .join("no-such-gh");
    let budget = HostedReviews::new(missing).rate_limit(false);
    assert_eq!(budget.state, HostedReviewBudgetState::Unavailable);
    assert!(budget.diagnostic.contains("not installed"), "{budget:?}");
}

#[test]
fn a_spent_graphql_budget_pauses_until_its_reset_even_with_core_left() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let reset = unix_now() + 900;
    fixture.answer("list.fail", "");
    fixture.answer("list.err", RATE_REFUSAL);
    fixture.answer("rate.out", &graphql_spent(reset));

    fixture.for_branch(&service).expect_err("no answer to keep");
    fixture.for_branch(&service).expect_err("still paused");

    assert_eq!(service.rate_limit(false).paused_until, Some(reset));
    assert_eq!(fixture.calls("list"), 1, "no lookup runs while paused");
    assert_eq!(fixture.calls("rate"), 1, "a running pause reads no budget");
}

#[test]
fn a_refresh_asks_the_provider_again_where_a_lookup_reuses_the_kept_answer() {
    let fixture = Fixture::new();
    let service = HostedReviews::new(fixture.gh());
    fixture.answer("list.out", OPEN);
    fixture.for_branch(&service).expect("a lookup");
    fixture.for_branch(&service).expect("the kept answer");
    assert_eq!(fixture.calls("list"), 1, "the kept answer is reused");

    let refreshed = service
        .refresh(&Git::discover().expect("git"), fixture.repo.path())
        .expect("a refresh");
    assert!(
        matches!(refreshed, HostedReviewForBranch::Review { stale: None, .. }),
        "{refreshed:?}"
    );
    assert_eq!(fixture.calls("list"), 2, "a refresh asks again");
}

#[test]
fn a_refresh_during_a_pause_keeps_another_branchs_fresh_kept_answer() {
    let paused = Fixture::new();
    let other = Fixture::new();
    // One service and one fake for both repositories: the pause is per host.
    let service = HostedReviews::new(paused.gh());
    paused.answer("list.out", OPEN);
    let git = Git::discover().expect("git");
    service
        .for_branch(&git, other.repo.path())
        .expect("a fresh answer for the other repository");

    paused.answer("list.fail", "");
    paused.answer("list.err", RATE_REFUSAL);
    paused.answer("rate.out", &budget(0, unix_now() + 600));
    service
        .refresh(&git, paused.repo.path())
        .expect_err("refused with nothing to keep");
    let lists = paused.calls("list");

    let kept = service
        .refresh(&git, other.repo.path())
        .expect("the kept answer");
    assert!(
        matches!(kept, HostedReviewForBranch::Review { stale: None, .. }),
        "{kept:?}"
    );
    assert_eq!(paused.calls("list"), lists, "no lookup runs while paused");
}
