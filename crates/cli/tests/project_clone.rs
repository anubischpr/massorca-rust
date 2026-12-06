//! `massorca project clone` (decision 0201) end to end, from throwaway local bare repositories; nothing reaches a network.

mod harness;

use std::path::{Path, PathBuf};

use harness::{Sandbox, git, git_repo, single_document, stdout_text, with_json};

/// A bare repository `app.git` in the sandbox home whose default branch is `trunk`.
fn bare_origin(sandbox: &Sandbox) -> PathBuf {
    let source = sandbox.home().join("source");
    git_repo(&source);
    let bare = sandbox.home().join("app.git");
    std::fs::create_dir_all(&bare).expect("create bare dir");
    git(&bare, &["init", "-q", "--bare"]);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    let bare_text = bare.to_string_lossy().into_owned();
    git(
        &source,
        &["push", "-q", bare_text.as_str(), "HEAD:refs/heads/trunk"],
    );
    bare
}

fn file_url(path: &Path) -> String {
    let slashed = path.to_string_lossy().replace('\\', "/");
    if slashed.starts_with('/') {
        format!("file://{slashed}")
    } else {
        format!("file:///{slashed}")
    }
}

#[test]
fn a_clone_without_a_folder_lands_in_the_current_directory_and_is_a_git_project() {
    let sandbox = Sandbox::new();
    let bare = bare_origin(&sandbox);
    let work = sandbox.home().join("work");
    std::fs::create_dir_all(&work).expect("create work dir");
    let bare_text = bare.to_string_lossy().into_owned();
    let args = with_json(&["project", "clone", bare_text.as_str()]);
    let mut command = sandbox.command("default");
    command.args(&args).current_dir(&work);

    let outcome = sandbox
        .run_prepared("default", &args, &mut command)
        .success();

    let project = &single_document(&outcome)["result"];
    assert_eq!(project["kind"], "git");
    assert_eq!(project["name"], "app");
    let dest = work.join("app");
    assert!(dest.join("README.md").is_file());
    assert_eq!(
        git(&dest, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "trunk"
    );
    let listed = sandbox.run("default", &["project", "list"]).success();
    assert!(stdout_text(&listed).contains("app"));
}

#[test]
fn a_file_url_is_cloned_into_the_named_folder_and_named_in_text_output() {
    let sandbox = Sandbox::new();
    let bare = bare_origin(&sandbox);
    let dest = sandbox.home().join("elsewhere").join("lib");
    let url = file_url(&bare);
    let dest_text = dest.to_string_lossy().into_owned();

    let outcome = sandbox
        .run(
            "default",
            &[
                "project",
                "clone",
                url.as_str(),
                dest_text.as_str(),
                "--name",
                "library",
            ],
        )
        .success();

    assert!(
        stdout_text(&outcome).contains("cloned project library (git)"),
        "{}",
        stdout_text(&outcome)
    );
    assert!(dest.join("README.md").is_file());
}

#[test]
fn a_helper_transport_is_refused_and_nothing_is_created() {
    let sandbox = Sandbox::new();
    let dest = sandbox.home().join("never");
    let dest_text = dest.to_string_lossy().into_owned();

    let refused = sandbox
        .run(
            "default",
            &with_json(&[
                "project",
                "clone",
                "ext::sh -c touch% marker",
                dest_text.as_str(),
            ]),
        )
        .code(1);

    assert_eq!(
        single_document(&refused)["error"]["code"],
        "request.invalid_params"
    );
    assert!(!dest.exists());
}

#[test]
fn a_folder_that_is_not_empty_is_refused_and_kept() {
    let sandbox = Sandbox::new();
    let bare = bare_origin(&sandbox);
    let dest = sandbox.home().join("busy");
    std::fs::create_dir_all(&dest).expect("create dest");
    std::fs::write(dest.join("keep.txt"), "keep me").expect("write file");
    let bare_text = bare.to_string_lossy().into_owned();
    let dest_text = dest.to_string_lossy().into_owned();

    let refused = sandbox
        .run(
            "default",
            &with_json(&["project", "clone", bare_text.as_str(), dest_text.as_str()]),
        )
        .code(1);

    assert_eq!(
        single_document(&refused)["error"]["code"],
        "project.clone_target_exists"
    );
    assert!(dest.join("keep.txt").is_file());
    assert!(!dest.join(".git").exists());
}

#[test]
fn a_bad_name_is_refused_before_anything_is_cloned() {
    let sandbox = Sandbox::new();
    let bare = bare_origin(&sandbox);
    let dest = sandbox.home().join("named");
    let bare_text = bare.to_string_lossy().into_owned();
    let dest_text = dest.to_string_lossy().into_owned();

    let refused = sandbox
        .run(
            "default",
            &with_json(&[
                "project",
                "clone",
                bare_text.as_str(),
                dest_text.as_str(),
                "--name",
                ".hidden",
            ]),
        )
        .code(1);

    assert_eq!(
        single_document(&refused)["error"]["code"],
        "request.invalid_params"
    );
    assert!(!dest.exists(), "nothing is cloned for a refused name");
}
