//! GitHub / HTTPS Git repository cloning, staging, and content auto-detection (`extension.json` vs `SKILL.md`).
//!
//! Clones run shallowly (`--depth 1`) via `massorca_process`, disable unsafe `ext::` and `file::` protocols, strip
//! `.git` metadata immediately, and clean up their temporary staging directory via RAII on completion or drop.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use massorca_ext_package::manifest::MANIFEST_FILE;
use tempfile::{Builder, TempDir};

use crate::error::Error;
use crate::review::Review;
use crate::service::Extensions;
use crate::skills::{find_skill_files, read_skill_summary};
use crate::source::{Source, sha256_hex};

/// Maximum duration allowed for a shallow clone of an extension or skills repository.
const CLONE_TIMEOUT: Duration = Duration::from_secs(120);
/// Maximum directory depth when scanning a cloned repository for `SKILL.md` files.
const REPO_SKILL_DEPTH: usize = 6;
/// Maximum directory entries examined while scanning a cloned repository for skills.
const REPO_SKILL_BUDGET: usize = 10_000;
/// Maximum length of a staged skill folder name (`core-extensions` placement enforces 1..=64).
const MAX_SKILL_SLUG_LEN: usize = 64;

/// Returns whether user input looks like a Git or web URL (including unsafe schemes so validation rejects them
/// cleanly instead of treating them as missing local folders).
pub fn looks_like_git_url(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || lower.starts_with("file://")
        || lower.starts_with("ext::")
        || lower.starts_with("github.com/")
        || lower.starts_with("git@")
}

