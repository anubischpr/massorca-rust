//! `file.list` and `file.read` over the wire (decision 0136): a git worktree and a folder workspace, the caps, and the
//! paths that could leave the workspace.

use std::path::Path;

use massorca_protocol::codes;
use massorca_protocol::methods::files::{
    self, FileComplete, FileCompleteParams, FileKind, FileList, FileListParams, FileRead,
    FileReadParams, FileWrite, FileWriteParams, MAX_RANGE_BYTES,
};
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};

use super::common::remote_code;
use super::git_fixture::GitService;

/// Makes `link` a link to the directory `target`: a symlink on Unix, and a junction on Windows, which needs no
/// privilege.
pub(super) fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create symlink");
    }
    #[cfg(windows)]
    {
        let output = massorca_process::command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("run mklink");
        assert!(
            output.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Removes a link made by [`link_directory`], never its target.
pub(super) fn unlink_directory(link: &Path) {
    #[cfg(windows)]
    std::fs::remove_dir(link).expect("remove the junction");
    #[cfg(unix)]
    std::fs::remove_file(link).expect("remove the symlink");
}

fn list_params(workspace: &str, path: Option<&str>) -> FileListParams {
    FileListParams {
        workspace: workspace.to_owned(),
        project: None,
        path: path.map(str::to_owned),
        limit: None,
    }
}

fn read_params(workspace: &str, path: &str) -> FileReadParams {
    FileReadParams {
        workspace: workspace.to_owned(),
        project: None,
        path: path.to_owned(),
        offset: None,
        length: None,
    }
}

async fn list(service: &GitService, params: &FileListParams) -> Result<FileList, String> {
    service
        .client
        .call(files::LIST, params)
        .await
        .map_err(|error| remote_code(&error))
}

async fn read(service: &GitService, params: &FileReadParams) -> Result<FileRead, String> {
    service
        .client
        .call(files::READ, params)
        .await
        .map_err(|error| remote_code(&error))
}

fn names(list: &FileList) -> Vec<&str> {
    list.entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect()
}

#[tokio::test]
async fn a_worktree_and_a_folder_workspace_list_sorted_entries_and_read_their_files() {
    let service = GitService::start().await;
    let dir = service.dir();
    std::fs::create_dir_all(dir.join("src")).expect("create dir");
    std::fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").expect("write");
    std::fs::write(dir.join("b.txt"), "bee\n").expect("write");

    let root = list(&service, &list_params("feature", None))
        .await
        .expect("list");
    assert_eq!(root.path, "");
    // A linked worktree's `.git` file is left out.
    assert_eq!(names(&root), ["README.md", "b.txt", "src"]);
    assert_eq!(root.entries[2].kind, FileKind::Dir);
    assert_eq!(root.entries[1].kind, FileKind::File);
    assert_eq!(root.entries[1].size, Some(4));
    assert!(root.entries[1].modified_ms.is_some());
    assert!(!root.truncated);

    let src = list(&service, &list_params("feature", Some("./src/")))
        .await
        .expect("list src");
    assert_eq!(src.path, "src");
    assert_eq!(names(&src), ["main.rs"]);

    let limited = list(
        &service,
        &FileListParams {
            limit: Some(1),
            ..list_params("feature", None)
        },
    )
    .await
    .expect("limited");
    assert_eq!(names(&limited), ["README.md"]);
    assert!(limited.truncated);

    let main = read(&service, &read_params("feature", "src/main.rs"))
        .await
        .expect("read");
    assert_eq!(main.path, "src/main.rs");
    assert_eq!(main.size, 13);
    assert_eq!(main.decoded(), Some(b"fn main() {}\n".to_vec()));
    assert!(!main.binary);
    assert!(!main.too_large);

    let folder = service.folder_workspace().await;
    let plain = Path::new(&folder.path);
    std::fs::write(plain.join("notes.md"), "# notes\n").expect("write");
    let listed = list(&service, &list_params("notes", None))
        .await
        .expect("folder list");
    assert_eq!(names(&listed), ["notes.md"]);
    let notes = read(&service, &read_params("notes", "notes.md"))
        .await
        .expect("folder read");
    assert_eq!(notes.decoded(), Some(b"# notes\n".to_vec()));
    service.stop().await;
}

#[tokio::test]
async fn a_whole_read_past_the_cap_names_its_size_and_a_range_read_returns_a_window() {
    let service = GitService::start().await;
    let dir = service.dir();
    let mut big = vec![b'x'; 5 << 20];
    big[10..14].copy_from_slice(b"\0abc");
    std::fs::write(dir.join("big.bin"), &big).expect("write");

    let whole = read(&service, &read_params("feature", "big.bin"))
        .await
        .expect("whole");
    assert!(whole.too_large);
    assert_eq!(whole.size, 5 << 20);
    assert_eq!(whole.content_base64, None);

    let range = read(
        &service,
        &FileReadParams {
            offset: Some(11),
            length: Some(3),
            ..read_params("feature", "big.bin")
        },
    )
    .await
    .expect("range");
    assert_eq!(range.offset, 11);
    assert_eq!(range.size, 5 << 20);
    assert_eq!(range.decoded(), Some(b"abc".to_vec()));
    assert!(!range.binary);
    assert!(!range.too_large);

    // The window holds the NUL byte, so it is flagged binary.
    let with_nul = read(
        &service,
        &FileReadParams {
            offset: Some(8),
            length: Some(4),
            ..read_params("feature", "big.bin")
        },
    )
    .await
    .expect("range with a NUL");
    assert!(with_nul.binary);

    let clamped = read(
        &service,
        &FileReadParams {
            length: Some(u32::MAX),
            ..read_params("feature", "big.bin")
        },
    )
    .await
    .expect("clamped range");
    assert_eq!(
        clamped.decoded().map(|bytes| bytes.len()),
        Some(MAX_RANGE_BYTES as usize)
    );

    let past = read(
        &service,
        &FileReadParams {
            offset: Some(u64::MAX),
            ..read_params("feature", "big.bin")
        },
    )
    .await
    .expect("past the end");
    assert_eq!(past.decoded(), Some(Vec::new()));
    service.stop().await;
}

#[tokio::test]
async fn paths_that_could_leave_the_workspace_are_refused_with_typed_codes() {
    let service = GitService::start().await;
    let dir = service.dir();
    std::fs::create_dir_all(dir.join("docs")).expect("create dir");
    let absolute = dir.join("README.md").to_string_lossy().into_owned();
    for path in [
        "..",
        "../repo/README.md",
        "a/../../b",
        "/etc/passwd",
        absolute.as_str(),
        "C:x",
        r"C:\x",
        r"\\server\share\x",
        r"\\?\C:\x",
        r"..\repo\README.md",
        "~/x",
    ] {
        assert_eq!(
            read(&service, &read_params("feature", path)).await.err(),
            Some(codes::FILE_OUTSIDE_WORKSPACE.to_owned()),
            "read {path}"
        );
        assert_eq!(
            list(&service, &list_params("feature", Some(path)))
                .await
                .err(),
            Some(codes::FILE_OUTSIDE_WORKSPACE.to_owned()),
            "list {path}"
        );
    }
    for path in [".git", ".git/config", "src/.GIT/HEAD"] {
        assert_eq!(
            read(&service, &read_params("feature", path)).await.err(),
            Some(codes::FILE_GIT_FOLDER.to_owned()),
            "{path}"
        );
    }
    let cases = [
        (
            read(&service, &read_params("feature", "docs")).await,
            codes::FILE_NOT_A_FILE,
        ),
        (
            read(&service, &read_params("feature", "")).await,
            codes::FILE_NOT_A_FILE,
        ),
        (
            read(&service, &read_params("feature", "missing.txt")).await,
            codes::FILE_NOT_FOUND,
        ),
        (
            read(&service, &read_params("feature", "a\0b")).await,
            codes::REQUEST_INVALID_PARAMS,
        ),
    ];
    for (answer, code) in cases {
        assert_eq!(answer.err().as_deref(), Some(code));
    }
    assert_eq!(
        list(&service, &list_params("feature", Some("README.md")))
            .await
            .err()
            .as_deref(),
        Some(codes::FILE_NOT_A_DIRECTORY)
    );
    assert_eq!(
        list(&service, &list_params("feature", Some("missing")))
            .await
            .err()
            .as_deref(),
        Some(codes::FILE_NOT_FOUND)
    );
    service.stop().await;
}

#[tokio::test]
async fn a_git_directory_with_another_name_is_refused_in_a_folder_workspace() {
    let service = GitService::start().await;
    let folder = service.folder_workspace().await;
    let bare = Path::new(&folder.path).join(".bare");
    std::fs::create_dir_all(bare.join("objects")).expect("create dir");
    std::fs::create_dir_all(bare.join("refs")).expect("create dir");
    std::fs::write(
        bare.join("HEAD"),
        "ref: refs/heads/main
",
    )
    .expect("write");
    std::fs::write(
        bare.join("config"),
        "[core]
",
    )
    .expect("write");

    assert_eq!(
        read(&service, &read_params("notes", ".bare/config"))
            .await
            .err()
            .as_deref(),
        Some(codes::FILE_GIT_FOLDER)
    );
    assert_eq!(
        list(&service, &list_params("notes", Some(".bare/refs")))
            .await
            .err()
            .as_deref(),
        Some(codes::FILE_GIT_FOLDER)
    );
    // The folder that holds it is an ordinary folder and lists it.
    let root = list(&service, &list_params("notes", None))
        .await
        .expect("list");
    assert_eq!(names(&root), [".bare"]);
    service.stop().await;
}

#[tokio::test]
async fn a_link_out_of_the_workspace_is_refused_and_a_link_inside_it_is_followed() {
    let service = GitService::start().await;
    let dir = service.dir();
    let outside = service.home.path().join("outside");
    std::fs::create_dir_all(&outside).expect("create dir");
    std::fs::write(outside.join("secret.txt"), "secret\n").expect("write");
    std::fs::create_dir_all(dir.join("docs")).expect("create dir");
    std::fs::write(dir.join("docs").join("guide.md"), "guide\n").expect("write");
    let out = dir.join("out");
    let inside = dir.join("inside");
    link_directory(&outside, &out);
    link_directory(&dir.join("docs"), &inside);

    let refused_read = read(&service, &read_params("feature", "out/secret.txt")).await;
    let refused_list = list(&service, &list_params("feature", Some("out"))).await;
    let followed = read(&service, &read_params("feature", "inside/guide.md")).await;
    let root = list(&service, &list_params("feature", None)).await;
    unlink_directory(&out);
    unlink_directory(&inside);

    assert_eq!(
        refused_read.err().as_deref(),
        Some(codes::FILE_OUTSIDE_WORKSPACE)
    );
    assert_eq!(
        refused_list.err().as_deref(),
        Some(codes::FILE_OUTSIDE_WORKSPACE)
    );
    assert_eq!(
        followed.expect("a link inside is followed").decoded(),
        Some(b"guide\n".to_vec())
    );
    let root = root.expect("list");
    let out_entry = root
        .entries
        .iter()
        .find(|entry| entry.name == "out")
        .expect("the link is listed");
    // A link is listed as a link, and not followed for its size.
    assert_eq!(out_entry.kind, FileKind::Symlink);
    assert_eq!(out_entry.size, None);
    service.stop().await;
}

/// A file link out, which Unix creates without privilege: the resolved target is refused, and a file link inside is
/// followed.
#[cfg(unix)]
#[tokio::test]
async fn a_file_symlink_is_judged_by_where_it_resolves() {
    let service = GitService::start().await;
    let dir = service.dir();
    let outside = service.home.path().join("outside.txt");
    std::fs::write(&outside, "secret\n").expect("write");
    std::os::unix::fs::symlink(&outside, dir.join("out.txt")).expect("link");
    std::os::unix::fs::symlink(dir.join("README.md"), dir.join("readme-link")).expect("link");

    assert_eq!(
        read(&service, &read_params("feature", "out.txt"))
            .await
            .err()
            .as_deref(),
        Some(codes::FILE_OUTSIDE_WORKSPACE)
    );
    let followed = read(&service, &read_params("feature", "readme-link"))
        .await
        .expect("a link inside is followed");
    assert_eq!(followed.decoded(), Some(b"hello\n".to_vec()));
    service.stop().await;
}

#[tokio::test]
async fn project_scoped_file_read_write_and_complete_work_without_a_workspace() {
    let service = GitService::start().await;
    let plain_dir = service.home.path().join("project-only");
    std::fs::create_dir_all(plain_dir.join("src")).expect("create dir");
    std::fs::write(plain_dir.join("src").join("notes.md"), "# initial\n").expect("write");
    let project: Project = service
        .client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: plain_dir.to_str().expect("utf-8").to_owned(),
                name: Some("project-only".to_owned()),
                kind: Some(ProjectKind::Folder),
                workspaces_root: Some(
                    service
                        .home
                        .path()
                        .join("ws-project-only")
                        .to_str()
                        .expect("utf-8")
                        .to_owned(),
                ),
            },
        )
        .await
        .expect("add 0-workspace folder project");

    let read_res = read(
        &service,
        &FileReadParams {
            workspace: String::new(),
            project: Some(project.id.clone()),
            path: "src/notes.md".to_owned(),
            offset: None,
            length: None,
        },
    )
    .await
    .expect("project-scoped file.read");
    assert_eq!(read_res.path, "src/notes.md");
    assert_eq!(read_res.decoded_utf8().as_deref(), Some("# initial\n"));

    let write_res: FileWrite = service
        .client
        .call(
            files::WRITE,
            &FileWriteParams {
                workspace: String::new(),
                project: Some(project.id.clone()),
                path: "src/notes.md".to_owned(),
                content: "# updated\n".to_owned(),
                expected_modified_ms: None,
            },
        )
        .await
        .expect("project-scoped file.write");
    assert_eq!(write_res.path, "src/notes.md");
    assert_eq!(
        std::fs::read_to_string(plain_dir.join("src").join("notes.md")).expect("read written"),
        "# updated\n"
    );

    let complete_res: FileComplete = service
        .client
        .call(
            files::COMPLETE,
            &FileCompleteParams {
                workspace: String::new(),
                project: Some(project.id.clone()),
                path: "src/notes.md".to_owned(),
                prefix: "# updated\n".to_owned(),
                suffix: String::new(),
                language: Some("markdown".to_owned()),
                max_tokens: Some(32),
            },
        )
        .await
        .expect("project-scoped file.complete");
    assert!(complete_res.completion.is_empty() || complete_res.available);

    let both = read(
        &service,
        &FileReadParams {
            workspace: service.workspace.id.clone(),
            project: Some(project.id.clone()),
            path: "src/notes.md".to_owned(),
            offset: None,
            length: None,
        },
    )
    .await
    .expect_err("passing both workspace and project must be refused");
    assert_eq!(both, codes::REQUEST_INVALID_PARAMS);

    let neither = service
        .client
        .call::<_, FileWrite>(
            files::WRITE,
            &FileWriteParams {
                workspace: String::new(),
                project: None,
                path: "src/notes.md".to_owned(),
                content: "nope".to_owned(),
                expected_modified_ms: None,
            },
        )
        .await
        .map_err(|error| remote_code(&error))
        .expect_err("passing neither workspace nor project must be refused");
    assert_eq!(neither, codes::REQUEST_INVALID_PARAMS);

    let traversal = service
        .client
        .call::<_, FileWrite>(
            files::WRITE,
            &FileWriteParams {
                workspace: String::new(),
                project: Some(project.id),
                path: "../escape.txt".to_owned(),
                content: "nope".to_owned(),
                expected_modified_ms: None,
            },
        )
        .await
        .map_err(|error| remote_code(&error))
        .expect_err("traversal outside project root must be refused");
    assert_eq!(traversal, codes::FILE_OUTSIDE_WORKSPACE);

    service.stop().await;
}
