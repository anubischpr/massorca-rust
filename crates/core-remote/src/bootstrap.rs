//! Installs, upgrades and removes the MassOrca service on a Linux or macOS host over SSH (decisions 0044, 0045, 0220).
//! The service is a systemd user unit on Linux and a LaunchAgent on macOS (REM-23).

use std::fmt::Write;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;

use crate::launch_agent;
use crate::process::excerpt;
use crate::ssh::{RemoteOutput, RemoteShell, SshError, SystemSsh};

/// Install directory on the host unless the plan says otherwise.
pub const DEFAULT_REMOTE_DIR: &str = "~/.massorca";
/// Validity of the pairing offer made during bootstrap (decision 0044).
pub const DEFAULT_OFFER_TTL_SECS: u32 = 120;
/// The listen address of an installed service when none is given: this node's Tailscale address (decision 0043).
pub const DEFAULT_LISTEN: &str = "tailscale";

/// The systemd user unit that runs the service on an SSH host; its logs are read with `journalctl --user -u` (REM-25).
pub const UNIT_NAME: &str = "massorca.service";

/// The service's log file in the install directory, which the macOS LaunchAgent writes (decision 0220).
pub const SERVICE_LOG: &str = "service.log";

/// The unit file as the host's shell expands it.
fn unit_file() -> String {
    format!("$HOME/.config/systemd/user/{UNIT_NAME}")
}

/// The unit file, or the LaunchAgent on macOS, as it is shown to people.
fn unit_path_display(target: HostTarget) -> String {
    match target {
        HostTarget::DarwinAarch64 => launch_agent::plist_path_display(),
        HostTarget::LinuxX86_64 | HostTarget::LinuxAarch64 => {
            format!("~/.config/systemd/user/{UNIT_NAME}")
        }
    }
}

/// Said when a macOS host has no desktop session for the user; the install stops before anything changes (decision 0220).
const NO_DESKTOP_SESSION: &str = "this Mac has no desktop session for this user, so MassOrca cannot start its LaunchAgent: log this user in at the Mac's desktop, then run the install again. MassOrca does not install a system daemon. Nothing was changed on the host.";

fn enable_unit() -> String {
    format!(
        "systemctl --user daemon-reload && systemctl --user enable {UNIT_NAME} && systemctl --user restart {UNIT_NAME}"
    )
}
/// Readiness checks of the service, half a second apart: 20 seconds in all.
const READY_POLLS: u32 = 40;

/// The ELF header bytes checked here: magic and class (0..5), e_machine (18..20).
const ELF_HEADER_LEN: usize = 20;
const ELF_CLASS_64: u8 = 2;
const ELF_DATA_LSB: u8 = 1;
const EM_X86_64: u16 = 0x3E;
const EM_AARCH64: u16 = 0xB7;

/// The Mach-O header bytes checked here: magic (0..4), cputype (4..8), filetype (12..16).
const MACHO_HEADER_LEN: usize = 16;
/// `MH_MAGIC_64` (0xFEEDFACF) as the bytes of a 64-bit little-endian Mach-O file.
const MACHO_MAGIC_64: [u8; 4] = [0xCF, 0xFA, 0xED, 0xFE];
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const MH_EXECUTE: u32 = 2;
/// Asked only when `uname` does not name the host (REM-23); its reply goes into the error.
pub const POWERSHELL_PROBE: &str = "powershell -NoProfile -NonInteractive -Command \"[System.Environment]::OSVersion.VersionString\"";

/// What to install and how the service listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapPlan {
    /// The Linux `massorca` binary on this machine.
    pub binary: PathBuf,
    /// Listen addresses for `service run --listen`, such as `tailscale`.
    pub listen: Vec<String>,
    /// Install directory on the host, `~/<path>`.
    pub remote_dir: String,
    /// Name the pairing device gets on the host, given when the caller accepts the offer.
    pub device_name: String,
    /// Validity of the pairing offer, in seconds.
    pub offer_ttl_secs: u32,
}

impl BootstrapPlan {
    /// The plan `host add-ssh` and the desktop share: the default install directory and offer lifetime.
    pub fn for_ssh_host(binary: PathBuf, listen: Vec<String>, device_name: String) -> Self {
        Self {
            binary,
            listen,
            remote_dir: DEFAULT_REMOTE_DIR.to_owned(),
            device_name,
            offer_ttl_secs: DEFAULT_OFFER_TTL_SECS,
        }
    }
}

