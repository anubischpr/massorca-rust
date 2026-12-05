//! Cross-workspace terminal references over the wire (decision 0231): `terminal.ref_add`, `terminal.ref_remove`,
//! `terminal.list` references with `referenced_from`, `holds_secrets` gating, cascade on target removal, and keeping
//! source terminals and workspaces untouched on `ref_remove`.

use std::collections::BTreeMap;
use std::path::Path;

use massorca_client::Client;
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::secrets::{self, SecretEntry, SecretSet};
use massorca_protocol::methods::terminals::{
    TerminalCreateParams, TerminalRefTargetParams, TerminalState,
};
use massorca_protocol::methods::workspaces::{
    self, Workspace, WorkspaceCreateParams, WorkspaceRemoveParams, WorkspaceRemoved,
};
use massorca_protocol::{capabilities, codes};

use super::common::{connect, remote_code, shell_with_a_child, stop, temp_home};
use super::network::{client_side, offer, pair, start_listening_file_vault};

fn utf8(path: &Path) -> String {
    path.to_str().expect("utf-8 path").to_owned()
}

async fn add_folder_project(client: &Client, dir: &Path, name: &str) -> Project {
    std::fs::create_dir_all(dir).expect("create project folder");
    client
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
        .expect("project adds")
}

async fn add_workspace(client: &Client, project_id: &str, dir: &Path, name: &str) -> Workspace {
    let ws_dir = dir.join(name);
    std::fs::create_dir_all(&ws_dir).expect("create workspace folder");
    client
        .call(
            workspaces::CREATE,
            &WorkspaceCreateParams {
                project: project_id.to_owned(),
                name: name.to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                no_setup: false,
                unique_name: false,
                path: Some(utf8(&ws_dir)),
                request_id: None,
                name_generated: false,
                startup_agent: None,
                in_place: false,
            },
        )
        .await
        .expect("workspace creates")
}

