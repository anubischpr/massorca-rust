use std::fs;
use std::path::Path;
use std::path::PathBuf;

use massorca_protocol::codes;
use massorca_protocol::methods::projects::{
    ProjectComponentKind, ProjectComponentSetParams, ProjectFolderAddParams,
    ProjectFolderRemoveParams, ProjectKind, ProjectUpdateParams,
};

use crate::fixture::{Fixture, branch_exists, canonical, expect_code, project_add, run_git, text};

#[test]
fn a_path_inside_a_repository_registers_the_toplevel_as_a_git_project() {
    let fx = Fixture::new();
    let nested = fx.repo().join("src").join("deep");
    fs::create_dir_all(&nested).expect("create nested dir");

    let project = fx
        .workspaces
        .add_project(project_add(&nested))
        .expect("add project");

    assert_eq!(project.kind, ProjectKind::Git);
    assert_eq!(project.path, text(&canonical(&fx.repo())));
    assert_eq!(project.name, "repo");
    assert_eq!(
        project.workspaces_root,
        text(&fx.path("defaults").join("repo"))
    );
}

#[test]
fn a_directory_outside_every_repository_becomes_a_folder_project() {
    let fx = Fixture::new();
    let notes = fx.path("notes");
    fs::create_dir_all(&notes).expect("create dir");

    let project = fx
        .workspaces
        .add_project(project_add(&notes))
        .expect("add project");

    assert_eq!(project.kind, ProjectKind::Folder);
    assert_eq!(project.name, "notes");
    assert_eq!(project.path, text(&canonical(&notes)));
}

#[test]
fn folder_kind_registers_a_directory_inside_a_repository_as_itself() {
    let fx = Fixture::new();
    let docs = fx.repo().join("docs");
    fs::create_dir_all(&docs).expect("create dir");
    let mut params = project_add(&docs);
    params.kind = Some(ProjectKind::Folder);

    let project = fx.workspaces.add_project(params).expect("add project");

    assert_eq!(project.kind, ProjectKind::Folder);
    assert_eq!(project.path, text(&canonical(&docs)));
    assert_eq!(project.name, "docs");
}

#[test]
fn git_kind_on_a_plain_directory_is_refused() {
    let fx = Fixture::new();
    let plain = fx.path("plain");
    fs::create_dir_all(&plain).expect("create dir");
    let mut params = project_add(&plain);
    params.kind = Some(ProjectKind::Git);

    expect_code(fx.workspaces.add_project(params), codes::PROJECT_NOT_GIT);
    assert!(fx.workspaces.list_projects().expect("list").is_empty());
}

#[test]
fn an_unknown_kind_from_a_newer_peer_is_refused_as_invalid_params() {
    let fx = Fixture::new();
    let mut params = project_add(&fx.repo());
    params.kind = Some(ProjectKind::Unknown);

    expect_code(
        fx.workspaces.add_project(params),
        codes::REQUEST_INVALID_PARAMS,
    );
}

#[test]
fn a_missing_path_is_not_found() {
    let fx = Fixture::new();

    expect_code(
        fx.workspaces.add_project(project_add(&fx.path("missing"))),
        codes::PATH_NOT_FOUND,
    );
}

#[test]
fn a_file_is_not_a_directory() {
    let fx = Fixture::new();
    let file = fx.path("file.txt");
    fs::write(&file, "text").expect("write file");

    expect_code(
        fx.workspaces.add_project(project_add(&file)),
        codes::PATH_NOT_DIRECTORY,
    );
}

#[test]
fn an_explicit_name_replaces_the_directory_name() {
    let fx = Fixture::new();
    let mut params = project_add(&fx.repo());
    params.name = Some("Alpha".into());

    let project = fx.workspaces.add_project(params).expect("add project");

    assert_eq!(project.name, "Alpha");
    assert_eq!(
        fx.workspaces.show_project("Alpha").expect("show").id,
        project.id
    );
}

