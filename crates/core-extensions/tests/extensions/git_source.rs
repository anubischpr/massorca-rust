//! GitHub / Git URL staging, validation, extension vs skill auto-detection, and cleanup using offline git fixtures.

use std::fs;
use std::path::{Path, PathBuf};

use massorca_core_extensions::codes;
use massorca_core_extensions::git_source::{
    GitInspectOutcome, clone_and_inspect, clone_local_fixture_and_inspect,
};
use massorca_core_extensions::skills::{
    Outcome, PlacementAgent, PlacementScope, PlacementStore, place_skill_in,
};
use tempfile::TempDir;

use crate::fakes::FakeHost;
use crate::fixture::{agent_package, package_files, write_dir};
use crate::service::setup;

fn run_git(dir: &Path, args: &[&str]) {
    let output = massorca_process::command("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git executes");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_repo(dir: &Path) {
    run_git(dir, &["init"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    run_git(dir, &["config", "user.name", "Test User"]);
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-m", "initial commit"]);
}

fn write_file(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().expect("parent dir")).expect("create parent");
    fs::write(path, contents).expect("write file");
}

#[test]
fn clone_and_inspect_rejects_unsafe_urls_without_running_git() {
    let s = setup(FakeHost::new());
    for bad in [
        "file:///tmp/repo",
        "ext::sh -c calc",
        "http://github.com/acme/repo",
        "ssh://git@github.com/acme/repo.git",
        "git://github.com/acme/repo.git",
        "-u/usr/bin/id",
        "https://localhost/acme/repo",
        "https://github.com/acme/../secret",
    ] {
        let err = clone_and_inspect(&s.service, bad).expect_err("unsafe url must fail");
        assert_eq!(err.code(), codes::INVALID_SOURCE, "url {bad}");
    }
}

#[test]
fn extension_repo_fixture_inspects_installs_with_url_ref_and_cleans_staging_dir() {
    let s = setup(FakeHost::new().with_program("kit"));
    let origin = TempDir::new().expect("origin tempdir");
    write_dir(
        origin.path(),
        &package_files(&agent_package("acme", "kit", "kit")),
    );
    init_git_repo(origin.path());

    let url = "https://github.com/acme/kit";
    let outcome =
        clone_local_fixture_and_inspect(&s.service, origin.path(), url).expect("clone succeeds");
    let (staging, repo_dir, review) = match outcome {
        GitInspectOutcome::Extension {
            staging,
            repo_dir,
            review,
            ..
        } => (staging, repo_dir, review),
        other => panic!("expected Extension outcome, got {other:?}"),
    };
    let staging_path: PathBuf = staging.path().to_path_buf();
    assert!(staging_path.exists());
    assert!(!repo_dir.join(".git").exists(), ".git must be stripped");
    assert_eq!(review.id, "acme.kit");
    assert_eq!(review.source.reference, url);

    let entry = s
        .service
        .install_staged_dir(&repo_dir, url, Some(&review.consent), false)
        .expect("staged dir installs");
    assert_eq!(entry.id, "acme.kit");
    assert_eq!(entry.source.reference, url);

    staging.cleanup().expect("cleanup succeeds");
    assert!(!staging_path.exists(), "staging directory must be removed");
}

#[test]
fn single_root_skill_repo_stages_places_and_cleans_up() {
    let s = setup(FakeHost::new());
    let origin = TempDir::new().expect("origin tempdir");
    write_file(
        &origin.path().join("SKILL.md"),
        "---\nname: elephant-goldfish-model\ndescription: Dual-memory architecture guide.\n---\n# Body\n",
    );
    write_file(&origin.path().join("references/notes.md"), "Reference note");
    init_git_repo(origin.path());

    let url = "https://github.com/google/elephant-goldfish-model";
    let outcome =
        clone_local_fixture_and_inspect(&s.service, origin.path(), url).expect("clone succeeds");
    let (staging, skills) = match outcome {
        GitInspectOutcome::Skills {
            staging, skills, ..
        } => (staging, skills),
        other => panic!("expected Skills outcome, got {other:?}"),
    };
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "elephant-goldfish-model");
    assert_eq!(skills[0].slug, "elephant-goldfish-model");
    assert_eq!(skills[0].relative_path, "SKILL.md");

    let home = s.home.path().join("skill-home");
    fs::create_dir_all(home.join(".claude")).expect("claude home");
    let store = PlacementStore::in_profile(s.profile.dir());
    let report = place_skill_in(
        &home,
        &PlacementScope::Global,
        &store,
        &skills[0].skill_dir,
        &[PlacementAgent::Claude],
    )
    .expect("placement succeeds");
    assert!(report.agents.iter().any(
        |row| row.agent == PlacementAgent::Claude && matches!(row.outcome, Outcome::Placed(_))
    ));
    assert!(
        home.join(".claude/skills/elephant-goldfish-model/SKILL.md")
            .is_file()
    );
    assert!(
        home.join(".claude/skills/elephant-goldfish-model/references/notes.md")
            .is_file()
    );

    let staging_path = staging.path().to_path_buf();
    drop(staging);
    assert!(!staging_path.exists(), "Drop must clean staging dir");
}

#[test]
fn multi_skill_repo_ignores_shared_and_helper_dirs_and_places_all_found_skills() {
    let s = setup(FakeHost::new());
    let origin = TempDir::new().expect("origin tempdir");
    write_file(
        &origin.path().join("skills/web-perf/SKILL.md"),
        "---\nname: web-perf\ndescription: Optimize CWV.\n---\n",
    );
    write_file(
        &origin.path().join("skills/modern-css/SKILL.md"),
        "---\nname: modern-css\ndescription: Use CSS layers.\n---\n",
    );
    write_file(
        &origin.path().join("skills/_shared/SKILL.md"),
        "---\nname: shared-internal\ndescription: Should never surface.\n---\n",
    );
    write_file(
        &origin.path().join("skills/helper-only/README.md"),
        "No SKILL.md here",
    );
    init_git_repo(origin.path());

    let url = "https://github.com/googlechrome/modern-web-guidance";
    let outcome =
        clone_local_fixture_and_inspect(&s.service, origin.path(), url).expect("clone succeeds");
    let (staging, skills) = match outcome {
        GitInspectOutcome::Skills {
            staging, skills, ..
        } => (staging, skills),
        other => panic!("expected Skills outcome, got {other:?}"),
    };
    let names: Vec<&str> = skills.iter().map(|sk| sk.name.as_str()).collect();
    assert_eq!(names, ["modern-css", "web-perf"]);

    let home = s.home.path().join("multi-home");
    fs::create_dir_all(home.join(".agents/skills")).expect("canonical root");
    let store = PlacementStore::in_profile(s.profile.dir());
    for skill in &skills {
        let report = place_skill_in(
            &home,
            &PlacementScope::Global,
            &store,
            &skill.skill_dir,
            &[PlacementAgent::Codex],
        )
        .expect("place multi skill");
        assert!(
            report
                .agents
                .iter()
                .any(|row| row.agent == PlacementAgent::Codex
                    && matches!(row.outcome, Outcome::Canonical))
        );
    }
    assert!(home.join(".agents/skills/modern-css/SKILL.md").is_file());
    assert!(home.join(".agents/skills/web-perf/SKILL.md").is_file());

    let staging_path = staging.path().to_path_buf();
    staging.cleanup().expect("cleanup");
    assert!(!staging_path.exists());
}
