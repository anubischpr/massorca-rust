//! Fetch, pull, push and abort against real local remotes, and the typed failures of decision 0013.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_core_git::{FetchTarget, Git, GitError, RemoteError, failure_code};
use massorca_protocol::codes;
use massorca_protocol::methods::git::remote::{GitPulled, PullMode, PushOutcome};
use massorca_protocol::methods::git::status::GitOperation;

use crate::fixture::{Fixture, commit_file, rev, run_git, text};

const TIMEOUT: Duration = Duration::from_secs(60);

fn git() -> Git {
    Git::discover().expect("git is installed")
}

/// `repo` on `main` tracking `origin/main` in a bare remote, and a second clone `other` that pushes to it.
struct Remotes {
    fixture: Fixture,
    remote: PathBuf,
    other: PathBuf,
}

impl Remotes {
    fn new() -> Self {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        identity(&repo);
        let remote = fixture.sibling("remote.git");
        run_git(
            &repo,
            &["clone", "-q", "--bare", text(&repo), text(&remote)],
        );
        run_git(&repo, &["remote", "add", "origin", text(&remote)]);
        run_git(&repo, &["fetch", "-q", "origin"]);
        run_git(&repo, &["branch", "-q", "--set-upstream-to=origin/main"]);
        let other = fixture.sibling("other");
        run_git(
            fixture.sibling("").as_path(),
            &["clone", "-q", text(&remote), text(&other)],
        );
        identity(&other);
        Self {
            fixture,
            remote,
            other,
        }
    }

    fn repo(&self) -> PathBuf {
        self.fixture.repo()
    }

    /// Commits `file` in the other clone and pushes it.
    fn advance_remote(&self, file: &str, contents: &str) {
        commit_file(&self.other, file, contents, &format!("remote {file}"));
        run_git(&self.other, &["push", "-q", "origin", "main"]);
    }
}

/// Whether this git can speak HTTP. A git built with `NO_CURL` (the Git 2.25.5 build in CI) cannot, and the
/// HTTP tests then say so on stderr instead of failing on a transport that does not exist.
#[expect(
    clippy::print_stderr,
    reason = "a skipped test must name why it skipped"
)]
fn has_http_transport() -> bool {
    let exec_path = massorca_process::command("git")
        .arg("--exec-path")
        .output()
        .expect("git --exec-path");
    let dir = PathBuf::from(String::from_utf8_lossy(&exec_path.stdout).trim());
    let present = dir.join("git-remote-http").exists() || dir.join("git-remote-http.exe").exists();
    if !present {
        eprintln!("skipped: this git has no HTTP transport (built with NO_CURL)");
    }
    present
}

