use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::availability::GitAvailability;
use crate::error::GitError;
use crate::process::{Bounded, Output, run_bounded};
use crate::untrusted::{self, EmptyHooks};
use crate::version::GitVersion;

/// Time a single read-only git query may run before it is killed. Commands that
/// change the repository have no timeout unless `Git::with_mutation_timeout` sets one.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Time the availability probe may run, so a hung git cannot hold up a status reply.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Environment variable that overrides the git executable.
const BINARY_ENV: &str = "MASSORCA_GIT";

/// The variable the ephemeral credential helper reads the account's token from (decision 0262).
pub(crate) const ACCOUNT_TOKEN_ENV: &str = "MASSORCA_GIT_ACCOUNT_TOKEN";

/// Shell trace and startup variables removed from git's child environment whenever an account
/// credential helper runs, so inherited `SHELLOPTS=xtrace`, `BASH_ENV`, or `ENV` cannot leak the
/// token to stderr or execute startup hooks.
pub(crate) const ACCOUNT_REMOVED_ENV: [&str; 3] = ["SHELLOPTS", "BASH_ENV", "ENV"];

/// The ephemeral credential helper: disables xtrace first, answers only `get` from
/// [`ACCOUNT_TOKEN_ENV`] using `printf`, and ignores `store` and `erase`, so nothing keeps or
/// traces the token.
const ACCOUNT_HELPER: &str = "!set +x; f() { set +x; test \"$1\" = get && printf '%s\\n' 'username=x-access-token' \"password=$MASSORCA_GIT_ACCOUNT_TOKEN\"; }; f";

/// The `-c` pairs that set aside every configured credential helper and answer for `https://<host>`
/// from [`ACCOUNT_TOKEN_ENV`]. An empty `credential.helper` clears the helpers read so far, the
/// URL-scoped ones included.
pub(crate) fn credential_args(host: &str) -> [OsString; 4] {
    [
        "-c".into(),
        "credential.helper=".into(),
        "-c".into(),
        format!("credential.https://{host}.helper={ACCOUNT_HELPER}").into(),
    ]
}

/// A plain host such as `github.com` or `git.example.com:8443`, so it cannot change the
/// configuration key it names.
pub(crate) fn check_account_host(host: &str) -> Result<(), crate::remote::RemoteError> {
    let plain = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['.', '-', ':'])
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    if plain {
        Ok(())
    } else {
        crate::remote::refuse(
            massorca_protocol::codes::REQUEST_INVALID_PARAMS,
            "the account's host is not a plain host name",
        )
    }
}

#[derive(Debug, Clone)]
pub struct Git {
    binary: PathBuf,
    timeout: Duration,
    /// `None` lets a mutation run to completion: killing one midway can leave a
    /// half-created worktree or branch behind.
    mutation_timeout: Option<Duration>,
    /// Set for a caller without `workspace` permission: no program the repository names may run (decision 0078).
    untrusted: Option<EmptyHooks>,
    /// The version of this binary once a probe read it, shared by clones; a missing or broken binary is not cached.
    version_cache: Arc<OnceLock<GitVersion>>,
}

