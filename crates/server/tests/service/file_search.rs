//! `file.search` over the wire (decision 0185): ranked matches on a git worktree and a folder workspace, the limits,
//! the skipped folders, git directories, and links that are never followed.

use std::path::Path;

use massorca_protocol::codes;
use massorca_protocol::methods::files::{self, FileKind, FileSearch, FileSearchParams};

use super::common::remote_code;
use super::files::{link_directory, unlink_directory};
use super::git_fixture::GitService;

fn params(workspace: &str, query: &str, limit: Option<u32>) -> FileSearchParams {
    FileSearchParams {
        workspace: workspace.to_owned(),
        project: None,
        query: query.to_owned(),
        limit,
    }
}

fn project_params(project: &str, query: &str, limit: Option<u32>) -> FileSearchParams {
    FileSearchParams {
        workspace: String::new(),
        project: Some(project.to_owned()),
        query: query.to_owned(),
        limit,
    }
}

async fn search(service: &GitService, params: &FileSearchParams) -> Result<FileSearch, String> {
    service
        .client
        .call(files::SEARCH, params)
        .await
        .map_err(|error| remote_code(&error))
}

fn paths(found: &FileSearch) -> Vec<&str> {
    found
        .matches
        .iter()
        .map(|found| found.path.as_str())
        .collect()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create dir");
    std::fs::write(path, text).expect("write");
}

/// Files and folders whose name or path holds `main`, at every rank.
fn ranked_tree(dir: &Path) {
    std::fs::create_dir_all(dir.join("main")).expect("create dir");
    write(&dir.join("main").join("notes.txt"), "n");
    write(&dir.join("Main.md"), "m");
    write(&dir.join("src").join("main.rs"), "fn main() {}\n");
    write(&dir.join("docs").join("maintenance.md"), "m");
    write(&dir.join("src").join("domain").join("main_window.rs"), "w");
    write(&dir.join("lib").join("remain.txt"), "r");
}

const RANKED: [&str; 8] = [
    "main",
    "Main.md",
    "src/main.rs",
    "docs/maintenance.md",
    "src/domain/main_window.rs",
    "src/domain",
    "lib/remain.txt",
    "main/notes.txt",
];

#[tokio::test]
async fn a_worktree_search_ranks_names_then_paths_and_finds_folders() {
    let service = GitService::start().await;
    ranked_tree(&service.dir());

    let found = search(&service, &params("feature", "MAIN", None))
        .await
        .expect("search");
    assert_eq!(paths(&found), RANKED);
    assert!(!found.truncated);
    assert_eq!(found.matches[0].kind, FileKind::Dir);
    assert_eq!(found.matches[1].kind, FileKind::File);
    assert_eq!(found.matches[5].kind, FileKind::Dir);

    let nested = search(&service, &params("feature", "main_window.rs", None))
        .await
        .expect("search");
    assert_eq!(paths(&nested), ["src/domain/main_window.rs"]);
    // A linked worktree's `.git` file is never a match.
    let git = search(&service, &params("feature", "git", None))
        .await
        .expect("search");
    assert_eq!(paths(&git), Vec::<&str>::new());
    service.stop().await;
}

#[tokio::test]
async fn the_limit_defaults_is_clamped_and_cuts_with_truncated() {
    let service = GitService::start().await;
    let dir = service.dir();
    for index in 0..25 {
        write(&dir.join(format!("note{index:02}.txt")), "n");
    }

    let default = search(&service, &params("feature", "note", None))
        .await
        .expect("search");
    assert_eq!(default.matches.len(), 20);
    assert!(default.truncated);
    assert_eq!(default.matches[0].path, "note00.txt");

    let two = search(&service, &params("feature", "note", Some(2)))
        .await
        .expect("search");
    assert_eq!(paths(&two), ["note00.txt", "note01.txt"]);
    assert!(two.truncated);

    let zero = search(&service, &params("feature", "note", Some(0)))
        .await
        .expect("search");
    assert_eq!(zero.matches.len(), 1);

    let above = search(&service, &params("feature", "note", Some(u32::MAX)))
        .await
        .expect("a limit above the maximum is clamped, as file.list clamps");
    assert_eq!(above.matches.len(), 25);
    assert!(!above.truncated);
    service.stop().await;
}

#[tokio::test]
async fn a_blank_query_and_an_unknown_workspace_are_refused() {
    let service = GitService::start().await;
    for query in ["", "   "] {
        assert_eq!(
            search(&service, &params("feature", query, None))
                .await
                .err()
                .as_deref(),
            Some(codes::REQUEST_INVALID_PARAMS),
            "{query:?}"
        );
    }
    assert_eq!(
        search(&service, &params("no-such-workspace", "main", None))
            .await
            .err()
            .as_deref(),
        Some(codes::WORKSPACE_NOT_FOUND)
    );
    service.stop().await;
}

