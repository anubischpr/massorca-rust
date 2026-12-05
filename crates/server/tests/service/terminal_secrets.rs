//! A terminal created for a run that got vault secrets, or created with `include_secrets: true`, carries the mark on its
//! own record for its whole life in the registry, exited included (decision 0071, decision 0232): a standard-scope
//! device sees the mark but cannot attach to, type into or resize it, before or after it ends.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use massorca_client::Client;
use massorca_core_terminal::CreateSpec;
use massorca_core_terminal::pty::PtySize;
use massorca_protocol::methods::hosted_services::{self, ServiceConnect, ServiceStatus};
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::secrets::{self, SecretEntry, SecretSet};
use massorca_protocol::methods::terminals::{
    self, ShellSpec, Terminal, TerminalAttachParams, TerminalCreateParams, TerminalInputParams,
    TerminalKillParams, TerminalList, TerminalResizeParams, TerminalWait, TerminalWaitCondition,
    TerminalWaitParams,
};
use massorca_protocol::methods::workspaces::{self, Workspace, WorkspaceCreateParams};
use massorca_protocol::{ErrorBody, capabilities, codes};
use massorca_server::{Owner, Permission, RequestCtx};
use serde_json::{Value, json};

use super::common::{connect, remote_code, stop, temp_home};
use super::network::{client_side, offer, pair, start_listening, start_listening_file_vault};

const CREATE_MARKED: &str = "ext.vaulttest.marked_terminal";

fn listed(list: &TerminalList, id: &str) -> Terminal {
    list.terminals
        .iter()
        .find(|terminal| terminal.id == id)
        .cloned()
        .expect("the terminal is listed")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_marked_terminal_stays_host_admin_only_after_it_exits() {
    let home = temp_home();
    let running = start_listening(home.path()).await;
    let cwd = Arc::new(home.path().to_path_buf());
    let owner_ext = Owner::Extension("vaulttest".to_owned());
    let _capability = running
        .registries()
        .capabilities
        .register("vaulttest/1", owner_ext.clone())
        .expect("the capability registers");
    let _method = running
        .registries()
        .methods
        .register(
            owner_ext,
            CREATE_MARKED,
            "vaulttest/1",
            Permission::HostAdmin,
            move |ctx: RequestCtx, _params: Value| {
                let cwd = Arc::clone(&cwd);
                async move {
                    let info = ctx
                        .state
                        .terminals
                        .create(CreateSpec {
                            workspace_id: "w-test".to_owned(),
                            cwd: cwd.as_ref().clone(),
                            shell: None,
                            env: Default::default(),
                            size: PtySize { cols: 80, rows: 24 },
                            title: None,
                            request_id: None,
                            holds_secrets: true,
                        })
                        .map_err(|error| ErrorBody::new(codes::INTERNAL, error.to_string()))?;
                    Ok::<Value, ErrorBody>(json!({ "id": info.id }))
                }
            },
        )
        .expect("the method registers");

    let owner = connect(home.path(), "server").await;
    let created: Value = owner
        .call(CREATE_MARKED, &json!({}))
        .await
        .expect("created");
    let id = created["id"].as_str().expect("an id").to_owned();
    let (_client_home, hosts) = client_side();
    let (device, _) = pair(&hosts, &offer(home.path(), false, None).await, "plain")
        .await
        .expect("the device pairs");

    let refused_everything = |label: &'static str| {
        let device = &device;
        let id = id.clone();
        async move {
            let attach = device
                .subscribe(
                    terminals::ATTACH,
                    &TerminalAttachParams {
                        terminal: id.clone(),
                        since: None,
                        cols: None,
                        rows: None,
                        answers_queries: None,
                    },
                )
                .await
                .map(|_| ())
                .expect_err("attach is refused");
            assert_eq!(remote_code(&attach), codes::PERMISSION_DENIED, "{label}");
            let input = device
                .call::<_, Value>(
                    terminals::INPUT,
                    &TerminalInputParams::from_bytes(&id, b"x"),
                )
                .await
                .expect_err("input is refused");
            assert_eq!(remote_code(&input), codes::PERMISSION_DENIED, "{label}");
            let resize = device
                .call::<_, Value>(
                    terminals::RESIZE,
                    &TerminalResizeParams {
                        terminal: id.clone(),
                        cols: 90,
                        rows: 30,
                    },
                )
                .await
                .expect_err("resize is refused");
            assert_eq!(remote_code(&resize), codes::PERMISSION_DENIED, "{label}");
        }
    };

    let list: TerminalList = device
        .call(terminals::LIST, &json!({}))
        .await
        .expect("the device lists terminals");
    assert!(listed(&list, &id).holds_secrets, "the mark is visible");
    refused_everything("live").await;

    let _: Value = owner
        .call(
            terminals::KILL,
            &TerminalKillParams {
                terminal: id.clone(),
                force: true,
            },
        )
        .await
        .expect("the owner kills it");
    for _ in 0..200 {
        let list: TerminalList = owner.call(terminals::LIST, &json!({})).await.unwrap();
        if listed(&list, &id).exit.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let list: TerminalList = device.call(terminals::LIST, &json!({})).await.unwrap();
    let exited = listed(&list, &id);
    assert!(exited.exit.is_some(), "the terminal has exited");
    assert!(exited.holds_secrets, "the exited terminal keeps its mark");
    refused_everything("exited").await;

    // The owner still reads it.
    owner
        .subscribe(
            terminals::ATTACH,
            &TerminalAttachParams {
                terminal: id.clone(),
                since: None,
                cols: None,
                rows: None,
                answers_queries: None,
            },
        )
        .await
        .expect("the owner attaches");
    drop((device, owner));
    stop(running).await;
}

fn utf8(path: &Path) -> String {
    path.to_str().expect("utf-8 path").to_owned()
}

async fn add_folder_workspace(client: &Client, dir: &Path, name: &str) -> (Project, Workspace) {
    std::fs::create_dir_all(dir).expect("create project folder");
    let project: Project = client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: utf8(dir),
                name: Some(name.to_owned()),
                kind: Some(ProjectKind::Folder),
                workspaces_root: Some(utf8(&dir.with_file_name(format!("{name}-ws")))),
            },
        )
        .await
        .expect("project adds");
    let workspace: Workspace = client
        .call(
            workspaces::CREATE,
            &WorkspaceCreateParams {
                project: project.id.clone(),
                name: "main".to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                no_setup: false,
                unique_name: false,
                path: None,
                request_id: None,
                name_generated: false,
                startup_agent: None,
                in_place: false,
            },
        )
        .await
        .expect("workspace creates");
    (project, workspace)
}