fn identity(repo: &Path) {
    run_git(repo, &["config", "user.name", "t"]);
    run_git(repo, &["config", "user.email", "t@example.invalid"]);
    run_git(repo, &["config", "commit.gpgsign", "false"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    // An empty helper list keeps the machine's credential store out of these tests.
    run_git(repo, &["config", "credential.helper", ""]);
}

fn refused(error: RemoteError) -> &'static str {
    match error {
        RemoteError::Refused { code, .. } => code,
        RemoteError::Git(error) => panic!("expected a refusal, got {error}"),
    }
}

fn git_failure(error: RemoteError) -> GitError {
    match error {
        RemoteError::Git(error) => error,
        RemoteError::Refused { code, message } => {
            panic!("expected a git failure, got {code}: {message}")
        }
    }
}

#[test]
fn fetch_reports_new_and_pruned_remote_refs() {
    let remotes = Remotes::new();
    remotes.advance_remote("a.txt", "a\n");
    run_git(&remotes.other, &["push", "-q", "origin", "main:topic"]);
    let fetched = git()
        .fetch(&remotes.repo(), FetchTarget::Default, TIMEOUT)
        .expect("fetch");
    let names: Vec<_> = fetched
        .updated
        .iter()
        .map(|change| change.name.as_str())
        .collect();
    assert_eq!(names, ["origin/main", "origin/topic"]);
    assert!(fetched.updated[1].old.is_none());

    run_git(
        &remotes.other,
        &["push", "-q", "origin", "--delete", "topic"],
    );
    let fetched = git()
        .fetch(&remotes.repo(), FetchTarget::Remote("origin"), TIMEOUT)
        .expect("fetch");
    assert_eq!(fetched.updated.len(), 1);
    assert_eq!(fetched.updated[0].name, "origin/topic");
    assert!(
        fetched.updated[0].new.is_none(),
        "the deleted branch is pruned"
    );

    let error = git()
        .fetch(&remotes.repo(), FetchTarget::Remote("nope"), TIMEOUT)
        .expect_err("no such remote");
    assert_eq!(refused(error), codes::GIT_REMOTE_NOT_FOUND);
}

#[test]
fn pull_fast_forwards_and_ff_only_refuses_to_merge_diverged_branches() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    assert_eq!(
        git().pull(&repo, PullMode::FfOnly, TIMEOUT).expect("pull"),
        GitPulled::UpToDate
    );
    remotes.advance_remote("a.txt", "a\n");
    let before = rev(&repo, "HEAD");
    match git().pull(&repo, PullMode::FfOnly, TIMEOUT).expect("pull") {
        GitPulled::FastForwarded { from, to } => {
            assert_eq!(from, before);
            assert_eq!(to, rev(&repo, "HEAD"));
        }
        other => panic!("{other:?}"),
    }

    remotes.advance_remote("b.txt", "b\n");
    commit_file(&repo, "local.txt", "l\n", "local");
    let head = rev(&repo, "HEAD");
    assert_eq!(
        git().pull(&repo, PullMode::FfOnly, TIMEOUT).expect("pull"),
        GitPulled::Diverged {
            ahead: 1,
            behind: 1
        }
    );
    assert_eq!(rev(&repo, "HEAD"), head, "ff_only changed the branch");
    assert!(matches!(
        git().pull(&repo, PullMode::Merge, TIMEOUT).expect("pull"),
        GitPulled::Merged { .. }
    ));
    assert_eq!(
        run_git(&repo, &["rev-list", "--count", "--merges", "HEAD"]).trim(),
        "1"
    );
}

#[test]
fn pull_rebase_replays_local_commits() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    remotes.advance_remote("a.txt", "a\n");
    commit_file(&repo, "local.txt", "l\n", "local");
    let pulled = git().pull(&repo, PullMode::Rebase, TIMEOUT).expect("pull");
    assert!(matches!(pulled, GitPulled::Rebased { .. }), "{pulled:?}");
    assert_eq!(
        run_git(&repo, &["rev-list", "--count", "--merges", "HEAD"]).trim(),
        "0"
    );
    assert_eq!(rev(&repo, "HEAD~1"), rev(&repo, "origin/main"));
}

#[test]
fn a_conflicting_pull_reports_the_files_and_abort_undoes_it() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    remotes.advance_remote("README.md", "theirs\n");
    commit_file(&repo, "README.md", "ours\n", "ours");
    let head = rev(&repo, "HEAD");
    match git().pull(&repo, PullMode::Merge, TIMEOUT).expect("pull") {
        GitPulled::Conflicts { paths } => assert_eq!(paths, ["README.md"]),
        other => panic!("{other:?}"),
    }
    let aborted = git().abort(&repo).expect("abort");
    assert_eq!(aborted.operation, GitOperation::Merge);
    assert_eq!(rev(&repo, "HEAD"), head);
    let error = git().abort(&repo).expect_err("nothing left");
    assert_eq!(refused(error), codes::GIT_NO_OPERATION);
}

