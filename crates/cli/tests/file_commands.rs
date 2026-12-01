//! `massorca file ls`, `file cat` and `file search` against a real service, on a git worktree and a folder workspace
//! (decisions 0136, 0185).

mod harness;

use std::path::PathBuf;

use harness::{Sandbox, git_repo, single_document, stdout_text, with_json};
use predicates::str::contains;

/// A git project at `<home>/repo` with a workspace `feature`; returns the workspace directory.
fn worktree(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = sandbox.home().join("ws").to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            &repo_text,
            "--workspaces-root",
            &root_text,
        ],
    );
    let created = sandbox.json_ok("default", &["workspace", "create", "repo", "feature"]);
    PathBuf::from(created["path"].as_str().expect("workspace path"))
}

#[test]
fn ls_lists_a_worktree_in_text_and_json_without_its_git_file() {
    let sandbox = Sandbox::new();
    let dir = worktree(&sandbox);
    std::fs::create_dir_all(dir.join("src")).expect("create dir");
    std::fs::write(dir.join("notes.txt"), "four").expect("write");

    let text = sandbox
        .run("default", &["file", "ls", "-w", "feature"])
        .success();
    let text = stdout_text(&text);
    let line = |name: &str| {
        text.lines()
            .find(|line| line.ends_with(name))
            .unwrap_or_else(|| panic!("no line for {name}: {text}"))
            .split_whitespace()
            .collect::<Vec<&str>>()
    };
    assert_eq!(line("notes.txt"), ["file", "4", "notes.txt"]);
    assert_eq!(line("src/"), ["dir", "src/"]);
    assert!(!text.contains(".git"), "{text}");

    let json = sandbox.json_ok("default", &["file", "ls", "-w", "feature", "src"]);
    assert_eq!(json["path"], "src");
    assert_eq!(json["entries"], serde_json::json!([]));
}

#[test]
fn cat_prints_a_folder_workspace_file_whole_or_a_range_and_json_carries_the_bytes() {
    let sandbox = Sandbox::new();
    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create folder");
    std::fs::write(notes.join("todo.md"), "first line\nsecond line\n").expect("write");
    std::fs::write(notes.join("blob.bin"), b"ab\0cd").expect("write");
    let notes_text = notes.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", notes_text.as_str(), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);

    let whole = sandbox
        .run("default", &["file", "cat", "todo.md", "-w", "main"])
        .success();
    assert_eq!(stdout_text(&whole).trim_end(), "first line\nsecond line");

    let range = sandbox
        .run(
            "default",
            &[
                "file", "cat", "todo.md", "-w", "main", "--offset", "6", "--length", "4",
            ],
        )
        .success();
    assert_eq!(stdout_text(&range).trim_end(), "line");

    let binary = sandbox
        .run("default", &["file", "cat", "blob.bin", "-w", "main"])
        .success();
    assert!(
        stdout_text(&binary).contains("blob.bin: 5 bytes of binary data"),
        "{}",
        stdout_text(&binary)
    );

    let json = sandbox.json_ok("default", &["file", "cat", "blob.bin", "-w", "main"]);
    assert_eq!(json["size"], 5);
    assert_eq!(json["binary"], true);
    assert_eq!(json["content_base64"], "YWIAY2Q=");
}

#[test]
fn search_prints_ranked_paths_with_folders_marked_and_json_carries_the_matches() {
    let sandbox = Sandbox::new();
    let dir = worktree(&sandbox);
    std::fs::create_dir_all(dir.join("src").join("main")).expect("create dir");
    std::fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").expect("write");
    std::fs::create_dir_all(dir.join("node_modules")).expect("create dir");
    std::fs::write(dir.join("node_modules").join("main.js"), "x").expect("write");

    let text = sandbox
        .run("default", &["file", "search", "main", "-w", "feature"])
        .success();
    assert_eq!(
        stdout_text(&text).lines().collect::<Vec<&str>>(),
        ["src/main/", "src/main.rs"]
    );

    let limited = sandbox
        .run(
            "default",
            &["file", "search", "main", "-w", "feature", "--limit", "1"],
        )
        .success();
    let limited = stdout_text(&limited);
    assert!(limited.starts_with("src/main/\n"), "{limited}");
    assert!(limited.contains("refine the query"), "{limited}");

    let json = sandbox.json_ok("default", &["file", "search", "MAIN.RS", "-w", "feature"]);
    assert_eq!(
        json["matches"],
        serde_json::json!([{ "path": "src/main.rs", "kind": "file" }])
    );
    let none = sandbox
        .run(
            "default",
            &["file", "search", "nothing-here", "-w", "feature"],
        )
        .success();
    assert_eq!(stdout_text(&none).trim_end(), "(no matches)");
}

#[test]
fn a_path_that_leaves_the_workspace_is_refused_with_its_code() {
    let sandbox = Sandbox::new();
    let _dir = worktree(&sandbox);

    sandbox
        .run(
            "default",
            &["file", "cat", "../repo/README.md", "-w", "feature"],
        )
        .failure()
        .stderr(contains("file.outside_workspace"));
    let refused = sandbox
        .run(
            "default",
            &with_json(&["file", "ls", ".git", "-w", "feature"]),
        )
        .failure();
    assert_eq!(
        single_document(&refused)["error"]["code"],
        "file.git_folder"
    );
}
