//! A project's icon from its GitHub owner's avatar, and the refresh that re-runs icon detection (decision 0182).
//! The domain never fetches: each test answers the avatar request itself and records the owners it was asked for.

use std::cell::RefCell;
use std::fs;
use std::path::Path;

use massorca_protocol::codes;
use massorca_protocol::methods::projects::{ProjectIcon, ProjectIconSource};

use crate::fixture::{Fixture, expect_code, project_add, run_git};

const OWNER: &str = "example-owner";

fn png_bytes() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(b"filler");
    bytes
}

fn write(path: &Path, contents: &[u8]) {
    fs::create_dir_all(path.parent().expect("a parent")).expect("create dirs");
    fs::write(path, contents).expect("write file");
}

fn avatar_icon() -> ProjectIcon {
    ProjectIcon::avatar_from_bytes(&png_bytes(), Some(format!("github.com/{OWNER}")))
        .expect("a PNG avatar")
}

fn emoji(text: &str) -> ProjectIcon {
    ProjectIcon::Emoji {
        emoji: text.to_owned(),
    }
}

/// Answers each avatar request with `answer`, and records the owner of each one.
#[derive(Default)]
struct Avatars {
    answer: Option<ProjectIcon>,
    asked: RefCell<Vec<String>>,
}

impl Avatars {
    fn answering(answer: ProjectIcon) -> Self {
        Self {
            answer: Some(answer),
            asked: RefCell::default(),
        }
    }

    fn fetch(&self, owner: &str) -> Option<ProjectIcon> {
        self.asked.borrow_mut().push(owner.to_owned());
        self.answer.clone()
    }

    fn asked(&self) -> Vec<String> {
        self.asked.borrow().clone()
    }
}

/// Makes `origin` of `repo` a GitHub remote of `owner`.
fn github_origin(repo: &Path, owner: &str) {
    let url = format!("https://github.com/{owner}/widgets.git");
    run_git(repo, &["remote", "add", "origin", url.as_str()]);
}

#[test]
fn a_github_owner_avatar_becomes_the_icon_of_a_project_without_one() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    let project = fx.repo_project();
    let avatars = Avatars::answering(avatar_icon());

    let filled = fx
        .workspaces
        .fill_project_avatar(&project.id, &|owner: &str| avatars.fetch(owner))
        .expect("fill the icon");

    assert_eq!(avatars.asked(), vec![OWNER.to_owned()]);
    assert_eq!(
        filled.expect("the project was updated").icon,
        Some(avatar_icon())
    );
    assert_eq!(
        fx.workspaces.show_project("repo").expect("show").icon,
        Some(avatar_icon())
    );
}

#[test]
fn a_missing_avatar_leaves_the_project_without_an_icon() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    let project = fx.repo_project();
    let avatars = Avatars::default();

    let filled = fx
        .workspaces
        .fill_project_avatar(&project.id, &|owner: &str| avatars.fetch(owner))
        .expect("fill the icon");

    assert!(filled.is_none());
    assert_eq!(avatars.asked(), vec![OWNER.to_owned()]);
    assert_eq!(fx.workspaces.show_project("repo").expect("show").icon, None);
}

#[test]
fn a_primary_remote_on_another_host_is_never_asked() {
    let fx = Fixture::new();
    run_git(
        &fx.repo(),
        &[
            "remote",
            "add",
            "origin",
            "https://gitlab.com/example-owner/widgets.git",
        ],
    );
    let project = fx.repo_project();
    let avatars = Avatars::answering(avatar_icon());

    let filled = fx
        .workspaces
        .fill_project_avatar(&project.id, &|owner: &str| avatars.fetch(owner))
        .expect("fill the icon");

    assert!(filled.is_none());
    assert!(avatars.asked().is_empty());
}

#[test]
fn only_the_primary_remote_decides_the_owner() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    run_git(
        &fx.repo(),
        &[
            "remote",
            "set-url",
            "origin",
            "https://gitlab.com/example-owner/widgets.git",
        ],
    );
    run_git(
        &fx.repo(),
        &[
            "remote",
            "add",
            "backup",
            "https://github.com/other-owner/widgets.git",
        ],
    );
    let project = fx.repo_project();
    let avatars = Avatars::answering(avatar_icon());

    let filled = fx
        .workspaces
        .fill_project_avatar(&project.id, &|owner: &str| avatars.fetch(owner))
        .expect("fill the icon");

    assert!(filled.is_none(), "origin, the primary, is not GitHub");
    assert!(avatars.asked().is_empty());
}