#[test]
fn push_creates_the_upstream_then_fast_forwards_and_reports_rejections() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    run_git(&repo, &["checkout", "-q", "-b", "feature"]);
    commit_file(&repo, "f.txt", "f\n", "feature");

    let pushed = git().push(&repo, None, None, TIMEOUT).expect("push");
    assert_eq!(pushed.outcome, PushOutcome::Created);
    assert!(pushed.upstream_set);
    assert_eq!(pushed.remote_branch, "origin/feature");
    commit_file(&repo, "g.txt", "g\n", "more");
    assert_eq!(
        git()
            .push(&repo, None, None, TIMEOUT)
            .expect("push")
            .outcome,
        PushOutcome::FastForward
    );
    assert_eq!(
        git()
            .push(&repo, None, None, TIMEOUT)
            .expect("push")
            .outcome,
        PushOutcome::UpToDate
    );

    // Someone else moves the remote branch; ours no longer fast-forwards it.
    run_git(&remotes.other, &["fetch", "-q", "origin"]);
    run_git(
        &remotes.other,
        &["checkout", "-q", "-b", "feature", "origin/feature"],
    );
    commit_file(&remotes.other, "h.txt", "h\n", "theirs");
    run_git(&remotes.other, &["push", "-q", "origin", "feature"]);
    run_git(&repo, &["commit", "-q", "--amend", "-m", "rewritten"]);
    let rejected = git().push(&repo, None, None, TIMEOUT).expect("push");
    assert!(
        matches!(rejected.outcome, PushOutcome::Rejected { .. }),
        "{rejected:?}"
    );

    let stale = rev(&repo, "origin/feature");
    let lease = git()
        .push(&repo, None, Some(&stale), TIMEOUT)
        .expect("push");
    assert_eq!(
        lease.outcome,
        PushOutcome::Rejected {
            reason: "stale info".to_owned()
        }
    );
    let current = run_git(&remotes.remote, &["rev-parse", "refs/heads/feature"])
        .trim()
        .to_owned();
    let forced = git()
        .push(&repo, None, Some(&current), TIMEOUT)
        .expect("push");
    assert_eq!(forced.outcome, PushOutcome::Forced);
}

#[test]
fn a_detached_head_cannot_push_or_pull_and_a_branch_without_upstream_cannot_pull() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    run_git(&repo, &["checkout", "-q", "-b", "lonely"]);
    let error = git()
        .pull(&repo, PullMode::FfOnly, TIMEOUT)
        .expect_err("no upstream");
    assert_eq!(refused(error), codes::GIT_NO_UPSTREAM);
    run_git(&repo, &["checkout", "-q", "--detach"]);
    let error = git()
        .push(&repo, None, None, TIMEOUT)
        .expect_err("detached");
    assert_eq!(refused(error), codes::GIT_DETACHED_HEAD);
}

#[test]
fn a_missing_remote_repository_is_reported_as_not_found() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    let gone = remotes.fixture.sibling("gone.git");
    run_git(&repo, &["remote", "set-url", "origin", text(&gone)]);
    let error = git_failure(
        git()
            .fetch(&repo, FetchTarget::Default, TIMEOUT)
            .expect_err("missing"),
    );
    assert_eq!(
        failure_code(&error),
        Some(codes::GIT_REMOTE_NOT_FOUND),
        "{error}"
    );
}

