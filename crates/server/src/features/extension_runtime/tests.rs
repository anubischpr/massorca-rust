use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use massorca_core_agents::SecretGrant;
use massorca_core_agents::extensions::{ExtensionHookEvent, ExtensionRuntime, HookContext};
use massorca_core_extensions::Extensions;
use massorca_core_extensions::contributions::SecretAccess;
use massorca_core_extensions::source::Source;
use massorca_core_store::Store;
use massorca_core_vault::{Scope, SecretValue, Vault};
use massorca_profile::Profile;

use super::*;
use crate::extension_points::ExtensionPoints;
use crate::features::extension_process::HostPrograms;

fn setup_runtime(
    dir: &Path,
    pkg_id: &str,
    manifest_json: &str,
    files: &[(&str, &str)],
    store_settings: &[(&str, serde_json::Value)],
) -> (ServerExtensionRuntime, Arc<Vault>, PathBuf) {
    let home = dir.join("home");
    massorca_profile::create_home(&home).unwrap();
    let profile = Profile::resolve_with(Some(home), Some("default".to_owned()), |_| None).unwrap();

    let src = dir.join("pkg-src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("extension.json"), manifest_json).unwrap();
    for (rel, body) in files {
        let dest = src.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&dest, body).unwrap();
    }

    let store = Store::open(dir.join("store.db")).unwrap();
    for (k, v) in store_settings {
        store
            .set_setting(
                &format!("ext:{pkg_id}"),
                k,
                &serde_json::to_string(v).unwrap(),
            )
            .unwrap();
    }
    let vault = Arc::new(Vault::new(store.clone(), dir.join("vault"), true));

    let host = Arc::new(HostPrograms::default());
    let extensions = Arc::new(Extensions::new(&profile, host.clone(), host.clone()));
    let review = extensions
        .inspect(&Source::Dir(src.clone()))
        .expect("inspect package");
    let entry = extensions
        .install(&Source::Dir(src), Some(&review.consent), false, None)
        .expect("install package");
    let pkg_root = extensions.layout().resolve(&entry.path);
    let points = Arc::new(ExtensionPoints::default());
    let enabled = extensions.enabled_packages().expect("enabled packages");
    points.sync(&enabled);

    let runtime = ServerExtensionRuntime::new(extensions, store, points, Arc::clone(&vault), host);
    (runtime, vault, pkg_root)
}

