//! `git clone` of a new project (decision 0201). The URL and the destination are checked before any process runs,
//! and the clone runs on the network runner: no prompt, SSH in batch mode, credentials redacted from errors. A clone may
//! run as one GitHub account (decision 0262): its token reaches git through an ephemeral credential helper that reads
//! an environment variable, never the command line or any stored configuration.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_protocol::codes;

use crate::error::GitError;
use crate::git::{Git, check_account_host};
use crate::remote::{RemoteError, refuse, ssh_env};
use crate::repository_init::clear_read_only;

/// The longest a clone may run; a slower one is stopped and what it wrote removed (decision 0201).
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(600);

/// The URL schemes a clone accepts; any other `scheme://` is refused.
const SCHEMES: [&str; 5] = ["https", "http", "ssh", "git", "file"];

/// The destinations a clone in this process is writing, so a second clone into one is refused, not interleaved.
static CLAIMED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

impl Git {
    /// Clones `url` into `dest`, which must be missing or an empty folder. A refused URL or destination runs nothing.
    /// On a failure the folder this call created is removed; a folder that existed keeps only itself.
    pub fn clone_repository(
        &self,
        url: &str,
        dest: &Path,
        timeout: Duration,
    ) -> Result<(), RemoteError> {
        self.clone_repository_as(url, dest, timeout, None)
    }

    /// [`Self::clone_repository`] as one account (decision 0262): `account` is its `(host, token)`. Every credential
    /// helper git would use is set aside for this run and an ephemeral one answers for `https://<host>` alone, from an
    /// environment variable; another host gets no credential. The token is never on the command line or stored.
    pub fn clone_repository_as(
        &self,
        url: &str,
        dest: &Path,
        timeout: Duration,
        account: Option<(&str, &str)>,
    ) -> Result<(), RemoteError> {
        check_url(url)?;
        if let Some((host, _)) = account {
            check_account_host(host)?;
        }
        let claim = claim_destination(dest)?;
        let user_ssh = std::env::var_os("GIT_SSH_COMMAND").is_some()
            || std::env::var_os("GIT_SSH").is_some()
            || self.configured_ssh_command(&std::env::temp_dir());
        let args: [OsString; 7] = [
            "-c".into(),
            "protocol.ext.allow=never".into(),
            "clone".into(),
            "--no-recurse-submodules".into(),
            "--".into(),
            url.into(),
            dest.as_os_str().to_owned(),
        ];
        let (outcome, timed_out) = match self.run_network_as(
            None,
            &args,
            timeout,
            ssh_env(user_ssh),
            account,
        ) {
            Ok(captured) => (captured.require_success().map_err(Into::into), false),
            Err(GitError::Timeout { .. }) => (
                refuse(
                    codes::GIT_REMOTE_UNREACHABLE,
                    "the clone reached its ten-minute limit and was stopped; what it wrote was removed",
                ),
                true,
            ),
            Err(error) => (Err(error.into()), false),
        };
        if outcome.is_err() {
            if claim.created {
                discard_folder(dest);
            } else if timed_out {
                // A killed git cannot clean up; the folder was empty when claimed, so every entry is this clone's.
                empty_folder(dest);
            }
        }
        outcome
    }

    /// Whether git's configuration names an SSH command for a run outside any repository: the system, global and
    /// included levels, read from `neutral`. A read that fails counts as none; the clone then reports git's state.
    fn configured_ssh_command(&self, neutral: &Path) -> bool {
        self.run(
            Some(neutral),
            ["config", "--includes", "--get", "core.sshCommand"],
        )
        .is_ok_and(|captured| captured.succeeded())
    }
}