#[test]
fn a_remote_that_wants_credentials_fails_at_once_without_leaking_them() {
    if !has_http_transport() {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let remotes = Remotes::new();
    let repo = remotes.repo();
    let without = format!("http://127.0.0.1:{port}/r.git");
    run_git(&repo, &["remote", "set-url", "origin", &without]);
    let started = std::time::Instant::now();
    let error = git_failure(
        git()
            .fetch(&repo, FetchTarget::Default, TIMEOUT)
            .expect_err("needs auth"),
    );
    assert_eq!(
        failure_code(&error),
        Some(codes::GIT_AUTH_REQUIRED),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the fetch waited for an answer"
    );

    let with = format!("http://user:s3cret-token@127.0.0.1:{port}/r.git");
    run_git(&repo, &["remote", "set-url", "origin", &with]);
    let error = git_failure(
        git()
            .fetch(&repo, FetchTarget::Default, TIMEOUT)
            .expect_err("bad credentials"),
    );
    assert_eq!(
        failure_code(&error),
        Some(codes::GIT_AUTH_REQUIRED),
        "{error}"
    );
    assert!(!error.to_string().contains("s3cret-token"), "{error}");
}

#[test]
fn a_closed_port_is_unreachable() {
    if !has_http_transport() {
        return;
    }
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let remotes = Remotes::new();
    let repo = remotes.repo();
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            &format!("http://127.0.0.1:{port}/r.git"),
        ],
    );
    let error = git_failure(
        git()
            .fetch(&repo, FetchTarget::Default, TIMEOUT)
            .expect_err("closed"),
    );
    assert_eq!(
        failure_code(&error),
        Some(codes::GIT_REMOTE_UNREACHABLE),
        "{error}"
    );
}

/// Whether the ref `reference` exists in `repo`.
fn has_ref(repo: &Path, reference: &str) -> bool {
    massorca_process::command("git")
        .args(["show-ref", "--verify", "--quiet", reference])
        .current_dir(repo)
        .status()
        .expect("spawn git")
        .success()
}

#[test]
fn fetch_tracking_base_fetches_only_the_named_branch_and_prunes_nothing() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    remotes.advance_remote("a.txt", "a\n");
    run_git(&remotes.other, &["push", "-q", "origin", "main:topic"]);
    // Tracks a branch the remote does not have: a prune would delete this ref.
    let head = rev(&repo, "HEAD");
    run_git(&repo, &["update-ref", "refs/remotes/origin/gone", &head]);

    let fetched = git()
        .fetch_tracking_base(&repo, "refs/remotes/origin/main", TIMEOUT)
        .expect("fetch the base")
        .expect("a remote-tracking base is fetched");

    let names: Vec<_> = fetched
        .updated
        .iter()
        .map(|change| change.name.as_str())
        .collect();
    assert_eq!(names, ["origin/main"]);
    assert_eq!(
        rev(&repo, "refs/remotes/origin/main"),
        rev(&remotes.remote, "refs/heads/main")
    );
    assert!(
        !has_ref(&repo, "refs/remotes/origin/topic"),
        "topic was fetched"
    );
    assert!(has_ref(&repo, "refs/remotes/origin/gone"), "a prune ran");
}

#[test]
fn fetch_tracking_base_ignores_every_base_that_is_not_a_configured_remote_branch() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    // Every fetch would fail on this path, so a base that runs no fetch is `None`, never an error.
    let gone = remotes.fixture.sibling("gone.git");
    run_git(&repo, &["remote", "set-url", "origin", text(&gone)]);
    let head = rev(&repo, "HEAD");
    for base in [
        "refs/heads/main",
        head.as_str(),
        "refs/remotes/nope/main",
        "refs/remotes/origin/HEAD",
        "origin/main",
        "HEAD",
    ] {
        assert!(
            git()
                .fetch_tracking_base(&repo, base, TIMEOUT)
                .expect("a base that is not fetched is not an error")
                .is_none(),
            "{base} was fetched"
        );
    }
}

#[test]
fn fetch_tracking_base_matches_a_remote_whose_name_has_a_slash() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    run_git(&repo, &["remote", "add", "a/b", text(&remotes.remote)]);
    remotes.advance_remote("a.txt", "a\n");

    let fetched = git()
        .fetch_tracking_base(&repo, "refs/remotes/a/b/main", TIMEOUT)
        .expect("fetch the base")
        .expect("a configured remote's branch is fetched");
    assert_eq!(fetched.updated.len(), 1);
    assert_eq!(fetched.updated[0].name, "a/b/main");
    assert_eq!(
        rev(&repo, "refs/remotes/a/b/main"),
        rev(&remotes.remote, "refs/heads/main")
    );
}