/// What bootstrap found on the host and installed there.
#[derive(Debug)]
pub struct BootstrapReport {
    pub remote_os: String,
    pub remote_arch: String,
    /// The installed binary, as `~/<path>`.
    pub remote_binary: String,
    /// The installed unit file, as `~/<path>`.
    pub unit_path: String,
    pub offer: SecretOffer,
    /// The service's reported version; empty when it reports none.
    pub server_version: String,
}

/// A pairing offer. It is a secret: `Debug` prints `<redacted>` and there is no `Display`.
pub struct SecretOffer(String);

impl SecretOffer {
    /// The offer text, for the pairing step only. Never log or print it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Why bootstrap or uninstall stopped.
#[derive(Debug, Error)]
pub enum BootstrapError {
    #[error(transparent)]
    Ssh(#[from] SshError),
    #[error("unsupported system: {0}")]
    UnsupportedSystem(String),
    /// A macOS host has no desktop session for the user, so its LaunchAgent cannot load (decision 0220).
    #[error("{0}")]
    MacosNoGuiSession(String),
    #[error("the binary does not fit the host: {0}")]
    BinaryMismatch(String),
    /// A remote step failed; the message names the step and the host's error output.
    #[error("{0}")]
    Remote(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid plan: {0}")]
    InvalidPlan(String),
}

/// Inputs of the systemd user unit. Paths use systemd's `%h` (the user's home).
#[derive(Debug, Clone, Copy)]
pub struct UnitSpec<'a> {
    pub exe: &'a str,
    pub home: &'a str,
    pub listen: &'a [String],
}

/// The systemd user unit of decision 0045.
pub fn systemd_unit(spec: &UnitSpec<'_>) -> String {
    let mut listen = String::new();
    for address in spec.listen {
        listen.push_str(" --listen ");
        listen.push_str(address);
    }
    format!(
        "[Unit]\n\
         Description=MassOrca service\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         Environment=MASSORCA_HOME={home}\n\
         ExecStart={exe} service run{listen} --log-stderr\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        home = spec.home,
        exe = spec.exe,
    )
}

/// Checks that `path` is a 64-bit little-endian ELF executable for the host's `uname -m`.
pub fn check_linux_binary(path: &Path, arch: &str) -> Result<(), BootstrapError> {
    let mut header = Vec::with_capacity(ELF_HEADER_LEN);
    File::open(path)?
        .take(ELF_HEADER_LEN as u64)
        .read_to_end(&mut header)?;
    check_elf(&header, arch)
}

/// Accepts only characters that are safe in the unit file and the remote shell, up to 64 long.
pub fn validate_listen(value: &str) -> Result<(), BootstrapError> {
    let safe = value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b".:[]_-".contains(&byte));
    if safe && (1..=64).contains(&value.len()) {
        Ok(())
    } else {
        Err(BootstrapError::InvalidPlan(
            "a listen address is 1 to 64 letters, digits or any of . : [ ] _ -".to_owned(),
        ))
    }
}

/// Installs or upgrades the service: checks the host and binary, uploads the binary, starts the service (a systemd unit
/// on Linux, a LaunchAgent on macOS), waits for it, then asks it for a pairing offer (decisions 0044, 0220).
pub fn bootstrap(
    shell: &dyn RemoteShell,
    plan: &BootstrapPlan,
    progress: &mut dyn FnMut(&str),
) -> Result<BootstrapReport, BootstrapError> {
    let rest = remote_rest(&plan.remote_dir)?;
    check_listen_list(&plan.listen)?;
    let binary = std::fs::read(&plan.binary)?;

    progress("Checking the remote system");
    let target = probe_target(shell)?;
    check_host_binary(&binary, target)?;
    if target == HostTarget::DarwinAarch64 {
        require_desktop_session(shell)?;
    }

    progress("Uploading the binary");
    checked(
        shell.run(&upload_command(rest, agent_dir(target)), Some(&binary))?,
        "uploading the binary",
    )?;

    match target {
        HostTarget::DarwinAarch64 => install_launch_agent(shell, rest, &plan.listen, progress)?,
        HostTarget::LinuxX86_64 | HostTarget::LinuxAarch64 => {
            install_systemd_unit(shell, rest, &plan.listen, progress)?;
        }
    }

    progress("Waiting for the service");
    let ready = checked(
        shell.run(&wait_command(rest), None)?,
        "waiting for the service",
    )?;

    progress("Creating a pairing offer");
    let offer_command = service_command(
        rest,
        &format!("--json pair offer --admin --ttl {}", plan.offer_ttl_secs),
    );
    let offer = offer_from(&shell.run(&offer_command, None)?)?;

    Ok(BootstrapReport {
        remote_os: target.os().to_owned(),
        remote_arch: target.arch().to_owned(),
        remote_binary: format!("~/{rest}/bin/massorca"),
        unit_path: unit_path_display(target),
        offer,
        server_version: version_of(&ready.stdout),
    })
}

/// Writes the systemd user unit, then enables and restarts it (decision 0045).
fn install_systemd_unit(
    shell: &dyn RemoteShell,
    rest: &str,
    listen: &[String],
    progress: &mut dyn FnMut(&str),
) -> Result<(), BootstrapError> {
    progress("Writing the systemd user unit");
    let unit = systemd_unit(&UnitSpec {
        exe: &format!("%h/{rest}/bin/massorca"),
        home: &format!("%h/{rest}/home"),
        listen,
    });
    checked(
        shell.run(&format!("cat > \"{}\"", unit_file()), Some(unit.as_bytes()))?,
        "writing the unit file",
    )?;
    checked(shell.run(&enable_unit(), None)?, "starting the service")?;
    Ok(())
}

/// Writes the LaunchAgent, boots out the one already loaded and waits until launchd has unloaded it, then loads it. The
/// agent starts at load, so no kickstart follows (decision 0220).
fn install_launch_agent(
    shell: &dyn RemoteShell,
    rest: &str,
    listen: &[String],
    progress: &mut dyn FnMut(&str),
) -> Result<(), BootstrapError> {
    progress("Writing the LaunchAgent");
    let plist = launch_agent::service_plist(rest, listen)?;
    checked(
        shell.run(&launch_agent::write_plist_command(), Some(plist.as_bytes()))?,
        "writing the LaunchAgent",
    )?;
    if is_loaded(shell)? {
        progress("Stopping the running service");
        checked(
            shell.run(&launch_agent::bootout_command(), None)?,
            "stopping the service",
        )?;
        wait_until_unloaded(shell)?;
    }
    progress("Starting the service");
    checked(
        shell.run(&launch_agent::bootstrap_command(), None)?,
        "loading the LaunchAgent",
    )?;
    Ok(())
}

/// The loaded probe runs `UNLOAD_POLLS` more times after the first, `UNLOAD_POLL_INTERVAL` apart, so launchd has up to
/// five seconds to unload the agent after `bootout` (decision 0220).
const UNLOAD_POLLS: u32 = 10;
const UNLOAD_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Probes the agent until launchd has unloaded it. One still loaded at the limit stops the install before it is loaded
/// again, since launchd can still hold the label after `bootout` returns.
fn wait_until_unloaded(shell: &dyn RemoteShell) -> Result<(), BootstrapError> {
    for poll in 0..=UNLOAD_POLLS {
        if !is_loaded(shell)? {
            return Ok(());
        }
        if poll < UNLOAD_POLLS {
            std::thread::sleep(UNLOAD_POLL_INTERVAL);
        }
    }
    let waited = UNLOAD_POLL_INTERVAL * UNLOAD_POLLS;
    Err(BootstrapError::Remote(format!(
        "stopping the service failed: the LaunchAgent is still loaded {} seconds after launchctl bootout, so the install stopped before loading it again",
        waited.as_secs()
    )))
}

/// Refuses a macOS host whose user has no desktop session: the agent cannot load without one (decision 0220).
fn require_desktop_session(shell: &dyn RemoteShell) -> Result<(), BootstrapError> {
    if shell
        .run(&launch_agent::desktop_session_probe(), None)?
        .status
        == 0
    {
        return Ok(());
    }
    Err(BootstrapError::MacosNoGuiSession(
        NO_DESKTOP_SESSION.to_owned(),
    ))
}

/// Whether the service's LaunchAgent is loaded for the user.
fn is_loaded(shell: &dyn RemoteShell) -> Result<bool, BootstrapError> {
    Ok(shell.run(&launch_agent::loaded_probe(), None)?.status == 0)
}

/// Installs or upgrades the service on the SSH host `target` (`[user@]host`) with `ssh` options such as
/// `-p 2222`. It blocks while ssh runs, so a UI calls it on a thread of its own.
pub fn install_over_ssh(
    target: &str,
    ssh_args: Vec<String>,
    plan: &BootstrapPlan,
    progress: &mut dyn FnMut(&str),
) -> Result<BootstrapReport, BootstrapError> {
    let shell = SystemSsh::new(target, ssh_args)?;
    bootstrap(&shell, plan, progress)
}

/// The machine an SSH host reports for `uname -sm`, once it is one MassOrca runs on (decision 0044, REM-23).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteMachine {
    /// The host's system: `Linux` or `Darwin`.
    pub os: String,
    /// The host's machine: `x86_64` or `aarch64` (macOS runs on arm64 only).
    pub arch: String,
}

