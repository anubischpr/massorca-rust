//! `Git::clone_repository` (decision 0201) against throwaway local bare repositories; nothing reaches a network.

use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_core_git::{CLONE_TIMEOUT, Git, GitError, RemoteError, failure_code};
use massorca_protocol::codes;

use crate::fixture::{Fixture, run_git, text};

fn git() -> Git {
    Git::discover().expect("git is installed")
}

/// A bare repository whose default branch is `trunk`, holding the fixture's one commit.
struct Origin {
    fixture: Fixture,
    bare: PathBuf,
}

impl Origin {
    fn new() -> Self {
        let fixture = Fixture::new();
        let bare = fixture.sibling("origin.git");
        std::fs::create_dir_all(&bare).expect("create bare dir");
        run_git(&bare, &["init", "-q", "--bare"]);
        run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
        run_git(
            &fixture.repo(),
            &["push", "-q", text(&bare), "main:refs/heads/trunk"],
        );
        Self { fixture, bare }
    }

    fn dest(&self, name: &str) -> PathBuf {
        self.fixture.sibling(name)
    }
}

/// `path` as a `file://` URL.
fn file_url(path: &Path) -> String {
    let slashed = text(path).replace('\\', "/");
    if slashed.starts_with('/') {
        format!("file://{slashed}")
    } else {
        format!("file:///{slashed}")
    }
}

fn refused_code(error: &RemoteError) -> &'static str {
    match error {
        RemoteError::Refused { code, .. } => code,
        RemoteError::Git(error) => panic!("expected a refusal, got {error:?}"),
    }
}

#[test]
fn a_local_bare_repository_is_cloned_on_its_default_branch() {
    let origin = Origin::new();
    let dest = origin.dest("by-path");

    git()
        .clone_repository(text(&origin.bare), &dest, CLONE_TIMEOUT)
        .expect("clone by path");

    assert!(dest.join("README.md").is_file());
    assert_eq!(
        run_git(&dest, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "trunk"
    );
}

#[test]
fn a_file_url_is_cloned_into_an_empty_existing_folder() {
    let origin = Origin::new();
    let dest = origin.dest("by-url");
    std::fs::create_dir_all(&dest).expect("create empty dest");

    git()
        .clone_repository(&file_url(&origin.bare), &dest, CLONE_TIMEOUT)
        .expect("clone by file URL");

    assert!(dest.join("README.md").is_file());
    assert_eq!(
        run_git(&dest, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "trunk"
    );
}

#[test]
fn unsafe_urls_are_refused_before_any_process_runs() {
    let origin = Origin::new();
    let dest = origin.dest("never");
    for url in [
        "ext::sh -c touch% /tmp/pwned",
        "-uploadpack=touch /tmp/pwned",
        "--upload-pack=touch /tmp/pwned",
        "fd::17",
        "ftp://git.example.invalid/app.git",
        "https://git.example.invalid/app.git\n--upload-pack=x",
        "",
        "   ",
    ] {
        let error = git()
            .clone_repository(url, &dest, CLONE_TIMEOUT)
            .expect_err(url);
        assert_eq!(
            refused_code(&error),
            codes::REQUEST_INVALID_PARAMS,
            "{url:?}"
        );
        assert!(!dest.exists(), "nothing is created for {url:?}");
    }
}

#[test]
fn a_destination_that_is_not_an_empty_folder_is_refused() {
    let origin = Origin::new();
    let full = origin.dest("full");
    std::fs::create_dir_all(&full).expect("create dest");
    std::fs::write(full.join("keep.txt"), "keep me").expect("write file");
    let file = origin.dest("a-file");
    std::fs::write(&file, "not a folder").expect("write file");

    for dest in [&full, &file] {
        let error = git()
            .clone_repository(text(&origin.bare), dest, CLONE_TIMEOUT)
            .expect_err("refused");
        assert_eq!(refused_code(&error), codes::PROJECT_CLONE_TARGET_EXISTS);
    }
    assert_eq!(
        std::fs::read_to_string(full.join("keep.txt")).expect("kept"),
        "keep me"
    );
    assert!(!full.join(".git").exists());
}

#[test]
fn an_untrusted_caller_cannot_clone() {
    let origin = Origin::new();
    let hooks = origin.dest("empty-hooks");
    std::fs::create_dir_all(&hooks).expect("create hooks dir");
    let dest = origin.dest("untrusted");

    let error = git()
        .for_untrusted_caller(&hooks)
        .clone_repository(text(&origin.bare), &dest, CLONE_TIMEOUT)
        .expect_err("refused");

    assert!(
        matches!(error, RemoteError::Git(GitError::UnsafeForCaller { .. })),
        "{error:?}"
    );
    assert!(!dest.exists());
}

#[test]
fn a_missing_repository_is_remote_not_found_and_leaves_nothing() {
    let origin = Origin::new();
    let dest = origin.dest("missing");

    let error = git()
        .clone_repository(text(&origin.dest("no-such.git")), &dest, CLONE_TIMEOUT)
        .expect_err("no such repository");

    let RemoteError::Git(error) = error else {
        panic!("expected a git failure, got {error:?}");
    };
    assert_eq!(failure_code(&error), Some(codes::GIT_REMOTE_NOT_FOUND));
    assert!(!dest.exists());
}

#[test]
fn a_failed_clone_into_an_existing_empty_folder_keeps_the_folder_empty() {
    let origin = Origin::new();
    let dest = origin.dest("kept-after-failure");
    std::fs::create_dir_all(&dest).expect("create empty dest");

    git()
        .clone_repository(text(&origin.dest("no-such.git")), &dest, CLONE_TIMEOUT)
        .expect_err("no such repository");

    assert!(dest.is_dir());
    assert_eq!(std::fs::read_dir(&dest).expect("read").count(), 0);
}

#[test]
fn a_timed_out_clone_removes_only_a_folder_it_created() {
    let origin = Origin::new();
    let created = origin.dest("timed-out");
    let kept = origin.dest("kept-empty");
    std::fs::create_dir_all(&kept).expect("create empty dest");
    let short = Duration::from_millis(1);

    for dest in [&created, &kept] {
        let error = git()
            .clone_repository(text(&origin.bare), dest, short)
            .expect_err("a one-millisecond clone times out");
        let RemoteError::Refused { code, message } = error else {
            panic!("a stopped clone is a refusal, got {error:?}");
        };
        assert_eq!(code, codes::GIT_REMOTE_UNREACHABLE);
        assert!(message.contains("ten-minute limit"), "{message}");
    }
    assert!(!created.exists(), "the folder the clone created is removed");
    assert!(kept.is_dir(), "a folder that existed before stays");
    assert_eq!(
        std::fs::read_dir(&kept).expect("read").count(),
        0,
        "what the stopped clone wrote is removed"
    );
    assert!(
        origin.bare.join("HEAD").is_file(),
        "the origin is untouched"
    );
}