#[test]
fn a_failed_base_fetch_is_an_error_and_keeps_the_local_copy() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    remotes.advance_remote("a.txt", "a\n");
    let local = rev(&repo, "refs/remotes/origin/main");
    let gone = remotes.fixture.sibling("gone.git");
    run_git(&repo, &["remote", "set-url", "origin", text(&gone)]);

    let error = git_failure(
        git()
            .fetch_tracking_base(&repo, "refs/remotes/origin/main", TIMEOUT)
            .expect_err("the remote is gone"),
    );
    assert_eq!(
        failure_code(&error),
        Some(codes::GIT_REMOTE_NOT_FOUND),
        "{error}"
    );
    assert_eq!(rev(&repo, "refs/remotes/origin/main"), local);
}

#[test]
fn fetch_pull_push_and_tracking_base_match_https_host_and_reuse_account_helper() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    let https_origin = "https://github.com/acme/app.git";
    let bare_slash = remotes.remote.to_string_lossy().replace('\\', "/");
    let bare_file_url = if bare_slash.starts_with('/') {
        format!("file://{bare_slash}")
    } else {
        format!("file:///{bare_slash}")
    };
    run_git(&repo, &["remote", "set-url", "origin", https_origin]);
    run_git(
        &repo,
        &[
            "config",
            &format!("url.{bare_file_url}.insteadOf"),
            https_origin,
        ],
    );

    let g = git();
    assert!(
        g.fetch_matches_host(&repo, FetchTarget::Default, "github.com")
            .expect("fetch match")
    );
    assert!(
        !g.fetch_matches_host(&repo, FetchTarget::Default, "gitlab.com")
            .expect("fetch mismatch")
    );
    assert!(
        g.pull_matches_host(&repo, "github.com")
            .expect("pull match")
    );
    assert!(
        g.push_matches_host(&repo, None, "github.com")
            .expect("push match")
    );
    assert!(
        g.tracking_base_matches_host(&repo, "refs/remotes/origin/main", "github.com")
            .expect("base match")
    );

    // Push URL override takes precedence over fetch URL for push host matching.
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "https://gitlab.com/acme/app.git",
        ],
    );
    assert!(
        !g.push_matches_host(&repo, None, "github.com")
            .expect("pushurl overrides fetch url")
    );
    assert!(
        g.push_matches_host(&repo, None, "gitlab.com")
            .expect("pushurl matches gitlab")
    );
    run_git(&repo, &["config", "--unset", "remote.origin.pushurl"]);

    let account = Some(("github.com", "placeholder-token-0000"));
    remotes.advance_remote("from-remote.txt", "remote\n");
    let fetched = g
        .fetch_as(&repo, FetchTarget::Default, TIMEOUT, account)
        .expect("fetch_as succeeds");
    assert!(!fetched.updated.is_empty());

    remotes.advance_remote("for-pull.txt", "pull\n");
    let pulled = g
        .pull_as(&repo, PullMode::FfOnly, TIMEOUT, account)
        .expect("pull_as succeeds");
    assert!(
        matches!(pulled, GitPulled::FastForwarded { .. }),
        "{pulled:?}"
    );

    commit_file(&repo, "local.txt", "local\n", "local commit");
    let pushed = g
        .push_as(&repo, None, None, TIMEOUT, account)
        .expect("push_as succeeds");
    assert_eq!(pushed.outcome, PushOutcome::FastForward);

    run_git(&remotes.other, &["pull", "-q", "origin", "main"]);
    remotes.advance_remote("for-base.txt", "base\n");
    let base_fetched = g
        .fetch_tracking_base_as(&repo, "refs/remotes/origin/main", TIMEOUT, account)
        .expect("fetch_tracking_base_as succeeds")
        .expect("tracking base fetched");
    assert_eq!(base_fetched.updated.len(), 1);

    let config = std::fs::read_to_string(repo.join(".git").join("config")).expect("config");
    assert!(!config.contains("placeholder-token-0000"), "{config}");
}