/// A host MassOrca runs on, and the program the release builds for it (`massorca-<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostTarget {
    LinuxX86_64,
    LinuxAarch64,
    DarwinAarch64,
}

impl HostTarget {
    /// The target of a machine with these `uname -s` and `uname -m` words, when MassOrca runs on it.
    pub fn from_machine(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("Linux", "x86_64") => Some(Self::LinuxX86_64),
            ("Linux", "aarch64") => Some(Self::LinuxAarch64),
            ("Darwin", "arm64" | "aarch64") => Some(Self::DarwinAarch64),
            _ => None,
        }
    }

    /// The system `uname -s` names for this host.
    pub fn os(self) -> &'static str {
        match self {
            Self::LinuxX86_64 | Self::LinuxAarch64 => "Linux",
            Self::DarwinAarch64 => "Darwin",
        }
    }

    /// The machine `uname -m` names for this host.
    pub fn arch(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "x86_64",
            Self::LinuxAarch64 | Self::DarwinAarch64 => "aarch64",
        }
    }

    /// The name of this host's program in the release.
    pub fn name(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxAarch64 => "linux-aarch64",
            Self::DarwinAarch64 => "darwin-aarch64",
        }
    }
}

/// Checks the host with `uname -sm` and names its machine. Installs nothing, so a UI can test a host with it.
pub fn probe_machine(shell: &dyn RemoteShell) -> Result<RemoteMachine, BootstrapError> {
    let target = probe_target(shell)?;
    Ok(RemoteMachine {
        os: target.os().to_owned(),
        arch: target.arch().to_owned(),
    })
}

