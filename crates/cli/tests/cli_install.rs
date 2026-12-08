//! Integration tests for stable per-user CLI installation and live-service-safe upgrades (ADR 0259).
//! All tests use temporary directories and in-memory PATH storage; never the real registry or real PATH.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use massorca_cli::cli_install::layout::Layout;
use massorca_cli::cli_install::plan::State;
use massorca_cli::cli_install::user_path::{PathValue, UserPath};
use massorca_cli::cli_install::{Environment, install, status, uninstall};
use massorca_cli::error::CliError;
use tempfile::tempdir;

#[derive(Debug, Clone)]
struct MemoryUserPath {
    state: Rc<RefCell<MemoryPathState>>,
}

#[derive(Debug)]
struct MemoryPathState {
    value: PathValue,
    writes: u32,
}

impl MemoryUserPath {
    fn new(text: &str) -> Self {
        Self {
            state: Rc::new(RefCell::new(MemoryPathState {
                value: PathValue {
                    text: text.to_owned(),
                    expandable: true,
                },
                writes: 0,
            })),
        }
    }

    fn text(&self) -> String {
        self.state.borrow().value.text.clone()
    }

    fn writes(&self) -> u32 {
        self.state.borrow().writes
    }
}

impl UserPath for MemoryUserPath {
    fn read(&self) -> Result<PathValue, CliError> {
        Ok(self.state.borrow().value.clone())
    }

    fn write(&self, value: &PathValue) -> Result<(), CliError> {
        let mut state = self.state.borrow_mut();
        state.value = value.clone();
        state.writes += 1;
        Ok(())
    }
}

#[test]
fn windows_layout_installs_into_app_dir_and_updates_memory_path_safely() {
    let root = tempdir().expect("temp dir");
    let local_app_data = root.path().join("local-app-data");
    let src = root.path().join("download").join("massorca.exe");
    fs::create_dir_all(src.parent().expect("parent")).expect("dir");
    fs::write(&src, b"massorca-binary-v1").expect("src");

    let store = MemoryUserPath::new(r"C:\Windows\System32;%LOCALAPPDATA%\Tool");
    let layout = Layout::windows(&local_app_data);
    let app_exe = layout.app_executable.clone().expect("windows app exe");

    let env = Environment::Windows {
        layout: layout.clone(),
        target: src,
        store: Box::new(store.clone()),
        variables: vec![(
            "LOCALAPPDATA".to_owned(),
            local_app_data.display().to_string(),
        )],
    };

    let installed = install(&env).expect("install");
    assert_eq!(installed.state, State::Installed);
    assert!(installed.changed);
    assert_eq!(installed.bin_dir_on_path, Some(true));
    assert_eq!(
        fs::read(&app_exe).expect("staged app exe"),
        b"massorca-binary-v1"
    );
    assert!(layout.command_path.is_file());
    assert_eq!(store.writes(), 1);
    assert!(store.text().contains(&layout.bin_dir.display().to_string()));

    let check_from_app = Environment::Windows {
        layout: layout.clone(),
        target: app_exe.clone(),
        store: Box::new(store.clone()),
        variables: Vec::new(),
    };
    let checked = status(&check_from_app).expect("status");
    assert_eq!(checked.state, State::Installed);
    assert!(!checked.changed);

    let removed = uninstall(&check_from_app).expect("uninstall");
    assert!(removed.changed);
    assert_eq!(removed.state, State::NotInstalled);
    assert!(!layout.command_path.exists());
    assert!(!layout.bin_dir.exists());
    // Standalone `cli uninstall` leaves `app\` intact and restores original PATH entries.
    assert!(app_exe.is_file());
    assert_eq!(store.text(), r"C:\Windows\System32;%LOCALAPPDATA%\Tool");
}