impl Git {
    /// Uses the given git executable: a path, or a name resolved through PATH.
    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            timeout: DEFAULT_TIMEOUT,
            mutation_timeout: None,
            untrusted: None,
            version_cache: Arc::new(OnceLock::new()),
        }
    }

    /// The executable this handle runs: a path, or a bare name that PATH resolves.
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// The same git for a caller without `workspace` permission (decision 0078). Its reads start no program the
    /// repository's configuration names: no filter, diff driver, monitor or hook; `empty_hooks` must be an empty
    /// folder, or every run is refused. Commands that change the repository or reach a remote are refused.
    #[must_use]
    pub fn for_untrusted_caller(mut self, empty_hooks: impl Into<PathBuf>) -> Self {
        self.untrusted = Some(EmptyHooks::new(empty_hooks.into()));
        self
    }

    /// Finds git through `MASSORCA_GIT` or PATH, and checks that it runs.
    pub fn discover() -> Result<Self, GitError> {
        discover_with(std::env::var_os(BINARY_ENV))
    }

    /// The git `discover` would use (`MASSORCA_GIT`, else `git` on the path), without running it. A binary that is
    /// missing or broken is reported by each call that needs it, so a start does not wait for a `git --version`.
    #[must_use]
    pub fn from_env() -> Self {
        Self::with_binary(resolve_binary(std::env::var_os(BINARY_ENV)))
    }

    /// Replaces the timeout of read-only queries.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the timeout of commands that change the repository; `None`, the default, waits for them.
    #[must_use]
    pub fn with_mutation_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.mutation_timeout = timeout;
        self
    }

    /// The version of the git binary, from `git --version`. Not gated: it is the probe the gate itself runs.
    pub fn version(&self) -> Result<GitVersion, GitError> {
        let captured = self.spawn_limited(
            ["--version"],
            RunOptions {
                cwd: None,
                timeout: Some(self.timeout),
                read_only: true,
                max_stdout: None,
                env: &[],
                env_remove: &[],
            },
        )?;
        captured.require_success()?;
        let text = captured.text()?;
        GitVersion::parse_version_output(text).ok_or_else(|| {
            captured.invalid_output(format!("unrecognised version line `{}`", text.trim()))
        })
    }

    /// Whether the binary is present and at or above the baseline. Probed on first need with a short timeout; a
    /// version found is cached for this binary and its clones, while a missing or broken binary is probed again.
    pub fn availability(&self) -> GitAvailability {
        if let Some(found) = self.version_cache.get() {
            return GitAvailability::of_version(*found);
        }
        let probe = self.clone().with_timeout(PROBE_TIMEOUT);
        match probe.version() {
            Ok(found) => {
                // A concurrent probe may have stored the same version first; both read the same binary.
                let _ = self.version_cache.set(found);
                GitAvailability::of_version(found)
            }
            Err(GitError::Spawn(error)) if error.kind() == io::ErrorKind::NotFound => {
                GitAvailability::Missing
            }
            Err(error) => GitAvailability::Unknown(error.to_string()),
        }
    }

    /// Runs a read-only query in `cwd` (or the process directory) and returns its
    /// output whatever the exit status.
    pub(crate) fn run<I, S>(&self, cwd: Option<&Path>, args: I) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_limited(
            args,
            RunOptions {
                cwd,
                timeout: Some(self.timeout),
                read_only: true,
                max_stdout: None,
                env: &[],
                env_remove: &[],
            },
        )
    }

    /// Like `run`, keeping at most `max_stdout` bytes of output; `Captured::truncated` says whether more existed.
    pub(crate) fn run_capped<I, S>(
        &self,
        cwd: Option<&Path>,
        args: I,
        max_stdout: usize,
    ) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_limited(
            args,
            RunOptions {
                cwd,
                timeout: Some(self.timeout),
                read_only: true,
                max_stdout: Some(max_stdout),
                env: &[],
                env_remove: &[],
            },
        )
    }

    /// Like `run`, for a command that changes the repository or belongs to one that does.
    pub(crate) fn run_mutation<I, S>(
        &self,
        cwd: Option<&Path>,
        args: I,
    ) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_limited(
            args,
            RunOptions {
                cwd,
                timeout: self.mutation_timeout,
                read_only: false,
                max_stdout: None,
                env: &[],
                env_remove: &[],
            },
        )
    }

    /// Like `run_mutation`, bounded by `timeout` unless the configured mutation timeout is shorter.
    pub(crate) fn run_mutation_within<I, S>(
        &self,
        cwd: Option<&Path>,
        args: I,
        timeout: Duration,
    ) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let timeout = self
            .mutation_timeout
            .map_or(timeout, |own| own.min(timeout));
        self.run_limited(
            args,
            RunOptions {
                cwd,
                timeout: Some(timeout),
                read_only: false,
                max_stdout: None,
                env: &[],
                env_remove: &[],
            },
        )
    }

    /// Runs a command that talks to a remote, bounded by `timeout`, with `env` added (decision 0013).
    pub(crate) fn run_network<I, S>(
        &self,
        cwd: Option<&Path>,
        args: I,
        timeout: Duration,
        env: &[(&str, &str)],
    ) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_network_as(cwd, args, timeout, env, None)
    }

    /// Runs a command that talks to a remote, bounded by `timeout`, with `env` added (decision 0013).
    /// When `account` (`(host, token)`) is given (decision 0262), configured credential helpers are
    /// cleared, an ephemeral helper answers for `https://<host>` from [`ACCOUNT_TOKEN_ENV`],
    /// [`ACCOUNT_REMOVED_ENV`] variables are removed from the child environment, and `token` is
    /// scrubbed from captured stdout and stderr before returning.
    pub(crate) fn run_network_as<I, S>(
        &self,
        cwd: Option<&Path>,
        args: I,
        timeout: Duration,
        env: &[(&str, &str)],
        account: Option<(&str, &str)>,
    ) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let Some((host, token)) = account else {
            return self.run_limited(
                args,
                RunOptions {
                    cwd,
                    timeout: Some(timeout),
                    read_only: false,
                    max_stdout: None,
                    env,
                    env_remove: &[],
                },
            );
        };
        let mut full_args: Vec<OsString> = credential_args(host).into_iter().collect();
        full_args.extend(args.into_iter().map(|arg| arg.as_ref().to_os_string()));
        let mut full_env: Vec<(&str, &str)> = env.to_vec();
        full_env.push((ACCOUNT_TOKEN_ENV, token));
        let mut captured = self.run_limited(
            full_args,
            RunOptions {
                cwd,
                timeout: Some(timeout),
                read_only: false,
                max_stdout: None,
                env: &full_env,
                env_remove: &ACCOUNT_REMOVED_ENV,
            },
        )?;
        captured.scrub_secret(token);
        Ok(captured)
    }

    /// Refuses every command with `GitError::TooOld` when the binary predates the baseline (ADR 0014). A probe
    /// that could not run git lets the command report its own failure.
    fn run_limited<I, S>(&self, args: I, options: RunOptions<'_>) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        if let GitAvailability::TooOld(found) = self.availability() {
            return Err(GitError::TooOld {
                found,
                required: GitVersion::BASELINE,
            });
        }
        self.spawn_limited(args, options)
    }

    fn spawn_limited<I, S>(&self, args: I, options: RunOptions<'_>) -> Result<Captured, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut args: Vec<OsString> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_os_string())
            .collect();
        let shown: Vec<String> = args
            .iter()
            .map(|arg| redact_urls(&arg.to_string_lossy()))
            .collect();
        let mut global = Vec::new();
        if let Some(hooks) = &self.untrusted {
            if !options.read_only {
                return Err(GitError::UnsafeForCaller {
                    reason: format!(
                        "`git {}` changes the repository or reaches a remote",
                        shown.join(" ")
                    ),
                });
            }
            let driver_keys = match options.cwd {
                Some(dir) => self.repository_driver_keys(dir)?,
                None => String::new(),
            };
            global = untrusted::global_args(hooks, &driver_keys)?;
            untrusted::command_args(&mut args);
        }
        let mut command = self.prepare_command(
            options.cwd,
            options.read_only,
            &global,
            &args,
            options.env,
            options.env_remove,
        );
        match run_bounded(&mut command, options.timeout, options.max_stdout) {
            Ok(Bounded::Finished(output)) => Ok(Captured {
                args: shown,
                output,
            }),
            Ok(Bounded::TimedOut) => Err(GitError::Timeout { args: shown }),
            Err(error) => Err(GitError::Spawn(error)),
        }
    }

    /// The program settings of the repository's own configuration files, as `git config --null` records. Reading
    /// configuration starts no program.
    fn repository_driver_keys(&self, dir: &Path) -> Result<String, GitError> {
        let mut keys = self.config_query(dir, &untrusted::config_query("--local"))?;
        let worktree_config = self.config_query(dir, &untrusted::WORKTREE_CONFIG_QUERY)?;
        if worktree_config.trim() == "true" {
            keys.push_str(&self.config_query(dir, &untrusted::config_query("--worktree"))?);
        }
        Ok(keys)
    }

    fn config_query(&self, dir: &Path, query: &[&str]) -> Result<String, GitError> {
        let mut command = self.command(true);
        command.args(query).current_dir(dir);
        let output = match run_bounded(&mut command, Some(self.timeout), Some(MAX_CONFIG_BYTES)) {
            Ok(Bounded::Finished(output)) => output,
            Ok(Bounded::TimedOut) => {
                return Err(GitError::Timeout {
                    args: query.iter().map(|arg| (*arg).to_owned()).collect(),
                });
            }
            Err(error) => return Err(untrusted::spawn_failure(&error)),
        };
        if output.truncated {
            return Err(GitError::UnsafeForCaller {
                reason: "the repository configuration lists too many drivers".to_owned(),
            });
        }
        if !output.status.success() {
            return match untrusted::config_failure(output.status.code(), &output.stderr) {
                Some(error) => Err(error),
                None => Ok(String::new()),
            };
        }
        String::from_utf8(output.stdout).map_err(|_| GitError::UnsafeForCaller {
            reason: "the repository configuration is not valid UTF-8".to_owned(),
        })
    }

    /// A git command with the settings every run shares.
    fn command(&self, read_only: bool) -> std::process::Command {
        let mut command = massorca_process::command(&self.binary);
        command
            .arg("-c")
            .arg("core.quotepath=off")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            // Nothing may wait for an answer (decision 0013): an empty askpass also skips `core.askPass`.
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never")
            .env_remove("GIT_TRACE")
            .env_remove("GIT_TRACE_CURL")
            .env_remove("GIT_TRACE_PACKET")
            .env_remove("GIT_CURL_VERBOSE")
            // A repository location inherited from a git hook would override the cwd.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        if read_only {
            // A read never refreshes the index, so it cannot wake a watcher (decision 0012).
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        if self.untrusted.is_some() {
            for name in untrusted::REMOVED_ENV {
                command.env_remove(name);
            }
            command.envs(untrusted::ADDED_ENV);
        }
        command
    }

    fn prepare_command(
        &self,
        cwd: Option<&Path>,
        read_only: bool,
        global: &[OsString],
        args: &[OsString],
        env: &[(&str, &str)],
        env_remove: &[&str],
    ) -> std::process::Command {
        let mut command = self.command(read_only);
        if self.untrusted.is_none()
            && let Some(dir) = cwd
        {
            for safe_dir in trusted_safe_directories(dir) {
                command.arg("-c").arg(format!("safe.directory={safe_dir}"));
            }
        }
        command.args(global).args(args);
        for name in env_remove {
            command.env_remove(name);
        }
        command.envs(env.iter().copied());
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        command
    }
}