#[test]
fn the_same_path_cannot_be_registered_twice_under_another_name() {
    let fx = Fixture::new();
    fx.repo_project();
    let mut params = project_add(&fx.repo());
    params.name = Some("other".into());

    expect_code(fx.workspaces.add_project(params), codes::PROJECT_EXISTS);
}

#[test]
fn the_same_name_cannot_be_used_for_two_paths() {
    let fx = Fixture::new();
    let first = fx.path("first");
    let second = fx.path("second");
    fs::create_dir_all(&first).expect("create first");
    fs::create_dir_all(&second).expect("create second");
    let mut a = project_add(&first);
    a.name = Some("shared".into());
    fx.workspaces.add_project(a).expect("first project");
    let mut b = project_add(&second);
    b.name = Some("shared".into());

    expect_code(fx.workspaces.add_project(b), codes::PROJECT_EXISTS);
}

#[test]
fn an_explicit_workspaces_root_is_stored_as_given() {
    let fx = Fixture::new();
    let root = fx.path("elsewhere");
    let mut params = project_add(&fx.repo());
    params.workspaces_root = Some(text(&root));

    let project = fx.workspaces.add_project(params).expect("add project");

    assert_eq!(project.workspaces_root, text(&root));
}

#[test]
fn a_relative_workspaces_root_is_refused() {
    let fx = Fixture::new();
    let mut params = project_add(&fx.repo());
    params.workspaces_root = Some("relative/root".into());

    expect_code(
        fx.workspaces.add_project(params),
        codes::REQUEST_INVALID_PARAMS,
    );
}

#[test]
fn a_relative_path_is_refused_as_invalid_before_it_is_checked_for_existence() {
    let fx = Fixture::new();

    expect_code(
        fx.workspaces
            .add_project(project_add(Path::new("no/such/dir"))),
        codes::REQUEST_INVALID_PARAMS,
    );
}

#[test]
fn a_blank_or_separated_name_is_refused() {
    let fx = Fixture::new();
    for name in ["", "   ", "a/b", "a\\b", ".", ".."] {
        let mut params = project_add(&fx.repo());
        params.name = Some(name.into());

        expect_code(
            fx.workspaces.add_project(params),
            codes::REQUEST_INVALID_PARAMS,
        );
    }
    assert!(fx.workspaces.list_projects().expect("list").is_empty());
}

#[test]
fn projects_are_listed_by_name() {
    let fx = Fixture::new();
    fx.folder_project("zeta");
    fx.folder_project("alpha");

    let names: Vec<String> = fx
        .workspaces
        .list_projects()
        .expect("list")
        .into_iter()
        .map(|project| project.name)
        .collect();

    assert_eq!(names, ["alpha", "zeta"]);
}

#[test]
fn removing_a_project_never_deletes_its_files() {
    let fx = Fixture::new();
    let project = fx.folder_project("notes");

    let removed = fx
        .workspaces
        .remove_project(&project.id, false)
        .expect("remove project");

    assert_eq!(removed.project.id, project.id);
    assert!(fx.path("notes").join("notes.txt").exists());
    assert!(fx.workspaces.list_projects().expect("list").is_empty());
}

#[test]
fn a_project_with_workspaces_is_refused_until_they_are_gone() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    fx.create(&project.name, "wip");

    expect_code(
        fx.workspaces
            .remove_project(&project.id, false)
            .map(|removed| removed.project),
        codes::PROJECT_HAS_WORKSPACES,
    );

    fx.remove("wip");
    fx.workspaces
        .remove_project(&project.id, false)
        .expect("remove project once its workspaces are gone");
    assert!(fx.repo().join("README.md").exists());
}