/// The target of the host. `uname -sm` decides when it names one MassOrca runs on; otherwise the PowerShell probe is
/// asked too and the error carries both replies (REM-23). Darwin on x86_64 is refused at once: there is no such build.
pub fn probe_target(shell: &dyn RemoteShell) -> Result<HostTarget, BootstrapError> {
    let uname = shell.run("uname -sm", None)?;
    if uname.status == 0 {
        if let Some(target) = target_of_uname(&uname.stdout) {
            return Ok(target);
        }
        let (system, machine) = uname_words(&uname.stdout);
        if system == "Darwin" && machine == "x86_64" {
            return Err(BootstrapError::UnsupportedSystem(
                "macOS on x86_64 is not supported: there is no x86_64 build of MassOrca for macOS"
                    .to_owned(),
            ));
        }
    }
    let powershell = shell.run(POWERSHELL_PROBE, None)?;
    Err(BootstrapError::UnsupportedSystem(format!(
        "checking the remote system found no MassOrca machine: `uname -sm` replied {}; the PowerShell probe replied {}. MassOrca runs on Linux (x86_64, aarch64) and macOS (arm64)",
        reply_of(&uname),
        reply_of(&powershell)
    )))
}

/// Probes the SSH host `target` (`[user@]host`) with `ssh_args`, as `probe_machine` does. It blocks while ssh runs.
pub fn probe_over_ssh(
    target: &str,
    ssh_args: Vec<String>,
) -> Result<RemoteMachine, BootstrapError> {
    let shell = SystemSsh::new(target, ssh_args)?;
    probe_machine(&shell)
}

