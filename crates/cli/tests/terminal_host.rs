//! End-to-end test for hidden `massorca terminal-host serve` against a throwaway `--home`.

mod harness;

use std::{fs::File, process::Stdio};

use harness::{Sandbox, eventually, massorca_in};
use massorca_core_terminal::host::{
    HOST_PROTOCOL_NAME, connect_authenticated, manifest_path, read_manifest, send_request,
    token_path,
};
use massorca_profile::Profile;
use serde_json::Value;

#[tokio::test]
async fn terminal_host_serve_writes_manifest_answers_ping_and_exits_cleanly() {
    let sb = Sandbox::new();
    let home = sb.home().to_path_buf();
    let p = Profile::resolve_with(Some(home), Some("default".into()), |_| None).expect("profile");
    let out = sb.home().join("th.out");
    let f = File::create(&out).expect("stdout");
    let mut cmd = massorca_in(sb.home());
    cmd.args(["--json", "terminal-host", "serve"]);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(f)
        .stderr(Stdio::null())
        .spawn()
        .expect("spawns");
    let pid = child.id();
    let line = eventually("ready", || {
        std::fs::read_to_string(&out)
            .ok()
            .filter(|t| t.ends_with('\n'))
    });
    let doc: Value = serde_json::from_str(line.lines().next().unwrap_or_default()).expect("JSON");
    assert_eq!(doc["ok"], true, "{doc}");
    assert_eq!(doc["result"]["pid"], pid);
    assert_eq!(doc["result"]["protocol"], HOST_PROTOCOL_NAME);
    assert_eq!(read_manifest(&p).expect("manifest").pid, pid);
    assert!(manifest_path(&p).is_file());
    #[cfg(windows)]
    assert!(massorca_profile::has_owner_only_dacl(&token_path(&p)).expect("DACL"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(token_path(&p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let mut c = connect_authenticated(&p).await.expect("auth");
    assert_eq!(
        send_request(&mut c, "ping").await.expect("ping")["pid"],
        pid
    );
    assert_eq!(
        send_request(&mut c, "shutdown").await.expect("shutdown")["shutting_down"],
        true
    );
    drop(c);
    assert!(eventually("exit", || child.try_wait().ok().flatten()).success());
}