#[test]
fn removing_an_unknown_project_is_not_found() {
    let fx = Fixture::new();

    expect_code(
        fx.workspaces
            .remove_project("no-such-project", false)
            .map(|removed| removed.project),
        codes::PROJECT_NOT_FOUND,
    );
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_path_that_differs_only_in_case_is_the_same_project() {
    let fx = Fixture::new();
    fx.repo_project();
    let mut upper = project_add(&fx.repo());
    upper.path = text(&fx.repo()).to_uppercase();

    expect_code(fx.workspaces.add_project(upper), codes::PROJECT_EXISTS);
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn paths_that_differ_only_in_case_are_distinct_projects_on_a_case_sensitive_filesystem() {
    let fx = Fixture::new();
    let lower = fx.path("case");
    let upper = fx.path("CASE");
    fs::create_dir_all(&lower).expect("create lower");
    fs::create_dir_all(&upper).expect("create upper");

    let a = fx
        .workspaces
        .add_project(project_add(&lower))
        .expect("lower");
    let b = fx
        .workspaces
        .add_project(project_add(&upper))
        .expect("upper");

    assert_ne!(a.id, b.id);
}

#[test]
fn a_handle_with_another_default_root_uses_it_for_the_workspaces_root_and_shares_the_store() {
    let fx = Fixture::new();
    let handle = fx.workspaces.with_default_root(fx.path("changed-defaults"));

    let project = handle
        .add_project(project_add(&fx.repo()))
        .expect("add project");

    assert_eq!(
        project.workspaces_root,
        text(&fx.path("changed-defaults").join("repo"))
    );
    let seen = fx
        .workspaces
        .show_project(&project.id)
        .expect("the other handle sees the project");
    assert_eq!(seen.id, project.id);
}

#[test]
fn a_default_root_that_is_not_absolute_is_refused_when_a_project_would_take_it() {
    let fx = Fixture::new();
    let handle = fx
        .workspaces
        .with_default_root(PathBuf::from("relative/root"));

    expect_code(
        handle.add_project(project_add(&fx.repo())),
        codes::REQUEST_INVALID_PARAMS,
    );
    assert!(fx.workspaces.list_projects().expect("list").is_empty());
}

#[test]
fn a_linked_worktree_registers_the_main_repository() {
    let fx = Fixture::new();
    let linked = add_linked_worktree(&fx, "linked");

    let project = fx
        .workspaces
        .add_project(project_add(&linked))
        .expect("add project");

    assert_eq!(project.kind, ProjectKind::Git);
    assert_eq!(project.name, "repo");
    assert_eq!(project.path, text(&canonical(&fx.repo())));
    assert_eq!(fx.workspaces.list_projects().expect("list").len(), 1);
}

#[test]
fn a_folder_inside_a_linked_worktree_registers_the_main_repository() {
    let fx = Fixture::new();
    let linked = add_linked_worktree(&fx, "linked");
    let nested = linked.join("src");
    fs::create_dir_all(&nested).expect("create nested dir");

    let project = fx
        .workspaces
        .add_project(project_add(&nested))
        .expect("add project");

    assert_eq!(project.path, text(&canonical(&fx.repo())));
}

#[test]
fn a_linked_worktree_is_a_duplicate_once_its_main_repository_is_registered() {
    let fx = Fixture::new();
    let linked = add_linked_worktree(&fx, "linked");
    fx.repo_project();

    expect_code(
        fx.workspaces.add_project(project_add(&linked)),
        codes::PROJECT_EXISTS,
    );
    assert_eq!(fx.workspaces.list_projects().expect("list").len(), 1);
}

#[test]
fn the_main_repository_is_a_duplicate_once_a_linked_worktree_registered_it() {
    let fx = Fixture::new();
    let linked = add_linked_worktree(&fx, "linked");
    fx.workspaces
        .add_project(project_add(&linked))
        .expect("add through the linked worktree");

    expect_code(
        fx.workspaces.add_project(project_add(&fx.repo())),
        codes::PROJECT_EXISTS,
    );
    expect_code(
        fx.workspaces.add_project(project_add(&linked)),
        codes::PROJECT_EXISTS,
    );
    assert_eq!(fx.workspaces.list_projects().expect("list").len(), 1);
}

#[test]
fn a_linked_worktree_of_a_bare_repository_is_refused_because_it_has_no_main_worktree() {
    let fx = Fixture::new();
    let bare = fx.path("bare.git");
    run_git(
        &fx.repo(),
        &[
            "clone",
            "-q",
            "--bare",
            text(&fx.repo()).as_str(),
            text(&bare).as_str(),
        ],
    );
    let linked = fx.path("linked");
    run_git(
        &bare,
        &["worktree", "add", "-q", text(&linked).as_str(), "main"],
    );

    expect_code(
        fx.workspaces.add_project(project_add(&linked)),
        codes::REQUEST_INVALID_PARAMS,
    );
    assert!(fx.workspaces.list_projects().expect("list").is_empty());
}

/// Adds a linked worktree `name` beside the main repository, on a new branch of the same name.
fn add_linked_worktree(fx: &Fixture, name: &str) -> PathBuf {
    let linked = fx.path(name);
    run_git(
        &fx.repo(),
        &["worktree", "add", "-q", "-b", name, text(&linked).as_str()],
    );
    linked
}

#[test]
fn forgetting_a_git_project_drops_its_rows_and_keeps_the_worktree_and_its_branch() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    let created = fx.create(&project.name, "wip");
    let branch = created.branch.clone().expect("worktree branch");

    expect_code(
        fx.workspaces
            .remove_project(&project.id, false)
            .map(|removed| removed.project),
        codes::PROJECT_HAS_WORKSPACES,
    );
    let removed = fx
        .workspaces
        .remove_project(&project.id, true)
        .expect("forget the project and its workspaces");

    assert_eq!(removed.project.id, project.id);
    assert_eq!(removed.workspaces, vec![created.id.clone()]);
    assert!(fx.workspaces.list_projects().expect("list").is_empty());
    assert!(
        fx.workspaces
            .list_workspaces(None)
            .expect("list")
            .is_empty()
    );
    assert!(
        Path::new(&created.path).is_dir(),
        "the worktree directory stays"
    );
    assert!(branch_exists(&fx.repo(), &branch), "the branch stays");
    assert!(fx.repo().join("README.md").exists());
}

#[test]
fn forgetting_a_folder_project_drops_its_rows_and_keeps_the_folder() {
    let fx = Fixture::new();
    let project = fx.folder_project("notes");
    let created = fx.create(&project.name, "main");

    let removed = fx
        .workspaces
        .remove_project(&project.id, true)
        .expect("forget the project and its workspaces");

    assert_eq!(removed.workspaces, vec![created.id.clone()]);
    assert!(
        fx.workspaces
            .list_workspaces(None)
            .expect("list")
            .is_empty()
    );
    assert!(fx.path("notes").join("notes.txt").exists());
    assert!(
        Path::new(&created.path).is_dir(),
        "the folder workspace stays"
    );
}

#[test]
fn a_failed_forget_keeps_the_project_and_every_workspace_row() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    let created = fx.create(&project.name, "wip");

    fx.fail_workspace_deletes();
    assert!(fx.workspaces.remove_project(&project.id, true).is_err());
    fx.allow_workspace_deletes();

    assert_eq!(fx.workspaces.list_projects().expect("list").len(), 1);
    assert_eq!(
        fx.workspaces
            .show_workspace(&created.id)
            .expect("row kept")
            .id,
        created.id
    );
}