#[test]
fn launch_extensions_respects_toggles_mcp_permissions_and_secret_refs() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = r#"{
        "id": "acme.demo",
        "name": "Demo",
        "version": "1.0.0",
        "publisher": "acme",
        "description": "Demo runtime package.",
        "api": "1.0",
        "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"],
        "modes": ["workspaces"],
        "permissions": [
            { "kind": "process", "scope": { "programs": ["bin/server"] }, "reason": "Runs MCP server." },
            { "kind": "secrets", "scope": { "names": ["API_TOKEN"] }, "reason": "Uses API token." }
        ],
        "contributes": {
            "instructions": [{"id": "inst-a", "title": "Guide", "path": "docs/guide.md"}],
            "outputStyles": [
                {"id": "concise", "name": "Concise", "path": "styles/concise.md"},
                {"id": "verbose", "name": "Verbose", "path": "styles/verbose.md"}
            ],
            "subagents": [{"id": "auditor", "name": "Auditor", "description": "Audits code", "path": "agents/auditor.md"}],
            "mcpServers": [{"id": "srv", "command": ["bin/server", "--stdio"]}],
            "agentHooks": [
                {"id": "h1", "event": "prompt_submit", "command": "echo", "settingToggle": "hook_toggle"}
            ],
            "settings": [
                {"key": "output_style", "title": "Style", "type": "string", "default": "concise"},
                {"key": "hook_toggle", "title": "Hook", "type": "boolean", "default": false},
                {"key": "api_secret", "title": "API", "type": "secret_ref", "default": "API_TOKEN"},
                {"key": "mode", "title": "Mode", "type": "string", "default": "strict"}
            ]
        }
    }"#;
    let (runtime, vault, _) = setup_runtime(
        dir.path(),
        "acme.demo",
        manifest,
        &[
            ("docs/guide.md", "Follow safety rules."),
            ("styles/concise.md", "Keep replies short."),
            ("styles/verbose.md", "Explain everything."),
            ("agents/auditor.md", "Audit carefully."),
            ("bin/server", "placeholder"),
        ],
        &[("hook_toggle", serde_json::json!(true))],
    );
    vault
        .set(
            &Scope::Global,
            "API_TOKEN",
            &SecretValue::new("super-secret-value".to_owned()).unwrap(),
            false,
        )
        .unwrap();

    let granted = runtime
        .launch_extensions("proj-1", SecretGrant::Provide)
        .expect("launch extensions");
    assert_eq!(granted.instructions.len(), 1);
    assert_eq!(granted.output_styles.len(), 1);
    assert_eq!(granted.output_styles[0].name, "Concise");
    assert_eq!(granted.subagents.len(), 1);
    assert_eq!(granted.mcp_servers.len(), 1);
    assert!(granted.mcp_servers[0].command[0].ends_with("server"));
    assert_eq!(
        granted.mcp_servers[0]
            .env
            .get("MASSORCA_EXT_SETTING_MODE")
            .map(String::as_str),
        Some("strict")
    );
    assert!(
        !granted.mcp_servers[0]
            .env
            .values()
            .any(|v| v.contains("super-secret-value"))
    );
    assert!(
        granted
            .hook_events
            .contains(&ExtensionHookEvent::PromptSubmit)
    );
    assert_eq!(
        granted.provided_env.names().collect::<Vec<_>>(),
        vec!["API_TOKEN"]
    );

    let withheld = runtime
        .launch_extensions("proj-1", SecretGrant::Withhold("standard client"))
        .expect("launch without secrets");
    assert!(withheld.provided_env.is_empty());
}

#[test]
fn tampered_package_fails_closed_for_runtime_contributions() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = r#"{
        "id": "acme.tampered",
        "name": "Tampered",
        "version": "1.0.0",
        "publisher": "acme",
        "description": "Tamper test.",
        "api": "1.0",
        "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"],
        "modes": ["workspaces"],
        "contributes": {
            "instructions": [{"id": "inst", "path": "guide.md"}]
        }
    }"#;
    let (runtime, _, pkg_root) = setup_runtime(
        dir.path(),
        "acme.tampered",
        manifest,
        &[("guide.md", "Original text")],
        &[],
    );
    fs::write(pkg_root.join("guide.md"), "Tampered text").unwrap();

    let launch = runtime
        .launch_extensions("proj-1", SecretGrant::Withhold("standard client"))
        .expect("tampered package should not crash");
    assert!(launch.instructions.is_empty());
}

