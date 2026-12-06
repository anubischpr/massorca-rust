//! Windows integration tests for host relocation, detached breakaway spawn, and per-PTY job
//! containment without `JOB_OBJECT_LIMIT_BREAKAWAY_OK` (decision 0241).
#![cfg(windows)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use massorca_core_terminal::EnvValue;
use massorca_core_terminal::host::windows_relocate::{
    prune_unused_runtime_dirs, runtime_root, stage_host_binary,
};
use massorca_core_terminal::pty::{PtySize, SpawnSpec, spawn as spawn_pty};
use massorca_core_terminal::shell::{EnvSnapshot, TerminalEnv, build_environment};
use massorca_profile::{Profile, create_home};

const ROLE: &str = "MASSORCA_WIN_HOST_JOB_ROLE";
const DIR: &str = "MASSORCA_WIN_HOST_JOB_DIR";
const TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(25);
const T1: &str =
    "relocation_stages_reuses_refuses_links_and_allows_original_replacement_while_host_runs";
const T2: &str = "host_survives_service_process_exit_and_job_close_when_breakaway_allowed";
const T3: &str = "pty_child_cannot_break_away_and_is_killed_with_pty";

fn eventually<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(val) = probe() {
            return val;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL);
    }
}

fn alive(pid: u32) -> bool {
    massorca_host_stats::processes()
        .processes
        .iter()
        .any(|p| p.pid == pid)
}

fn role_cmd(exe: &Path, test: &str, role: &str, dir: &Path) -> Command {
    let mut cmd = massorca_process::command(exe);
    cmd.args([test, "--exact", "--test-threads=1"])
        .env(ROLE, role)
        .env(DIR, dir);
    cmd
}

fn env_dir() -> PathBuf {
    PathBuf::from(std::env::var(DIR).expect("dir"))
}

fn wait_stop(dir: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !dir.join("stop").exists() && Instant::now() < deadline {
        thread::sleep(POLL);
    }
}

fn read_pid(path: &Path) -> u32 {
    eventually("pid", || fs::read_to_string(path).ok()?.trim().parse().ok())
}

#[test]
fn relocation_stages_reuses_refuses_links_and_allows_original_replacement_while_host_runs() {
    if std::env::var(ROLE).as_deref() == Ok("hold_open") {
        let dir = env_dir();
        fs::write(dir.join("started"), std::process::id().to_string()).expect("started");
        wait_stop(&dir);
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let (home, install, sigs) = (
        tmp.path().join("h"),
        tmp.path().join("i"),
        tmp.path().join("s"),
    );
    create_home(&home).expect("home");
    for d in [&install, &sigs] {
        fs::create_dir_all(d).expect("dir");
    }
    let profile =
        Profile::resolve_with(Some(home), Some("win-job-test".into()), |_| None).expect("profile");
    let orig = install.join("massorca-test.exe");
    fs::copy(std::env::current_exe().expect("exe"), &orig).expect("copy");
    let first = stage_host_binary(&profile, &orig, "1.2.3").expect("first");
    assert!(!first.reused && first.runtime_dir.starts_with(runtime_root(&profile)));
    assert!(
        fs::symlink_metadata(&first.executable)
            .expect("meta")
            .permissions()
            .readonly()
    );
    assert!(
        stage_host_binary(&profile, &orig, "1.2.3")
            .expect("second")
            .reused
    );

    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).expect("outside");
    let name = first.runtime_dir.file_name().expect("d").to_string_lossy();
    let junction =
        runtime_root(&profile).join(format!("9.9.9-{}", name.rsplit('-').next().expect("h")));
    if massorca_process::command("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert_eq!(
            stage_host_binary(&profile, &orig, "9.9.9")
                .expect_err("j")
                .kind(),
            ErrorKind::InvalidData
        );
        let _ = fs::remove_dir(&junction);
    }

    let stale = runtime_root(&profile).join("0.0.1-deadbeef");
    fs::create_dir_all(&stale).expect("stale");
    fs::write(stale.join("massorca.exe"), b"old").expect("stale");
    let lock = fs::File::create(profile.dir().join("terminal-host.lock")).expect("lock");
    lock.try_lock().expect("hold");
    assert_eq!(
        prune_unused_runtime_dirs(&profile, &[]).expect("veto"),
        (0, 0)
    );
    drop(lock);
    assert_eq!(
        prune_unused_runtime_dirs(&profile, &[&first.runtime_dir]).expect("prune"),
        (1, 1)
    );
    assert!(!stale.exists());

    let mut child = role_cmd(&first.executable, T1, "hold_open", &sigs)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn");
    eventually("relocated started", || {
        sigs.join("started").exists().then_some(())
    });
    fs::rename(&orig, install.join("massorca-test.previous.exe")).expect("rename orig");
    fs::write(&orig, b"updated-binary").expect("replace orig");
    assert!(alive(child.id()));
    fs::write(sigs.join("stop"), b"1").expect("stop");
    assert!(eventually("relocated exits", || child.try_wait().ok().flatten()).success());
}

