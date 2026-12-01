//! Bootstrap and uninstall against a scripted remote shell: order, payloads, redaction and errors (decision 0044).

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;

use massorca_core_remote::bootstrap::{
    BootstrapError, BootstrapPlan, BootstrapReport, DEFAULT_LISTEN, DEFAULT_OFFER_TTL_SECS,
    DEFAULT_REMOTE_DIR, HostTarget, POWERSHELL_PROBE, RemoteMachine, bootstrap, probe_machine,
    uninstall, uninstall_service, validate_listen,
};
use massorca_core_remote::ssh::{RemoteOutput, RemoteShell, SshError};
use tempfile::TempDir;

const EM_X86_64: u16 = 0x3E;
const EM_AARCH64: u16 = 0xB7;
const OFFER: &str = "mop1-TEST-OFFER-0001";

/// Records every command with its stdin and answers from a script.
struct FakeShell {
    calls: RefCell<Vec<(String, Option<Vec<u8>>)>>,
    answer: Box<dyn Fn(&str) -> RemoteOutput>,
}

impl FakeShell {
    fn new(answer: impl Fn(&str) -> RemoteOutput + 'static) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            answer: Box::new(answer),
        }
    }

    fn commands(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|(command, _)| command.clone())
            .collect()
    }

    fn stdin(&self, index: usize) -> Option<Vec<u8>> {
        self.calls.borrow()[index].1.clone()
    }
}

impl RemoteShell for FakeShell {
    fn run(&self, command: &str, stdin: Option<&[u8]>) -> Result<RemoteOutput, SshError> {
        self.calls
            .borrow_mut()
            .push((command.to_owned(), stdin.map(<[u8]>::to_vec)));
        Ok((self.answer)(command))
    }
}

/// A host whose transport fails before any command runs.
struct UnreachableHost;

impl RemoteShell for UnreachableHost {
    fn run(&self, _command: &str, _stdin: Option<&[u8]>) -> Result<RemoteOutput, SshError> {
        Err(SshError::Failed {
            status: 255,
            stderr: "Host key verification failed.".to_owned(),
        })
    }
}