/// Canonical forward-slash paths for `cwd` and its enclosing repository root so trusted Windows runs do not fail on
/// git's dubious-ownership check when user or filesystem metadata differs.
fn trusted_safe_directories(dir: &Path) -> Vec<String> {
    let mut dirs = Vec::new();
    let canonical =
        dunce::canonicalize(dir).unwrap_or_else(|_| dunce::simplified(dir).to_path_buf());
    push_slash_dir(&mut dirs, &canonical);
    let simplified = dunce::simplified(dir);
    if simplified != canonical.as_path() {
        push_slash_dir(&mut dirs, simplified);
    }
    for ancestor in canonical.ancestors() {
        let dot_git = ancestor.join(".git");
        if dot_git.exists() {
            push_slash_dir(&mut dirs, ancestor);
            if dot_git.is_file()
                && let Some(main_root) = linked_worktree_main_root(ancestor, &dot_git)
            {
                push_slash_dir(&mut dirs, &main_root);
            }
            break;
        }
    }
    dirs
}

fn push_slash_dir(dirs: &mut Vec<String>, path: &Path) {
    let slash = dunce::simplified(path).to_string_lossy().replace('\\', "/");
    if !slash.is_empty() && !dirs.iter().any(|existing| existing == &slash) {
        dirs.push(slash);
    }
}