/// Prepends `https://` when the caller entered `github.com/owner/repo` without a scheme.
pub fn normalize_github_input(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.len() >= "github.com/".len()
        && trimmed[.."github.com/".len()].eq_ignore_ascii_case("github.com/")
    {
        format!("https://{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Validates and normalizes an HTTPS Git repository URL, rejecting unsafe schemes, flag injection, userinfo,
/// traversal segments, localhost, and IP literals.
pub fn validate_git_url(raw: &str) -> Result<String, Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(Error::InvalidGitUrl(format!(
            "{raw:?}: URL must start with https://"
        )));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '@' | '?' | '#'))
    {
        return Err(Error::InvalidGitUrl(format!(
            "{raw:?}: URL contains disallowed characters"
        )));
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(Error::InvalidGitUrl(format!(
            "{raw:?}: only https:// repository URLs are supported"
        )));
    };
    let Some((host_raw, path_raw)) = rest.split_once('/') else {
        return Err(Error::InvalidGitUrl(format!(
            "{raw:?}: repository path is missing (expected https://<host>/<owner>/<repo>)"
        )));
    };
    let host = host_raw.to_ascii_lowercase();
    if !is_safe_host(&host) {
        return Err(Error::InvalidGitUrl(format!(
            "{raw:?}: host {host_raw:?} is not allowed"
        )));
    }
    let trimmed_path = path_raw.trim_end_matches('/');
    let segments: Vec<&str> = trimmed_path.split('/').collect();
    if segments.len() < 2
        || segments.iter().any(|seg| {
            seg.is_empty()
                || *seg == "."
                || *seg == ".."
                || !seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
    {
        return Err(Error::InvalidGitUrl(format!(
            "{raw:?}: invalid repository path (expected https://<host>/<owner>/<repo>)"
        )));
    }
    Ok(format!("https://{host}/{trimmed_path}"))
}

fn is_safe_host(host: &str) -> bool {
    if host.is_empty()
        || host.contains(':')
        || host.contains('[')
        || host.contains(']')
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok()
        || !host.contains('.')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
    {
        return false;
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// RAII temporary staging directory that clears git read-only bits before cleanup.
#[derive(Debug)]
pub struct GitStagingDir {
    dir: Option<TempDir>,
    path: PathBuf,
}

impl GitStagingDir {
    /// Creates a new staging directory in the system temp directory.
    pub fn new() -> Result<Self, Error> {
        let temp = Builder::new()
            .prefix("massorca-git-")
            .tempdir()
            .map_err(Error::io(
                "creating temporary git staging directory",
                &std::env::temp_dir(),
            ))?;
        let path = temp.path().to_path_buf();
        Ok(Self {
            dir: Some(temp),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn repo_dir(&self) -> PathBuf {
        self.path.join("repo")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.path.join("skills")
    }

    /// Explicitly removes the staging directory and all cloned contents.
    pub fn cleanup(mut self) -> io::Result<()> {
        clear_read_only(&self.path);
        match self.dir.take() {
            Some(temp) => temp.close(),
            None => Ok(()),
        }
    }
}

impl Drop for GitStagingDir {
    fn drop(&mut self) {
        if let Some(temp) = self.dir.take() {
            clear_read_only(&self.path);
            let _ = temp.close();
        }
    }
}

/// One `SKILL.md` discovered inside a cloned repository and copied into a placement-ready directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredGitSkill {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    /// Path to `SKILL.md` relative to the cloned repository root (for display in review).
    pub relative_path: String,
    /// Staged directory `<staging>/skills/<slug>` ready for `skills::placement::place_skill_in`.
    pub skill_dir: PathBuf,
}

/// The result of cloning and inspecting a Git repository.
#[derive(Debug)]
pub enum GitInspectOutcome {
    Extension {
        staging: GitStagingDir,
        url: String,
        repo_dir: PathBuf,
        review: Box<Review>,
    },
    Skills {
        staging: GitStagingDir,
        url: String,
        skills: Vec<DiscoveredGitSkill>,
    },
}

/// Clones `raw_url` with `git clone --depth 1` via `massorca_process` and detects whether it contains an
/// `extension.json` package or one or more `SKILL.md` skills.
pub fn clone_and_inspect(
    extensions: &Extensions,
    raw_url: &str,
) -> Result<GitInspectOutcome, Error> {
    let url = validate_git_url(raw_url)?;
    let staging = GitStagingDir::new()?;
    let repo_dir = staging.repo_dir();
    run_git_clone(OsStr::new("git"), &url, &repo_dir, false)?;
    inspect_cloned_repo(extensions, staging, repo_dir, &url)
}

/// Clones a local git repository path or `file://` URL using `git clone --depth 1` into a staging directory.
/// Only intended for offline test fixtures so no network calls happen in tests.
#[doc(hidden)]
pub fn clone_local_fixture_and_inspect(
    extensions: &Extensions,
    fixture_repo: &Path,
    display_url: &str,
) -> Result<GitInspectOutcome, Error> {
    let url = validate_git_url(display_url)?;
    let staging = GitStagingDir::new()?;
    let repo_dir = staging.repo_dir();
    run_git_clone(
        OsStr::new("git"),
        &fixture_repo.to_string_lossy(),
        &repo_dir,
        true,
    )?;
    inspect_cloned_repo(extensions, staging, repo_dir, &url)
}

fn run_git_clone(
    git_program: &OsStr,
    source_url: &str,
    dest: &Path,
    allow_local_fixture: bool,
) -> Result<(), Error> {
    let file_allow = if allow_local_fixture {
        "protocol.file.allow=always"
    } else {
        "protocol.file.allow=never"
    };
    let mut cmd = massorca_process::command(git_program);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .arg("-c")
        .arg("protocol.ext.allow=never")
        .arg("-c")
        .arg(file_allow)
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--no-recurse-submodules")
        .arg("--")
        .arg(source_url)
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|error| {
        Error::GitCloneFailed(format!("could not run git clone for {source_url}: {error}"))
    })?;
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.by_ref().take(64 * 1024).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    let deadline = Instant::now() + CLONE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(Error::GitCloneFailed(format!(
                    "git clone timed out after {}s",
                    CLONE_TIMEOUT.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => {
                let _ = child.kill();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(Error::GitCloneFailed(format!(
                    "could not wait for git clone: {error}"
                )));
            }
        }
    };
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let detail = stderr.trim();
        let reason = if detail.is_empty() {
            format!("git exited with {status}")
        } else {
            detail.lines().take(4).collect::<Vec<_>>().join(" ")
        };
        return Err(Error::GitCloneFailed(reason));
    }
    let git_meta = dest.join(".git");
    if git_meta.exists() {
        clear_read_only(&git_meta);
        let _ = fs::remove_dir_all(&git_meta);
    }
    Ok(())
}

/// Inspects an already-cloned checkout inside `staging` for `extension.json` or `SKILL.md` files.
fn inspect_cloned_repo(
    extensions: &Extensions,
    staging: GitStagingDir,
    repo_dir: PathBuf,
    url: &str,
) -> Result<GitInspectOutcome, Error> {
    let manifest_path = repo_dir.join(MANIFEST_FILE);
    if manifest_path.is_file() {
        let mut review = extensions.inspect(&Source::Dir(repo_dir.clone()))?;
        review.source.reference = url.to_owned();
        return Ok(GitInspectOutcome::Extension {
            staging,
            url: url.to_owned(),
            repo_dir,
            review: Box::new(review),
        });
    }

    let mut budget = REPO_SKILL_BUDGET;
    let walk = find_skill_files(&repo_dir, REPO_SKILL_DEPTH, &mut budget).map_err(Error::io(
        "scanning cloned repository for skills",
        &repo_dir,
    ))?;

    let mut files = walk.files;
    files.sort();
    if files.is_empty() {
        return Err(Error::InvalidSource(format!(
            "{url}: repository contains neither {MANIFEST_FILE} nor any SKILL.md"
        )));
    }

    let skills_root = staging.skills_dir();
    fs::create_dir_all(&skills_root)
        .map_err(Error::io("creating staged skills folder", &skills_root))?;

    let repo_fallback = repo_slug_from_url(url);
    let mut used_slugs = HashSet::new();
    let mut skills = Vec::with_capacity(files.len());

    for skill_file in files {
        let Some(summary) = read_skill_summary(&skill_file) else {
            continue;
        };
        let parent = skill_file.parent().unwrap_or(&repo_dir);
        let rel_file = skill_file
            .strip_prefix(&repo_dir)
            .unwrap_or(&skill_file)
            .to_string_lossy()
            .replace('\\', "/");

        let is_root = parent == repo_dir;
        let folder_name = parent
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|_| !is_root);

        let display_name = summary
            .name
            .clone()
            .or_else(|| folder_name.clone())
            .unwrap_or_else(|| repo_fallback.clone());

        let base_slug = summary
            .name
            .as_deref()
            .or(folder_name.as_deref())
            .unwrap_or(&repo_fallback);
        let slug = unique_slug(base_slug, &mut used_slugs);
        let staged_skill_dir = skills_root.join(&slug);

        copy_skill_tree(parent, &staged_skill_dir, is_root)?;

        let id = sha256_hex(format!("{url}:{rel_file}").as_bytes())[..16].to_owned();
        skills.push(DiscoveredGitSkill {
            id,
            slug,
            name: display_name,
            description: summary.description,
            relative_path: rel_file,
            skill_dir: staged_skill_dir,
        });
    }

    if skills.is_empty() {
        return Err(Error::InvalidSource(format!(
            "{url}: repository contains no readable SKILL.md files"
        )));
    }

    Ok(GitInspectOutcome::Skills {
        staging,
        url: url.to_owned(),
        skills,
    })
}

fn repo_slug_from_url(url: &str) -> String {
    let last = url.rsplit('/').next().unwrap_or("skill");
    last.strip_suffix(".git").unwrap_or(last).to_owned()
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= MAX_SKILL_SLUG_LEN {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "skill".to_owned()
    } else {
        out
    }
}

fn unique_slug(raw: &str, used: &mut HashSet<String>) -> String {
    let base = sanitize_slug(raw);
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let suffix = format!("-{n}");
        let prefix_max = MAX_SKILL_SLUG_LEN.saturating_sub(suffix.len());
        let mut prefix: String = base.chars().take(prefix_max).collect();
        while prefix.ends_with('-') {
            prefix.pop();
        }
        let candidate = if prefix.is_empty() {
            format!("skill{suffix}")
        } else {
            format!("{prefix}{suffix}")
        };
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn copy_skill_tree(src: &Path, dst: &Path, root_mode: bool) -> Result<(), Error> {
    fs::create_dir_all(dst).map_err(Error::io("creating staged skill directory", dst))?;
    let entries = fs::read_dir(src).map_err(Error::io("reading cloned skill directory", src))?;
    for entry in entries {
        let entry = entry.map_err(Error::io("listing cloned skill directory", src))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || (root_mode && name_str.starts_with('_')) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())
            .map_err(Error::io("inspecting cloned entry", &entry.path()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(&name);
        if meta.is_dir() {
            copy_skill_tree(&entry.path(), &target, false)?;
        } else if meta.is_file() {
            fs::copy(entry.path(), &target)
                .map_err(Error::io("copying skill file into staging", &target))?;
        }
    }
    Ok(())
}

/// Clears read-only flags left on Windows git packfiles so `remove_dir_all` can delete temporary checkouts.
#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn clear_read_only(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    let mut perms = meta.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
    if meta.is_dir()
        && !meta.file_type().is_symlink()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            clear_read_only(&entry.path());
        }
    }
}

#[cfg(not(windows))]
fn clear_read_only(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_git_url_accepts_https_and_rejects_unsafe_inputs() {
        assert_eq!(
            validate_git_url("https://github.com/googlechrome/modern-web-guidance")
                .expect("valid repo URL"),
            "https://github.com/googlechrome/modern-web-guidance"
        );
        assert_eq!(
            validate_git_url("https://GitHub.com/google/elephant-goldfish-model.git/")
                .expect("valid .git repo URL"),
            "https://github.com/google/elephant-goldfish-model.git"
        );

        let rejected = [
            "",
            "-u/usr/bin/id",
            "--upload-pack=calc",
            "file:///tmp/repo",
            "ext::sh -c calc",
            "http://github.com/org/repo",
            "ssh://git@github.com/org/repo.git",
            "git://github.com/org/repo.git",
            "https://user@github.com/org/repo",
            "https://localhost/org/repo",
            "https://127.0.0.1/org/repo",
            "https://github.com/org/../secret",
            "https://github.com/org\\repo",
            "https://github.com/only-owner",
        ];
        for bad in rejected {
            assert!(
                validate_git_url(bad).is_err(),
                "URL {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn normalize_github_input_prefixes_https_only_for_github_shorthand() {
        assert_eq!(
            normalize_github_input("github.com/org/repo"),
            "https://github.com/org/repo"
        );
        assert_eq!(
            normalize_github_input("file:///etc/passwd"),
            "file:///etc/passwd"
        );
    }
}