#[test]
fn fetch_as_passes_ephemeral_helper_and_scrubs_errors_only_when_host_matches() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/app.git",
        ],
    );
    let log = remotes.fixture.sibling("git-wrapper.log");
    let wrapper = write_recording_git_wrapper(&remotes.fixture.sibling("wrapper"), &log);
    let wrapped = Git::with_binary(&wrapper);
    let fake_token = "gho_FAKE_REMOTE_TOKEN_0000000000";

    // Matching host: helper args and token env are passed, and any token in stderr is scrubbed.
    let err = wrapped
        .fetch_as(
            &repo,
            FetchTarget::Default,
            TIMEOUT,
            Some(("github.com", fake_token)),
        )
        .expect_err("wrapper fails fetch");
    let text = err.to_string();
    assert!(!text.contains(fake_token), "{text}");
    assert!(text.contains("***"), "{text}");
    let recorded = std::fs::read_to_string(&log).expect("wrapper log");
    assert!(recorded.contains("HAS_CRED_HELPER=1"), "{recorded}");
    assert!(recorded.contains("HAS_TOKEN=1"), "{recorded}");

    // Non-matching host: credential helper and token are NOT passed at all.
    std::fs::remove_file(&log).expect("clear log");
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://gitlab.com/acme/app.git",
        ],
    );
    let _ = wrapped.fetch_as(
        &repo,
        FetchTarget::Default,
        TIMEOUT,
        Some(("github.com", fake_token)),
    );
    let recorded = std::fs::read_to_string(&log).expect("wrapper log");
    assert!(
        recorded.contains("HAS_CRED_HELPER=0"),
        "non-matching host must not strip credential helpers: {recorded}"
    );
    assert!(recorded.contains("HAS_TOKEN=0"), "{recorded}");
}

#[test]
fn fetch_all_as_keeps_configured_helpers_for_remotes_on_other_hosts() {
    let remotes = Remotes::new();
    let repo = remotes.repo();
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/app.git",
        ],
    );
    run_git(
        &repo,
        &["remote", "add", "mirror", "https://gitlab.com/acme/app.git"],
    );
    let log = remotes.fixture.sibling("git-wrapper.log");
    let wrapper = write_recording_git_wrapper(&remotes.fixture.sibling("wrapper"), &log);
    let wrapped = Git::with_binary(&wrapper);
    let fake_token = "gho_FAKE_REMOTE_TOKEN_0000000000";

    // With a stored account, only the remote on the account host runs with the configured helpers
    // cleared and the token; the other remote is fetched exactly as without an account.
    let err = wrapped
        .fetch_as(
            &repo,
            FetchTarget::All,
            TIMEOUT,
            Some(("github.com", fake_token)),
        )
        .expect_err("wrapper fails every fetch");
    let text = err.to_string();
    assert!(!text.contains(fake_token), "{text}");
    assert!(text.contains("could not fetch mirror"), "{text}");
    assert!(text.contains("could not fetch origin"), "{text}");
    let recorded = std::fs::read_to_string(&log).expect("wrapper log");
    let mut lines: Vec<&str> = recorded.lines().map(str::trim).collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "REMOTE=mirror HAS_CRED_HELPER=0 HAS_TOKEN=0",
            "REMOTE=origin HAS_CRED_HELPER=1 HAS_TOKEN=1",
        ],
        "{recorded}"
    );

    // With no stored account, `--all` stays a single plain fetch.
    std::fs::remove_file(&log).expect("clear log");
    let _ = wrapped.fetch_as(&repo, FetchTarget::All, TIMEOUT, None);
    let recorded = std::fs::read_to_string(&log).expect("wrapper log");
    assert_eq!(
        recorded.lines().map(str::trim).collect::<Vec<_>>(),
        ["REMOTE= HAS_CRED_HELPER=0 HAS_TOKEN=0"],
        "{recorded}"
    );
}