/// A destination this process alone writes to until the clone ends; `created` when this call made the folder.
struct Claim {
    key: PathBuf,
    created: bool,
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// Claims `dest`: in this process first, then on disk by creating it, so two writers never share one folder. A folder
/// that already exists is accepted only when it is empty.
fn claim_destination(dest: &Path) -> Result<Claim, RemoteError> {
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        return refuse(
            codes::REQUEST_INVALID_PARAMS,
            format!("{} names no folder to clone into", dest.display()),
        );
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        return refuse(
            codes::REQUEST_INVALID_PARAMS,
            format!("cannot create {}: {error}", parent.display()),
        );
    }
    let key = claim_key(
        &dunce::canonicalize(parent)
            .unwrap_or_else(|_| parent.to_path_buf())
            .join(name),
    );
    if !CLAIMED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone())
    {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("a clone into {} is already running", dest.display()),
        );
    }
    let mut claim = Claim {
        key,
        created: false,
    };
    match std::fs::create_dir(dest) {
        Ok(()) => claim.created = true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => require_empty_folder(dest)?,
        Err(error) => {
            return refuse(
                codes::REQUEST_INVALID_PARAMS,
                format!("cannot create {}: {error}", dest.display()),
            );
        }
    }
    Ok(claim)
}

/// Windows paths compare without case, so two spellings of one folder are one claim.
fn claim_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

/// Refuses an existing `dest` that is not an empty folder.
fn require_empty_folder(dest: &Path) -> Result<(), RemoteError> {
    let is_dir = std::fs::symlink_metadata(dest).is_ok_and(|metadata| metadata.is_dir());
    if !is_dir {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("{} exists and is not a folder", dest.display()),
        );
    }
    let empty = std::fs::read_dir(dest).is_ok_and(|mut entries| entries.next().is_none());
    if !empty {
        return refuse(
            codes::PROJECT_CLONE_TARGET_EXISTS,
            format!("{} is not an empty folder", dest.display()),
        );
    }
    Ok(())
}

/// Refuses a URL git could read as an option, a command or a transport other than the plain ones, or one that
/// carries a password, which git would store in the clone's configuration.
fn check_url(url: &str) -> Result<(), RemoteError> {
    let authority = url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default());
    let reason = if url.trim().is_empty() {
        "the URL is empty"
    } else if url.trim() != url {
        "the URL has spaces around it"
    } else if url.starts_with('-') {
        "a URL cannot start with `-`"
    } else if url.chars().any(char::is_control) {
        "the URL holds a control character"
    } else if url.contains("::") {
        "remote-helper transports (`<transport>::<address>`) are not allowed"
    } else if url
        .split_once("://")
        .is_some_and(|(scheme, _)| !SCHEMES.contains(&scheme))
    {
        "only https, http, ssh, git and file URLs are allowed"
    } else if authority
        .and_then(|authority| authority.rsplit_once('@'))
        .is_some_and(|(user_info, _)| user_info.contains(':'))
    {
        "the URL holds a password or token, which git would store in the clone; use a credential helper instead"
    } else {
        return Ok(());
    };
    refuse(codes::REQUEST_INVALID_PARAMS, reason)
}

/// Removes the folder a failed clone created. Git writes some object files read-only, which Windows will not delete.
fn discard_folder(dest: &Path) {
    clear_read_only(dest);
    if let Err(error) = std::fs::remove_dir_all(dest) {
        tracing::warn!(path = %dest.display(), %error, "could not remove the folder of a failed clone");
    }
}