#[test]
fn hook_matcher_and_secret_boundary_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("hook-out.json");
    let (cmd, args) = if cfg!(windows) {
        (
            "powershell",
            serde_json::json!([
                "-NoProfile",
                "-Command",
                format!(
                    "$input_raw = [Console]::In.ReadToEnd(); [IO.File]::WriteAllText('{}', ($env:API_TOKEN + '|' + $env:MASSORCA_HOOK_EVENT + '|' + $input_raw))",
                    out_file.to_string_lossy().replace('\'', "''")
                )
            ]),
        )
    } else {
        (
            "sh",
            serde_json::json!([
                "-c",
                format!(
                    "printf '%s|%s|%s' \"$API_TOKEN\" \"$MASSORCA_HOOK_EVENT\" \"$(cat)\" > '{}'",
                    out_file.to_string_lossy()
                )
            ]),
        )
    };
    let manifest = serde_json::json!({
        "id": "acme.hook",
        "name": "Hook",
        "version": "1.0.0",
        "publisher": "acme",
        "description": "Hook test.",
        "api": "1.0",
        "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"],
        "modes": ["workspaces"],
        "permissions": [
            { "kind": "secrets", "scope": { "names": ["API_TOKEN"] }, "reason": "Needs API token." }
        ],
        "contributes": {
            "agentHooks": [{
                "id": "tool-hook",
                "event": "pre_tool_use",
                "matcher": "mcp__*",
                "command": cmd,
                "args": args,
                "settingToggle": "enabled_hook"
            }],
            "settings": [
                {"key": "enabled_hook", "title": "Enable", "type": "boolean", "default": true},
                {"key": "api_secret", "title": "Secret", "type": "secret_ref", "default": "API_TOKEN"}
            ]
        }
    });
    let (runtime, vault, _) = setup_runtime(
        dir.path(),
        "acme.hook",
        &serde_json::to_string(&manifest).unwrap(),
        &[],
        &[],
    );
    vault
        .set(
            &Scope::Global,
            "API_TOKEN",
            &SecretValue::new("hook-secret-xyz".to_owned()).unwrap(),
            false,
        )
        .unwrap();

    runtime.dispatch_hook(&HookContext {
        event: ExtensionHookEvent::PreToolUse,
        session_id: "sess-1".to_owned(),
        kind: "claude".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_path: Some(dir.path().to_path_buf()),
        tool_name: Some("Bash".to_owned()),
        payload: Some(r#"{"tool_name":"Bash"}"#.to_owned()),
        may_access_secrets: true,
    });
    assert!(!out_file.exists());

    runtime.dispatch_hook(&HookContext {
        event: ExtensionHookEvent::PreToolUse,
        session_id: "sess-1".to_owned(),
        kind: "claude".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_path: Some(dir.path().to_path_buf()),
        tool_name: Some("mcp__github__list".to_owned()),
        payload: Some(r#"{"tool_name":"mcp__github__list"}"#.to_owned()),
        may_access_secrets: false,
    });
    let ungranted = fs::read_to_string(&out_file).expect("hook wrote output");
    assert!(!ungranted.contains("hook-secret-xyz"), "{ungranted}");
    assert!(ungranted.contains("pre_tool_use"), "{ungranted}");
    assert!(ungranted.contains("mcp__github__list"), "{ungranted}");

    fs::remove_file(&out_file).unwrap();
    runtime.dispatch_hook(&HookContext {
        event: ExtensionHookEvent::PreToolUse,
        session_id: "sess-1".to_owned(),
        kind: "claude".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_path: Some(dir.path().to_path_buf()),
        tool_name: Some("mcp__github__list".to_owned()),
        payload: Some(r#"{"tool_name":"mcp__github__list"}"#.to_owned()),
        may_access_secrets: true,
    });
    let granted = fs::read_to_string(&out_file).expect("hook wrote granted output");
    assert!(
        granted.starts_with("hook-secret-xyz|pre_tool_use|"),
        "{granted}"
    );
    let _ = SecretAccess::None;
}

#[test]
fn hung_hook_times_out_and_does_not_crash() {
    let dir = tempfile::tempdir().unwrap();
    let (cmd, args) = if cfg!(windows) {
        (
            "cmd",
            serde_json::json!(["/d", "/c", "ping -n 30 127.0.0.1 >nul"]),
        )
    } else {
        ("sh", serde_json::json!(["-c", "sleep 30"]))
    };
    let manifest = serde_json::json!({
        "id": "acme.hang",
        "name": "Hang",
        "version": "1.0.0",
        "publisher": "acme",
        "description": "Timeout test.",
        "api": "1.0",
        "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"],
        "modes": ["workspaces"],
        "contributes": {
            "agentHooks": [{
                "id": "slow",
                "event": "session_start",
                "command": cmd,
                "args": args
            }]
        }
    });
    let (mut runtime, _, _) = setup_runtime(
        dir.path(),
        "acme.hang",
        &serde_json::to_string(&manifest).unwrap(),
        &[],
        &[],
    );
    runtime.hook_timeout_override = Some(Duration::from_millis(200));

    let started = Instant::now();
    runtime.dispatch_hook(&HookContext {
        event: ExtensionHookEvent::SessionStart,
        session_id: "sess-hang".to_owned(),
        kind: "claude".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_path: Some(dir.path().to_path_buf()),
        tool_name: None,
        payload: None,
        may_access_secrets: false,
    });
    assert!(started.elapsed() < Duration::from_secs(3));
}