fn linked_worktree_main_root(worktree_dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(dot_git).ok()?;
    let mut buf = [0u8; 4096];
    let n = file.read(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf[..n]).ok()?;
    let first_line = text.lines().next()?.trim();
    let gitdir_raw = first_line.strip_prefix("gitdir:")?.trim();
    let gitdir = worktree_dir.join(gitdir_raw);
    let canonical_gitdir = dunce::canonicalize(&gitdir).unwrap_or(gitdir);
    // Linked worktree gitdirs live under `<main>/.git/worktrees/<name>`.
    for ancestor in canonical_gitdir.ancestors() {
        if ancestor.file_name() == Some(std::ffi::OsStr::new(".git")) {
            return ancestor.parent().map(Path::to_path_buf);
        }
    }
    None
}

/// Parameters controlling one bounded git invocation.
struct RunOptions<'a> {
    cwd: Option<&'a Path>,
    timeout: Option<Duration>,
    read_only: bool,
    max_stdout: Option<usize>,
    env: &'a [(&'a str, &'a str)],
    env_remove: &'a [&'a str],
}

/// The most configuration output an untrusted run reads before it refuses.
const MAX_CONFIG_BYTES: usize = 1 << 20;

/// Output of one git run, kept with its arguments for error reports.
#[derive(Debug)]
pub(crate) struct Captured {
    args: Vec<String>,
    output: Output,
}

impl Captured {
    pub(crate) fn succeeded(&self) -> bool {
        self.output.status.success()
    }

