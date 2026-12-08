//! Shared harness for the CLI tests.
//!
//! Every test gets a temporary home. It reaches the `massorca` child through that child's
//! environment only, and a `Sandbox` stops the services of the profiles it used when dropped,
//! including one autostarted so late that it comes up after its first stop.
//!
//! Child output goes to temporary files, not pipes: an autostarted service inherits the caller's
//! handles on Windows, and a pipe would then stay open until the service stops. The regression
//! test is `autostart_does_not_keep_the_callers_stdout_pipe_open` in `service_lifecycle.rs`.
#![allow(dead_code)] // each test binary uses a different subset of these helpers

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use assert_cmd::assert::Assert;
use massorca_cli::service::parent_watch::PARENT_PID_ENV;
use massorca_profile::Profile;
use massorca_server::SKILL_HOME_ENV;
use serde_json::Value;
use tempfile::TempDir;

/// Generous bounds: CI machines can be slow to start a service process.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const STOP_TIMEOUT: Duration = Duration::from_secs(60);
/// Covers a late service's own ten-second wait for a lock that nothing answers for (ADR 0003).
const RELEASE_TIMEOUT: Duration = Duration::from_secs(30);
pub const WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(100);

/// Variables a test must not inherit from the developer's shell. The vendor folder overrides would point a service at
/// the developer's real agent folders and conversations.
const CLEARED_ENV: [&str; 10] = [
    "MASSORCA_PROFILE",
    "MASSORCA_NO_AUTOSTART",
    "MASSORCA_LOG",
    "MASSORCA_HOST",
    "MASSORCA_LISTEN",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "GROK_HOME",
    "HERMES_HOME",
    "PI_CODING_AGENT_DIR",
];

/// The user home every service a test starts reads by default: a folder inside the test's home that nothing creates. On
/// Windows the platform home ignores `USERPROFILE`, so without this a service would read the real home. A test that needs
/// a user home sets `SKILL_HOME_ENV` itself.
pub const FAKE_USER_HOME: &str = "no-user-home";

/// The temporary folder inside each test's home. Commands get it as `TMP`, `TEMP` and `TMPDIR`, and the harness keeps its
/// own capture files there: the shared system temporary folder refused new files under load ("access denied").
pub const TEST_TEMP: &str = "tmp";
const TEMP_ENV: [&str; 3] = ["TMP", "TEMP", "TMPDIR"];

/// How many lines of a service log a failed run prints.
const SERVICE_LOG_TAIL_LINES: usize = 200;

/// The `massorca` binary with `home` on its environment and no profile flag. Its services keep vault keys in a file
/// inside the temporary profile, never in the developer's keyring.
pub fn massorca_in(home: &Path) -> Command {
    let mut command = massorca_process::command(assert_cmd::cargo::cargo_bin("massorca"));
    command.env("MASSORCA_HOME", home);
    command.env("MASSORCA_VAULT_PROTECTION", "file");
    for name in CLEARED_ENV {
        command.env_remove(name);
    }
    command.env(SKILL_HOME_ENV, home.join(FAKE_USER_HOME));
    let temp = test_temp(home);
    for name in TEMP_ENV {
        command.env(name, &temp);
    }
    // Vendor programs are searched on the service's own `PATH` alone (decision 0092), so no test finds this machine's vendor
    // CLIs through the registry's `Path`. A service started by this command inherits the setting.
    command.env("MASSORCA_VENDOR_PATH", "process");
    // Services this command starts stop once this test process is gone, even when its sandbox never drops.
    command.env(PARENT_PID_ENV, std::process::id().to_string());
    // Each start logs its phases (service start phases), so a slow start in CI says where its time went.
    command.env("MASSORCA_START_TIMING", "1");
    command
}

/// `home`'s temporary folder, created if missing.
fn test_temp(home: &Path) -> PathBuf {
    let temp = home.join(TEST_TEMP);
    fs::create_dir_all(&temp).expect("the test's temporary folder can be created");
    temp
}

/// An unnamed temporary file in the temporary folder of `command`'s test home, or the system one for a command with none.
fn temp_file_for(command: &Command) -> File {
    let home = command
        .get_envs()
        .find(|(name, _)| *name == "MASSORCA_HOME")
        .and_then(|(_, value)| value);
    match home {
        Some(home) => tempfile::tempfile_in(test_temp(Path::new(home))),
        None => tempfile::tempfile(),
    }
    .expect("a temporary file")
}

