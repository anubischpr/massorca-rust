//! Starting again the sessions a stopped service left (decision 0054, amended). When a service starts, a session whose
//! last run the previous service stopped, and that a new run can resume, starts once more through the resume that
//! `agent resume` uses. A session the user stopped, one that exited on its own, an archived or a released one, and one
//! whose resume is refused stay exited with their reason.

use massorca_core_store::RunExitReason;
use massorca_protocol::methods::agents::AgentSession;

use super::{AgentError, Agents, SecretGrant};
use crate::catalog::Catalog;
use crate::paths;
use crate::run_notes;

/// The note a run carries once the service started it again.
pub(crate) const RESUMED_AFTER_RESTART: &str = "Resumed automatically after the service restarted.";

/// Why an automatic resume gets no vault variables when the session was not created by a host-admin caller.
const WITHHELD_AFTER_RESTART: &str = "this session was not created by a host-admin caller, so its automatic resume gets no vault variables";

impl Agents {
    /// The sessions a starting service resumes (decision 0054, amended), oldest first: the last run of each ended with
    /// `service_stopped`, the session is neither archived nor released, and a new run can resume it now.
    ///
    /// # Errors
    /// The store cannot be read.
    pub fn sessions_to_resume_after_restart(&self) -> Result<Vec<String>, AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let mut ids = Vec::new();
        for row in self.store().list_agent_sessions(None)?.into_iter().rev() {
            let stopped = row.exit.as_ref().is_some_and(|exit| {
                matches!(
                    exit.reason,
                    RunExitReason::ServiceStopped | RunExitReason::HostLost
                )
            });
            if !stopped || row.released_at.is_some() {
                continue;
            }
            if self.store().agent_session_archived_at(&row.id)?.is_some() {
                continue;
            }
            if self.store().is_orchestration_dispatch_session(&row.id)? {
                continue;
            }
            if self.resume_of(&row, true, Some(&catalog)).available {
                ids.push(row.id);
            }
        }
        Ok(ids)
    }

    /// Starts one of those sessions again, through the resume `agent resume` uses with no permission mode asked: the mode
    /// the run had unless it was a bypass, else the kind's default (decision 0083). Grants vault variables when the session
    /// was created by a host-admin caller (decision 0054, amended; decision 0071). The run's notes say it was resumed
    /// after the restart. One attempt: a refusal, or a run that fails, leaves the session exited with its reason.
    ///
    /// # Errors
    /// The resume is refused, as `agent resume` would refuse it, or `agent.secrets_unavailable` when a host-admin session's
    /// vault cannot be read.
    pub fn resume_after_restart(&self, id: &str) -> Result<AgentSession, AgentError> {
        let starts_as_admin = self
            .store()
            .agent_session_starts_as_admin(id)?
            .unwrap_or(false);
        let grant = if starts_as_admin {
            SecretGrant::Provide
        } else {
            SecretGrant::Withhold(WITHHELD_AFTER_RESTART)
        };
        let session = self.resume(id, None, grant)?;
        run_notes::append(
            &paths::run_dir(self.profile_dir(), id),
            RESUMED_AFTER_RESTART,
        );
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use massorca_core_git::Git;
    use massorca_core_store::{
        ProjectKind, ProjectRow, Store, WorkspaceKind, WorkspaceRow, WorkspaceState, new_id, now_ms,
    };
    use massorca_core_terminal::shell::EnvSnapshot;
    use massorca_core_terminal::{ManagerConfig, TerminalBackend, TerminalManager};
    use massorca_core_workspace::Workspaces;
    use massorca_protocol::codes;
    use massorca_protocol::methods::agents::{AgentDelegateParams, AgentStartParams};
    use serde_json::json;
    use zeroize::Zeroizing;

    use super::*;
    use crate::packages::BuiltInPackages;
    use crate::provided_env::{EnvProvider, ProvidedEnv, ProviderError};
    use crate::resolve::{SearchEnv, VendorSearch};
    use crate::sessions::AgentsConfig;

    type VaultState = Arc<Mutex<Result<Vec<(String, String)>, String>>>;

    fn write_probe_program(dir: &Path, log_path: &Path) -> PathBuf {
        let log = log_path.to_string_lossy();
        #[cfg(windows)]
        let (name, body) = (
            "probe-agent.cmd",
            format!(
                "@echo off\r\nif defined DEMO_TOKEN (\r\n  echo %1 %2 DEMO_TOKEN=set>> \"{log}\"\r\n) else (\r\n  echo %1 %2 DEMO_TOKEN=unset>> \"{log}\"\r\n)\r\nping -n 30 127.0.0.1 >nul\r\n"
            ),
        );
        #[cfg(not(windows))]
        let (name, body) = (
            "probe-agent.sh",
            format!(
                "#!/bin/sh\nif [ -n \"${{DEMO_TOKEN:-}}\" ]; then\n  echo \"$1 $2 DEMO_TOKEN=set\" >> \"{log}\"\nelse\n  echo \"$1 $2 DEMO_TOKEN=unset\" >> \"{log}\"\nfi\nsleep 30\n"
            ),
        );
        let script = dir.join(name);
        fs::write(&script, body).unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms).unwrap();
        }
        script
    }

    fn setup(
        vault: VaultState,
        provider_calls: Arc<Mutex<usize>>,
    ) -> (Agents, TerminalManager, String, PathBuf, tempfile::TempDir) {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let ws_dir = profile.path().join("work");
        fs::create_dir_all(&ws_dir).unwrap();
        let ws_path = ws_dir.to_string_lossy().into_owned();
        let project_id = new_id();
        store
            .insert_project(&ProjectRow {
                id: project_id.clone(),
                kind: ProjectKind::Folder,
                path: ws_path.clone(),
                path_key: ws_path.clone(),
                name: "app".to_owned(),
                workspaces_root: profile
                    .path()
                    .join("workspaces")
                    .to_string_lossy()
                    .into_owned(),
                added_at: now_ms(),
                base_ref: None,
                icon: None,
            })
            .unwrap();
        let workspace_id = new_id();
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: workspace_id.clone(),
                project_id,
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: ws_path.clone(),
                path_key: ws_path,
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now_ms(),
                comment: None,
                name_generated: false,
            })
            .unwrap();

        let log_path = profile.path().join("probe.log");
        let program = write_probe_program(profile.path(), &log_path);
        let kinds_dir = profile.path().join("agents").join("kinds");
        fs::create_dir_all(&kinds_dir).unwrap();
        let kind = json!({
            "id": "fake",
            "name": "Fake",
            "program": [program.to_string_lossy()],
            "prompt": { "mode": "argv" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
            "resume": ["--resume", "{ref}"]
        });
        fs::write(kinds_dir.join("fake.json"), kind.to_string()).unwrap();

        let env_provider = EnvProvider::new(move |_| {
            *provider_calls.lock().unwrap() += 1;
            match &*vault.lock().unwrap() {
                Ok(vars) => Ok(ProvidedEnv::new(
                    vars.iter()
                        .map(|(k, v)| (k.clone(), Zeroizing::new(v.clone())))
                        .collect(),
                )),
                Err(message) => Err(ProviderError(message.clone())),
            }
        });

        let terminals = TerminalManager::new(ManagerConfig::new(EnvSnapshot::current(), "test"));
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(terminals.clone()),
            workspaces: Arc::new(Workspaces::new(
                store,
                Git::with_binary("git"),
                profile.path().join("workspaces"),
            )),
            profile_dir: profile.path().to_path_buf(),
            massorca_bin: PathBuf::from("massorca"),
            conversations_default: profile.path().join("conversations"),
            env_provider: Some(env_provider),
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(crate::KindSettingsStore::in_memory()),
        });
        (agents, terminals, workspace_id, log_path, profile)
    }

    fn wait_for_log_line(log_path: &Path, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(log_path)
                && text.lines().any(|line| line.contains(needle))
            {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for `{needle}` in probe log");
    }

    #[test]
    fn host_admin_session_receives_vault_env_on_auto_resume_while_non_admin_and_delegated_do_not() {
        let vault: VaultState = Arc::new(Mutex::new(Ok(vec![(
            "DEMO_TOKEN".to_owned(),
            "placeholder-secret-1".to_owned(),
        )])));
        let calls = Arc::new(Mutex::new(0_usize));
        let (agents, terminals, workspace, log_path, _profile) =
            setup(vault.clone(), calls.clone());
        let start_params: AgentStartParams = serde_json::from_value(json!({
            "workspace": workspace,
            "kind": "fake",
            "read_only": true
        }))
        .unwrap();

        let admin = agents
            .start(start_params.clone(), SecretGrant::Provide)
            .unwrap();
        let admin_ref = admin.agent_ref.clone().expect("admin ref");
        wait_for_log_line(
            &log_path,
            &format!("--session-id {admin_ref} DEMO_TOKEN=set"),
        );
        assert!(admin.holds_secrets && admin.secrets_withheld.is_none());

        let non_admin = agents
            .start(start_params, SecretGrant::Withhold("standard device"))
            .unwrap();
        let non_admin_ref = non_admin.agent_ref.clone().expect("non_admin ref");
        wait_for_log_line(
            &log_path,
            &format!("--session-id {non_admin_ref} DEMO_TOKEN=unset"),
        );
        assert!(!non_admin.holds_secrets && non_admin.secrets_withheld.is_some());

        let delegate_params: AgentDelegateParams = serde_json::from_value(json!({
            "parent": admin.id,
            "prompt": "child",
            "read_only": true
        }))
        .unwrap();
        let delegated = agents
            .delegate(delegate_params, SecretGrant::Withhold("agent run"))
            .unwrap()
            .session;
        let delegated_ref = delegated.agent_ref.clone().expect("delegated ref");
        wait_for_log_line(
            &log_path,
            &format!("--session-id {delegated_ref} DEMO_TOKEN=unset"),
        );
        assert!(delegated.holds_secrets, "inherits sticky mark from parent");

        terminals.shutdown();
        assert_eq!(agents.mark_stale_on_startup().unwrap(), 3);
        assert_eq!(agents.sessions_to_resume_after_restart().unwrap().len(), 3);

        // Lock the vault: only HostAdmin fails with agent.secrets_unavailable; others resume without vault access.
        *vault.lock().unwrap() = Err("vault is locked".to_owned());
        let before_calls = *calls.lock().unwrap();
        assert_eq!(
            agents.resume_after_restart(&admin.id).unwrap_err().code,
            codes::AGENT_SECRETS_UNAVAILABLE
        );
        let after_admin_attempt = *calls.lock().unwrap();
        assert_eq!(after_admin_attempt, before_calls + 1);

        let resumed_non_admin = agents.resume_after_restart(&non_admin.id).unwrap();
        wait_for_log_line(
            &log_path,
            &format!("--resume {non_admin_ref} DEMO_TOKEN=unset"),
        );
        assert!(!resumed_non_admin.holds_secrets && resumed_non_admin.secrets_withheld.is_some());
        assert_eq!(*calls.lock().unwrap(), after_admin_attempt);

        let resumed_delegated = agents.resume_after_restart(&delegated.id).unwrap();
        wait_for_log_line(
            &log_path,
            &format!("--resume {delegated_ref} DEMO_TOKEN=unset"),
        );
        assert!(resumed_delegated.holds_secrets && resumed_delegated.secrets_withheld.is_some());
        assert_eq!(*calls.lock().unwrap(), after_admin_attempt);

        // Unlock the vault: HostAdmin resumes and receives vault env vars.
        *vault.lock().unwrap() = Ok(vec![(
            "DEMO_TOKEN".to_owned(),
            "placeholder-secret-1".to_owned(),
        )]);
        let resumed_admin = agents.resume_after_restart(&admin.id).unwrap();
        wait_for_log_line(&log_path, &format!("--resume {admin_ref} DEMO_TOKEN=set"));
        assert!(resumed_admin.holds_secrets && resumed_admin.secrets_withheld.is_none());
        let shown = agents.show(&admin.id).unwrap();
        assert!(
            shown.notes.iter().any(|note| note == RESUMED_AFTER_RESTART),
            "{:?}",
            shown.notes
        );

        terminals.shutdown();
    }

    #[test]
    fn host_lost_session_falls_back_to_auto_resume_preserving_starts_as_admin_rule() {
        let vault: VaultState = Arc::new(Mutex::new(Ok(vec![(
            "DEMO_TOKEN".to_owned(),
            "placeholder-secret-2".to_owned(),
        )])));
        let calls = Arc::new(Mutex::new(0_usize));
        let (agents, terminals, workspace, log_path, _profile) = setup(vault, calls);
        let start_params: AgentStartParams = serde_json::from_value(json!({
            "workspace": workspace,
            "kind": "fake",
            "read_only": true
        }))
        .unwrap();

        let admin = agents
            .start(start_params.clone(), SecretGrant::Provide)
            .unwrap();
        let non_admin = agents
            .start(start_params, SecretGrant::Withhold("standard device"))
            .unwrap();
        let admin_ref = admin.agent_ref.clone().expect("admin ref");
        let non_admin_ref = non_admin.agent_ref.clone().expect("non_admin ref");
        wait_for_log_line(
            &log_path,
            &format!("--session-id {admin_ref} DEMO_TOKEN=set"),
        );
        wait_for_log_line(
            &log_path,
            &format!("--session-id {non_admin_ref} DEMO_TOKEN=unset"),
        );

        // Simulate terminal-host loss during restart (`reattached = Some(&[])`).
        terminals.shutdown();
        assert_eq!(agents.reconcile_on_startup(Some(&[])).unwrap(), 2);
        assert_eq!(
            agents
                .show(&admin.id)
                .unwrap()
                .execution
                .exit
                .unwrap()
                .reason,
            massorca_protocol::methods::terminals::ExitReason::HostLost
        );
        assert_eq!(agents.sessions_to_resume_after_restart().unwrap().len(), 2);

        agents.resume_after_restart(&admin.id).unwrap();
        agents.resume_after_restart(&non_admin.id).unwrap();
        wait_for_log_line(&log_path, &format!("--resume {admin_ref} DEMO_TOKEN=set"));
        wait_for_log_line(
            &log_path,
            &format!("--resume {non_admin_ref} DEMO_TOKEN=unset"),
        );
        terminals.shutdown();
    }

    #[test]
    fn chat_session_delegation_token_persists_across_service_restart_and_resume() {
        let vault: VaultState = Arc::new(Mutex::new(Ok(Vec::new())));
        let calls = Arc::new(Mutex::new(0_usize));
        let (agents, terminals, workspace, _probe_log, profile) = setup(vault, calls);

        let chat_log = profile.path().join("chat-restart.log");
        #[cfg(windows)]
        let chat_prog = {
            let ps_path = profile.path().join("restart-chat.ps1");
            let log_ps = chat_log.display().to_string().replace('\'', "''");
            std::fs::write(
                &ps_path,
                format!(
                    "if ($args -contains '--version') {{ Write-Output '2.1.300'; exit 0 }}; if ($args -contains '--help') {{ exit 0 }}; [IO.File]::AppendAllText('{log_ps}', ('TOKEN:' + $env:MASSORCA_AGENT_TOKEN) + \"`n\"); while (($l = [Console]::In.ReadLine()) -ne $null) {{}}"
                ),
            )
            .unwrap();
            let cmd = profile.path().join("restart-chat.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let chat_prog = {
            let sh_path = profile.path().join("restart-chat.sh");
            let log_sh = chat_log.display().to_string().replace('\'', "'\\''");
            std::fs::write(
                &sh_path,
                format!(
                    "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--version\" ]; then echo '2.1.300'; exit 0; fi\n  if [ \"$a\" = \"--help\" ]; then exit 0; fi\ndone\nprintf 'TOKEN:%s\\n' \"$MASSORCA_AGENT_TOKEN\" >> '{log_sh}'\nwhile IFS= read -r _; do :; done\n"
                ),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };

        let kinds_dir = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        crate::chat::version::allow_test_version_probe(&chat_prog);
        std::fs::write(
            kinds_dir.join("chat-restart.json"),
            serde_json::json!({
                "id": "chat-restart",
                "name": "Chat Restart",
                "program": [chat_prog.to_string_lossy()],
                "prompt": { "mode": "argv" },
                "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
                "resume": ["--resume", "{ref}"],
                "chat": { "adapter": "claude-stream-json", "min_version": "0.0.0", "max_major": 99 }
            })
            .to_string(),
        )
        .unwrap();

        let parent = agents
            .start_chat_session(
                AgentStartParams {
                    workspace: Some(workspace),
                    kind: "chat-restart".to_owned(),
                    prompt: None,
                    title: None,
                    read_only: false,
                    request_id: None,
                    cols: None,
                    rows: None,
                    args: Vec::new(),
                    env: std::collections::BTreeMap::new(),
                    permission_mode: None,
                    model: None,
                    effort: None,
                    fast: None,
                    account: None,
                    trust_vendor_home: None,
                    unlisted: false,
                    side_question_of: None,
                    wire_prompt: None,
                },
                SecretGrant::Withhold("test"),
            )
            .expect("start chat-restart");
        wait_for_log_line(&chat_log, "TOKEN:");
        let initial_token = fs::read_to_string(&chat_log)
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("TOKEN:"))
            .unwrap()
            .trim()
            .to_owned();

        // Simulate unclean shutdown / service restart marking chat session as service_stopped.
        let run_id = agents
            .chat_run(&parent.id)
            .expect("live chat run")
            .run_id
            .clone();
        assert!(
            agents
                .store()
                .set_agent_session_chat_exit(
                    &parent.id,
                    &run_id,
                    &massorca_core_store::RunExit {
                        code: None,
                        signal: None,
                        reason: RunExitReason::ServiceStopped,
                        at: now_ms(),
                    },
                )
                .unwrap()
        );
        agents.stop_chat_runs();
        let deadline = Instant::now() + Duration::from_secs(5);
        while agents.chat_run(&parent.id).is_some() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            agents
                .sessions_to_resume_after_restart()
                .unwrap()
                .contains(&parent.id)
        );
        agents.resume_after_restart(&parent.id).unwrap();

        let child = agents
            .delegate(
                AgentDelegateParams {
                    parent: parent.id.clone(),
                    kind: Some("fake".to_owned()),
                    prompt: "inspect restart".to_owned(),
                    name: None,
                    title: None,
                    read_only: true,
                    same_workspace: false,
                    token: Some(initial_token),
                    request_id: Some(new_id()),
                    permission_mode: None,
                    model: None,
                    effort: None,
                    fast: None,
                    auto: false,
                    unlisted: false,
                },
                SecretGrant::Withhold("test"),
            )
            .expect("delegation succeeds after restart+resume using persisted token");

        let refused = agents
            .delegate(
                AgentDelegateParams {
                    parent: parent.id.clone(),
                    kind: Some("fake".to_owned()),
                    prompt: "bad token".to_owned(),
                    name: None,
                    title: None,
                    read_only: true,
                    same_workspace: false,
                    token: Some("wrong-token".to_owned()),
                    request_id: Some(new_id()),
                    permission_mode: None,
                    model: None,
                    effort: None,
                    fast: None,
                    auto: false,
                    unlisted: false,
                },
                SecretGrant::Withhold("test"),
            )
            .unwrap_err();
        assert_eq!(refused.code, codes::AGENT_HOOK_REFUSED);

        agents.stop(&child.session.id, true).unwrap();
        agents.stop(&parent.id, true).unwrap();
        terminals.shutdown();
    }

    #[test]
    fn teamwork_dispatch_sessions_are_excluded_from_restart_resume() {
        let profile = tempfile::tempdir().unwrap();
        let db_path = profile.path().join("store.sqlite3");
        let store = Store::open(&db_path).unwrap();
        let ws_dir = profile.path().join("work");
        fs::create_dir_all(&ws_dir).unwrap();
        let ws_path = ws_dir.to_string_lossy().into_owned();
        let project_id = new_id();
        store
            .insert_project(&ProjectRow {
                id: project_id.clone(),
                kind: ProjectKind::Folder,
                path: ws_path.clone(),
                path_key: ws_path.clone(),
                name: "app".to_owned(),
                workspaces_root: profile
                    .path()
                    .join("workspaces")
                    .to_string_lossy()
                    .into_owned(),
                added_at: now_ms(),
                base_ref: None,
                icon: None,
            })
            .unwrap();
        let workspace_id = new_id();
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: workspace_id.clone(),
                project_id,
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: ws_path.clone(),
                path_key: ws_path,
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now_ms(),
                comment: None,
                name_generated: false,
            })
            .unwrap();

        let log_path = profile.path().join("probe.log");
        let program = write_probe_program(profile.path(), &log_path);
        let kinds_dir = profile.path().join("agents").join("kinds");
        fs::create_dir_all(&kinds_dir).unwrap();
        let kind = json!({
            "id": "fake",
            "name": "Fake",
            "program": [program.to_string_lossy()],
            "prompt": { "mode": "argv" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
            "resume": ["--resume", "{ref}"]
        });
        fs::write(kinds_dir.join("fake.json"), kind.to_string()).unwrap();

        let terminals = TerminalManager::new(ManagerConfig::new(EnvSnapshot::current(), "test"));
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(terminals.clone()),
            workspaces: Arc::new(Workspaces::new(
                store,
                Git::with_binary("git"),
                profile.path().join("workspaces"),
            )),
            profile_dir: profile.path().to_path_buf(),
            massorca_bin: PathBuf::from("massorca"),
            conversations_default: profile.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(crate::KindSettingsStore::in_memory()),
        });

        let start_params: AgentStartParams = serde_json::from_value(json!({
            "workspace": workspace_id,
            "kind": "fake",
            "read_only": true
        }))
        .unwrap();
        let normal = agents
            .start(start_params.clone(), SecretGrant::Withhold("test"))
            .unwrap();
        let worker = agents
            .start(start_params, SecretGrant::Withhold("test"))
            .unwrap();
        wait_for_log_line(
            &log_path,
            &format!("--session-id {}", normal.agent_ref.as_deref().unwrap()),
        );
        wait_for_log_line(
            &log_path,
            &format!("--session-id {}", worker.agent_ref.as_deref().unwrap()),
        );

        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO orchestration_runs (id, title, created_at) VALUES ('run-1', 'run', ?1)",
            [now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_dispatches (id, run_id, role, session_id, kind, started_at)
             VALUES ('disp-1', 'run-1', 'worker', ?1, 'fake', ?2)",
            rusqlite::params![&worker.id, now],
        )
        .unwrap();

        terminals.shutdown();
        assert_eq!(agents.mark_stale_on_startup().unwrap(), 2);
        let to_resume = agents.sessions_to_resume_after_restart().unwrap();
        assert!(to_resume.contains(&normal.id), "to_resume={to_resume:?}");
        assert!(
            !to_resume.contains(&worker.id),
            "Teamwork dispatch session must be excluded from auto-resume: {to_resume:?}"
        );
    }
}