async fn set_secret(client: &Client, scope: &str, name: &str, value: &str) {
    let _: SecretEntry = client
        .call(
            secrets::SET,
            &SecretSet {
                scope: scope.to_owned(),
                name: name.to_owned(),
                value: value.to_owned(),
                replace: false,
            },
        )
        .await
        .expect("secret sets");
}

fn probe_shell(probe_path: &Path) -> ShellSpec {
    #[cfg(windows)]
    {
        let script = format!(
            "@(\"GLOBAL=$env:GLOBAL_SECRET\", \"PROJECT=$env:PROJECT_SECRET\", \"OTHER=$env:OTHER_SECRET\", \"SERVICE=$env:TOKEN\", \"OVERRIDE=$env:OVERRIDE_VAR\") | Set-Content -LiteralPath '{}' -Encoding utf8",
            probe_path.display()
        );
        ShellSpec {
            program: "powershell.exe".to_owned(),
            args: vec!["-NoProfile".to_owned(), "-Command".to_owned(), script],
        }
    }
    #[cfg(not(windows))]
    {
        ShellSpec {
            program: "sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                "printf 'GLOBAL=%s\\nPROJECT=%s\\nOTHER=%s\\nSERVICE=%s\\nOVERRIDE=%s\\n' \"$GLOBAL_SECRET\" \"$PROJECT_SECRET\" \"$OTHER_SECRET\" \"$TOKEN\" \"$OVERRIDE_VAR\" > \"$1\"".to_owned(),
                "sh".to_owned(),
                utf8(probe_path),
            ],
        }
    }
}