fn plain_create(workspace_id: &str) -> TerminalCreateParams {
    TerminalCreateParams {
        workspace: workspace_id.to_owned(),
        shell: Some(shell_with_a_child()),
        cwd: None,
        env: BTreeMap::new(),
        cols: None,
        rows: None,
        title: None,
        request_id: None,
        include_secrets: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_ref_add_list_remove_and_cascade_lifecycle() {
    let home = temp_home();
    let running = super::common::start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;
    assert!(owner.has_capability(capabilities::TERMINAL_REFERENCE));

    let project = add_folder_project(&owner, &home.path().join("proj"), "proj").await;
    let ws_a = add_workspace(&owner, &project.id, home.path(), "ws-a").await;
    let ws_b = add_workspace(&owner, &project.id, home.path(), "ws-b").await;
    let ws_c = add_workspace(&owner, &project.id, home.path(), "ws-c").await;

    let term_a = owner
        .terminal_create(&plain_create(&ws_a.id))
        .await
        .expect("terminal in ws-a");
    let term_b = owner
        .terminal_create(&plain_create(&ws_b.id))
        .await
        .expect("terminal in ws-b");

    // Self-workspace reference is refused with request.invalid_params.
    let same_ws = owner
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_a.id.clone(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect_err("same workspace refused");
    assert_eq!(remote_code(&same_ws), codes::REQUEST_INVALID_PARAMS);

    // Missing workspace / missing terminal return typed errors.
    let missing_ws = owner
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: "missing-ws".to_owned(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect_err("missing workspace refused");
    assert_eq!(remote_code(&missing_ws), codes::WORKSPACE_NOT_FOUND);

    let missing_term = owner
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: "missing-term".to_owned(),
        })
        .await
        .expect_err("missing terminal refused");
    assert_eq!(remote_code(&missing_term), codes::TERMINAL_NOT_FOUND);

    // Reference term_a into ws-b (by name or id), and verify idempotency.
    let added = owner
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: "ws-b".to_owned(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect("ref_add succeeds");
    assert_eq!(added.terminal.id, term_a.id);
    assert_eq!(added.referenced_from, ws_a.id);

    let duplicate = owner
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect("duplicate ref_add is idempotent");
    assert_eq!(duplicate, added);

    // Listing ws-b shows term_b in `terminals` and term_a in `references` with `referenced_from: ws_a.id`.
    let listed_b = owner.terminal_list(Some("ws-b")).await.expect("list ws-b");
    assert_eq!(
        listed_b
            .terminals
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec![term_b.id.as_str()]
    );
    assert_eq!(listed_b.references.len(), 1);
    assert_eq!(listed_b.references[0].terminal.id, term_a.id);
    assert_eq!(listed_b.references[0].referenced_from, ws_a.id);

    // Listing all workspaces keeps `references` empty.
    let listed_all = owner.terminal_list(None).await.expect("list all");
    assert!(listed_all.references.is_empty());

    // Removing the reference removes ONLY the row; term_a remains live and ws-a remains intact.
    let removed = owner
        .terminal_ref_remove(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect("ref_remove succeeds");
    assert!(removed.removed);
    assert_eq!(removed.workspace_id, ws_b.id);
    assert_eq!(removed.terminal_id, term_a.id);

    let removed_again = owner
        .terminal_ref_remove(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect("ref_remove is idempotent");
    assert!(!removed_again.removed);

    let still_live = owner
        .terminal_show(&term_a.id)
        .await
        .expect("terminal still alive");
    assert_eq!(still_live.state, TerminalState::Live);
    let listed_b_after = owner
        .terminal_list(Some(&ws_b.id))
        .await
        .expect("list ws-b after remove");
    assert!(listed_b_after.references.is_empty());

    // Reference term_a into ws-c, then kill (not close) term_a: exited terminal stays in references.
    owner
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_c.id.clone(),
            terminal: term_a.id.clone(),
        })
        .await
        .expect("ref_add into ws-c");
    owner.terminal_kill(&term_a.id, true).await.expect("kill");
    for _ in 0..200 {
        let shown = owner.terminal_show(&term_a.id).await.unwrap();
        if shown.state == TerminalState::Exited {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let listed_c = owner
        .terminal_list(Some(&ws_c.id))
        .await
        .expect("list ws-c");
    assert_eq!(listed_c.references.len(), 1);
    assert_eq!(listed_c.references[0].terminal.state, TerminalState::Exited);

    // Removing target workspace ws-c cascades and leaves term_a and ws-a intact.
    owner.terminal_kill(&term_b.id, true).await.expect("kill b");
    let _: WorkspaceRemoved = owner
        .call(
            workspaces::REMOVE,
            &WorkspaceRemoveParams {
                workspace: ws_c.id.clone(),
                force: true,
                discard_ignored: false,
                forget_orphan: false,
                with_children: false,
                allow_failed_archive: false,
            },
        )
        .await
        .expect("remove ws-c");
    assert!(owner.terminal_show(&term_a.id).await.is_ok());
    let _: Workspace = owner
        .call(
            workspaces::SHOW,
            &workspaces::WorkspaceRef {
                workspace: ws_a.id.clone(),
            },
        )
        .await
        .expect("ws-a stays");

    drop(owner);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holds_secrets_references_require_host_admin_and_are_filtered_for_standard_devices() {
    let home = temp_home();
    let running = start_listening_file_vault(home.path()).await;
    let owner = connect(home.path(), "server").await;

    let project = add_folder_project(&owner, &home.path().join("proj"), "proj").await;
    let ws_a = add_workspace(&owner, &project.id, home.path(), "ws-a").await;
    let ws_b = add_workspace(&owner, &project.id, home.path(), "ws-b").await;

    let _: SecretEntry = owner
        .call(
            secrets::SET,
            &SecretSet {
                scope: format!("project:{}", project.id),
                name: "DEMO_SECRET".to_owned(),
                value: "placeholder-secret-value".to_owned(),
                replace: false,
            },
        )
        .await
        .expect("secret sets");

    let secret_term = owner
        .terminal_create(&TerminalCreateParams {
            include_secrets: true,
            ..plain_create(&ws_a.id)
        })
        .await
        .expect("secret terminal creates");
    assert!(secret_term.holds_secrets);

    let plain_term = owner
        .terminal_create(&plain_create(&ws_a.id))
        .await
        .expect("plain terminal creates");
    assert!(!plain_term.holds_secrets);

    let (_client_home, hosts) = client_side();
    let (standard_dev, _) = pair(&hosts, &offer(home.path(), false, None).await, "standard")
        .await
        .expect("standard device pairs");
    let (admin_dev, _) = pair(&hosts, &offer(home.path(), true, None).await, "admin")
        .await
        .expect("admin device pairs");

    // Standard device cannot ref_add a holds_secrets terminal.
    let refused_add = standard_dev
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: secret_term.id.clone(),
        })
        .await
        .expect_err("standard device cannot ref_add secret terminal");
    assert_eq!(remote_code(&refused_add), codes::PERMISSION_DENIED);

    // Owner/admin can ref_add both secret and plain terminals.
    admin_dev
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: secret_term.id.clone(),
        })
        .await
        .expect("admin device can ref_add secret terminal");
    standard_dev
        .terminal_ref_add(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: plain_term.id.clone(),
        })
        .await
        .expect("standard device can ref_add plain terminal");

    // Standard device cannot ref_remove the holds_secrets terminal.
    let refused_rm = standard_dev
        .terminal_ref_remove(&TerminalRefTargetParams {
            workspace: ws_b.id.clone(),
            terminal: secret_term.id.clone(),
        })
        .await
        .expect_err("standard device cannot ref_remove secret terminal");
    assert_eq!(remote_code(&refused_rm), codes::PERMISSION_DENIED);

    // List ws-b: admin sees both references; standard sees ONLY plain_term reference.
    let admin_list = admin_dev
        .terminal_list(Some(&ws_b.id))
        .await
        .expect("admin lists");
    assert_eq!(admin_list.references.len(), 2);

    let std_list = standard_dev
        .terminal_list(Some(&ws_b.id))
        .await
        .expect("standard lists");
    assert_eq!(
        std_list
            .references
            .iter()
            .map(|r| r.terminal.id.as_str())
            .collect::<Vec<_>>(),
        vec![plain_term.id.as_str()]
    );

    drop((standard_dev, admin_dev, owner));
    stop(running).await;
}
