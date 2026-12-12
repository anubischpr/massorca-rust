//! End-to-end service tests for extension runtime wiring across `ExtensionPoints`,
//! `extensions.settings.set`, Vault `secret_ref`, `mcpServers`, `subagents`, `instructions`,
//! `outputStyles`, and `agentHooks`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use massorca_protocol::methods::agents::{self, AgentHookParams, AgentStartParams};
use massorca_protocol::methods::extensions::{
    self, ExtensionInstallParams, ExtensionSettingValue, ExtensionSettingsSetParams,
};
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::secrets::{self, SecretEntry, SecretSet};
use massorca_protocol::methods::terminals::{self, Terminal};
use massorca_protocol::methods::workspaces::{self, Workspace, WorkspaceCreateParams};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use super::common::{connect, profile, service_config, stop, temp_home};
use massorca_server::{RunningService, Service, VaultOptions};

async fn start_file_vault(home: &Path) -> RunningService {
    Service::start_with(
        service_config(home, "default"),
        VaultOptions { force_file: true },
    )
    .await
    .expect("service starts with file vault")
}

async fn wait_for_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(content) = fs::read_to_string(path)
            && !content.trim().is_empty()
        {
            return content;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        sleep(Duration::from_millis(50)).await;
    }
}

struct ProbeOutput {
    args: Vec<String>,
    mcp_config: String,
    subagents: String,
    api_token: String,
    session: String,
    hook_token: String,
}

fn parse_probe(raw: &str) -> ProbeOutput {
    let mut parts = raw.split("\n<<<SEC>>>\n");
    let args_block = parts.next().unwrap_or("");
    let args = if args_block.is_empty() {
        Vec::new()
    } else {
        args_block
            .split("\n<<<ARG>>>\n")
            .map(str::to_owned)
            .collect()
    };
    ProbeOutput {
        args,
        mcp_config: parts.next().unwrap_or("").trim().to_owned(),
        subagents: parts.next().unwrap_or("").trim().to_owned(),
        api_token: parts.next().unwrap_or("").trim().to_owned(),
        session: parts.next().unwrap_or("").trim().to_owned(),
        hook_token: parts.next().unwrap_or("").trim().to_owned(),
    }
}

fn write_probe_kind(home: &Path, profile_name: &str, scripts_dir: &Path) {
    let kinds_dir = profile(home, profile_name)
        .dir()
        .join("agents")
        .join("kinds");
    fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let (program, args) = if cfg!(windows) {
        let script = scripts_dir.join("probe.ps1");
        fs::write(
            &script,
            r#"
$ErrorActionPreference = 'Stop'
$mcp = if ($env:MASSORCA_MCP_CONFIG -and (Test-Path $env:MASSORCA_MCP_CONFIG)) { Get-Content -Raw $env:MASSORCA_MCP_CONFIG } else { '' }
$subs = if ($env:MASSORCA_EXTENSION_SUBAGENTS -and (Test-Path $env:MASSORCA_EXTENSION_SUBAGENTS)) { Get-Content -Raw $env:MASSORCA_EXTENSION_SUBAGENTS } else { '' }
$text = @(
    ($args -join "`n<<<ARG>>>`n")
    $mcp
    $subs
    $env:API_TOKEN
    $env:MASSORCA_AGENT_SESSION
    $env:MASSORCA_AGENT_TOKEN
) -join "`n<<<SEC>>>`n"
[IO.File]::WriteAllText($env:PROBE_OUT, $text)
$waited = 0
while ($env:PROBE_DONE -and -not (Test-Path $env:PROBE_DONE) -and $waited -lt 200) {
    Start-Sleep -Milliseconds 50
    $waited++
}
"#,
        )
        .expect("probe.ps1");
        (
            json!(["powershell"]),
            json!([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                script.to_string_lossy()
            ]),
        )
    } else {
        let script = scripts_dir.join("probe.sh");
        fs::write(
            &script,
            r#"#!/bin/sh
mcp=""
if [ -n "$MASSORCA_MCP_CONFIG" ] && [ -f "$MASSORCA_MCP_CONFIG" ]; then mcp=$(cat "$MASSORCA_MCP_CONFIG"); fi
subs=""
if [ -n "$MASSORCA_EXTENSION_SUBAGENTS" ] && [ -f "$MASSORCA_EXTENSION_SUBAGENTS" ]; then subs=$(cat "$MASSORCA_EXTENSION_SUBAGENTS"); fi
: > "$PROBE_OUT.tmp"
first=1
for a in "$@"; do
  if [ "$first" -eq 0 ]; then printf '\n<<<ARG>>>\n' >> "$PROBE_OUT.tmp"; fi
  first=0
  printf '%s' "$a" >> "$PROBE_OUT.tmp"
done
printf '\n<<<SEC>>>\n%s\n<<<SEC>>>\n%s\n<<<SEC>>>\n%s\n<<<SEC>>>\n%s\n<<<SEC>>>\n%s\n' \
  "$mcp" "$subs" "$API_TOKEN" "$MASSORCA_AGENT_SESSION" "$MASSORCA_AGENT_TOKEN" >> "$PROBE_OUT.tmp"
mv "$PROBE_OUT.tmp" "$PROBE_OUT"
i=0
while [ -n "$PROBE_DONE" ] && [ ! -f "$PROBE_DONE" ] && [ "$i" -lt 200 ]; do
  sleep 0.05
  i=$((i + 1))
done
"#,
        )
        .expect("probe.sh");
        (json!(["sh"]), json!([script.to_string_lossy()]))
    };

    let kind = json!({
        "id": "fake-ext",
        "name": "Fake Ext",
        "icon": "bot",
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "instructions": { "args": ["--append-system-prompt", "{text}"] },
        "status": {
            "mechanism": "claude-settings",
            "events": {
                "PreToolUse": "working"
            }
        }
    });
    fs::write(kinds_dir.join("fake-ext.json"), kind.to_string()).expect("fake-ext.json");
}

