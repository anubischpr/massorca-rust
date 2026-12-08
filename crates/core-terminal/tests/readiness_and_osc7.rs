//! Integration tests for OSC 7 cwd tracking and the startup readiness barrier (TERM-11).

mod manager_support;

use std::path::Path;
use std::time::Duration;

use manager_support::{Managed, TIMEOUT, line, shell, spec, wait_until, watch};
use massorca_core_terminal::{
    ReadinessState, ReadySignal, ReadyWait, ShellChoice, StartupBarrier, StartupSpec,
};

fn fixture_shell(dir: &Path, name: &str, windows_body: &str, unix_body: &str) -> ShellChoice {
    if cfg!(windows) {
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(&path, windows_body.replace('\n', "\r\n")).expect("write .cmd fixture");
        ShellChoice {
            program: "cmd.exe".to_owned(),
            args: vec!["/d".to_owned(), "/c".to_owned(), path.display().to_string()],
        }
    } else {
        let path = dir.join(format!("{name}.sh"));
        std::fs::write(&path, unix_body).expect("write .sh fixture");
        ShellChoice {
            program: "sh".to_owned(),
            args: vec![path.display().to_string()],
        }
    }
}

fn file_uri_for(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://localhost{raw}")
    } else {
        format!("file:///{raw}")
    }
}

#[tokio::test]
async fn osc7_updates_tracked_terminal_cwd_across_manager_views() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub1 = dir.path().join("sub one");
    let sub2 = dir.path().join("sub_two");
    std::fs::create_dir_all(&sub1).expect("sub1");
    std::fs::create_dir_all(&sub2).expect("sub2");

    let uri1 = file_uri_for(&sub1).replace(' ', "%20");
    let uri2 = file_uri_for(&sub2);
    let osc1_file = dir.path().join("osc1.bin");
    let osc2_file = dir.path().join("osc2.bin");
    std::fs::write(&osc1_file, format!("\x1b]7;{uri1}\x07")).expect("write osc1");
    std::fs::write(&osc2_file, format!("\x1b]7;{uri2}\x1b\\")).expect("write osc2");

    let win = format!(
        "@echo off\n\
         type \"{}\"\n\
         echo STEP1_DONE\n\
         set /p go=\n\
         type \"{}\"\n\
         echo STEP2_DONE\n\
         set /p done=\n",
        osc1_file.display(),
        osc2_file.display()
    );
    let unix = format!(
        "cat '{}'\n\
         printf 'STEP1_DONE\\n'\n\
         IFS= read -r go\n\
         cat '{}'\n\
         printf 'STEP2_DONE\\n'\n\
         IFS= read -r done\n",
        osc1_file.display(),
        osc2_file.display()
    );

    let manager = Managed::new();
    let mut create = spec("ws-osc7", dir.path());
    create.shell = Some(fixture_shell(dir.path(), "osc7", &win, &unix));
    let info = manager.create(create).expect("create");
    assert_eq!(info.cwd, dir.path().display().to_string());

    let mut watcher = watch(&manager, &info.id, None).await;
    watcher.wait_for_text("STEP1_DONE").await;

    let expected1 = sub1.display().to_string();
    assert_eq!(manager.get(&info.id).expect("get").cwd, expected1);
    assert_eq!(manager.list(Some("ws-osc7"))[0].cwd, expected1);
    assert_eq!(manager.inventory(Some("ws-osc7"))[0].info.cwd, expected1);

    manager.input(&info.id, &line("next")).expect("send go");
    watcher.wait_for_text("STEP2_DONE").await;

    let expected2 = sub2.display().to_string();
    assert_eq!(manager.get(&info.id).expect("get").cwd, expected2);

    manager.input(&info.id, &line("exit")).expect("send done");
}