#[test]
fn a_new_projects_name_icon_and_workspaces_root_are_checked_before_any_folder_exists() {
    use massorca_protocol::methods::projects::ProjectIcon;

    let fx = Fixture::new();
    fx.workspaces
        .add_project(project_add(&fx.repo()))
        .expect("add project");
    let blank = ProjectIcon::Emoji {
        emoji: "   ".to_owned(),
    };
    let check = |name: &str, icon: Option<&ProjectIcon>, root: Option<&str>| {
        fx.workspaces.check_new_project(name, icon, root)
    };

    assert!(check("fresh", None, None).is_ok());
    expect_code(check("bad/name", None, None), codes::REQUEST_INVALID_PARAMS);
    expect_code(check("repo", None, None), codes::PROJECT_EXISTS);
    expect_code(
        check("fresh", Some(&blank), None),
        codes::REQUEST_INVALID_PARAMS,
    );
    expect_code(
        check("fresh", None, Some("relative/root")),
        codes::REQUEST_INVALID_PARAMS,
    );
}

#[test]
fn updating_a_project_renames_validates_and_checks_uniqueness() {
    let fx = Fixture::new();
    let repo_project = fx.repo_project();
    let other_dir = fx.path("other");
    fs::create_dir_all(&other_dir).expect("create other");
    let other = fx
        .workspaces
        .add_project(project_add(&other_dir))
        .expect("add other");

    // Rename to valid unique name succeeds.
    let renamed = fx
        .workspaces
        .update_project(ProjectUpdateParams {
            project: repo_project.id.clone(),
            name: Some("renamed-repo".to_owned()),
            icon: None,
            refresh_icon: false,
        })
        .expect("rename succeeds");
    assert_eq!(renamed.name, "renamed-repo");
    assert_eq!(
        fx.workspaces
            .show_project("renamed-repo")
            .expect("show by new name")
            .id,
        repo_project.id
    );

    // Same name is a no-op.
    let same = fx
        .workspaces
        .update_project(ProjectUpdateParams {
            project: repo_project.id.clone(),
            name: Some("renamed-repo".to_owned()),
            icon: None,
            refresh_icon: false,
        })
        .expect("same name succeeds");
    assert_eq!(same.name, "renamed-repo");

    // Invalid name fails.
    expect_code(
        fx.workspaces.update_project(ProjectUpdateParams {
            project: repo_project.id.clone(),
            name: Some("bad/name".to_owned()),
            icon: None,
            refresh_icon: false,
        }),
        codes::REQUEST_INVALID_PARAMS,
    );

    // Duplicate name fails.
    expect_code(
        fx.workspaces.update_project(ProjectUpdateParams {
            project: repo_project.id.clone(),
            name: Some(other.name.clone()),
            icon: None,
            refresh_icon: false,
        }),
        codes::PROJECT_EXISTS,
    );
}