fn ok(stdout: &str) -> RemoteOutput {
    RemoteOutput {
        status: 0,
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

fn fail(status: i32, stderr: &str) -> RemoteOutput {
    RemoteOutput {
        status,
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// A healthy x86_64 host whose service answers at once, in the `massorca --json` envelope.
fn healthy(command: &str) -> RemoteOutput {
    if command == "uname -sm" {
        ok("Linux x86_64\n")
    } else if command.contains("pair offer") {
        ok(&format!(
            r#"{{"ok":true,"result":{{"offer":"{OFFER}","expires_at_ms":1}}}}"#
        ))
    } else if command.contains("service status") {
        ok(r#"{"ok":true,"result":{"version":"0.9.0-test"}}"#)
    } else {
        ok("")
    }
}

/// An ELF header for `machine`, then a payload that must arrive unchanged.
fn elf(machine: u16) -> Vec<u8> {
    let mut bytes = vec![0_u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2; // 64-bit
    bytes[5] = 1; // little-endian
    bytes[6] = 1; // ELF version
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes.extend_from_slice(b"fake-massorca-payload");
    bytes
}

fn binary_in(dir: &TempDir, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join("massorca");
    fs::write(&path, bytes).expect("write the fake binary");
    path
}

fn plan(binary: PathBuf) -> BootstrapPlan {
    BootstrapPlan {
        binary,
        listen: vec!["tailscale".to_owned()],
        remote_dir: DEFAULT_REMOTE_DIR.to_owned(),
        device_name: "laptop".to_owned(),
        offer_ttl_secs: DEFAULT_OFFER_TTL_SECS,
    }
}

/// Runs bootstrap and returns its result with every progress line it printed.
fn run(
    shell: &dyn RemoteShell,
    plan: &BootstrapPlan,
) -> (Result<BootstrapReport, BootstrapError>, Vec<String>) {
    let mut lines = Vec::new();
    let result = bootstrap(shell, plan, &mut |line: &str| lines.push(line.to_owned()));
    (result, lines)
}

#[test]
fn defaults_match_the_decision() {
    assert_eq!(DEFAULT_REMOTE_DIR, "~/.massorca");
    assert_eq!(DEFAULT_OFFER_TTL_SECS, 120);
    assert_eq!(DEFAULT_LISTEN, "tailscale");
}

#[test]
fn the_ssh_host_plan_takes_the_default_directory_offer_lifetime_and_listen() {
    let plan = BootstrapPlan::for_ssh_host(
        PathBuf::from("massorca"),
        vec![DEFAULT_LISTEN.to_owned()],
        "laptop".to_owned(),
    );
    assert_eq!(plan.binary, PathBuf::from("massorca"));
    assert_eq!(plan.listen, vec!["tailscale".to_owned()]);
    assert_eq!(plan.remote_dir, DEFAULT_REMOTE_DIR);
    assert_eq!(plan.device_name, "laptop");
    assert_eq!(plan.offer_ttl_secs, DEFAULT_OFFER_TTL_SECS);
}

#[test]
fn happy_path_runs_each_step_in_order_and_keeps_the_offer_out_of_view() {
    let dir = TempDir::new().expect("temp dir");
    let bytes = elf(EM_X86_64);
    let shell = FakeShell::new(healthy);
    let (result, progress) = run(&shell, &plan(binary_in(&dir, &bytes)));
    let report = result.expect("bootstrap succeeds");

    let commands = shell.commands();
    assert_eq!(commands.len(), 6, "{commands:#?}");
    assert_eq!(commands[0], "uname -sm");
    assert!(commands[1].starts_with(
        "mkdir -p \"$HOME/.massorca/bin\" \"$HOME/.massorca/home\" \"$HOME/.config/systemd/user\""
    ));
    assert!(
        commands[1].contains(
            "mv -f \"$HOME/.massorca/bin/massorca.new\" \"$HOME/.massorca/bin/massorca\""
        )
    );
    assert_eq!(
        commands[2],
        "cat > \"$HOME/.config/systemd/user/massorca.service\""
    );
    assert_eq!(
        commands[3],
        "systemctl --user daemon-reload && systemctl --user enable massorca.service && systemctl --user restart massorca.service"
    );
    assert!(commands[4].contains("--no-autostart --json service status"));
    assert!(commands[5].ends_with("--no-autostart --json pair offer --admin --ttl 120"));

    assert_eq!(
        shell.stdin(1),
        Some(bytes),
        "the binary is uploaded byte for byte"
    );
    let unit = String::from_utf8(shell.stdin(2).expect("the unit is sent on stdin"))
        .expect("the unit is text");
    assert!(unit.contains(
        "ExecStart=%h/.massorca/bin/massorca service run --listen tailscale --log-stderr\n"
    ));

    assert_eq!(report.remote_os, "Linux");
    assert_eq!(report.remote_arch, "x86_64");
    assert_eq!(report.remote_binary, "~/.massorca/bin/massorca");
    assert_eq!(report.unit_path, "~/.config/systemd/user/massorca.service");
    assert_eq!(report.server_version, "0.9.0-test");
    assert_eq!(report.offer.expose(), OFFER);

    let debug = format!("{report:?}");
    assert!(debug.contains("<redacted>"), "{debug}");
    assert!(
        !debug.contains(OFFER),
        "the offer must not reach Debug output"
    );
    assert!(!progress.is_empty());
    assert!(
        progress.iter().all(|line| !line.contains(OFFER)),
        "{progress:?}"
    );
}

#[test]
fn unsupported_systems_stop_before_anything_changes() {
    let dir = TempDir::new().expect("temp dir");
    let binary = binary_in(&dir, &elf(EM_X86_64));
    for uname in ["Linux i686", "FreeBSD amd64"] {
        let shell = FakeShell::new(move |command: &str| {
            if command == "uname -sm" {
                ok(&format!("{uname}\n"))
            } else {
                healthy(command)
            }
        });
        let (result, _) = run(&shell, &plan(binary.clone()));
        assert!(
            matches!(result, Err(BootstrapError::UnsupportedSystem(_))),
            "{uname}: {result:?}"
        );
        assert_eq!(
            shell.commands(),
            ["uname -sm", POWERSHELL_PROBE],
            "{uname}: only the two probes run"
        );
    }
}

#[test]
fn a_binary_for_another_machine_or_not_an_elf_is_refused_before_upload() {
    let mut big_endian = elf(EM_X86_64);
    big_endian[5] = 2;
    let mut thirty_two_bit = elf(EM_X86_64);
    thirty_two_bit[4] = 1;
    let cases = [
        ("aarch64 binary on an x86_64 host", elf(EM_AARCH64)),
        ("32-bit ELF", thirty_two_bit),
        ("big-endian ELF", big_endian),
        ("shell script", b"#!/bin/sh\necho hello\n".to_vec()),
    ];
    for (case, bytes) in cases {
        let dir = TempDir::new().expect("temp dir");
        let shell = FakeShell::new(healthy);
        let (result, _) = run(&shell, &plan(binary_in(&dir, &bytes)));
        assert!(
            matches!(result, Err(BootstrapError::BinaryMismatch(_))),
            "{case}: {result:?}"
        );
        assert_eq!(
            shell.commands(),
            ["uname -sm"],
            "{case}: nothing may change on the host"
        );
    }
}

#[test]
fn a_missing_binary_fails_locally_before_the_host_is_contacted() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(healthy);
    let (result, _) = run(&shell, &plan(dir.path().join("absent")));
    assert!(matches!(result, Err(BootstrapError::Io(_))), "{result:?}");
    assert!(shell.commands().is_empty());
}

#[test]
fn remote_directory_must_be_a_plain_path_under_home() {
    let dir = TempDir::new().expect("temp dir");
    let binary = binary_in(&dir, &elf(EM_X86_64));
    let rejected = [
        "~",
        "~/",
        "/",
        "/opt/massorca",
        "~/../x",
        "~/a/../b",
        "~/.",
        "~/a b",
        "~/\"q\"",
        "$HOME/x",
        "~/a//b",
        "~/a/",
    ];
    for remote_dir in rejected {
        let mut bad = plan(binary.clone());
        bad.remote_dir = remote_dir.to_owned();
        let shell = FakeShell::new(healthy);
        let (result, _) = run(&shell, &bad);
        assert!(
            matches!(result, Err(BootstrapError::InvalidPlan(_))),
            "{remote_dir}: {result:?}"
        );
        assert!(
            shell.commands().is_empty(),
            "{remote_dir}: nothing may be sent"
        );
    }
}

#[test]
fn a_custom_remote_directory_is_used_in_every_path() {
    let dir = TempDir::new().expect("temp dir");
    let mut custom = plan(binary_in(&dir, &elf(EM_X86_64)));
    custom.remote_dir = "~/apps/massorca-2".to_owned();
    let shell = FakeShell::new(healthy);
    let (result, _) = run(&shell, &custom);
    let report = result.expect("bootstrap succeeds");

    let commands = shell.commands();
    assert!(commands[1].contains("\"$HOME/apps/massorca-2/bin/massorca.new\""));
    assert!(commands[4].contains("MASSORCA_HOME=\"$HOME/apps/massorca-2/home\""));
    assert!(commands[5].contains("\"$HOME/apps/massorca-2/bin/massorca\""));
    assert_eq!(report.remote_binary, "~/apps/massorca-2/bin/massorca");
    let unit = String::from_utf8(shell.stdin(2).expect("the unit is sent")).expect("text");
    assert!(unit.contains("MASSORCA_HOME=%h/apps/massorca-2/home"));
}

#[test]
fn listen_addresses_use_only_safe_characters_and_stay_short() {
    let longest = "a".repeat(64);
    let too_long = "a".repeat(65);
    for good in [
        "tailscale",
        "tailscale:7347",
        "localhost:7347",
        "100.64.0.1:7347",
        "[fd7a:115c:a1e0::1]:7347",
        longest.as_str(),
    ] {
        assert!(validate_listen(good).is_ok(), "{good} should be accepted");
    }
    for bad in ["a b", "$(id)", "x;y", "", too_long.as_str()] {
        assert!(
            matches!(validate_listen(bad), Err(BootstrapError::InvalidPlan(_))),
            "{bad:?} should be refused"
        );
    }
}

#[test]
fn a_bad_or_missing_listen_list_is_refused_before_the_host_is_contacted() {
    let dir = TempDir::new().expect("temp dir");
    let binary = binary_in(&dir, &elf(EM_X86_64));
    for listen in [Vec::new(), vec!["0.0.0.0:7347; rm -rf ~".to_owned()]] {
        let mut bad = plan(binary.clone());
        bad.listen = listen;
        let shell = FakeShell::new(healthy);
        let (result, _) = run(&shell, &bad);
        assert!(
            matches!(result, Err(BootstrapError::InvalidPlan(_))),
            "{result:?}"
        );
        assert!(shell.commands().is_empty());
    }
}

#[test]
fn a_service_that_never_answers_is_a_remote_error_and_no_offer_is_requested() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(|command: &str| {
        if command.contains("service status") {
            fail(1, "the service did not answer within 20 seconds")
        } else {
            healthy(command)
        }
    });
    let (result, _) = run(&shell, &plan(binary_in(&dir, &elf(EM_X86_64))));
    match result {
        Err(BootstrapError::Remote(message)) => {
            assert!(message.contains("did not answer"), "{message}");
        }
        other => panic!("expected a remote error, got {other:?}"),
    }
    assert!(
        shell
            .commands()
            .iter()
            .all(|command| !command.contains("pair offer"))
    );
}

#[test]
fn an_offer_reply_without_an_offer_is_refused_without_echoing_the_reply() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(|command: &str| {
        if command.contains("pair offer") {
            ok(r#"{"unexpected":"SHOULD-NOT-APPEAR"}"#)
        } else {
            healthy(command)
        }
    });
    let (result, _) = run(&shell, &plan(binary_in(&dir, &elf(EM_X86_64))));
    match result {
        Err(BootstrapError::Remote(message)) => {
            assert!(!message.contains("SHOULD-NOT-APPEAR"), "{message}");
        }
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_failed_offer_does_not_leak_its_error_output() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(|command: &str| {
        if command.contains("pair offer") {
            fail(1, &format!("debug output {OFFER}"))
        } else {
            healthy(command)
        }
    });
    let (result, _) = run(&shell, &plan(binary_in(&dir, &elf(EM_X86_64))));
    match result {
        Err(BootstrapError::Remote(message)) => {
            assert!(!message.contains(OFFER), "{message}");
        }
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn transport_failures_surface_as_ssh_errors() {
    let dir = TempDir::new().expect("temp dir");
    let (result, _) = run(&UnreachableHost, &plan(binary_in(&dir, &elf(EM_X86_64))));
    assert!(
        matches!(
            result,
            Err(BootstrapError::Ssh(SshError::Failed { status: 255, .. }))
        ),
        "{result:?}"
    );
}

#[test]
fn uninstall_stops_removes_the_unit_and_the_directory_in_order() {
    let shell = FakeShell::new(|_: &str| ok(""));
    uninstall(&shell, DEFAULT_REMOTE_DIR).expect("uninstall succeeds");
    assert_eq!(
        shell.commands(),
        [
            "systemctl --user disable --now massorca.service",
            "rm -f \"$HOME/.config/systemd/user/massorca.service\"",
            "systemctl --user daemon-reload",
            "rm -rf \"$HOME/.massorca\"",
        ]
    );
}

#[test]
fn uninstall_treats_a_unit_that_was_never_loaded_as_already_removed() {
    let shell = FakeShell::new(|command: &str| {
        if command.starts_with("systemctl --user disable") {
            fail(
                1,
                "Failed to disable unit: Unit file massorca.service does not exist.",
            )
        } else {
            ok("")
        }
    });
    uninstall(&shell, DEFAULT_REMOTE_DIR).expect("uninstall succeeds");
    assert_eq!(shell.commands().len(), 4);
}

#[test]
fn uninstall_keeps_everything_when_the_service_cannot_be_stopped() {
    let shell = FakeShell::new(|command: &str| {
        if command.starts_with("systemctl --user disable") {
            fail(1, "Failed to connect to bus: No medium found")
        } else {
            ok("")
        }
    });
    let result = uninstall(&shell, DEFAULT_REMOTE_DIR);
    assert!(
        matches!(result, Err(BootstrapError::Remote(_))),
        "{result:?}"
    );
    assert_eq!(shell.commands().len(), 1);
}

#[test]
fn uninstall_keeps_everything_when_the_user_bus_is_missing() {
    // A missing bus socket is a real failure, not an absent unit: the service may still run.
    let shell = FakeShell::new(|command: &str| {
        if command.starts_with("systemctl --user disable") {
            fail(1, "Failed to connect to bus: No such file or directory")
        } else {
            ok("")
        }
    });
    let result = uninstall(&shell, DEFAULT_REMOTE_DIR);
    assert!(
        matches!(result, Err(BootstrapError::Remote(_))),
        "{result:?}"
    );
    assert_eq!(shell.commands().len(), 1);
}

#[test]
fn uninstall_never_removes_home_or_the_root() {
    for remote_dir in ["~", "~/", "/", "~/..", "~/."] {
        let shell = FakeShell::new(|_: &str| ok(""));
        let result = uninstall(&shell, remote_dir);
        assert!(
            matches!(result, Err(BootstrapError::InvalidPlan(_))),
            "{remote_dir}: {result:?}"
        );
        assert!(shell.commands().is_empty(), "{remote_dir}");
    }
}

#[test]
fn probing_a_host_names_its_linux_machine_and_runs_nothing_else() {
    let shell = FakeShell::new(|command| {
        assert_eq!(command, "uname -sm");
        ok("Linux aarch64\n")
    });
    let machine = probe_machine(&shell).expect("the machine is probed");
    assert_eq!(
        machine,
        RemoteMachine {
            os: "Linux".to_owned(),
            arch: "aarch64".to_owned(),
        }
    );
    assert_eq!(shell.commands(), ["uname -sm"]);
}

#[test]
fn probing_refuses_a_machine_massorca_does_not_run_on_and_names_what_it_found() {
    let shell = FakeShell::new(|_| ok("Linux armv7l\n"));
    let error = probe_machine(&shell).expect_err("armv7l is refused");
    assert!(matches!(error, BootstrapError::UnsupportedSystem(_)));
    assert!(error.to_string().contains("armv7l"), "{error}");
}

#[test]
fn a_probe_that_fails_names_the_step_that_failed() {
    let shell = FakeShell::new(|_| fail(255, "Permission denied"));
    let error = probe_machine(&shell).expect_err("the probe fails");
    assert!(
        error.to_string().contains("checking the remote system"),
        "{error}"
    );
}

const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const MH_OBJECT: u32 = 1;
const MH_EXECUTE: u32 = 2;

/// A 64-bit little-endian Mach-O header for `cpu_type` and `file_type`, then a payload that must arrive unchanged.
fn macho(cpu_type: u32, file_type: u32) -> Vec<u8> {
    let mut bytes = vec![0_u8; 32];
    bytes[..4].copy_from_slice(&[0xCF, 0xFA, 0xED, 0xFE]); // MH_MAGIC_64, little-endian
    bytes[4..8].copy_from_slice(&cpu_type.to_le_bytes());
    bytes[12..16].copy_from_slice(&file_type.to_le_bytes());
    bytes.extend_from_slice(b"fake-macos-payload");
    bytes
}

#[test]
fn macos_on_arm64_is_identified_and_nothing_else_runs() {
    for uname in ["Darwin arm64\n", "Darwin aarch64\n"] {
        let shell = FakeShell::new(move |command: &str| {
            assert_eq!(command, "uname -sm");
            ok(uname)
        });
        let machine = probe_machine(&shell).expect("macOS on arm64 is identified");
        assert_eq!(
            machine,
            RemoteMachine {
                os: "Darwin".to_owned(),
                arch: "aarch64".to_owned(),
            },
            "{uname:?}"
        );
        assert_eq!(shell.commands(), ["uname -sm"], "{uname:?}");
    }
}

#[test]
fn macos_on_x86_64_is_refused_as_not_supported_and_runs_no_second_probe() {
    let shell = FakeShell::new(|command: &str| {
        if command == "uname -sm" {
            ok("Darwin x86_64\n")
        } else {
            healthy(command)
        }
    });
    let error = probe_machine(&shell).expect_err("macOS on x86_64 is refused");
    assert!(
        matches!(error, BootstrapError::UnsupportedSystem(_)),
        "{error}"
    );
    let text = error.to_string();
    assert!(
        text.contains("x86_64") && text.contains("not supported"),
        "{text}"
    );
    assert!(text.contains("no x86_64 build"), "{text}");
    assert_eq!(shell.commands(), ["uname -sm"]);
}

#[test]
fn an_unidentified_host_is_refused_with_both_probe_replies() {
    let shell = FakeShell::new(|command: &str| {
        if command == "uname -sm" {
            ok("FreeBSD amd64\n")
        } else {
            ok("Microsoft Windows NT 10.0.26300.0\n")
        }
    });
    let error = probe_machine(&shell).expect_err("FreeBSD is refused");
    assert!(
        matches!(error, BootstrapError::UnsupportedSystem(_)),
        "{error}"
    );
    let text = error.to_string();
    assert!(text.contains("FreeBSD amd64"), "{text}");
    assert!(text.contains("Microsoft Windows NT 10.0.26300.0"), "{text}");
    assert_eq!(shell.commands(), ["uname -sm", POWERSHELL_PROBE]);
}

#[test]
fn a_host_without_uname_is_still_asked_with_powershell() {
    let shell = FakeShell::new(|command: &str| {
        if command == "uname -sm" {
            fail(
                1,
                "'uname' is not recognized as an internal or external command",
            )
        } else {
            ok("Microsoft Windows NT 10.0.26300.0\n")
        }
    });
    let text = probe_machine(&shell)
        .expect_err("Windows is not a MassOrca host yet")
        .to_string();
    assert!(text.contains("is not recognized"), "{text}");
    assert!(text.contains("Microsoft Windows NT"), "{text}");
    assert_eq!(shell.commands(), ["uname -sm", POWERSHELL_PROBE]);
}

/// The LaunchAgent steps as the host runs them, pinned so a change to them is deliberate (decision 0220).
const MAC_DESKTOP_PROBE: &str = r#"launchctl print "gui/$(id -u)" >/dev/null 2>&1"#;
const MAC_LOADED_PROBE: &str =
    r#"launchctl print "gui/$(id -u)/dev.massorca.service" >/dev/null 2>&1"#;
const MAC_BOOTOUT: &str = r#"launchctl bootout "gui/$(id -u)/dev.massorca.service""#;
const MAC_BOOTSTRAP: &str =
    r#"launchctl bootstrap "gui/$(id -u)" "$HOME/Library/LaunchAgents/dev.massorca.service.plist""#;
const MAC_REMOVE_PLIST: &str = r#"rm -f "$HOME/Library/LaunchAgents/dev.massorca.service.plist""#;

/// An arm64 Mac with a desktop session and a LaunchAgent that is loaded when `loaded_at_start` says so. `bootout` unloads
/// it only after `probes_after_bootout` more loaded probes, since launchd can take a moment to finish (decision 0220).
fn mac_with_agent(
    loaded_at_start: bool,
    probes_after_bootout: u32,
) -> impl Fn(&str) -> RemoteOutput {
    let booted_out = Cell::new(false);
    let probes_left = Cell::new(probes_after_bootout);
    move |command: &str| {
        if command == "uname -sm" {
            ok("Darwin arm64\n")
        } else if command == MAC_DESKTOP_PROBE {
            ok("")
        } else if command == MAC_BOOTOUT {
            booted_out.set(true);
            ok("")
        } else if command == MAC_LOADED_PROBE {
            if !booted_out.get() {
                if loaded_at_start {
                    ok("")
                } else {
                    fail(113, "Could not find service")
                }
            } else if probes_left.get() > 0 {
                probes_left.set(probes_left.get() - 1);
                ok("")
            } else {
                fail(113, "Could not find service")
            }
        } else {
            healthy(command)
        }
    }
}

#[test]
fn macos_install_loads_a_launch_agent_after_uploading_the_program() {
    let dir = TempDir::new().expect("temp dir");
    let bytes = macho(CPU_TYPE_ARM64, MH_EXECUTE);
    let shell = FakeShell::new(mac_with_agent(false, 0));
    let (result, progress) = run(&shell, &plan(binary_in(&dir, &bytes)));
    let report = result.expect("the macOS install succeeds");

    let commands = shell.commands();
    assert_eq!(commands.len(), 8, "{commands:#?}");
    assert_eq!(commands[0], "uname -sm");
    assert_eq!(commands[1], MAC_DESKTOP_PROBE);
    assert!(commands[2].starts_with(
        "mkdir -p \"$HOME/.massorca/bin\" \"$HOME/.massorca/home\" \"$HOME/Library/LaunchAgents\""
    ));
    assert_eq!(
        commands[3],
        "cat > \"$HOME/Library/LaunchAgents/dev.massorca.service.plist\""
    );
    assert_eq!(commands[4], MAC_LOADED_PROBE);
    assert_eq!(commands[5], MAC_BOOTSTRAP);
    assert!(commands[6].contains("--no-autostart --json service status"));
    assert!(commands[7].ends_with("--no-autostart --json pair offer --admin --ttl 120"));
    assert!(
        commands
            .iter()
            .all(|command| !command.contains("kickstart")),
        "RunAtLoad starts the agent, so no kickstart: {commands:#?}"
    );

    assert_eq!(
        shell.stdin(2),
        Some(bytes),
        "the program is uploaded byte for byte"
    );
    let plist = String::from_utf8(shell.stdin(3).expect("the plist is sent on stdin"))
        .expect("the plist is text");
    assert!(plist.starts_with("<?xml"), "{plist}");
    assert!(plist.contains("<string>/bin/sh</string>"), "{plist}");

    assert_eq!(report.remote_os, "Darwin");
    assert_eq!(report.remote_arch, "aarch64");
    assert_eq!(
        report.unit_path,
        "~/Library/LaunchAgents/dev.massorca.service.plist"
    );
    assert_eq!(report.server_version, "0.9.0-test");
    assert!(
        progress.iter().all(|line| !line.contains(OFFER)),
        "{progress:?}"
    );
}

#[test]
fn macos_upgrade_boots_out_the_loaded_agent_then_loads_it_again() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(mac_with_agent(true, 0));
    let (result, _) = run(
        &shell,
        &plan(binary_in(&dir, &macho(CPU_TYPE_ARM64, MH_EXECUTE))),
    );
    result.expect("the upgrade succeeds");

    let commands = shell.commands();
    assert_eq!(commands.len(), 10, "{commands:#?}");
    assert_eq!(commands[4], MAC_LOADED_PROBE);
    assert_eq!(commands[5], MAC_BOOTOUT);
    assert_eq!(commands[6], MAC_LOADED_PROBE, "launchd has unloaded it");
    assert_eq!(commands[7], MAC_BOOTSTRAP);
}

#[test]
fn macos_upgrade_waits_while_launchd_is_still_unloading_the_agent() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(mac_with_agent(true, 1));
    let (result, _) = run(
        &shell,
        &plan(binary_in(&dir, &macho(CPU_TYPE_ARM64, MH_EXECUTE))),
    );
    result.expect("the upgrade succeeds once the agent is gone");

    let commands = shell.commands();
    assert_eq!(commands.len(), 11, "{commands:#?}");
    assert_eq!(commands[5], MAC_BOOTOUT);
    assert_eq!(commands[6], MAC_LOADED_PROBE, "still loaded once");
    assert_eq!(commands[7], MAC_LOADED_PROBE, "then unloaded");
    assert_eq!(commands[8], MAC_BOOTSTRAP, "loaded only after that");
}

#[test]
fn macos_upgrade_stops_before_loading_the_agent_while_it_stays_loaded() {
    let dir = TempDir::new().expect("temp dir");
    let shell = FakeShell::new(mac_with_agent(true, 100));
    let (result, _) = run(
        &shell,
        &plan(binary_in(&dir, &macho(CPU_TYPE_ARM64, MH_EXECUTE))),
    );
    match result {
        Err(BootstrapError::Remote(message)) => {
            assert!(
                message.contains("stopping the service") && message.contains("still loaded"),
                "{message}"
            );
        }
        other => panic!("expected the agent to stay loaded, got {other:?}"),
    }

    let commands = shell.commands();
    assert!(
        !commands.iter().any(|command| command == MAC_BOOTSTRAP),
        "{commands:#?}"
    );
    // One probe before bootout, then the first check and ten polls after it.
    let loaded_probes = commands
        .iter()
        .filter(|command| *command == MAC_LOADED_PROBE)
        .count();
    assert_eq!(loaded_probes, 12, "{commands:#?}");
}

#[test]
fn macos_without_a_desktop_session_is_refused_before_anything_changes() {
    let dir = TempDir::new().expect("temp dir");
    let agent = mac_with_agent(false, 0);
    let shell = FakeShell::new(move |command: &str| {
        if command == MAC_DESKTOP_PROBE {
            fail(113, "Could not find domain for gui/501")
        } else {
            agent(command)
        }
    });
    let (result, _) = run(
        &shell,
        &plan(binary_in(&dir, &macho(CPU_TYPE_ARM64, MH_EXECUTE))),
    );
    match result {
        Err(BootstrapError::MacosNoGuiSession(message)) => {
            assert!(
                message.contains("desktop") && message.contains("system daemon"),
                "{message}"
            );
            assert!(
                !message.contains("gui/501"),
                "the reply is not echoed: {message}"
            );
        }
        other => panic!("expected a missing desktop session, got {other:?}"),
    }
    assert_eq!(shell.commands(), ["uname -sm", MAC_DESKTOP_PROBE]);
}

#[test]
fn macos_uninstall_boots_out_a_loaded_agent_and_removes_its_files() {
    let remove_home = "rm -rf \"$HOME/.massorca\"";
    for (loaded, expected) in [
        (
            true,
            vec![MAC_LOADED_PROBE, MAC_BOOTOUT, MAC_REMOVE_PLIST, remove_home],
        ),
        (false, vec![MAC_LOADED_PROBE, MAC_REMOVE_PLIST, remove_home]),
    ] {
        let shell = FakeShell::new(mac_with_agent(loaded, 0));
        uninstall_service(&shell, DEFAULT_REMOTE_DIR, HostTarget::DarwinAarch64)
            .expect("uninstall succeeds");
        assert_eq!(shell.commands(), expected, "loaded: {loaded}");
    }
}

#[test]
fn uninstall_service_on_linux_keeps_the_systemd_steps() {
    let shell = FakeShell::new(|_: &str| ok(""));
    uninstall_service(&shell, DEFAULT_REMOTE_DIR, HostTarget::LinuxAarch64)
        .expect("uninstall succeeds");
    assert_eq!(
        shell.commands(),
        [
            "systemctl --user disable --now massorca.service",
            "rm -f \"$HOME/.config/systemd/user/massorca.service\"",
            "systemctl --user daemon-reload",
            "rm -rf \"$HOME/.massorca\"",
        ]
    );
}

#[test]
fn macos_uninstall_never_removes_home_or_the_root() {
    for remote_dir in ["~", "~/", "/", "~/..", "~/."] {
        let shell = FakeShell::new(|_: &str| ok(""));
        let result = uninstall_service(&shell, remote_dir, HostTarget::DarwinAarch64);
        assert!(
            matches!(result, Err(BootstrapError::InvalidPlan(_))),
            "{remote_dir}: {result:?}"
        );
        assert!(shell.commands().is_empty(), "{remote_dir}");
    }
}

#[test]
fn macos_steps_never_use_the_user_domain_sudo_or_a_system_daemon() {
    let dir = TempDir::new().expect("temp dir");
    let binary = binary_in(&dir, &macho(CPU_TYPE_ARM64, MH_EXECUTE));
    let mut sent = Vec::new();
    for loaded in [false, true] {
        let shell = FakeShell::new(mac_with_agent(loaded, 1));
        let (result, _) = run(&shell, &plan(binary.clone()));
        result.expect("the install succeeds");
        sent.extend(shell.commands());
    }
    let shell = FakeShell::new(mac_with_agent(true, 0));
    uninstall_service(&shell, DEFAULT_REMOTE_DIR, HostTarget::DarwinAarch64)
        .expect("uninstall succeeds");
    sent.extend(shell.commands());
    for command in &sent {
        for forbidden in ["user/", "sudo", "LaunchDaemons"] {
            assert!(!command.contains(forbidden), "{command}");
        }
    }
}

#[test]
fn a_machine_is_a_host_target_only_when_massorca_runs_on_it() {
    assert_eq!(
        HostTarget::from_machine("Darwin", "arm64"),
        Some(HostTarget::DarwinAarch64)
    );
    assert_eq!(
        HostTarget::from_machine("Darwin", "aarch64"),
        Some(HostTarget::DarwinAarch64)
    );
    assert_eq!(HostTarget::from_machine("Darwin", "x86_64"), None);
    assert_eq!(HostTarget::from_machine("Linux", "armv7l"), None);
}

#[test]
fn a_program_that_is_not_an_arm64_macho_executable_is_refused_on_macos_before_upload() {
    let mut fat = macho(CPU_TYPE_ARM64, MH_EXECUTE);
    fat[..4].copy_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]); // a universal (fat) file
    let cases = [
        ("an x86_64 program", macho(CPU_TYPE_X86_64, MH_EXECUTE)),
        (
            "an object file, not an executable",
            macho(CPU_TYPE_ARM64, MH_OBJECT),
        ),
        ("a universal (fat) file", fat),
        ("an ELF program", elf(EM_AARCH64)),
        ("a shell script", b"#!/bin/sh\necho hello\n".to_vec()),
    ];
    for (case, bytes) in cases {
        let dir = TempDir::new().expect("temp dir");
        let shell = FakeShell::new(|command: &str| {
            if command == "uname -sm" {
                ok("Darwin arm64\n")
            } else {
                healthy(command)
            }
        });
        let (result, _) = run(&shell, &plan(binary_in(&dir, &bytes)));
        assert!(
            matches!(result, Err(BootstrapError::BinaryMismatch(_))),
            "{case}: {result:?}"
        );
        assert_eq!(
            shell.commands(),
            ["uname -sm"],
            "{case}: nothing may change on the host"
        );
    }
}

#[test]
fn a_macos_target_is_named_for_its_release_program() {
    assert_eq!(HostTarget::DarwinAarch64.name(), "darwin-aarch64");
    assert_eq!(HostTarget::DarwinAarch64.os(), "Darwin");
    assert_eq!(HostTarget::DarwinAarch64.arch(), "aarch64");
    assert_eq!(HostTarget::LinuxX86_64.name(), "linux-x86_64");
    assert_eq!(HostTarget::LinuxAarch64.name(), "linux-aarch64");
}

#[test]
fn a_probe_reply_shows_its_control_characters_as_visible_escapes() {
    let shell = FakeShell::new(|command: &str| {
        if command == "uname -sm" {
            ok("FreeBSD \x1b[2Jamd64\rX\n")
        } else {
            ok("\x07Microsoft\r\n")
        }
    });
    let text = probe_machine(&shell)
        .expect_err("FreeBSD is refused")
        .to_string();
    assert!(!text.chars().any(char::is_control), "{text:?}");
    assert!(text.contains(r"FreeBSD \x1b[2Jamd64\rX"), "{text}");
    assert!(text.contains(r"\x07Microsoft"), "{text}");
}