/// Runs `command` to completion with its stdout and stderr in temporary files, and returns its output.
/// Returns `None` after `timeout`, once the command has been killed.
pub fn capture(command: &mut Command, timeout: Duration) -> Option<Output> {
    capture_with(command, Stdio::null(), timeout)
}

/// `capture` with `stdin` as the command's standard input.
pub fn capture_with(command: &mut Command, stdin: Stdio, timeout: Duration) -> Option<Output> {
    let mut stdout = temp_file_for(command);
    let mut stderr = temp_file_for(command);
    let mut child = command
        .stdin(stdin)
        .stdout(stdout.try_clone().expect("stdout can be duplicated"))
        .stderr(stderr.try_clone().expect("stderr can be duplicated"))
        .spawn()
        .expect("the massorca process starts");

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().expect("the process can be polled") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(POLL);
    };
    Some(Output {
        status,
        stdout: read_back(&mut stdout),
        stderr: read_back(&mut stderr),
    })
}

fn read_back(file: &mut File) -> Vec<u8> {
    file.seek(SeekFrom::Start(0))
        .expect("the output file can be rewound");
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .expect("the output file can be read");
    bytes
}

/// Runs `command` to completion within `COMMAND_TIMEOUT` and returns its outcome for assertions.
pub fn execute(command: &mut Command) -> Assert {
    let output = capture(command, COMMAND_TIMEOUT)
        .unwrap_or_else(|| panic!("the command did not finish in time: {command:?}"));
    Assert::new(output)
}

/// Runs `command` with `input` on its standard input, to completion within `COMMAND_TIMEOUT`.
pub fn execute_with_stdin(command: &mut Command, input: &str) -> Assert {
    let mut stdin = temp_file_for(command);
    stdin
        .write_all(input.as_bytes())
        .expect("the input can be written");
    stdin
        .seek(SeekFrom::Start(0))
        .expect("the input can be rewound");
    let output = capture_with(command, Stdio::from(stdin), COMMAND_TIMEOUT)
        .unwrap_or_else(|| panic!("the command did not finish in time: {command:?}"));
    Assert::new(output)
}

/// A temporary home, and the profiles whose services it stops when dropped.
#[derive(Debug)]
pub struct Sandbox {
    _temp: TempDir,
    /// A private home below the temporary folder, which may be shared with other users (ADR 0073).
    home: PathBuf,
    profiles: RefCell<BTreeSet<String>>,
    /// Variables every command of this sandbox sets, besides the harness's own.
    env: RefCell<Vec<(String, String)>>,
}