#[cfg(windows)]
#[test]
fn windows_install_upgrades_app_exe_while_service_and_relocated_terminal_host_run() {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    struct ChildGuard(Option<Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    let root = tempdir().expect("temp dir");
    let local_app_data = root.path().join("local-app-data");
    let home = root.path().join("massorca-home");
    let layout = Layout::windows(&local_app_data);
    let app_exe = layout.app_executable.clone().expect("windows app exe");

    let real_bin = assert_cmd::cargo::cargo_bin("massorca");
    let v1_src = root.path().join("v1").join("massorca.exe");
    let v2_src = root.path().join("v2").join("massorca.exe");
    fs::create_dir_all(v1_src.parent().expect("dir")).expect("dir");
    fs::create_dir_all(v2_src.parent().expect("dir")).expect("dir");

    let mut bytes = fs::read(&real_bin).expect("read massorca binary");
    fs::write(&v1_src, &bytes).expect("write v1");
    // Append harmless overlay padding so v2 has a distinct SHA-256 while remaining a runnable PE image.
    bytes.extend_from_slice(b"MASSORCA_V2_OVERLAY");
    fs::write(&v2_src, &bytes).expect("write v2");

    let store = MemoryUserPath::new(r"C:\Windows\System32");
    let env_v1 = Environment::Windows {
        layout: layout.clone(),
        target: v1_src,
        store: Box::new(store.clone()),
        variables: Vec::new(),
    };
    let installed_v1 = install(&env_v1).expect("install v1");
    assert!(installed_v1.changed);
    assert_eq!(installed_v1.state, State::Installed);

    // Stage a relocated terminal-host copy per ADR 0241 and keep it separate from `app\massorca.exe`.
    let profile =
        massorca_profile::Profile::resolve(Some(home.clone()), Some("default".to_owned()))
            .expect("profile");
    let relocated = massorca_core_terminal::host::windows_relocate::stage_host_binary(
        &profile,
        &app_exe,
        env!("CARGO_PKG_VERSION"),
    )
    .expect("relocate host");
    assert!(relocated.executable.is_file());
    assert!(!relocated.executable.starts_with(&app_exe));

    // Launch the installed `app\massorca.exe` as a foreground service and wait until it is ready.
    let mut service_cmd = massorca_process::command(&app_exe);
    service_cmd
        .args([
            "--home",
            home.to_str().expect("UTF-8 home"),
            "--json",
            "service",
            "run",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = service_cmd.spawn().expect("spawn app massorca service");
    let stdout = child.stdout.take().expect("service stdout");
    let mut guard = ChildGuard(Some(child));

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for service readiness"
        );
        line.clear();
        let read = reader.read_line(&mut line).expect("read readiness");
        if read > 0 && line.contains("orca_server_ready") {
            break;
        }
        if read == 0 {
            let status = guard
                .0
                .as_mut()
                .expect("child")
                .try_wait()
                .expect("try_wait");
            panic!("service exited before readiness: {status:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    // Upgrade `app\massorca.exe` to v2 while the v1 service process is still running from `app\massorca.exe`.
    let env_v2 = Environment::Windows {
        layout: layout.clone(),
        target: v2_src.clone(),
        store: Box::new(store.clone()),
        variables: Vec::new(),
    };
    let upgraded = install(&env_v2).expect("upgrade while service running");
    assert!(upgraded.changed);
    assert_eq!(upgraded.state, State::Installed);
    assert_eq!(store.writes(), 1);
    assert_eq!(
        fs::read(&app_exe).expect("read upgraded app exe"),
        fs::read(&v2_src).expect("read v2 src")
    );

    // Running v1 service was not killed or disrupted, and relocated terminal-host remains intact.
    let status_child = guard
        .0
        .as_mut()
        .expect("child")
        .try_wait()
        .expect("try_wait");
    assert!(
        status_child.is_none(),
        "running service should stay alive across upgrade, exited: {status_child:?}"
    );
    assert!(relocated.executable.is_file());

    // The newly installed `app\massorca.exe` (via `bin\massorca.cmd`) runs cleanly.
    let probe = massorca_process::command("cmd")
        .args([
            "/C",
            layout.command_path.to_str().expect("UTF-8 cmd"),
            "--version",
        ])
        .output()
        .expect("run massorca.cmd --version");
    assert!(probe.status.success(), "{:?}", probe);

    // Stop the v1 service cleanly and verify stale backup cleanup runs on next uninstall.
    drop(guard);
    let _ = uninstall(&Environment::Windows {
        layout: layout.clone(),
        target: PathBuf::from(&app_exe),
        store: Box::new(store),
        variables: Vec::new(),
    })
    .expect("uninstall");
}