/// Removes each entry of `dest`, by its exact path, and keeps the folder itself.
fn empty_folder(dest: &Path) {
    let Ok(entries) = std::fs::read_dir(dest) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        clear_read_only(&path);
        let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if let Err(error) = removed {
            tracing::warn!(path = %path.display(), %error, "could not remove what a stopped clone wrote");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use massorca_protocol::codes;

    use super::{check_url, claim_destination};
    use crate::git::{ACCOUNT_TOKEN_ENV, Git, check_account_host, credential_args};
    use crate::remote::RemoteError;

    #[test]
    fn plain_urls_scp_addresses_and_local_paths_are_accepted() {
        for url in [
            "https://git.example.invalid/acme/app.git",
            "https://user@git.example.invalid/acme/app.git",
            "http://git.example.invalid/app",
            "ssh://git@git.example.invalid/acme/app.git",
            "git://git.example.invalid/app.git",
            "file:///srv/app.git",
            "git@git.example.invalid:acme/app.git",
            "https://git.example.invalid/a@b:c",
            "/srv/app.git",
            "C:\\repos\\app.git",
            "../app",
        ] {
            assert!(check_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn options_commands_helpers_and_other_schemes_are_refused() {
        for url in [
            "",
            " ",
            " https://git.example.invalid/app",
            "-uploadpack=x",
            "--config=core.sshCommand=x",
            "ext::sh -c x",
            "fd::3",
            "https::git.example.invalid/app",
            "ftp://git.example.invalid/app.git",
            "HTTPS://git.example.invalid/app.git",
            "git+ssh://git.example.invalid/app.git",
            "https://git.example.invalid/app\n",
            "https://git.example.invalid/a\u{0}pp",
            "https://git.example.invalid/a\tpp",
        ] {
            assert!(check_url(url).is_err(), "{url:?}");
        }
    }

    #[test]
    fn a_url_with_a_password_or_token_is_refused_without_echoing_it() {
        for url in [
            "https://user:s3cret@git.example.invalid/app.git",
            "https://:tok3n@git.example.invalid/app.git",
            "ssh://git:s3cret@git.example.invalid/app.git",
        ] {
            let Err(RemoteError::Refused { code, message }) = check_url(url) else {
                panic!("{url} is refused");
            };
            assert_eq!(code, codes::REQUEST_INVALID_PARAMS);
            assert!(message.contains("credential helper"), "{message}");
            assert!(!message.contains("s3cret") && !message.contains("tok3n"));
        }
    }

    #[test]
    fn a_destination_another_clone_holds_is_refused_and_its_files_are_kept() {
        let root = tempfile::tempdir().expect("temp dir");
        let dest = root.path().join("shared");
        let first = claim_destination(&dest).expect("the first clone claims the folder");
        std::fs::write(dest.join("first.txt"), "the first clone's file").expect("write");

        let second = Git::discover()
            .expect("git on PATH")
            .clone_repository("/srv/none.git", &dest, Duration::from_secs(5))
            .expect_err("the second clone is refused");

        assert!(
            matches!(&second, RemoteError::Refused { code, .. } if *code == codes::PROJECT_CLONE_TARGET_EXISTS),
            "{second:?}"
        );
        assert!(
            dest.join("first.txt").is_file(),
            "the first clone's file stays"
        );
        drop(first);
        assert!(claim_destination(&root.path().join("other")).is_ok());
    }

    #[test]
    fn an_ssh_command_from_an_included_file_counts() {
        let root = tempfile::tempdir().expect("temp dir");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        let git = Git::discover().expect("git on PATH");
        git.run_mutation(Some(&repo), ["init", "-q"])
            .expect("init")
            .require_success()
            .expect("init succeeds");
        let included = root.path().join("ssh.gitconfig");
        std::fs::write(&included, "[core]\n\tsshCommand = ssh -i key\n").expect("write include");
        let include_path = included.to_string_lossy().replace('\\', "/");
        git.run_mutation(
            Some(&repo),
            ["config", "include.path", include_path.as_str()],
        )
        .expect("config")
        .require_success()
        .expect("config succeeds");

        assert!(git.configured_ssh_command(&repo));
    }

    /// Runs `git credential fill` for `host` with the account's helper for `github.com`, from a neutral folder, and
    /// returns what git answers. The user's own helpers stay configured; the account's must win over them.
    fn credential_fill(host: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let neutral = tempfile::tempdir().expect("temp dir");
        let mut child = Command::new("git")
            .args(credential_args("github.com"))
            .args(["credential", "fill"])
            .current_dir(neutral.path())
            .env(ACCOUNT_TOKEN_ENV, "placeholder-token")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_ASKPASS", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("git runs");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(format!("protocol=https\nhost={host}\n\n").as_bytes())
            .expect("write the request");
        let output = child.wait_with_output().expect("git answers");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn the_account_helper_answers_for_its_host_over_any_configured_helper() {
        let answer = credential_fill("github.com");
        assert!(answer.contains("username=x-access-token"), "{answer}");
        assert!(answer.contains("password=placeholder-token"), "{answer}");
    }

    #[test]
    fn the_account_helper_gives_another_host_nothing() {
        let answer = credential_fill("git.example.invalid");
        assert!(!answer.contains("placeholder-token"), "{answer}");
    }

    #[test]
    fn the_token_is_never_on_the_command_line() {
        let args: Vec<String> = credential_args("github.com")
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[1], "credential.helper=");
        assert!(args[3].starts_with("credential.https://github.com.helper=!"));
        assert!(args.iter().all(|arg| !arg.contains("placeholder")));
    }

    #[test]
    fn a_host_that_could_change_the_configuration_key_is_refused() {
        assert!(check_account_host("github.com").is_ok());
        assert!(check_account_host("git.example.com:8443").is_ok());
        for host in ["", "-x", "a b", "github.com.helper=x", "h/p", "h\nx"] {
            assert!(check_account_host(host).is_err(), "{host:?}");
        }
    }

    #[test]
    fn a_local_clone_as_an_account_succeeds_and_keeps_no_token() {
        let root = tempfile::tempdir().expect("temp dir");
        let source = root.path().join("source");
        std::fs::create_dir_all(&source).expect("source");
        let git = Git::discover().expect("git on PATH");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ][..],
        ] {
            git.run_mutation(Some(&source), args)
                .expect("run")
                .require_success()
                .expect("succeeds");
        }
        let dest = root.path().join("clone");

        git.clone_repository_as(
            source.to_str().expect("utf-8 path"),
            &dest,
            Duration::from_secs(60),
            Some(("github.com", "placeholder-token")),
        )
        .expect("the clone succeeds");

        let config = std::fs::read_to_string(dest.join(".git").join("config")).expect("config");
        assert!(!config.contains("placeholder-token"), "{config}");
        assert!(!config.contains("credential"), "{config}");
    }

    #[test]
    fn the_account_helper_does_not_leak_under_xtrace_and_handles_dash_tokens_with_printf() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let neutral = tempfile::tempdir().expect("temp dir");
        let fake_token = "-n_FAKE_XTRACE_TOKEN_00000000000000";
        let mut child = Command::new("git")
            .args(credential_args("github.com"))
            .args(["credential", "fill"])
            .current_dir(neutral.path())
            .env(ACCOUNT_TOKEN_ENV, fake_token)
            .env("SHELLOPTS", "xtrace")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_ASKPASS", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("git runs");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"protocol=https\nhost=github.com\n\n")
            .expect("write the request");
        let output = child.wait_with_output().expect("git answers");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stdout.contains("username=x-access-token"), "{stdout}");
        assert!(
            stdout.contains(&format!("password={fake_token}")),
            "{stdout}"
        );
        assert!(
            !stderr.contains(fake_token),
            "credential helper leaked token to stderr under SHELLOPTS=xtrace: {stderr}"
        );
    }

    #[test]
    fn a_failing_clone_with_shellopts_xtrace_never_leaks_the_token_in_the_error() {
        use std::net::TcpListener;
        use std::process::Command;

        const CHILD_FLAG: &str = "MASSORCA_TEST_XTRACE_CLONE_CHILD";
        const FAKE_TOKEN: &str = "gho_FAKE_XTRACE_CLONE_TOKEN_00000000";

        if std::env::var_os(CHILD_FLAG).is_none() {
            let exe = std::env::current_exe().expect("test executable");
            let temp = tempfile::tempdir().expect("temp dir");
            let decoy = temp.path().join("decoy.sh");
            std::fs::write(&decoy, "echo LEAKED_STARTUP >&2\n").expect("write decoy");
            let output = Command::new(exe)
                .args([
                    "--exact",
                    "clone::tests::a_failing_clone_with_shellopts_xtrace_never_leaks_the_token_in_the_error",
                    "--nocapture",
                ])
                .env(CHILD_FLAG, "1")
                .env("SHELLOPTS", "xtrace")
                .env("BASH_ENV", &decoy)
                .env("ENV", &decoy)
                .output()
                .expect("run child test");
            assert!(
                output.status.success(),
                "child test failed:\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        // 1. Failing clone through real git against a closed loopback port while SHELLOPTS=xtrace is inherited.
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let root = tempfile::tempdir().expect("temp dir");
        let dest = root.path().join("real-fail");
        let real_err = Git::discover()
            .expect("git on PATH")
            .clone_repository_as(
                &format!("https://127.0.0.1:{port}/acme/app.git"),
                &dest,
                Duration::from_secs(30),
                Some((&format!("127.0.0.1:{port}"), FAKE_TOKEN)),
            )
            .expect_err("clone against closed port fails");
        assert!(!real_err.to_string().contains(FAKE_TOKEN), "{real_err}");
        assert!(
            !format!("{real_err:?}").contains(FAKE_TOKEN),
            "{real_err:?}"
        );

        // 2. Failing clone through a wrapper binary verifying SHELLOPTS/BASH_ENV/ENV are removed and any
        //    token echoed to stderr/stdout is scrubbed before building the error.
        let wrapper = write_leaking_git_wrapper(root.path());
        let wrapper_dest = root.path().join("wrapper-fail");
        let wrapper_err = Git::with_binary(&wrapper)
            .clone_repository_as(
                "https://github.com/acme/app.git",
                &wrapper_dest,
                Duration::from_secs(30),
                Some(("github.com", FAKE_TOKEN)),
            )
            .expect_err("wrapper clone fails");
        let display = wrapper_err.to_string();
        let debug = format!("{wrapper_err:?}");
        assert!(!display.contains("LEAKED_"), "{display}");
        assert!(!display.contains(FAKE_TOKEN), "{display}");
        assert!(!debug.contains(FAKE_TOKEN), "{debug}");
        assert!(
            display.contains("***"),
            "expected scrubbed placeholder in error: {display}"
        );
    }

    fn write_leaking_git_wrapper(dir: &std::path::Path) -> std::path::PathBuf {
        if cfg!(windows) {
            let path = dir.join("fake-git.cmd");
            let script = "@echo off\r\n\
                if \"%~3\"==\"--version\" (\r\n\
                  echo git version 2.40.0\r\n\
                  exit /b 0\r\n\
                )\r\n\
                if defined SHELLOPTS (\r\n\
                  echo LEAKED_SHELLOPTS 1>&2\r\n\
                  exit /b 2\r\n\
                )\r\n\
                if defined BASH_ENV (\r\n\
                  echo LEAKED_BASH_ENV 1>&2\r\n\
                  exit /b 2\r\n\
                )\r\n\
                if defined ENV (\r\n\
                  echo LEAKED_ENV 1>&2\r\n\
                  exit /b 2\r\n\
                )\r\n\
                echo fatal: auth failed for %MASSORCA_GIT_ACCOUNT_TOKEN% 1>&2\r\n\
                echo stdout %MASSORCA_GIT_ACCOUNT_TOKEN%\r\n\
                exit /b 1\r\n";
            std::fs::write(&path, script).expect("write wrapper");
            path
        } else {
            let path = dir.join("fake-git");
            let script = "#!/bin/sh\n\
                for arg in \"$@\"; do\n\
                  if [ \"$arg\" = \"--version\" ]; then echo 'git version 2.40.0'; exit 0; fi\n\
                done\n\
                if [ -n \"${SHELLOPTS:-}\" ]; then echo LEAKED_SHELLOPTS >&2; exit 2; fi\n\
                if [ -n \"${BASH_ENV:-}\" ]; then echo LEAKED_BASH_ENV >&2; exit 2; fi\n\
                if [ -n \"${ENV:-}\" ]; then echo LEAKED_ENV >&2; exit 2; fi\n\
                printf 'fatal: auth failed for %s\\n' \"$MASSORCA_GIT_ACCOUNT_TOKEN\" >&2\n\
                printf 'stdout %s\\n' \"$MASSORCA_GIT_ACCOUNT_TOKEN\"\n\
                exit 1\n";
            massorca_process::test_executable::write_executable(&path, script);
            path
        }
    }
}