    pub(crate) fn exit_code(&self) -> Option<i32> {
        self.output.status.code()
    }

    pub(crate) fn require_success(&self) -> Result<(), GitError> {
        if self.succeeded() {
            Ok(())
        } else {
            Err(self.failure())
        }
    }

    pub(crate) fn failure(&self) -> GitError {
        GitError::Failed {
            args: self.args.clone(),
            code: self.exit_code(),
            stderr: redact_urls(String::from_utf8_lossy(&self.output.stderr).trim()),
        }
    }

    /// Reads git's message text. Only `Git::toplevel` may use it (ADR 0008).
    pub(crate) fn stderr_contains(&self, needle: &str) -> bool {
        String::from_utf8_lossy(&self.output.stderr).contains(needle)
    }

    /// The output stopped at the byte budget of `Git::run_capped`; the process was killed, so its status is not git's.
    pub(crate) fn truncated(&self) -> bool {
        self.output.truncated
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.output.stdout
    }

    pub(crate) fn text(&self) -> Result<&str, GitError> {
        std::str::from_utf8(&self.output.stdout)
            .map_err(|_| self.invalid_output("output is not valid UTF-8"))
    }

    pub(crate) fn invalid_output(&self, reason: impl Into<String>) -> GitError {
        GitError::InvalidOutput {
            args: self.args.clone(),
            reason: reason.into(),
        }
    }

    /// Replaces every occurrence of `secret` in captured stdout and stderr with `***` so an account
    /// token can never leak into a `GitError` or caller-visible output.
    pub(crate) fn scrub_secret(&mut self, secret: &str) {
        let needle = secret.as_bytes();
        scrub_bytes(&mut self.output.stdout, needle);
        scrub_bytes(&mut self.output.stderr, needle);
    }
}

fn scrub_bytes(bytes: &mut Vec<u8>, secret: &[u8]) {
    if secret.is_empty() || bytes.len() < secret.len() {
        return;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut changed = false;
    while i + secret.len() <= bytes.len() {
        if &bytes[i..i + secret.len()] == secret {
            out.extend_from_slice(b"***");
            i += secret.len();
            changed = true;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    if changed {
        out.extend_from_slice(&bytes[i..]);
        *bytes = out;
    }
}

/// Replaces the user information of every URL in `text` with `***`, so a credential in a remote URL
/// never reaches a reply, an error or a log (decision 0013).
pub fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(scheme_end) = rest.find("://") {
        let (before, after) = rest.split_at(scheme_end + 3);
        out.push_str(before);
        let authority_end = after
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(after.len());
        match after[..authority_end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&after[at..authority_end]);
            }
            None => out.push_str(&after[..authority_end]),
        }
        rest = &after[authority_end..];
    }
    out.push_str(rest);
    out
}

/// Turns one path printed by git into a `PathBuf`. Git uses forward slashes on
/// Windows, which `PathBuf` accepts; `dunce` strips a verbatim prefix if present.
pub(crate) fn path_from_git(text: &str) -> PathBuf {
    dunce::simplified(Path::new(text)).to_path_buf()
}

/// Resolves the executable: a non-empty `MASSORCA_GIT` value, else `git`.
fn resolve_binary(override_binary: Option<OsString>) -> PathBuf {
    match override_binary {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => PathBuf::from("git"),
    }
}