impl Sandbox {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let home = temp.path().join("home");
        massorca_profile::create_home(&home).expect("a private home");
        Self {
            _temp: temp,
            home,
            profiles: RefCell::new(BTreeSet::new()),
            env: RefCell::new(Vec::new()),
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn profile_dir(&self, profile: &str) -> PathBuf {
        self.home().join("profiles").join(profile)
    }

    /// Registers `profile` so its service is stopped when the sandbox drops.
    pub fn track(&self, profile: &str) {
        self.profiles.borrow_mut().insert(profile.to_owned());
    }

    /// Sets `name` for every command this sandbox runs from now on.
    pub fn set_env(&self, name: &str, value: &str) {
        self.env
            .borrow_mut()
            .push((name.to_owned(), value.to_owned()));
    }

    /// Creates the root of `profile` private to its owner, as a service start does. Call it before a test writes into the
    /// profile: a folder made with `create_dir_all` takes the home's inherited access, and every later start then repairs
    /// the root, which the start pays for (ADR 0073).
    pub fn prepare_profile(&self, profile: &str) {
        let resolved = Profile::resolve_with(
            Some(self.home().to_path_buf()),
            Some(profile.to_owned()),
            |_| None,
        )
        .expect("the profile resolves");
        massorca_profile::create_root(&resolved).expect("the profile root");
    }

    /// Panics when the folder of `profile` exists but was not created private to its owner: a test wrote into it
    /// before its first command or [`Sandbox::prepare_profile`], so every later start would repair its access (ADR 0073).
    fn assert_profile_private(&self, profile: &str) {
        let dir = self.profile_dir(profile);
        if dir.exists() && !is_private_dir(&dir) {
            panic!(
                "profile folder {} was written before it was created private: call `Sandbox::prepare_profile` first (ADR 0073)",
                dir.display()
            );
        }
    }

    /// `massorca --profile <profile>` on this home.
    pub fn command(&self, profile: &str) -> Command {
        self.assert_profile_private(profile);
        self.track(profile);
        let mut command = massorca_in(self.home());
        command.arg("--profile").arg(profile);
        for (name, value) in self.env.borrow().iter() {
            command.env(name, value);
        }
        command
    }

    pub fn run(&self, profile: &str, args: &[&str]) -> Assert {
        let mut command = self.command(profile);
        command.args(args);
        let output = self.output_of(profile, &mut command, Stdio::null());
        self.settle(profile, args, output)
    }

    /// Runs a command built from [`Sandbox::command`] with extra settings, such as its own `PATH`. A failure names the
    /// tail of the service log, as [`Sandbox::run`] does; `args` are the arguments already on the command.
    pub fn run_prepared(&self, profile: &str, args: &[&str], command: &mut Command) -> Assert {
        let output = self.output_of(profile, command, Stdio::null());
        self.settle(profile, args, output)
    }

    /// Runs `args` with `input` as standard input, read from a file so no pipe outlives the command.
    pub fn run_with_input(&self, profile: &str, args: &[&str], input: &[u8]) -> Assert {
        let mut command = self.command(profile);
        command.args(args);
        let mut file = temp_file_for(&command);
        std::io::Write::write_all(&mut file, input).expect("stdin is written");
        file.seek(SeekFrom::Start(0)).expect("stdin can be rewound");
        let output = self.output_of(profile, &mut command, Stdio::from(file));
        self.settle(profile, args, output)
    }

    /// Runs `--json <args>`, which must succeed, and returns the document's `result`. A failure also names the tail of
    /// the profile's service log, so a start that was refused, failed or timed out explains itself.
    pub fn json_ok(&self, profile: &str, args: &[&str]) -> Value {
        let mut command = self.command(profile);
        command.args(with_json(args));
        let output = self.output_of(profile, &mut command, Stdio::null());
        let outcome = self
            .settle(profile, args, output)
            .try_success()
            .unwrap_or_else(|error| panic!("{error}"));
        single_document(&outcome)["result"].clone()
    }

    /// Runs `command` to completion. A timeout panics with the tail of the profile's service log.
    fn output_of(&self, profile: &str, command: &mut Command, stdin: Stdio) -> Output {
        capture_with(command, stdin, COMMAND_TIMEOUT).unwrap_or_else(|| {
            panic!(
                "the command did not finish in time: {command:?}\n{}",
                self.service_log_tail(profile)
            )
        })
    }

    /// The outcome of a run. A failed run that may have started the profile's service names the tail of that service's
    /// log in its failure message, so a start that was refused, failed or timed out explains itself. A run with
    /// `--no-autostart` starts nothing.
    fn settle(&self, profile: &str, args: &[&str], output: Output) -> Assert {
        let assert = Assert::new(output);
        if !assert.get_output().status.success() && !args.contains(&"--no-autostart") {
            return assert.append_context("service log", self.service_log_tail(profile));
        }
        assert
    }

    /// The last `SERVICE_LOG_TAIL_LINES` lines of the newest service log of `profile`, for a failure message.
    pub fn service_log_tail(&self, profile: &str) -> String {
        let logs = self.profile_dir(profile).join("logs");
        let newest = fs::read_dir(&logs)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("service.") && name.ends_with(".log"))
            })
            .max();
        let Some(path) = newest else {
            return format!("no service log in {}", logs.display());
        };
        let text = fs::read(&path)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let tail = &lines[lines.len().saturating_sub(SERVICE_LOG_TAIL_LINES)..];
        format!(
            "service log {} (last {} of {} lines):\n{}",
            path.display(),
            tail.len(),
            lines.len(),
            tail.join("\n")
        )
    }

    /// The result of `service status`.
    pub fn status(&self, profile: &str) -> Value {
        self.json_ok(profile, &["service", "status"])
    }

    /// Polls `service status` until `running` matches, and returns that status.
    pub fn wait_for_running(&self, profile: &str, running: bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let status = self.status(profile);
            if status["running"] == running {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "profile {profile}: running={running} was not reached; last status {status}"
            );
            thread::sleep(POLL);
        }
    }

    /// Starts `massorca service run` as a child process in the foreground, with output discarded.
    pub fn spawn_service(&self, profile: &str) -> ChildGuard {
        self.spawn_service_with(profile, &[], Stdio::null(), Stdio::null())
    }

    /// Starts `massorca service run <extra_args>` as a child process with the given stdout and stderr.
    pub fn spawn_service_with(
        &self,
        profile: &str,
        extra_args: &[&str],
        stdout: Stdio,
        stderr: Stdio,
    ) -> ChildGuard {
        self.assert_profile_private(profile);
        self.track(profile);
        let mut command = massorca_in(self.home());
        let child = command
            .args(["--profile", profile, "service", "run"])
            .args(extra_args)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .expect("the service process starts");
        ChildGuard(child)
    }
}

