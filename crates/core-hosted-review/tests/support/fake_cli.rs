//! The stand-in provider tool shared by `fake-gh` and `fake-glab`. It records its call, the names of the variables it
//! sees and the body file of a create, then answers from scenario files (see [`run`] for where they are):
//! `<kind>.out` (stdout), `<kind>.stderr` (also printed to stderr), `<kind>.fail` with `<kind>.err` (exit 1 and
//! stderr), or `<kind>.auth` (exit 4, not logged in). `kind` is `list`, `create`, `auth` (`auth status`), `rate`
//! (`api rate_limit`), `version` (`--version`) or `other`.

use std::fs;
use std::io::Write;
use std::path::Path;

/// Runs the stand-in. Its scenario is `<folder>-scenario` next to its own binary when a test copied it there (the
/// status tests, whose commands run in a neutral folder with a cleared environment), otherwise `.git/<folder>` of the
/// directory it runs in (the review tests).
pub fn run(folder: &str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .map(|parent| parent.join(format!("{folder}-scenario")))
        })
        .filter(|dir| dir.is_dir());
    let dir = beside.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_default()
            .join(".git")
            .join(folder)
    });
    let kind = match (
        args.first().map(String::as_str),
        args.get(1).map(String::as_str),
    ) {
        (Some("pr"), Some("list")) => "list",
        (Some("pr"), Some("create")) => "create",
        (Some("auth"), Some("status")) => "auth",
        (Some("auth"), Some("switch")) => "switch",
        (Some("api"), Some("rate_limit")) => "rate",
        (Some("--version"), _) => "version",
        _ => "other",
    };
    append(
        &dir.join("calls.log"),
        &format!("{kind} {}\n", args.join(" ")),
    );
    record_variable_names(&dir);
    if let Ok(cwd) = std::env::current_dir() {
        let _ = fs::write(dir.join("cwd.log"), cwd.to_string_lossy().as_bytes());
    }
    if kind == "create" {
        copy_body_file(&dir, &args);
    }
    if dir.join(format!("{kind}.auth")).exists() {
        eprint_text("To get started with GitHub CLI, please run:  gh auth login\n");
        std::process::exit(4);
    }
    if dir.join(format!("{kind}.fail")).exists() {
        let message = read(&dir.join(format!("{kind}.err")));
        eprint_text(&message);
        std::process::exit(1);
    }
    eprint_text(&read(&dir.join(format!("{kind}.stderr"))));
    let stdout = read(&dir.join(format!("{kind}.out")));
    let mut out = std::io::stdout();
    let _ = out.write_all(stdout.as_bytes());
    let _ = out.flush();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn append(path: &Path, line: &str) {
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn eprint_text(text: &str) {
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// Writes the variable names this process sees, sorted, one per line. Values are never written.
fn record_variable_names(dir: &Path) {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    names.sort();
    let _ = fs::write(dir.join("env.log"), names.join("\n"));
}

/// Copies the file after `--body-file` to `body.copy`, so a test can read the body the create received.
fn copy_body_file(dir: &Path, args: &[String]) {
    let Some(position) = args.iter().position(|arg| arg == "--body-file") else {
        return;
    };
    if let Some(path) = args.get(position + 1) {
        let _ = fs::copy(path, dir.join("body.copy"));
    }
}