fn create_with(
    workspace: &str,
    shell: Option<ShellSpec>,
    env: BTreeMap<String, String>,
    include_secrets: bool,
) -> TerminalCreateParams {
    TerminalCreateParams {
        workspace: workspace.to_owned(),
        shell,
        cwd: None,
        env,
        cols: None,
        rows: None,
        title: None,
        request_id: None,
        include_secrets,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_create_with_secrets_injects_global_and_project_secrets_and_gates_access() {
    let home = temp_home();
    let running = start_listening_file_vault(home.path()).await;
    let owner = connect(home.path(), "server").await;
    assert!(
        owner
            .service_info()
            .await
            .expect("service.info")
            .capabilities
            .iter()
            .any(|cap| cap == capabilities::TERMINAL_SECRETS_ENV),
        "server advertises terminal-secrets-env/1"
    );

    let (project_a, ws_a) =
        add_folder_workspace(&owner, &home.path().join("proj-a"), "proj-a").await;
    let (project_b, _ws_b) =
        add_folder_workspace(&owner, &home.path().join("proj-b"), "proj-b").await;

    set_secret(&owner, "global", "GLOBAL_SECRET", "placeholder-global-111").await;
    set_secret(
        &owner,
        &format!("project:{}", project_a.id),
        "PROJECT_SECRET",
        "placeholder-project-a-222",
    )
    .await;
    set_secret(
        &owner,
        &format!("project:{}", project_a.id),
        "OVERRIDE_VAR",
        "placeholder-from-vault",
    )
    .await;
    set_secret(
        &owner,
        &format!("project:{}", project_b.id),
        "OTHER_SECRET",
        "placeholder-project-b-333",
    )
    .await;
    // Hosted-service token (service:gitea) must NEVER leak into terminal environments (ADR 0097).
    let _: ServiceStatus = owner
        .call(
            hosted_services::CONNECT,
            &ServiceConnect {
                service: "gitea".to_owned(),
                token: "placeholder-gitea-token-444".to_owned(),
                base_url: Some("https://gitea.example.invalid".to_owned()),
                email: None,
            },
        )
        .await
        .expect("gitea connects");

    // 1. Plain terminal (include_secrets: false) gets NO secrets and is NOT marked.
    let plain_probe = home.path().join("plain-probe.txt");
    let plain = owner
        .terminal_create(&create_with(
            &ws_a.id,
            Some(probe_shell(&plain_probe)),
            BTreeMap::new(),
            false,
        ))
        .await
        .expect("plain terminal creates");
    assert!(!plain.holds_secrets);
    let waited: TerminalWait = owner
        .call(
            terminals::WAIT,
            &TerminalWaitParams {
                terminal: plain.id.clone(),
                condition: TerminalWaitCondition::Exit,
                timeout_ms: Some(15_000),
            },
        )
        .await
        .expect("plain waits");
    assert!(waited.satisfied);
    let plain_text = std::fs::read_to_string(&plain_probe).expect("plain probe file");
    assert!(
        plain_text.contains("GLOBAL=\n") || plain_text.contains("GLOBAL=\r\n"),
        "{plain_text}"
    );
    assert!(
        plain_text.contains("PROJECT=\n") || plain_text.contains("PROJECT=\r\n"),
        "{plain_text}"
    );
    assert!(
        plain_text.contains("SERVICE=\n") || plain_text.contains("SERVICE=\r\n"),
        "{plain_text}"
    );

    // 2. Terminal with include_secrets: true gets global + project_a secrets (caller env overrides),
    //    excludes project_b and service:gitea tokens, and sets holds_secrets: true.
    let secret_probe = home.path().join("secret-probe.txt");
    let secret_term = owner
        .terminal_create(&create_with(
            &ws_a.id,
            Some(probe_shell(&secret_probe)),
            BTreeMap::from([(
                "OVERRIDE_VAR".to_owned(),
                "placeholder-from-caller".to_owned(),
            )]),
            true,
        ))
        .await
        .expect("secret terminal creates");
    assert!(secret_term.holds_secrets);
    let waited: TerminalWait = owner
        .call(
            terminals::WAIT,
            &TerminalWaitParams {
                terminal: secret_term.id.clone(),
                condition: TerminalWaitCondition::Exit,
                timeout_ms: Some(15_000),
            },
        )
        .await
        .expect("secret waits");
    assert!(waited.satisfied);
    let secret_text = std::fs::read_to_string(&secret_probe).expect("secret probe file");
    assert!(
        secret_text.contains("GLOBAL=placeholder-global-111"),
        "{secret_text}"
    );
    assert!(
        secret_text.contains("PROJECT=placeholder-project-a-222"),
        "{secret_text}"
    );
    assert!(
        secret_text.contains("OVERRIDE=placeholder-from-caller"),
        "{secret_text}"
    );
    assert!(
        !secret_text.contains("placeholder-project-b-333"),
        "{secret_text}"
    );
    assert!(
        !secret_text.contains("placeholder-gitea-token-444"),
        "{secret_text}"
    );

    // 3. Standard device cannot create a terminal with include_secrets: true, and cannot attach/input/resize
    //    the marked terminal, while an admin device CAN.
    let (_client_home, hosts) = client_side();
    let (standard_dev, _) = pair(&hosts, &offer(home.path(), false, None).await, "standard")
        .await
        .expect("standard device pairs");
    let refused_create = standard_dev
        .terminal_create(&create_with(&ws_a.id, None, BTreeMap::new(), true))
        .await
        .expect_err("standard device cannot request include_secrets");
    assert_eq!(remote_code(&refused_create), codes::PERMISSION_DENIED);

    let refused_attach = standard_dev
        .subscribe(
            terminals::ATTACH,
            &TerminalAttachParams {
                terminal: secret_term.id.clone(),
                since: None,
                cols: None,
                rows: None,
                answers_queries: None,
            },
        )
        .await
        .map(|_| ())
        .expect_err("standard device cannot attach to marked terminal");
    assert_eq!(remote_code(&refused_attach), codes::PERMISSION_DENIED);

    // Standard device CAN still create a plain terminal without secrets.
    let plain_dev = standard_dev
        .terminal_create(&create_with(&ws_a.id, None, BTreeMap::new(), false))
        .await
        .expect("standard device can create plain terminal");
    assert!(!plain_dev.holds_secrets);

    let (admin_dev, _) = pair(&hosts, &offer(home.path(), true, None).await, "admin")
        .await
        .expect("admin device pairs");
    let admin_term = admin_dev
        .terminal_create(&create_with(&ws_a.id, None, BTreeMap::new(), true))
        .await
        .expect("admin device can create terminal with secrets");
    assert!(admin_term.holds_secrets);

    // 4. Dangerous caller env variable is refused when include_secrets: true.
    let dangerous = owner
        .terminal_create(&create_with(
            &ws_a.id,
            None,
            BTreeMap::from([("NODE_OPTIONS".to_owned(), "--require=x".to_owned())]),
            true,
        ))
        .await
        .expect_err("dangerous caller env is refused");
    assert_eq!(remote_code(&dangerous), codes::REQUEST_INVALID_PARAMS);

    drop((standard_dev, admin_dev, owner));
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_create_with_secrets_returns_typed_vault_errors_and_handles_empty_vault() {
    let home = temp_home();
    let running = start_listening_file_vault(home.path()).await;
    let owner = connect(home.path(), "server").await;
    let (_project, ws) = add_folder_workspace(&owner, &home.path().join("proj"), "proj").await;

    // Empty vault: include_secrets: true succeeds with holds_secrets: false.
    let empty_term = owner
        .terminal_create(&create_with(&ws.id, None, BTreeMap::new(), true))
        .await
        .expect("empty vault succeeds");
    assert!(!empty_term.holds_secrets);

    // Reserved MASSORCA_* name in vault is refused with secret.reserved_name.
    set_secret(&owner, "global", "MASSORCA_BAD", "placeholder-reserved").await;
    let reserved = owner
        .terminal_create(&create_with(&ws.id, None, BTreeMap::new(), true))
        .await
        .expect_err("MASSORCA_* vault secret is refused");
    assert_eq!(remote_code(&reserved), codes::SECRET_RESERVED_NAME);
    assert!(
        !reserved.to_string().contains("placeholder-reserved"),
        "refusal never leaks secret value: {reserved}"
    );
    let _: Value = owner
        .call(
            secrets::REMOVE,
            &json!({ "scope": "global", "name": "MASSORCA_BAD" }),
        )
        .await
        .expect("remove reserved secret");

    // Locked vault (missing protection record) returns secret.vault_locked rather than ignoring.
    set_secret(&owner, "global", "DEMO_KEY", "placeholder-locked-val").await;
    std::fs::remove_file(
        home.path()
            .join("profiles")
            .join("server")
            .join("vault")
            .join("protection"),
    )
    .expect("remove vault protection file");
    let locked = owner
        .terminal_create(&create_with(&ws.id, None, BTreeMap::new(), true))
        .await
        .expect_err("locked vault returns typed error");
    assert_eq!(remote_code(&locked), codes::SECRET_VAULT_LOCKED);
    assert!(
        !locked.to_string().contains("placeholder-locked-val"),
        "refusal never leaks secret value: {locked}"
    );

    drop(owner);
    stop(running).await;
}