impl Sandbox {
    /// Runs `service stop` for `profile`, ignoring its outcome.
    fn stop_service(&self, profile: &str) {
        let mut command = massorca_in(self.home());
        command
            .arg("--profile")
            .arg(profile)
            .args(["service", "stop"]);
        let _ = capture(&mut command, STOP_TIMEOUT);
    }

    /// Stops a service of `profile` that came up after the first stop, killing it when it does not stop.
    #[cfg(not(target_os = "linux"))]
    fn stop_late_service(&self, profile: &str) {
        let dir = self.profile_dir(profile);
        if lock_is_held(&dir) {
            self.stop_service(profile);
        }
        if lock_is_held(&dir) {
            kill_recorded_service(&dir);
        }
    }

    /// Waits until no process of this sandbox serves or still starts a service of `profiles`. A process holds its
    /// profile directory as working directory and keeps files open in it, and Windows refuses to rename a directory
    /// in that state, so a successful rename proves the profile free.
    #[cfg(windows)]
    fn release(&self, profiles: &BTreeSet<String>, deadline: Instant) {
        for profile in profiles {
            let dir = self.profile_dir(profile);
            let released = dir.with_file_name(format!("{profile}.released"));
            loop {
                match std::fs::rename(&dir, &released) {
                    Ok(()) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                    Err(_) if Instant::now() >= deadline => break,
                    Err(_) => self.stop_late_service(profile),
                }
                thread::sleep(POLL);
            }
        }
    }

    /// Kills every process whose environment names this sandbox's home, which only processes it started carry.
    #[cfg(target_os = "linux")]
    fn release(&self, _profiles: &BTreeSet<String>, deadline: Instant) {
        loop {
            let pids = processes_in_home(self.home());
            if pids.is_empty() || Instant::now() >= deadline {
                return;
            }
            for pid in pids {
                kill(pid);
            }
            thread::sleep(POLL);
        }
    }

    /// Without a way to see a service that is still starting, only one that came up late is stopped.
    #[cfg(not(any(windows, target_os = "linux")))]
    fn release(&self, profiles: &BTreeSet<String>, _deadline: Instant) {
        for profile in profiles {
            self.stop_late_service(profile);
        }
    }
}

impl Drop for Sandbox {
    /// Stops the services of the profiles this sandbox used, then waits until none of them runs or still starts.
    /// Best effort, and it never panics: a test may have stopped the services already, and a panic here would abort
    /// the test run.
    fn drop(&mut self) {
        let profiles = std::mem::take(self.profiles.get_mut());
        for profile in &profiles {
            self.stop_service(profile);
            stop_terminal_host(self.home(), profile);
        }
        self.release(&profiles, Instant::now() + RELEASE_TIMEOUT);
    }
}

/// Whether `dir` is private to its owner the way the service makes a profile folder: owner-only access on Windows,
/// mode `0700` on Unix.
#[cfg(windows)]
fn is_private_dir(dir: &Path) -> bool {
    massorca_profile::has_owner_only_dacl(dir)
        .unwrap_or_else(|error| panic!("the access of {} cannot be read: {error}", dir.display()))
}

#[cfg(unix)]
fn is_private_dir(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    fs::metadata(dir).is_ok_and(|metadata| metadata.permissions().mode() & 0o777 == 0o700)
}

