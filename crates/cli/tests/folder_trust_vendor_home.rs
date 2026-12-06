//! Real vendor home folder trust at session start (decision 0248).

mod harness;

use std::{fs, path::Path, process::Stdio};

use harness::{ChildGuard, Sandbox, eventually, massorca_in};
use serde_json::{Value, json};

fn spawn_service(sandbox: &Sandbox, home: &Path) -> ChildGuard {
    let bin = sandbox.home().join("fake-bin");
    fs::create_dir_all(&bin).unwrap();
    for s in ["Roaming", "Local"] {
        fs::create_dir_all(home.join("AppData").join(s)).unwrap();
    }
    let src = Path::new(env!("CARGO_BIN_EXE_massorca-fake-agent"));
    let ext = if cfg!(windows) { ".exe" } else { "" };
    for n in ["agy", "claude", "codex"] {
        fs::copy(src, bin.join(format!("{n}{ext}"))).unwrap();
    }
    sandbox.track("default");
    let cur = std::env::var_os("PATH").unwrap_or_default();
    let pe = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&cur))).unwrap();
    let mut cmd = massorca_in(sandbox.home());
    cmd.args(["--profile", "default", "service", "run"])
        .env("PATH", pe)
        .env("HOME", home);
    cmd.env("USERPROFILE", home)
        .env("APPDATA", home.join("AppData").join("Roaming"));
    cmd.env("LOCALAPPDATA", home.join("AppData").join("Local"));
    let guard = ChildGuard::new(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    sandbox.wait_for_running("default", true);
    guard
}

#[test]
fn real_vendor_home_trust_backup_and_opt_out() {
    let sandbox = Sandbox::new();
    let home = sandbox.home().join("user");
    let _service = spawn_service(&sandbox, &home);
    let cli = |args: &[&str]| sandbox.json_ok("default", args);
    for p in ["antigravity", "claude", "codex"] {
        let pkg = format!("catalogue:massorca.{p}");
        cli(&["extension", "install", &pkg, "--yes"]);
    }
    let ws: Vec<String> = ["ws-1", "ws-2"]
        .into_iter()
        .map(|n| {
            let d = sandbox.home().join(n);
            fs::create_dir_all(&d).unwrap();
            cli(&["project", "add", d.to_str().unwrap(), "--folder"]);
            cli(&["workspace", "create", n, n]);
            let r = cli(&["workspace", "show", n])["path"]
                .as_str()
                .unwrap()
                .to_owned();
            let c = fs::canonicalize(r).unwrap().to_string_lossy().into_owned();
            c.strip_prefix(r"\\?\").unwrap_or(&c).to_owned()
        })
        .collect();

    let agy_dir = home.join(".gemini").join("antigravity-cli");
    fs::create_dir_all(&agy_dir).unwrap();
    let (settings, backup) = (
        agy_dir.join("settings.json"),
        agy_dir.join("settings.json.massorca.bak"),
    );
    let orig = r#"{"agentMode":"accept-edits","model":"gemini-3.8-flash"}"#;
    fs::write(&settings, orig).unwrap();

    let mut ids = Vec::new();
    let mut go = |kind: &str, w: &str, opt: &[&str], expected: &str| {
        let mut a = vec!["agent", "start", kind, "--workspace", w];
        a.extend_from_slice(opt);
        let s = cli(&a);
        assert!(s["notes"].as_array().unwrap().iter().any(|n| n == expected));
        ids.push(s["id"].as_str().unwrap().to_owned());
    };
    let (agy_ok, agy_off) = (
        "Folder trusted for Antigravity",
        "Folder not trusted for Antigravity: vendor home trust is disabled",
    );
    go("antigravity", "ws-1", &[], agy_ok);
    go("antigravity", "ws-2", &["--no-trust-vendor-home"], agy_off);
    cli(&["settings", "set", "agents.trust_vendor_homes", "false"]);
    go("antigravity", "ws-2", &[], agy_off);
    cli(&["settings", "set", "agents.trust_vendor_homes", "true"]);
    go("antigravity", "ws-2", &[], agy_ok);

    let parsed: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(fs::read_to_string(&backup).unwrap(), orig);
    assert_eq!(
        (&parsed["agentMode"], &parsed["model"]),
        (&json!("accept-edits"), &json!("gemini-3.8-flash"))
    );
    assert_eq!(parsed["trustedWorkspaces"], json!([ws[0], ws[1]]));

    fs::write(home.join(".claude.json"), r#"{"theme":"light"}"#).unwrap();
    go("claude", "ws-1", &[], "Folder trusted for Claude");
    assert_eq!(
        fs::read_to_string(home.join(".claude.json.massorca.bak")).unwrap(),
        r#"{"theme":"light"}"#
    );

    go("codex", "ws-1", &[], "Folder trusted for Codex");
    let codex = home.join(".codex").join("config.toml");
    assert!(
        fs::read_to_string(&codex)
            .unwrap()
            .contains("trust_level = \"trusted\"")
    );
    assert!(!codex.with_file_name("config.toml.massorca.bak").exists());

    for id in ids {
        cli(&["agent", "stop", &id, "--force"]);
        eventually("exited", || {
            (cli(&["agent", "status", &id])["execution"]["state"] == "exited").then_some(())
        });
    }
}