#[test]
fn a_repository_file_icon_wins_over_the_avatar() {
    let fx = Fixture::new();
    write(&fx.repo().join("favicon.png"), &png_bytes());
    github_origin(&fx.repo(), OWNER);
    let project = fx.repo_project();
    assert!(project.icon.is_some(), "the file is detected at add");
    let avatars = Avatars::answering(avatar_icon());

    let filled = fx
        .workspaces
        .fill_project_avatar(&project.id, &|owner: &str| avatars.fetch(owner))
        .expect("fill the icon");

    assert!(filled.is_none());
    assert!(avatars.asked().is_empty());
    assert_eq!(
        fx.workspaces.show_project("repo").expect("show").icon,
        project.icon
    );
}

#[test]
fn a_user_set_icon_is_never_replaced_by_the_avatar_or_by_a_refresh() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    let mut params = project_add(&fx.repo());
    params.icon = Some(emoji("🚀"));
    fx.workspaces.add_project(params).expect("add with an icon");
    let project = fx.workspaces.show_project("repo").expect("show");
    let avatars = Avatars::answering(avatar_icon());

    let filled = fx
        .workspaces
        .fill_project_avatar(&project.id, &|owner: &str| avatars.fetch(owner))
        .expect("fill the icon");
    assert!(filled.is_none());
    let refreshed = fx
        .workspaces
        .refresh_project_icon("repo", Some(&|owner: &str| avatars.fetch(owner)))
        .expect("refresh the icon");

    assert_eq!(refreshed.icon, Some(emoji("🚀")));
    assert!(avatars.asked().is_empty(), "a user's icon asks for nothing");
}

#[test]
fn a_refresh_reruns_detection_and_then_asks_for_the_avatar() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    fx.repo_project();
    let avatars = Avatars::answering(avatar_icon());

    let refreshed = fx
        .workspaces
        .refresh_project_icon("repo", Some(&|owner: &str| avatars.fetch(owner)))
        .expect("refresh the icon");

    assert_eq!(refreshed.icon, Some(avatar_icon()));
    assert_eq!(avatars.asked(), vec![OWNER.to_owned()]);
}

#[test]
fn a_refresh_prefers_a_repository_file_to_an_earlier_avatar() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    fx.repo_project();
    let avatars = Avatars::answering(avatar_icon());
    fx.workspaces
        .refresh_project_icon("repo", Some(&|owner: &str| avatars.fetch(owner)))
        .expect("first refresh takes the avatar");
    write(&fx.repo().join("favicon.png"), &png_bytes());

    let refreshed = fx
        .workspaces
        .refresh_project_icon("repo", Some(&|owner: &str| avatars.fetch(owner)))
        .expect("second refresh");

    match refreshed.icon {
        Some(ProjectIcon::Image { source, label, .. }) => {
            assert_eq!(source, ProjectIconSource::File);
            assert_eq!(label.as_deref(), Some("favicon.png"));
        }
        other => panic!("the file icon was expected: {other:?}"),
    }
    assert_eq!(avatars.asked().len(), 1, "a file icon asks for no avatar");
}

#[test]
fn a_refresh_keeps_the_icon_it_has_when_nothing_is_found() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    fx.repo_project();
    let avatars = Avatars::answering(avatar_icon());
    fx.workspaces
        .refresh_project_icon("repo", Some(&|owner: &str| avatars.fetch(owner)))
        .expect("first refresh takes the avatar");
    let none = Avatars::default();

    let refreshed = fx
        .workspaces
        .refresh_project_icon("repo", Some(&|owner: &str| none.fetch(owner)))
        .expect("refresh with no avatar");

    assert_eq!(refreshed.icon, Some(avatar_icon()));
}

#[test]
fn a_refresh_without_an_avatar_fetch_reads_only_the_files() {
    let fx = Fixture::new();
    github_origin(&fx.repo(), OWNER);
    fx.repo_project();

    let refreshed = fx
        .workspaces
        .refresh_project_icon("repo", None)
        .expect("refresh the icon");

    assert_eq!(refreshed.icon, None);
}

#[test]
fn a_folder_project_is_never_asked_for_an_avatar() {
    let fx = Fixture::new();
    fx.folder_project("notes");
    let avatars = Avatars::answering(avatar_icon());

    let refreshed = fx
        .workspaces
        .refresh_project_icon("notes", Some(&|owner: &str| avatars.fetch(owner)))
        .expect("refresh the icon");

    assert_eq!(refreshed.icon, None);
    assert!(avatars.asked().is_empty());
}

#[test]
fn refreshing_an_unknown_project_is_refused() {
    let fx = Fixture::new();

    expect_code(
        fx.workspaces.refresh_project_icon("missing", None),
        codes::PROJECT_NOT_FOUND,
    );
}