/// `true` while a process holds the service lock of the profile in `dir`.
fn lock_is_held(dir: &Path) -> bool {
    let Ok(file) = OpenOptions::new().read(true).open(dir.join("service.lock")) else {
        return false;
    };
    matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

/// `true` while a process holds the terminal-host lock of the profile in `dir`.
fn host_lock_is_held(dir: &Path) -> bool {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .open(dir.join("terminal-host.lock"))
    else {
        return false;
    };
    matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

/// Stops any lingering `terminal-host` for this sandbox's own profile on teardown so tests
/// that leave a live terminal/agent running do not stall or leak background processes.
fn stop_terminal_host(home: &Path, profile_name: &str) {
    let Ok(profile) = Profile::resolve_with(
        Some(home.to_path_buf()),
        Some(profile_name.to_owned()),
        |_| None,
    ) else {
        return;
    };
    let dir = profile.dir().to_path_buf();
    if !host_lock_is_held(&dir) {
        return;
    }
    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        rt.block_on(async {
            if let Ok(Ok(mut stream)) = tokio::time::timeout(
                Duration::from_secs(2),
                massorca_core_terminal::host::connect_authenticated_any_protocol(&profile),
            )
            .await
            {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    massorca_core_terminal::host::send_request(&mut stream, "shutdown"),
                )
                .await;
            }
        });
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while host_lock_is_held(&dir) && Instant::now() < deadline {
        thread::sleep(POLL);
    }
    #[cfg(not(target_os = "linux"))]
    if host_lock_is_held(&dir)
        && let Ok(manifest) = massorca_core_terminal::host::read_manifest(&profile)
    {
        kill(manifest.pid);
    }
}

/// Kills the process that the profile's `service.json` names. Only a pid this sandbox's own service recorded is trusted.
#[cfg(not(target_os = "linux"))]
fn kill_recorded_service(dir: &Path) {
    let pid = std::fs::read(dir.join("service.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|info| info["pid"].as_u64());
    if let Some(pid) = pid.and_then(|pid| u32::try_from(pid).ok()) {
        kill(pid);
    }
}

/// The processes, other than this one, whose environment sets `MASSORCA_HOME` to `home`.
#[cfg(target_os = "linux")]
fn processes_in_home(home: &Path) -> Vec<u32> {
    use std::os::unix::ffi::OsStrExt;

    let mut entry = b"MASSORCA_HOME=".to_vec();
    entry.extend_from_slice(home.as_os_str().as_bytes());
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    processes
        .filter_map(Result::ok)
        .filter_map(|process| process.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != std::process::id())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|environ| environ.split(|byte| *byte == 0).any(|var| var == entry))
        })
        .collect()
}

/// Kills the process `pid` by id, never by name.
#[cfg(unix)]
pub fn kill(pid: u32) {
    let _ = massorca_process::command("kill")
        .args(["-KILL", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Kills the process `pid` by id, never by name.
#[cfg(windows)]
pub fn kill(pid: u32) {
    let _ = massorca_process::command("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// A spawned child, killed when the guard drops unless it already exited.
#[derive(Debug)]
pub struct ChildGuard(Child);

impl ChildGuard {
    /// Waits for the child to exit on its own; fails after `WAIT`.
    pub fn wait_for_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.0.try_wait().expect("the child can be polled") {
                return status;
            }
            assert!(Instant::now() < deadline, "the child did not exit in time");
            thread::sleep(POLL);
        }
    }
}

impl ChildGuard {
    /// Guards a child the test spawned itself.
    pub fn new(child: Child) -> Self {
        Self(child)
    }

    /// Kills the child now, the way a killed test process dies: no destructor of its own runs.
    pub fn kill_now(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }

    /// `true` while the child has not exited.
    pub fn is_running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// `args` with `--json` in front.
pub fn with_json<'a>(args: &[&'a str]) -> Vec<&'a str> {
    std::iter::once("--json")
        .chain(args.iter().copied())
        .collect()
}

/// The stdout of a command, as text.
pub fn stdout_text(outcome: &Assert) -> String {
    String::from_utf8_lossy(&outcome.get_output().stdout).into_owned()
}

/// The stdout of a command parsed as its one JSON document; fails unless stdout is exactly one line of JSON.
pub fn single_document(outcome: &Assert) -> Value {
    let stdout = stdout_text(outcome);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "stdout must hold exactly one JSON document: {stdout:?}"
    );
    serde_json::from_str(lines[0])
        .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {stdout:?}"))
}

/// Calls `attempt` until it yields a value; fails with `what` after `WAIT`.
pub fn eventually<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = attempt() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL);
    }
}

/// Runs git in `dir` with a fixed identity; panics on failure. Returns stdout as text.
pub fn git(dir: &Path, args: &[&str]) -> String {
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
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Creates a git repository at `dir` with one commit that holds `README.md`.
pub fn git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("create repository dir");
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("write readme");
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-q", "-m", "initial"]);
}
