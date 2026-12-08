//! Hidden `massorca terminal-host serve`: standalone per-profile terminal host process (decision 0240).

use massorca_core_terminal::ManagerConfig;
use massorca_core_terminal::host::{HostError, start_host};
use massorca_core_terminal::shell::EnvSnapshot;
use massorca_profile::{Profile, ensure_dir, secure_root};
use tokio::runtime::Builder;

use crate::error::{CliError, exit};
use crate::logging::init_service_logging;
use crate::output::Output;

pub fn run(profile: &Profile, output: Output) -> Result<(), CliError> {
    let _ = secure_root(profile)?;
    ensure_dir(profile)?;
    let _logging = init_service_logging(profile, false)?;
    let env = EnvSnapshot::from_pairs(std::env::vars_os().filter_map(|(k, v)| {
        let n = k.into_string().ok()?;
        let skip = is_stripped_env(&n);
        (!skip).then(|| Some((n, v.into_string().ok()?)))?
    }));
    let mut cfg = ManagerConfig::new(env, env!("CARGO_PKG_VERSION"));
    cfg.massorca_home = profile.home().to_str().map(str::to_owned);
    cfg.massorca_profile = Some(profile.name().to_owned());
    let rt = Builder::new_multi_thread().enable_all().build()?;
    let running = rt
        .block_on(start_host(profile.clone(), cfg))
        .map_err(|e| match e {
            HostError::AlreadyRunning => CliError::new(
                "terminal_host.already_running",
                e.to_string(),
                exit::ALREADY_RUNNING,
            ),
            HostError::RootAccess(a) => a.into(),
            HostError::Io(io) => io.into(),
        })?;
    rt.block_on(async move {
        let m = running.manifest.clone();
        let shut = running.shutdown.clone();
        tracing::info!(profile = %m.profile, pid = m.pid, "terminal host started");
        tokio::spawn(async move {
            #[cfg(unix)]
            let sig = async {
                use tokio::signal::unix::{SignalKind, signal};
                let mut t = signal(SignalKind::terminate())?;
                tokio::select! { r = tokio::signal::ctrl_c() => r, _ = t.recv() => Ok(()) }
            };
            #[cfg(not(unix))]
            let sig = tokio::signal::ctrl_c();
            if sig.await.is_ok() {
                let _ = shut.send(true);
            }
        });
        let msg = format!(
            "terminal-host ready for profile {} (pid {})",
            m.profile, m.pid
        );
        output.success(&m, &[msg]);
        running.wait().await?;
        Ok(())
    })
}

fn is_stripped_env(name: &str) -> bool {
    let matches_ci = |target: &str| {
        if cfg!(windows) {
            name.eq_ignore_ascii_case(target)
        } else {
            name == target
        }
    };
    name.starts_with("MASSORCA_AGENT_")
        || (cfg!(windows) && name.to_ascii_uppercase().starts_with("MASSORCA_AGENT_"))
        || [
            "MASSORCA_TERMINAL_ID",
            "CLAUDECODE",
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_BRIDGE_SESSION_ID",
        ]
        .into_iter()
        .any(matches_ci)
}