fn write_extension_package(pkg_dir: &Path, hook_log: &Path) {
    fs::create_dir_all(pkg_dir.join("docs")).unwrap();
    fs::create_dir_all(pkg_dir.join("styles")).unwrap();
    fs::create_dir_all(pkg_dir.join("agents")).unwrap();
    fs::create_dir_all(pkg_dir.join("bin")).unwrap();
    fs::create_dir_all(pkg_dir.join("hooks")).unwrap();

    fs::write(
        pkg_dir.join("docs/guide.md"),
        "Follow extension safety rules.",
    )
    .unwrap();
    fs::write(pkg_dir.join("styles/concise.md"), "Keep replies concise.").unwrap();
    fs::write(
        pkg_dir.join("styles/verbose.md"),
        "Give detailed explanations.",
    )
    .unwrap();
    fs::write(
        pkg_dir.join("agents/auditor.md"),
        "Audit every change carefully.",
    )
    .unwrap();
    fs::write(pkg_dir.join("bin/mcp-server"), "placeholder").unwrap();

    let (hook_cmd, hook_args) = if cfg!(windows) {
        let hook_script = pkg_dir.join("hooks/record.cmd");
        let log_escaped = hook_log.to_string_lossy();
        fs::write(
            &hook_script,
            format!(
                "@echo off\r\nsetlocal EnableDelayedExpansion\r\nset \"RAW=\"\r\nset /p RAW=\r\n(echo(!MASSORCA_HOOK_EVENT!^|!API_TOKEN!^|!RAW!)>> \"{log_escaped}\"\r\n",
            ),
        )
        .unwrap();
        ("hooks/record.cmd", json!([]))
    } else {
        fs::write(
            pkg_dir.join("hooks/record.sh"),
            format!(
                "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$MASSORCA_HOOK_EVENT\" \"$API_TOKEN\" \"$(cat)\" >> '{}'\n",
                hook_log.to_string_lossy()
            ),
        )
        .unwrap();
        (
            "sh",
            json!(["-c", "exec sh \"$MASSORCA_EXTENSION_ROOT/hooks/record.sh\""]),
        )
    };

    let manifest = json!({
        "id": "acme.runtime",
        "name": "Runtime Test",
        "version": "1.0.0",
        "publisher": "acme",
        "description": "Integration test package for extension runtime wiring.",
        "api": "1.0",
        "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"],
        "modes": ["workspaces"],
        "permissions": [
            { "kind": "process", "scope": { "programs": ["bin/mcp-server"] }, "reason": "Runs test MCP server." },
            { "kind": "secrets", "scope": { "names": ["API_TOKEN"] }, "reason": "Passes API token." }
        ],
        "contributes": {
            "instructions": [{ "id": "guide", "title": "Guide", "path": "docs/guide.md" }],
            "outputStyles": [
                { "id": "concise", "name": "Concise", "path": "styles/concise.md" },
                { "id": "verbose", "name": "Verbose", "path": "styles/verbose.md" }
            ],
            "subagents": [
                { "id": "auditor", "name": "Auditor", "description": "Audits code.", "path": "agents/auditor.md" }
            ],
            "mcpServers": [
                { "id": "srv", "command": ["bin/mcp-server", "--stdio"] }
            ],
            "agentHooks": [
                { "id": "on-start", "event": "session_start", "command": hook_cmd, "args": hook_args, "settingToggle": "hook_enabled" },
                { "id": "on-tool", "event": "pre_tool_use", "matcher": "mcp__*", "command": hook_cmd, "args": hook_args },
                { "id": "on-stop", "event": "stop", "command": hook_cmd, "args": hook_args, "settingToggle": "hook_enabled" }
            ],
            "settings": [
                { "key": "output_style", "title": "Output Style", "type": "string", "default": "concise" },
                { "key": "hook_enabled", "title": "Hook Enabled", "type": "boolean", "default": true },
                { "key": "api_secret", "title": "API Secret", "type": "secret_ref", "default": "API_TOKEN" },
                { "key": "mode", "title": "Mode", "type": "string", "default": "strict" }
            ]
        }
    });
    fs::write(pkg_dir.join("extension.json"), manifest.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn extension_contributions_settings_secrets_and_hooks_flow_through_agent_runs() {
    let home = temp_home();
    let scratch = temp_home();
    let pkg_dir = scratch.path().join("pkg");
    let scripts_dir = scratch.path().join("scripts");
    let project_dir = scratch.path().join("project");
    fs::create_dir_all(&scripts_dir).unwrap();
    fs::create_dir_all(&project_dir).unwrap();

    let hook_log = scratch.path().join("hooks.log");
    write_extension_package(&pkg_dir, &hook_log);
    write_probe_kind(home.path(), "default", &scripts_dir);

    let running = start_file_vault(home.path()).await;
    let client = connect(home.path(), "default").await;

    let source = format!("dir:{}", pkg_dir.display());
    let review = client.extension_inspect(&source).await.expect("inspect");
    client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("install");

    let _: SecretEntry = client
        .call(
            secrets::SET,
            &SecretSet {
                scope: "global".to_owned(),
                name: "API_TOKEN".to_owned(),
                value: "vault-secret-999".to_owned(),
                replace: false,
            },
        )
        .await
        .expect("set vault secret");

    let project: Project = client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: project_dir.to_string_lossy().into_owned(),
                name: Some("ext-proj".to_owned()),
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            },
        )
        .await
        .expect("add project");
    let workspace: Workspace = client
        .call(
            workspaces::CREATE,
            &WorkspaceCreateParams {
                in_place: true,
                project: project.id,
                name: "main".to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: None,
                no_setup: true,
                unique_name: false,
                name_generated: false,
                startup_agent: None,
            },
        )
        .await
        .expect("create workspace");

    let out1 = scratch.path().join("probe1.json");
    let done1 = scratch.path().join("done1.flag");
    let mut env1 = BTreeMap::new();
    env1.insert("PROBE_OUT".to_owned(), out1.to_string_lossy().into_owned());
    env1.insert(
        "PROBE_DONE".to_owned(),
        done1.to_string_lossy().into_owned(),
    );

    let session1 = client
        .agent_start(&AgentStartParams {
            workspace: Some(workspace.id.clone()),
            kind: "fake-ext".to_owned(),
            prompt: Some("go".to_owned()),
            args: Vec::new(),
            env: env1,
            read_only: false,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: None,
            model: None,
            effort: None,
            fast: None,
            account: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        })
        .await
        .expect("start session 1");
    assert!(session1.holds_secrets, "Vault secret_ref must mark session");
    let term_id = session1.terminal_id.clone().expect("terminal id");
    let term: Terminal = client
        .call(terminals::SHOW, &json!({ "terminal": term_id }))
        .await
        .expect("show terminal");
    assert!(term.holds_secrets, "Vault secret_ref must mark terminal");

    let probe1 = parse_probe(&wait_for_file(&out1).await);
    let instr_idx = probe1
        .args
        .iter()
        .position(|v| v == "--append-system-prompt")
        .expect("--append-system-prompt flag");
    let instr_text = &probe1.args[instr_idx + 1];
    assert!(
        instr_text.contains("Follow extension safety rules."),
        "{instr_text}"
    );
    assert!(instr_text.contains("Keep replies concise."), "{instr_text}");
    assert!(
        !instr_text.contains("Give detailed explanations."),
        "{instr_text}"
    );
    assert!(instr_text.contains("Auditor"), "{instr_text}");

    assert!(probe1.mcp_config.contains("srv"), "{}", probe1.mcp_config);
    assert!(
        probe1.mcp_config.contains("strict"),
        "{}",
        probe1.mcp_config
    );
    assert!(
        !probe1.mcp_config.contains("vault-secret-999"),
        "{}",
        probe1.mcp_config
    );
    assert!(
        probe1.subagents.contains("Audit every change carefully."),
        "{}",
        probe1.subagents
    );
    assert_eq!(probe1.api_token, "vault-secret-999");

    let session_id = probe1.session;
    let hook_token = probe1.hook_token;

    // Matching pre_tool_use hook runs; non-matching Bash does not.
    let _: Value = client
        .call(
            agents::HOOK,
            &AgentHookParams {
                session: session_id.clone(),
                token: hook_token.clone(),
                event: "PreToolUse".to_owned(),
                payload: Some(r#"{"tool_name":"Bash"}"#.to_owned()),
            },
        )
        .await
        .expect("bash hook call");
    let _: Value = client
        .call(
            agents::HOOK,
            &AgentHookParams {
                session: session_id,
                token: hook_token,
                event: "PreToolUse".to_owned(),
                payload: Some(r#"{"tool_name":"mcp__github__list"}"#.to_owned()),
            },
        )
        .await
        .expect("mcp hook call");

    fs::write(&done1, "done").unwrap();
    let hooks_before = wait_for_file(&hook_log).await;
    assert!(hooks_before.contains("session_start|"), "{hooks_before}");
    assert!(
        hooks_before.contains("pre_tool_use|") && hooks_before.contains("mcp__github__list"),
        "{hooks_before}"
    );
    assert!(!hooks_before.contains("Bash"), "{hooks_before}");

    // Toggle output style and disable session_start/stop hooks, then start session 2.
    let _: ExtensionSettingValue = client
        .call(
            extensions::SETTINGS_SET,
            &ExtensionSettingsSetParams {
                id: "acme.runtime".to_owned(),
                key: "output_style".to_owned(),
                value: json!("verbose"),
            },
        )
        .await
        .expect("set output_style");
    let _: ExtensionSettingValue = client
        .call(
            extensions::SETTINGS_SET,
            &ExtensionSettingsSetParams {
                id: "acme.runtime".to_owned(),
                key: "hook_enabled".to_owned(),
                value: json!(false),
            },
        )
        .await
        .expect("disable hooks");

    let before_count = fs::read_to_string(&hook_log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("session_start|"))
        .count();

    let out2 = scratch.path().join("probe2.json");
    let done2 = scratch.path().join("done2.flag");
    let mut env2 = BTreeMap::new();
    env2.insert("PROBE_OUT".to_owned(), out2.to_string_lossy().into_owned());
    env2.insert(
        "PROBE_DONE".to_owned(),
        done2.to_string_lossy().into_owned(),
    );

    let _session2 = client
        .agent_start(&AgentStartParams {
            workspace: Some(workspace.id),
            kind: "fake-ext".to_owned(),
            prompt: Some("go2".to_owned()),
            args: Vec::new(),
            env: env2,
            read_only: false,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: None,
            model: None,
            effort: None,
            fast: None,
            account: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        })
        .await
        .expect("start session 2");

    let probe2 = parse_probe(&wait_for_file(&out2).await);
    let idx2 = probe2
        .args
        .iter()
        .position(|v| v == "--append-system-prompt")
        .expect("--append-system-prompt flag 2");
    let instr2 = &probe2.args[idx2 + 1];
    assert!(instr2.contains("Give detailed explanations."), "{instr2}");
    assert!(!instr2.contains("Keep replies concise."), "{instr2}");

    let after_count = fs::read_to_string(&hook_log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("session_start|"))
        .count();
    assert_eq!(after_count, before_count, "disabled hook must not fire");

    fs::write(&done2, "done").unwrap();
    sleep(Duration::from_millis(200)).await;
    drop(client);
    stop(running).await;
}