/// Stops and disables the service, then removes its unit and the install directory (decision 0045).
pub fn uninstall(shell: &dyn RemoteShell, remote_dir: &str) -> Result<(), BootstrapError> {
    let rest = remote_rest(remote_dir)?;
    let stop = shell.run(&format!("systemctl --user disable --now {UNIT_NAME}"), None)?;
    if stop.status != 0 && !is_not_loaded(&stop.stderr) {
        return Err(failed("stopping the service", &stop));
    }
    checked(
        shell.run(&format!("rm -f \"{}\"", unit_file()), None)?,
        "removing the unit file",
    )?;
    checked(
        shell.run("systemctl --user daemon-reload", None)?,
        "reloading systemd",
    )?;
    checked(
        shell.run(&format!("rm -rf \"$HOME/{rest}\""), None)?,
        "removing the install directory",
    )?;
    Ok(())
}

/// Removes the service from a host of `target`: the systemd unit on Linux (`uninstall`), the LaunchAgent on macOS
/// (decision 0220), then the install directory.
pub fn uninstall_service(
    shell: &dyn RemoteShell,
    remote_dir: &str,
    target: HostTarget,
) -> Result<(), BootstrapError> {
    match target {
        HostTarget::DarwinAarch64 => uninstall_launch_agent(shell, remote_dir),
        HostTarget::LinuxX86_64 | HostTarget::LinuxAarch64 => uninstall(shell, remote_dir),
    }
}

/// Boots the LaunchAgent out when it is loaded, then removes its property list and the install directory (decision 0220).
fn uninstall_launch_agent(shell: &dyn RemoteShell, remote_dir: &str) -> Result<(), BootstrapError> {
    let rest = remote_rest(remote_dir)?;
    if is_loaded(shell)? {
        checked(
            shell.run(&launch_agent::bootout_command(), None)?,
            "stopping the service",
        )?;
    }
    checked(
        shell.run(&launch_agent::remove_plist_command(), None)?,
        "removing the LaunchAgent",
    )?;
    checked(
        shell.run(&format!("rm -rf \"$HOME/{rest}\""), None)?,
        "removing the install directory",
    )?;
    Ok(())
}

fn check_listen_list(listen: &[String]) -> Result<(), BootstrapError> {
    if listen.is_empty() {
        return Err(BootstrapError::InvalidPlan(
            "at least one listen address is needed".to_owned(),
        ));
    }
    listen
        .iter()
        .try_for_each(|address| validate_listen(address))
}

/// The part after `~/` of a remote directory. Only plain relative paths pass, so the remote
/// shell never meets a quote, a space, or a `..` that could leave the directory.
pub(crate) fn remote_rest(remote_dir: &str) -> Result<&str, BootstrapError> {
    let rest = remote_dir
        .strip_prefix("~/")
        .ok_or_else(invalid_remote_dir)?;
    let plain = rest.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    });
    if plain {
        Ok(rest)
    } else {
        Err(invalid_remote_dir())
    }
}

fn invalid_remote_dir() -> BootstrapError {
    BootstrapError::InvalidPlan(
        "the remote directory must be ~/ followed by letters, digits, . _ - and /, with no . or .. parts"
            .to_owned(),
    )
}

/// The system and machine words of a `uname -sm` reply; empty where the reply has none.
fn uname_words(stdout: &[u8]) -> (String, String) {
    let text = String::from_utf8_lossy(stdout);
    let mut words = text.split_whitespace();
    (
        words.next().unwrap_or_default().to_owned(),
        words.next().unwrap_or_default().to_owned(),
    )
}

/// The target a `uname -sm` reply names, when it is one MassOrca runs on.
fn target_of_uname(stdout: &[u8]) -> Option<HostTarget> {
    let (system, machine) = uname_words(stdout);
    HostTarget::from_machine(&system, &machine)
}

