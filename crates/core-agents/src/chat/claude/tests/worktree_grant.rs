//! Linked-worktree `design/system` grant tests for the Claude structured adapter (AG-17, AG-36).

use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::chat::claude::worktree_grant::{
    append_design_system_grant, design_system_grant, linked_main_checkout,
};
use crate::chat::pipe::{self, Line, PipeSpec};

fn git(dir: &Path, args: &[&str]) {
    let output = massorca_process::command("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo_with_linked_worktree(root: &Path) -> (PathBuf, PathBuf) {
    let main = root.join("main-repo");
    fs::create_dir_all(&main).expect("main repo dir");
    git(&main, &["init", "-q"]);
    fs::write(main.join("README.md"), "hello\n").expect("readme");
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "init"]);

    let linked = root.join("linked-wt");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/test",
            linked.to_str().expect("utf8"),
        ],
    );
    (main, linked)
}

#[test]
fn linked_worktree_creates_missing_design_system_and_grants_add_dir() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (main, linked) = init_repo_with_linked_worktree(temp.path());
    let expected = dunce::canonicalize(&main)
        .expect("canonical")
        .join("design")
        .join("system");
    assert!(!expected.exists(), "design/system starts absent");

    let mut adapter = ClaudeAdapter::new().with_cwd(&linked);
    let args = adapter.launch_args(vec!["--session-id".to_owned(), "s-1".to_owned()]);

    assert!(expected.is_dir(), "design/system folder was created");
    let pos = args
        .iter()
        .position(|arg| arg == "--add-dir")
        .expect("--add-dir granted");
    assert_eq!(
        dunce::canonicalize(Path::new(&args[pos + 1])).expect("canonical grant"),
        expected
    );

    // Nested subdirectory inside the linked worktree resolves the same main checkout.
    let nested = linked.join("crates").join("ui");
    fs::create_dir_all(&nested).expect("nested dir");
    assert_eq!(
        design_system_grant(&nested),
        Some(expected.clone()),
        "nested folder inside linked worktree still grants main design/system"
    );
}

#[test]
fn main_checkout_plain_folder_and_bare_worktree_receive_no_grant() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (main, _) = init_repo_with_linked_worktree(temp.path());
    let plain = temp.path().join("plain-folder");
    fs::create_dir_all(&plain).expect("plain dir");

    // Main checkout: no grant and no folder created.
    assert_eq!(linked_main_checkout(&main), None);
    assert_eq!(design_system_grant(&main), None);
    assert!(!main.join("design").exists());

    // Plain folder: no grant.
    assert_eq!(design_system_grant(&plain), None);

    // Bare repository linked worktree: no main checkout, so no grant.
    let bare = temp.path().join("bare.git");
    git(
        temp.path(),
        &[
            "clone",
            "--bare",
            "-q",
            main.to_str().expect("utf8"),
            bare.to_str().expect("utf8"),
        ],
    );
    let bare_wt = temp.path().join("bare-wt");
    git(
        &bare,
        &["worktree", "add", "-q", bare_wt.to_str().expect("utf8")],
    );
    assert_eq!(linked_main_checkout(&bare_wt), None);
    assert_eq!(design_system_grant(&bare_wt), None);
}

#[test]
fn existing_add_dir_is_not_duplicated_and_unrelated_add_dir_is_kept() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (main, linked) = init_repo_with_linked_worktree(temp.path());
    let expected = dunce::canonicalize(&main)
        .expect("canonical")
        .join("design")
        .join("system");
    let expected_str = expected.to_string_lossy().into_owned();

    let mut args = vec![
        "--add-dir".to_owned(),
        temp.path().join("other").to_string_lossy().into_owned(),
    ];
    append_design_system_grant(&linked, &mut args);
    append_design_system_grant(&linked, &mut args);

    let add_dir_count = args.iter().filter(|arg| *arg == "--add-dir").count();
    assert_eq!(add_dir_count, 2, "kept other + one grant: {args:?}");
    assert_eq!(args.last(), Some(&expected_str));

    // Inline --add-dir=<path> form is also recognized and not duplicated.
    let mut inline_args = vec![format!("--add-dir={expected_str}")];
    append_design_system_grant(&linked, &mut inline_args);
    assert_eq!(inline_args.len(), 1);
}

#[test]
fn non_directory_design_system_entry_fails_closed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (main, linked) = init_repo_with_linked_worktree(temp.path());
    fs::write(main.join("design"), "not a directory").expect("file");

    assert_eq!(design_system_grant(&linked), None);
    assert!(main.join("design").is_file());
}

#[test]
fn pipe_spawn_applies_design_system_grant_for_claude_stream_runs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (main, linked) = init_repo_with_linked_worktree(temp.path());
    let expected = dunce::canonicalize(&main)
        .expect("canonical")
        .join("design")
        .join("system");
    let args_log = temp.path().join("spawned-args.txt");

    #[cfg(windows)]
    let program = {
        let script = temp.path().join("record-args.cmd");
        fs::write(
            &script,
            format!("@echo off\r\necho %* > \"{}\"\r\n", args_log.display()),
        )
        .expect("cmd script");
        script
    };
    #[cfg(not(windows))]
    let program = {
        use std::os::unix::fs::PermissionsExt;
        let script = temp.path().join("record-args.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" > \"{}\"\n",
                args_log.display()
            ),
        )
        .expect("sh script");
        let mut perms = fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("chmod");
        script
    };

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let spec = PipeSpec {
        program,
        args: ClaudeAdapter::new()
            .launch_args(vec!["--session-id".to_owned(), "s-pipe".to_owned()]),
        cwd: linked,
        env: Vec::new(),
        remove_env: Vec::new(),
    };
    let run = pipe::spawn(
        &spec,
        |_: Line| {},
        move |_| {
            let _ = done_tx.send(());
        },
    )
    .expect("pipe spawns");
    run.release();
    done_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("script exits");

    let recorded = fs::read_to_string(&args_log).expect("recorded args");
    assert!(
        recorded.contains("--add-dir") && recorded.contains(&*expected.to_string_lossy()),
        "expected --add-dir {} in {recorded:?}",
        expected.display()
    );
}
