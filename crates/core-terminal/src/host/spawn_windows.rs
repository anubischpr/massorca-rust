//! Windows detached host spawn through `massorca_process` (decision 0241).

use std::io;
use std::path::Path;
use std::process::Child;

use massorca_profile::Profile;

/// Spawns `<host_exe> --json --profile <profile> terminal-host serve` detached, with no console
/// window, requesting `CREATE_BREAKAWAY_FROM_JOB` and falling back cleanly if the parent job
/// denies breakaway.
pub fn spawn_host_detached(profile: &Profile, host_exe: &Path) -> io::Result<Child> {
    let mut cmd = massorca_process::command(host_exe);
    cmd.args([
        "--json",
        "--profile",
        profile.name(),
        "terminal-host",
        "serve",
    ])
    .env("MASSORCA_HOME", profile.home())
    .current_dir(profile.dir());
    massorca_process::spawn_detached_breakaway(&mut cmd)
}