/// A probe's reply as an error shows it: the text it printed, or its error output when it printed none, with its control
/// characters visible and capped by `excerpt`, then its status.
fn reply_of(output: &RemoteOutput) -> String {
    let raw = if output.stdout.iter().all(u8::is_ascii_whitespace) {
        &output.stderr
    } else {
        &output.stdout
    };
    let visible = visible_text(String::from_utf8_lossy(raw).trim());
    format!(
        "`{}` (exit status {})",
        excerpt(visible.as_bytes()),
        output.status
    )
}

/// The text with every control character written as a visible escape (`\r`, `\n`, `\t`, or `\xNN`), so a remote reply
/// cannot move the cursor or hide text in an error.
fn visible_text(text: &str) -> String {
    let mut visible = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => visible.push_str("\\n"),
            '\r' => visible.push_str("\\r"),
            '\t' => visible.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(visible, "\\x{:02x}", u32::from(c));
            }
            c => visible.push(c),
        }
    }
    visible
}

/// Checks the ELF header of `bytes` against the host's machine type.
fn check_elf(bytes: &[u8], arch: &str) -> Result<(), BootstrapError> {
    let machine = match arch {
        "x86_64" => EM_X86_64,
        "aarch64" => EM_AARCH64,
        other => {
            return Err(BootstrapError::UnsupportedSystem(format!(
                "architecture {other} is not supported"
            )));
        }
    };
    if bytes.len() < ELF_HEADER_LEN || !bytes.starts_with(b"\x7fELF") {
        return Err(BootstrapError::BinaryMismatch(
            "the file is not an ELF executable".to_owned(),
        ));
    }
    if bytes[4] != ELF_CLASS_64 {
        return Err(BootstrapError::BinaryMismatch(
            "the ELF file is not 64-bit".to_owned(),
        ));
    }
    if bytes[5] != ELF_DATA_LSB {
        return Err(BootstrapError::BinaryMismatch(
            "the ELF file is not little-endian".to_owned(),
        ));
    }
    let found = u16::from_le_bytes([bytes[18], bytes[19]]);
    if found != machine {
        return Err(BootstrapError::BinaryMismatch(format!(
            "the binary is built for {}, the remote host is {arch}",
            machine_name(found)
        )));
    }
    Ok(())
}

/// Checks the program for `target` against its header: an ELF executable on Linux, an arm64 Mach-O one on macOS.
fn check_host_binary(bytes: &[u8], target: HostTarget) -> Result<(), BootstrapError> {
    match target {
        HostTarget::LinuxX86_64 | HostTarget::LinuxAarch64 => check_elf(bytes, target.arch()),
        HostTarget::DarwinAarch64 => check_macho(bytes),
    }
}

/// Checks the Mach-O header of `bytes`: a 64-bit little-endian arm64 executable, the program a macOS host runs (REM-23).
fn check_macho(bytes: &[u8]) -> Result<(), BootstrapError> {
    if bytes.len() < MACHO_HEADER_LEN || !bytes.starts_with(&MACHO_MAGIC_64) {
        return Err(BootstrapError::BinaryMismatch(
            "the file is not a 64-bit Mach-O executable".to_owned(),
        ));
    }
    let cpu_type = u32_at(bytes, 4);
    if cpu_type != CPU_TYPE_ARM64 {
        let built_for = if cpu_type == CPU_TYPE_X86_64 {
            "x86_64".to_owned()
        } else {
            format!("cpu type 0x{cpu_type:x}")
        };
        return Err(BootstrapError::BinaryMismatch(format!(
            "the binary is built for {built_for}, the remote host is aarch64"
        )));
    }
    if u32_at(bytes, 12) != MH_EXECUTE {
        return Err(BootstrapError::BinaryMismatch(
            "the Mach-O file is not an executable".to_owned(),
        ));
    }
    Ok(())
}

/// The little-endian `u32` at `at`; the caller has checked that the header is long enough.
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn machine_name(machine: u16) -> String {
    match machine {
        EM_X86_64 => "x86_64".to_owned(),
        EM_AARCH64 => "aarch64".to_owned(),
        other => format!("machine type 0x{other:x}"),
    }
}

/// The per-user directory the unit or LaunchAgent is written to, as the host's shell expands it.
fn agent_dir(target: HostTarget) -> &'static str {
    match target {
        HostTarget::DarwinAarch64 => "$HOME/Library/LaunchAgents",
        HostTarget::LinuxX86_64 | HostTarget::LinuxAarch64 => "$HOME/.config/systemd/user",
    }
}