#[test]
fn project_folders_and_component_overrides_round_trip() {
    let fx = Fixture::new();
    let project = fx.repo_project();
    let extra = fx.path("extra-folder");
    fs::create_dir_all(&extra).expect("create extra");

    let added_local = fx
        .workspaces
        .add_project_folder(ProjectFolderAddParams {
            project: project.id.clone(),
            path: extra.to_str().expect("utf-8").to_owned(),
            host_id: None,
            label: Some("Docs".to_owned()),
        })
        .expect("add local folder");
    assert_eq!(added_local.label.as_deref(), Some("Docs"));
    assert_eq!(added_local.host_id, None);

    let added_remote = fx
        .workspaces
        .add_project_folder(ProjectFolderAddParams {
            project: project.id.clone(),
            path: "/srv/remote-repo".to_owned(),
            host_id: Some("build-box".to_owned()),
            label: None,
        })
        .expect("add remote folder");
    assert_eq!(added_remote.host_id.as_deref(), Some("build-box"));

    let listed = fx
        .workspaces
        .list_project_folders(&project.id)
        .expect("list folders");
    assert_eq!(listed.folders.len(), 2);

    let after_remove = fx
        .workspaces
        .remove_project_folder(ProjectFolderRemoveParams {
            project: project.id.clone(),
            folder_id: added_local.id.clone(),
        })
        .expect("remove folder");
    assert_eq!(after_remove.folders, vec![added_remote]);

    let set_override = fx
        .workspaces
        .set_project_component(ProjectComponentSetParams {
            project: project.id.clone(),
            kind: ProjectComponentKind::Mcp,
            component_id: "acme.demo/srv".to_owned(),
            enabled: false,
        })
        .expect("set component override");
    assert!(!set_override.enabled);

    let overrides = fx
        .workspaces
        .list_project_components(&project.id)
        .expect("list overrides");
    assert_eq!(overrides.overrides, vec![set_override]);
}