#[test]
fn host_survives_service_process_exit_and_job_close_when_breakaway_allowed() {
    let exe = std::env::current_exe().expect("exe");
    match std::env::var(ROLE).as_deref() {
        Ok("noop") => return,
        Ok("host") => {
            let dir = env_dir();
            fs::write(dir.join("host_pid"), std::process::id().to_string()).expect("pid");
            wait_stop(&dir);
            return;
        }
        Ok("svc") => {
            let dir = env_dir();
            eventually("go", || dir.join("go").exists().then_some(()));
            drop(
                massorca_process::spawn_detached_breakaway(&mut role_cmd(&exe, T2, "host", &dir))
                    .expect("spawn"),
            );
            eventually("host_pid", || dir.join("host_pid").exists().then_some(()));
            return;
        }
        _ => {}
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let sigs = tmp.path();
    let mut probe = role_cmd(&exe, T2, "noop", sigs);
    massorca_process::creation_flags(&mut probe, massorca_process::CREATE_BREAKAWAY_FROM_JOB);
    let breakaway_ok = probe.status().is_ok_and(|s| s.success());

    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close().limit_breakaway_ok();
    let job = win32job::Job::create_with_limit_info(&limits).expect("service job");
    let mut svc = role_cmd(&exe, T2, "svc", sigs).spawn().expect("service");
    let assigned = job.assign_process(svc.as_raw_handle() as isize);
    fs::write(sigs.join("go"), b"1").expect("go");
    assert!(eventually("service exits", || svc.try_wait().ok().flatten()).success());

    let host_pid = read_pid(&sigs.join("host_pid"));
    assert!(alive(host_pid), "host must survive service exit");
    if assigned.is_ok() && breakaway_ok {
        drop(job);
        thread::sleep(Duration::from_millis(150));
        assert!(alive(host_pid), "host must survive service job close");
    }
    fs::write(sigs.join("stop"), b"1").expect("stop");
    eventually("host exits", || (!alive(host_pid)).then_some(()));
}

#[test]
fn pty_child_cannot_break_away_and_is_killed_with_pty() {
    let exe = std::env::current_exe().expect("exe");
    match std::env::var(ROLE).as_deref() {
        Ok("gc") => {
            wait_stop(&env_dir());
            return;
        }
        Ok("pty") => {
            let dir = env_dir();
            eventually("go", || dir.join("go").exists().then_some(()));
            let mut cmd = role_cmd(&exe, T3, "gc", &dir);
            massorca_process::creation_flags(&mut cmd, massorca_process::CREATE_BREAKAWAY_FROM_JOB);
            assert_eq!(cmd.spawn().expect_err("breakaway").raw_os_error(), Some(5));
            fs::write(dir.join("denied"), b"ok").expect("marker");
            let gc =
                massorca_process::spawn_detached_breakaway(&mut role_cmd(&exe, T3, "gc", &dir))
                    .expect("fallback");
            fs::write(dir.join("gc_pid"), gc.id().to_string()).expect("pid");
            drop(gc);
            wait_stop(&dir);
            return;
        }
        _ => {}
    }

    let tmp = tempfile::tempdir().expect("tmp");
    let sigs = tmp.path();
    let extra = BTreeMap::from([
        (ROLE.into(), EnvValue::new("pty".into())),
        (
            DIR.into(),
            EnvValue::new(sigs.to_string_lossy().into_owned()),
        ),
    ]);
    let spawned = spawn_pty(&SpawnSpec {
        program: exe,
        args: vec![T3.into(), "--exact".into(), "--test-threads=1".into()],
        cwd: tmp.path().to_path_buf(),
        env: build_environment(
            &EnvSnapshot::current(),
            &TerminalEnv {
                terminal_id: "t",
                workspace_id: "w",
                service_version: "0.0.0-test",
                massorca_home: None,
                massorca_profile: None,
                extra: &extra,
            },
        ),
        size: PtySize {
            cols: 200,
            rows: 50,
        },
    })
    .expect("spawn PTY");
    let master = Arc::new(spawned.master);
    let mut reader = spawned.reader;
    let m2 = Arc::clone(&master);
    thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        while let Ok(n) = reader.read(&mut chunk)
            && n > 0
        {
            if chunk[..n].windows(4).any(|w| w == b"\x1b[6n") {
                let _ = m2.write_all(b"\x1b[1;1R");
            }
        }
    });
    let shell_pid = master.pid().expect("pid");
    fs::write(sigs.join("go"), b"1").expect("go");
    eventually("breakaway denied", || {
        if !alive(shell_pid) {
            spawned.tree.kill(None);
            panic!("pty child exited early");
        }
        sigs.join("denied").exists().then_some(())
    });
    let gc_pid = read_pid(&sigs.join("gc_pid"));
    eventually("gc in PTY tree", || {
        spawned.tree.members()?.into_iter().find(|p| *p == gc_pid)
    });
    assert!(alive(gc_pid));
    spawned.tree.kill(None);
    eventually("gc killed", || (!alive(gc_pid)).then_some(()));
    assert_eq!(spawned.tree.members(), Some(Vec::new()));
}