#[tokio::test]
async fn a_folder_workspace_skips_heavy_folders_and_git_directories_but_searches_hidden_ones() {
    let service = GitService::start().await;
    let folder = service.folder_workspace().await;
    let root = Path::new(&folder.path);
    for heavy in [
        "node_modules",
        "target",
        "dist",
        "build",
        ".venv",
        "venv",
        "__pycache__",
        ".next",
        ".cache",
        ".worktrees",
    ] {
        write(&root.join(heavy).join("main.js"), "x");
    }
    write(&root.join(".git").join("main.txt"), "x");
    let bare = root.join(".bare");
    std::fs::create_dir_all(bare.join("objects")).expect("create dir");
    std::fs::create_dir_all(bare.join("refs")).expect("create dir");
    write(&bare.join("HEAD"), "ref: refs/heads/main\n");
    write(&bare.join("main.cfg"), "x");
    write(&root.join(".hidden").join("main.txt"), "x");

    let found = search(&service, &params("notes", "main", None))
        .await
        .expect("search");
    assert_eq!(paths(&found), [".hidden/main.txt"]);
    for query in ["node_modules", "HEAD", ".bare", "objects"] {
        let none = search(&service, &params("notes", query, None))
            .await
            .expect("search");
        assert_eq!(paths(&none), Vec::<&str>::new(), "{query}");
    }
    service.stop().await;
}

#[tokio::test]
async fn a_link_is_a_match_but_never_followed_inside_or_out() {
    let service = GitService::start().await;
    let dir = service.dir();
    let outside = service.home.path().join("outside");
    write(&outside.join("main_secret.txt"), "secret\n");
    write(&dir.join("docs").join("main_guide.md"), "guide\n");
    let out = dir.join("mainlink");
    let inside = dir.join("inside");
    link_directory(&outside, &out);
    link_directory(&dir.join("docs"), &inside);

    let found = search(&service, &params("feature", "main", None)).await;
    let secret = search(&service, &params("feature", "secret", None)).await;
    unlink_directory(&out);
    unlink_directory(&inside);

    let found = found.expect("search");
    // `inside` leads to `docs`, which is searched once by its own path: the link inside is never descended.
    assert!(
        !paths(&found).iter().any(|path| path.starts_with("inside/")),
        "{:?}",
        paths(&found)
    );
    assert_eq!(paths(&found), ["mainlink", "docs/main_guide.md"]);
    assert_eq!(found.matches[0].kind, FileKind::Symlink);
    assert_eq!(paths(&secret.expect("search")), Vec::<&str>::new());
    service.stop().await;
}

#[tokio::test]
async fn a_project_root_search_finds_gitignored_files_absent_from_worktrees_and_skips_worktrees() {
    let service = GitService::start().await;
    let repo_root = service.home.path().join("repo");
    write(&repo_root.join(".gitignore"), "*.pdf\n");
    write(
        &repo_root
            .join("docs")
            .join("Requisitos_conectividad_Validacion_Biometrica_261019_145524.pdf"),
        "%PDF-1.4\n",
    );
    write(
        &repo_root
            .join(".worktrees")
            .join("wt-1")
            .join("docs")
            .join("Requisitos_copy.pdf"),
        "%PDF-1.4\n",
    );

    // Worktree search does not see gitignored files that only exist in the project root.
    let worktree_found = search(&service, &params("feature", "requisitos", None))
        .await
        .expect("worktree search");
    assert_eq!(paths(&worktree_found), Vec::<&str>::new());

    // Project-root search finds the gitignored PDF while skipping `.worktrees`.
    let project_found = search(
        &service,
        &project_params(&service.workspace.project_id, "requisitos", None),
    )
    .await
    .expect("project search");
    assert_eq!(
        paths(&project_found),
        ["docs/Requisitos_conectividad_Validacion_Biometrica_261019_145524.pdf"]
    );

    // Passing both workspace and project, or neither, is refused.
    assert_eq!(
        search(
            &service,
            &FileSearchParams {
                workspace: "feature".to_owned(),
                project: Some(service.workspace.project_id.clone()),
                query: "requisitos".to_owned(),
                limit: None,
            },
        )
        .await
        .err()
        .as_deref(),
        Some(codes::REQUEST_INVALID_PARAMS)
    );
    assert_eq!(
        search(
            &service,
            &FileSearchParams {
                workspace: String::new(),
                project: None,
                query: "requisitos".to_owned(),
                limit: None,
            },
        )
        .await
        .err()
        .as_deref(),
        Some(codes::REQUEST_INVALID_PARAMS)
    );
    service.stop().await;
}