/// Builds a `Git` from the override and checks that it runs; a missing binary is `NotFound`.
fn discover_with(override_binary: Option<OsString>) -> Result<Git, GitError> {
    let git = Git::with_binary(resolve_binary(override_binary));
    match git.version() {
        Ok(_) => Ok(git),
        Err(GitError::Spawn(error)) if error.kind() == io::ErrorKind::NotFound => {
            Err(GitError::NotFound)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{GitError, discover_with, redact_urls, resolve_binary};

    #[test]
    fn credentials_in_urls_are_redacted_and_everything_else_is_kept() {
        assert_eq!(
            redact_urls("fatal: unable to access 'https://user:s3cret@host.example/r.git/': 403"),
            "fatal: unable to access 'https://***@host.example/r.git/': 403"
        );
        assert_eq!(
            redact_urls("ssh://git@host/r and https://tok@x.example"),
            "ssh://***@host/r and https://***@x.example"
        );
        assert_eq!(redact_urls("https://host/a@b"), "https://host/a@b");
        assert_eq!(redact_urls("no url here"), "no url here");
    }

    #[test]
    fn the_binary_is_git_unless_overridden() {
        assert_eq!(resolve_binary(None), PathBuf::from("git"));
        assert_eq!(resolve_binary(Some(OsString::new())), PathBuf::from("git"));
        assert_eq!(
            resolve_binary(Some(OsString::from("/opt/git/bin/git"))),
            PathBuf::from("/opt/git/bin/git")
        );
    }

    #[test]
    fn a_missing_binary_is_reported_as_not_found() {
        let error = discover_with(Some(OsString::from("massorca-no-such-git-binary")))
            .expect_err("no such binary");
        assert!(matches!(error, GitError::NotFound), "{error:?}");
    }

    #[test]
    fn trusted_commands_add_canonical_slash_safe_directory_for_cwd_and_repo_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let sub = repo.join("nested").join("dir");
        std::fs::create_dir_all(repo.join(".git")).expect("create .git");
        std::fs::create_dir_all(&sub).expect("create subdir");

        let git = super::Git::with_binary("git");
        let args = [OsString::from("status")];
        let cmd = git.prepare_command(Some(&sub), true, &[], &args, &[], &[]);
        let cmd_args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        let expected_sub = dunce::canonicalize(&sub)
            .expect("canonical sub")
            .to_string_lossy()
            .replace('\\', "/");
        let expected_repo = dunce::canonicalize(&repo)
            .expect("canonical repo")
            .to_string_lossy()
            .replace('\\', "/");

        assert!(
            cmd_args.contains(&format!("safe.directory={expected_sub}")),
            "expected safe.directory for cwd in {cmd_args:?}"
        );
        assert!(
            cmd_args.contains(&format!("safe.directory={expected_repo}")),
            "expected safe.directory for repo root in {cmd_args:?}"
        );
        assert!(
            cmd_args
                .iter()
                .filter(|arg| arg.starts_with("safe.directory="))
                .all(|arg| !arg.contains('\\')),
            "safe.directory values must use forward slashes: {cmd_args:?}"
        );
    }

    #[test]
    fn trusted_commands_without_cwd_do_not_add_safe_directory() {
        let git = super::Git::with_binary("git");
        let args = [OsString::from("--version")];
        let cmd = git.prepare_command(None, true, &[], &args, &[], &[]);
        let cmd_args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !cmd_args
                .iter()
                .any(|arg| arg.starts_with("safe.directory=")),
            "did not expect safe.directory without cwd: {cmd_args:?}"
        );
    }

    #[test]
    fn untrusted_commands_never_add_safe_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let hooks = dir.path().join("empty-hooks");
        std::fs::create_dir_all(repo.join(".git")).expect("create .git");
        std::fs::create_dir_all(&hooks).expect("create hooks");

        let git = super::Git::with_binary("git").for_untrusted_caller(&hooks);
        let args = [OsString::from("status")];
        let cmd = git.prepare_command(Some(&repo), true, &[], &args, &[], &[]);
        let cmd_args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !cmd_args
                .iter()
                .any(|arg| arg.starts_with("safe.directory=")),
            "untrusted callers must never pass safe.directory: {cmd_args:?}"
        );
    }

    #[test]
    fn account_env_removals_strip_shell_trace_and_startup_vars() {
        let git = super::Git::with_binary("git");
        let args = [OsString::from("fetch")];
        let cmd = git.prepare_command(
            None,
            false,
            &[],
            &args,
            &[(super::ACCOUNT_TOKEN_ENV, "placeholder-token")],
            &super::ACCOUNT_REMOVED_ENV,
        );
        let envs: Vec<(OsString, Option<OsString>)> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(std::ffi::OsStr::to_os_string)))
            .collect();
        for removed in ["SHELLOPTS", "BASH_ENV", "ENV"] {
            assert!(
                envs.iter().any(|(k, v)| k == removed && v.is_none()),
                "{removed} must be explicitly removed: {envs:?}"
            );
        }
    }

    #[test]
    fn scrub_bytes_replaces_every_occurrence_of_the_secret() {
        let mut text = b"+ printf %s\\n password=tok_SECRET123 and tok_SECRET123\n".to_vec();
        super::scrub_bytes(&mut text, b"tok_SECRET123");
        assert_eq!(
            String::from_utf8(text).expect("utf-8"),
            "+ printf %s\\n password=*** and ***\n"
        );
        let mut untouched = b"plain output".to_vec();
        super::scrub_bytes(&mut untouched, b"");
        assert_eq!(untouched, b"plain output");
    }
}