/// Makes the install directories and the per-user directory, then writes the binary as `.new` and renames it into place.
fn upload_command(rest: &str, dir: &str) -> String {
    format!(
        "mkdir -p \"$HOME/{rest}/bin\" \"$HOME/{rest}/home\" \"{dir}\" \
         && chmod 700 \"$HOME/{rest}\" \
         && cat > \"$HOME/{rest}/bin/massorca.new\" \
         && chmod 700 \"$HOME/{rest}/bin/massorca.new\" \
         && mv -f \"$HOME/{rest}/bin/massorca.new\" \"$HOME/{rest}/bin/massorca\""
    )
}

/// Polls the service until it answers, then prints its last status reply.
fn wait_command(rest: &str) -> String {
    let probe = service_command(rest, "--json service status");
    format!(
        "i=0; while ! out=$({probe} 2>/dev/null); do i=$((i+1)); \
         if [ \"$i\" -ge {READY_POLLS} ]; then echo 'the service did not answer within 20 seconds' >&2; exit 1; fi; \
         sleep 0.5; done; printf '%s' \"$out\""
    )
}

/// The installed `massorca`, with its home in the install directory and no autostart.
fn service_command(rest: &str, arguments: &str) -> String {
    format!(
        "MASSORCA_HOME=\"$HOME/{rest}/home\" \"$HOME/{rest}/bin/massorca\" --no-autostart {arguments}"
    )
}

#[derive(Deserialize)]
struct OfferReply {
    offer: Option<String>,
}

#[derive(Deserialize)]
struct StatusReply {
    version: Option<String>,
}

/// `massorca --json` wraps its result as `{"ok": true, "result": ...}`; a bare object is read as is.
#[derive(Deserialize)]
#[serde(untagged)]
enum Reply<T> {
    Envelope { result: T },
    Bare(T),
}

impl<T> Reply<T> {
    fn into_inner(self) -> T {
        match self {
            Self::Envelope { result } | Self::Bare(result) => result,
        }
    }
}

/// Reads the offer from a `pair offer` reply. The reply holds the secret, so no part of it,
/// stderr included, goes into an error.
fn offer_from(reply: &RemoteOutput) -> Result<SecretOffer, BootstrapError> {
    if reply.status != 0 {
        return Err(BootstrapError::Remote(format!(
            "the pairing offer failed (exit status {})",
            reply.status
        )));
    }
    let parsed: OfferReply = serde_json::from_slice::<Reply<OfferReply>>(&reply.stdout)
        .map(Reply::into_inner)
        .map_err(|_| BootstrapError::Remote("the pairing offer reply is not JSON".to_owned()))?;
    match parsed.offer {
        Some(offer)
            if !offer.is_empty() && !offer.chars().any(|c| c.is_whitespace() || c.is_control()) =>
        {
            Ok(SecretOffer(offer))
        }
        _ => Err(BootstrapError::Remote(
            "the pairing offer reply has no offer".to_owned(),
        )),
    }
}

fn version_of(stdout: &[u8]) -> String {
    serde_json::from_slice::<Reply<StatusReply>>(stdout)
        .ok()
        .and_then(|reply| reply.into_inner().version)
        .unwrap_or_default()
}

/// systemd's answer for a unit that is not there, which uninstall treats as already removed.
/// Any other failure (no user bus, permissions) keeps the files, since the service may run.
fn is_not_loaded(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr).to_lowercase();
    text.contains(UNIT_NAME) && (text.contains("not loaded") || text.contains("does not exist"))
}

/// A non-zero exit becomes a `Remote` error that names the step and shows the error output.
fn checked(output: RemoteOutput, step: &str) -> Result<RemoteOutput, BootstrapError> {
    if output.status == 0 {
        Ok(output)
    } else {
        Err(failed(step, &output))
    }
}

fn failed(step: &str, output: &RemoteOutput) -> BootstrapError {
    BootstrapError::Remote(format!(
        "{step} failed (exit status {}): {}",
        output.status,
        excerpt(&output.stderr)
    ))
}