#[tokio::test]
async fn startup_barrier_holds_startup_command_and_queued_input_until_ready_signal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let flag = dir.path().join("ready.flag");
    let marker_file = dir.path().join("ready.bin");
    // Use CSI ?2004h (bracketed paste enable), forwarded by both Unix PTY and Windows ConPTY.
    std::fs::write(&marker_file, b"\x1b[?2004h").expect("write ready marker");

    let win = format!(
        "@echo off\n\
         echo BOOTING\n\
         :wait\n\
         if not exist \"{}\" goto wait\n\
         type \"{}\"\n\
         echo READY_SENT\n\
         set /p first=\n\
         echo FIRST:%first%\n\
         set /p second=\n\
         echo SECOND:%second%\n",
        flag.display(),
        marker_file.display()
    );
    let unix = format!(
        "printf 'BOOTING\\n'\n\
         while [ ! -f '{}' ]; do :; done\n\
         cat '{}'\n\
         printf 'READY_SENT\\n'\n\
         IFS= read -r first\n\
         printf 'FIRST:%s\\n' \"$first\"\n\
         IFS= read -r second\n\
         printf 'SECOND:%s\\n' \"$second\"\n",
        flag.display(),
        marker_file.display()
    );

    let manager = Managed::new();
    let mut create = spec("ws-ready", dir.path());
    create.shell = Some(fixture_shell(dir.path(), "ready", &win, &unix));
    let startup = StartupSpec {
        bytes: line("startup-cmd"),
        barrier: StartupBarrier::WaitForSignal,
        timeout: Some(Duration::from_secs(10)),
    };
    let info = manager
        .create_with_startup(create, Some(startup))
        .expect("create_with_startup");

    // User input arriving before readiness must queue behind the held startup command.
    manager
        .input(&info.id, &line("queued-user"))
        .expect("queued input");

    let mut watcher = watch(&manager, &info.id, None).await;
    watcher.wait_for_text("BOOTING").await;
    assert_eq!(
        manager.readiness(&info.id).expect("readiness"),
        ReadinessState::Pending
    );

    std::fs::write(&flag, b"go").expect("create ready flag");
    let wait = manager
        .wait_for_ready(&info.id, TIMEOUT)
        .expect("wait_for_ready");
    assert_eq!(wait, ReadyWait::Ready(ReadySignal::BracketedPaste));
    assert_eq!(
        manager.readiness(&info.id).expect("readiness"),
        ReadinessState::Ready(ReadySignal::BracketedPaste)
    );

    watcher.wait_for_text("FIRST:startup-cmd").await;
    watcher.wait_for_text("SECOND:queued-user").await;
}

#[tokio::test]
async fn startup_barrier_flushes_held_command_when_readiness_times_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let win = "@echo off\nset /p first=\necho TIMED_OUT_GOT:%first%\n";
    let unix = "IFS= read -r first\nprintf 'TIMED_OUT_GOT:%s\\n' \"$first\"\n";

    let manager = Managed::new();
    let mut create = spec("ws-timeout", dir.path());
    create.shell = Some(fixture_shell(dir.path(), "timeout", win, unix));
    let startup = StartupSpec {
        bytes: line("fallback-cmd"),
        barrier: StartupBarrier::WaitForSignal,
        timeout: Some(Duration::from_millis(120)),
    };
    let info = manager
        .create_with_startup(create, Some(startup))
        .expect("create_with_startup");

    let mut watcher = watch(&manager, &info.id, None).await;
    let wait = manager
        .wait_for_ready(&info.id, TIMEOUT)
        .expect("wait_for_ready");
    assert_eq!(wait, ReadyWait::TimedOut);
    assert_eq!(
        manager.readiness(&info.id).expect("readiness"),
        ReadinessState::TimedOut
    );
    watcher.wait_for_text("TIMED_OUT_GOT:fallback-cmd").await;
}

#[tokio::test]
async fn unsupported_shell_delivers_startup_command_immediately() {
    let dir = tempfile::tempdir().expect("tempdir");
    let manager = Managed::new();
    let create = spec("ws-auto", dir.path());
    let startup = StartupSpec::new(line("echo AUTO_IMMEDIATE"));
    let info = manager
        .create_with_startup(create, Some(startup))
        .expect("create_with_startup");

    assert_eq!(
        manager.readiness(&info.id).expect("readiness"),
        ReadinessState::Unsupported
    );
    assert_eq!(
        manager
            .wait_for_ready(&info.id, Duration::from_millis(50))
            .expect("wait_for_ready"),
        ReadyWait::Unsupported
    );

    let mut watcher = watch(&manager, &info.id, None).await;
    watcher.wait_for_text("AUTO_IMMEDIATE").await;
    wait_until("shell alive before exit", || manager.get(&info.id).is_ok());
    let _ = shell();
}