/// A wrapper around real `git` that delegates read queries and intercepts `fetch`, recording one line
/// per fetch with the remote named after `--` (empty for `--all`) and whether the ephemeral credential
/// helper and token env var were passed, and echoing the token to stderr to verify scrubbing.
fn write_recording_git_wrapper(dir: &Path, log: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("wrapper dir");
    if cfg!(windows) {
        let path = dir.join("git-wrapper.cmd");
        let log_str = log.to_str().expect("utf-8 log");
        let script = format!(
            "@echo off\r\n\
            set \"HAS_CRED_HELPER=0\"\r\n\
            set \"IS_FETCH=0\"\r\n\
            set \"REMOTE=\"\r\n\
            :scan\r\n\
            if \"%~1\"==\"\" goto dispatch\r\n\
            if \"%~1\"==\"credential.helper=\" (\r\n\
              set \"HAS_CRED_HELPER=1\"\r\n\
              shift\r\n\
              shift\r\n\
              shift\r\n\
              goto scan\r\n\
            )\r\n\
            if \"%~1\"==\"fetch\" set \"IS_FETCH=1\"\r\n\
            if \"%IS_FETCH%\"==\"1\" if \"%~1\"==\"--\" (\r\n\
              set \"REMOTE=%~2\"\r\n\
              goto dispatch\r\n\
            )\r\n\
            shift\r\n\
            goto scan\r\n\
            :dispatch\r\n\
            if \"%IS_FETCH%\"==\"0\" (\r\n\
              git.exe %*\r\n\
              exit /b %ERRORLEVEL%\r\n\
            )\r\n\
            set \"HAS_TOKEN=0\"\r\n\
            if defined MASSORCA_GIT_ACCOUNT_TOKEN set \"HAS_TOKEN=1\"\r\n\
            >>\"{log_str}\" echo REMOTE=%REMOTE% HAS_CRED_HELPER=%HAS_CRED_HELPER% HAS_TOKEN=%HAS_TOKEN%\r\n\
            echo simulated fetch failure %MASSORCA_GIT_ACCOUNT_TOKEN% 1>&2\r\n\
            exit /b 1\r\n"
        );
        std::fs::write(&path, script).expect("write wrapper");
        path
    } else {
        let path = dir.join("git-wrapper");
        let log_str = log.to_str().expect("utf-8 log");
        let script = format!(
            "#!/bin/sh\n\
            is_fetch=0\n\
            has_cred=0\n\
            remote=\n\
            dashes=0\n\
            for arg in \"$@\"; do\n\
              if [ \"$dashes\" -eq 1 ]; then remote=$arg; dashes=2; fi\n\
              if [ \"$arg\" = \"fetch\" ]; then is_fetch=1; fi\n\
              if [ \"$arg\" = \"credential.helper=\" ]; then has_cred=1; fi\n\
              if [ \"$is_fetch\" -eq 1 ] && [ \"$dashes\" -eq 0 ] && [ \"$arg\" = \"--\" ]; then dashes=1; fi\n\
            done\n\
            if [ \"$is_fetch\" -eq 0 ]; then exec git \"$@\"; fi\n\
            has_token=0\n\
            if [ -n \"${{MASSORCA_GIT_ACCOUNT_TOKEN:-}}\" ]; then has_token=1; fi\n\
            printf 'REMOTE=%s HAS_CRED_HELPER=%s HAS_TOKEN=%s\\n' \"$remote\" \"$has_cred\" \"$has_token\" >> \"{log_str}\"\n\
            printf 'simulated fetch failure %s\\n' \"${{MASSORCA_GIT_ACCOUNT_TOKEN:-}}\" >&2\n\
            exit 1\n"
        );
        massorca_process::test_executable::write_executable(&path, &script);
        path
    }
}
