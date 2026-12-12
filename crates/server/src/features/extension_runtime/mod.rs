//! Server-side [`ExtensionRuntime`] bridge assembling `ExtensionPoints`, `package_settings`,
//! Vault `secret_ref` resolution, and sandboxed hook execution for `core-agents`.

mod mcp;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_agents::extensions::{
    AgentLaunchExtensions, ExtensionHookEvent, ExtensionInstruction, ExtensionOutputStyle,
    ExtensionRuntime, ExtensionSubagent, HookContext, MAX_EXTENSION_DOCUMENT_BYTES,
    MAX_HOOK_CONTEXT_PAYLOAD_BYTES, bound_text, extract_hook_target, matches_hook_pattern,
};
use massorca_core_agents::{AgentError, SecretGrant};
use massorca_core_extensions::Extensions;
use massorca_core_extensions::contributions::SecretAccess;
use massorca_core_extensions::package_settings::{PackageSettings, get_package_settings};
use massorca_core_store::{ProjectComponentKind, ProjectComponentOverrideRow, Store};
use massorca_core_vault::{SecretValue, Vault, is_dangerous_env_name};
use zeroize::Zeroizing;

use crate::extension_points::{AgentHookPoint, ExtensionPoints, OutputStylePoint, SubagentPoint};
use crate::features::extension_process::{ExtensionHookRun, HostPrograms};
use crate::owner::Owner;

const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_HOOK_TIMEOUT_MS: u64 = 100;
const MAX_HOOK_TIMEOUT_MS: u64 = 30_000;
const ENV_HOOK_TIMEOUT_MS: &str = "MASSORCA_EXTENSION_HOOK_TIMEOUT_MS";

/// Bridges server extension points, persisted package settings, the profile Vault, and sandboxed
/// host hook execution into [`massorca_core_agents::Agents`].
pub(crate) struct ServerExtensionRuntime {
    extensions: Arc<Extensions>,
    store: Store,
    points: Arc<ExtensionPoints>,
    vault: Arc<Vault>,
    host_programs: Arc<HostPrograms>,
    /// Hook keys whose missing executable has already been warned about once (avoids per-session WARN spam).
    warned_missing_hooks: Mutex<HashSet<String>>,
    #[cfg(test)]
    hook_timeout_override: Option<Duration>,
}

impl ServerExtensionRuntime {
    /// Creates a runtime bridge backed by the server's extension, settings, vault, and process services.
    pub(crate) fn new(
        extensions: Arc<Extensions>,
        store: Store,
        points: Arc<ExtensionPoints>,
        vault: Arc<Vault>,
        host_programs: Arc<HostPrograms>,
    ) -> Self {
        Self {
            extensions,
            store,
            points,
            vault,
            host_programs,
            warned_missing_hooks: Mutex::new(HashSet::new()),
            #[cfg(test)]
            hook_timeout_override: None,
        }
    }

    fn settings_for<'a>(
        &self,
        cache: &'a mut HashMap<String, Option<PackageSettings>>,
        owner: &Owner,
    ) -> Option<&'a PackageSettings> {
        let Owner::Extension(pkg_id) = owner else {
            return None;
        };
        if !cache.contains_key(pkg_id) {
            let loaded = match get_package_settings(&self.extensions, &self.store, pkg_id) {
                Ok(settings) => Some(settings),
                Err(error) => {
                    tracing::warn!(
                        package = %pkg_id,
                        code = %error.code(),
                        "skipping extension runtime contributions for untrusted or unavailable package"
                    );
                    None
                }
            };
            cache.insert(pkg_id.clone(), loaded);
        }
        cache.get(pkg_id).and_then(Option::as_ref)
    }

    fn hook_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(override_timeout) = self.hook_timeout_override {
            return override_timeout;
        }
        std::env::var(ENV_HOOK_TIMEOUT_MS)
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map_or(DEFAULT_HOOK_TIMEOUT, |ms| {
                Duration::from_millis(ms.clamp(MIN_HOOK_TIMEOUT_MS, MAX_HOOK_TIMEOUT_MS))
            })
    }
}

struct ProjectOverrides {
    rows: Vec<ProjectComponentOverrideRow>,
}

impl ProjectOverrides {
    fn load(store: &Store, project_id: &str) -> Self {
        let rows = match store.list_project_component_overrides(project_id) {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    project_id = %project_id,
                    %error,
                    "failed to load project component overrides; using global defaults"
                );
                Vec::new()
            }
        };
        Self { rows }
    }

    fn get(&self, kind: ProjectComponentKind, id: &str) -> Option<bool> {
        self.rows
            .iter()
            .find(|row| row.kind == kind && row.component_id == id)
            .map(|row| row.enabled)
    }

    fn plugin_disabled(&self, package_id: &str) -> bool {
        self.get(ProjectComponentKind::Plugin, package_id) == Some(false)
    }

    fn mcp_enabled(&self, key: &str, pkg: &PackageSettings) -> bool {
        if self.plugin_disabled(&pkg.id) {
            return false;
        }
        if let Some(enabled) = self
            .get(ProjectComponentKind::Mcp, key)
            .or_else(|| self.get(ProjectComponentKind::Mcp, short_id(key)))
        {
            return enabled;
        }
        mcp::mcp_server_enabled(key, pkg)
    }

    fn subagent_enabled(&self, key: &str, point: &SubagentPoint, pkg: &PackageSettings) -> bool {
        if self.plugin_disabled(&pkg.id) {
            return false;
        }
        if let Some(enabled) = self
            .get(ProjectComponentKind::Agent, key)
            .or_else(|| self.get(ProjectComponentKind::Agent, short_id(key)))
            .or_else(|| self.get(ProjectComponentKind::Agent, &point.name))
        {
            return enabled;
        }
        subagent_enabled(key, pkg)
    }
}

impl ExtensionRuntime for ServerExtensionRuntime {
    fn launch_extensions(
        &self,
        project_id: &str,
        grant: SecretGrant,
    ) -> Result<AgentLaunchExtensions, AgentError> {
        let overrides = ProjectOverrides::load(&self.store, project_id);
        let mut settings_cache = HashMap::new();
        let mut out = AgentLaunchExtensions::default();

        for entry in self.points.instructions.list() {
            let Some(pkg) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if !overrides.plugin_disabled(&pkg.id)
                && instruction_enabled(&entry.key, pkg)
                && let Some(content) = read_bounded_document(&entry.value.document)
            {
                out.instructions.push(ExtensionInstruction {
                    id: entry.key.clone(),
                    package_id: pkg.id.clone(),
                    title: entry.value.title.clone(),
                    content,
                });
            }
        }

        for entry in self.points.output_styles.list() {
            let Some(pkg) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if !overrides.plugin_disabled(&pkg.id)
                && output_style_enabled(&entry.key, &entry.value, pkg)
                && let Some(content) = read_bounded_document(&entry.value.document)
            {
                out.output_styles.push(ExtensionOutputStyle {
                    id: entry.key.clone(),
                    package_id: pkg.id.clone(),
                    name: entry.value.name.clone(),
                    description: entry.value.description.clone(),
                    content,
                });
            }
        }

        for entry in self.points.subagents.list() {
            let Some(pkg) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if overrides.subagent_enabled(&entry.key, &entry.value, pkg)
                && let Some(item) = load_subagent(&entry.key, &entry.value, &pkg.id)
            {
                out.subagents.push(item);
            }
        }

        let mut requested_secrets: BTreeSet<String> = BTreeSet::new();
        for entry in self.points.mcp_servers.list() {
            let Some(pkg) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if !overrides.mcp_enabled(&entry.key, pkg) {
                continue;
            }
            let Some(server) = mcp::build_mcp_server(&entry.key, &entry.value, pkg) else {
                continue;
            };
            mcp::collect_mcp_secrets(&entry.value, pkg, &mut requested_secrets);
            out.mcp_servers.push(server);
        }

        for entry in self.points.agent_hooks.list() {
            let Some(event) = ExtensionHookEvent::from_wire_or_vendor(&entry.value.event) else {
                continue;
            };
            let Some(pkg) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if !overrides.plugin_disabled(&pkg.id) && hook_enabled(&entry.key, &entry.value, pkg) {
                out.hook_events.insert(event);
            }
        }

        mcp::apply_vault_secrets(&self.vault, project_id, grant, &requested_secrets, &mut out)?;

        Ok(out)
    }

    fn subagents(&self) -> Vec<ExtensionSubagent> {
        let mut settings_cache = HashMap::new();
        let mut out = Vec::new();
        for entry in self.points.subagents.list() {
            let Some(pkg) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if subagent_enabled(&entry.key, pkg)
                && let Some(item) = load_subagent(&entry.key, &entry.value, &pkg.id)
            {
                out.push(item);
            }
        }
        out
    }

    fn dispatch_hook(&self, context: &HookContext) {
        let hooks = self.points.agent_hooks.list();
        if hooks.is_empty() {
            return;
        }
        let target_owned = if context.tool_name.is_none() {
            extract_hook_target(context.event, &context.kind, context.payload.as_deref())
        } else {
            None
        };
        let target = context.tool_name.as_deref().or(target_owned.as_deref());
        let timeout = self.hook_timeout();

        let overrides = self
            .store
            .get_workspace(&context.workspace_id)
            .ok()
            .flatten()
            .map(|ws| ProjectOverrides::load(&self.store, &ws.project_id));
        let mut settings_cache = HashMap::new();
        let mut vault_cache: Option<Vec<(String, SecretValue)>> = None;

        for entry in hooks {
            let Some(event) = ExtensionHookEvent::from_wire_or_vendor(&entry.value.event) else {
                continue;
            };
            if event != context.event {
                continue;
            }
            let Some(pkg_settings) = self.settings_for(&mut settings_cache, &entry.owner) else {
                continue;
            };
            if overrides
                .as_ref()
                .is_some_and(|ov| ov.plugin_disabled(&pkg_settings.id))
            {
                continue;
            }
            if !hook_enabled(&entry.key, &entry.value, pkg_settings)
                || !matches_hook_pattern(entry.value.matcher.as_deref(), target)
            {
                continue;
            }

            let pkg_id = pkg_settings.id.clone();
            let non_secret_settings = non_secret_settings_map(pkg_settings);
            let secret_refs = if context.may_access_secrets {
                permitted_secret_refs(pkg_settings, &entry.value.allowed_secrets)
            } else {
                Vec::new()
            };

            let mut secret_env: Vec<(String, Zeroizing<String>)> = Vec::new();
            if !secret_refs.is_empty() {
                if vault_cache.is_none() {
                    match self.vault.environment_for(&context.workspace_id) {
                        Ok(vars) => vault_cache = Some(vars),
                        Err(error) => {
                            tracing::warn!(
                                hook = %entry.key,
                                %error,
                                "extension hook secret resolution failed; running hook without vault secrets"
                            );
                            vault_cache = Some(Vec::new());
                        }
                    }
                }
                if let Some(vars) = vault_cache.as_deref() {
                    let wanted: BTreeSet<String> = secret_refs.into_iter().collect();
                    secret_env = select_permitted_secrets(vars, &wanted);
                }
            }

            let input = build_hook_stdin(context, &non_secret_settings);
            let env = build_hook_env(&entry.key, &pkg_id, &entry.value, context, &secret_env);
            match self.host_programs.run_extension_hook(ExtensionHookRun {
                package_root: &entry.value.package_root,
                workspace_dir: context.workspace_path.as_deref(),
                command_name: &entry.value.command,
                args: &entry.value.args,
                env: &env,
                input: &input,
                timeout,
            }) {
                Ok(exit) if exit.timed_out => {
                    tracing::warn!(hook = %entry.key, event = %context.event.wire(), "extension hook timed out and was terminated");
                }
                Ok(exit) if !exit.success() => {
                    tracing::warn!(hook = %entry.key, event = %context.event.wire(), code = ?exit.code, "extension hook exited non-zero");
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let first_missing = self
                        .warned_missing_hooks
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(entry.key.clone());
                    if first_missing {
                        tracing::warn!(
                            hook = %entry.key,
                            event = %context.event.wire(),
                            %error,
                            "extension hook executable not found; suppressing further warnings for this hook"
                        );
                    } else {
                        tracing::debug!(
                            hook = %entry.key,
                            event = %context.event.wire(),
                            %error,
                            "extension hook executable not found"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(hook = %entry.key, event = %context.event.wire(), %error, "extension hook failed to run");
                }
            }
        }
    }
}

pub(super) fn short_id(key: &str) -> &str {
    key.split_once('/').map_or(key, |(_, short)| short)
}

fn bool_setting(settings: &PackageSettings, key: &str) -> Option<bool> {
    settings
        .settings
        .iter()
        .find(|item| item.key == key && item.value_type == "boolean")
        .and_then(|item| item.value.as_bool())
}

fn string_setting<'a>(settings: &'a PackageSettings, key: &str) -> Option<&'a str> {
    settings
        .settings
        .iter()
        .find(|item| item.key == key && matches!(item.value_type, "string" | "enum"))
        .and_then(|item| item.value.as_str())
        .map(str::trim)
        .filter(|val| !val.is_empty())
}

pub(super) fn item_enabled_with_defaults(
    full_key: &str,
    category_keys: &[&str],
    settings: &PackageSettings,
) -> bool {
    if bool_setting(settings, "enabled") == Some(false) {
        return false;
    }
    if category_keys
        .iter()
        .any(|cat| bool_setting(settings, cat) == Some(false))
    {
        return false;
    }
    let id = short_id(full_key);
    let per_item_suffix = format!("{id}_enabled");
    let per_item_prefix = format!("enable_{id}");
    bool_setting(settings, &per_item_suffix) != Some(false)
        && bool_setting(settings, &per_item_prefix) != Some(false)
}

fn instruction_enabled(key: &str, settings: &PackageSettings) -> bool {
    item_enabled_with_defaults(key, &["instructions_enabled"], settings)
}

fn output_style_enabled(key: &str, point: &OutputStylePoint, settings: &PackageSettings) -> bool {
    if !item_enabled_with_defaults(key, &["output_styles_enabled"], settings) {
        return false;
    }
    if let Some(selected) = string_setting(settings, "output_style") {
        if selected.eq_ignore_ascii_case("none") || selected.eq_ignore_ascii_case("off") {
            return false;
        }
        let id = short_id(key);
        return selected.eq_ignore_ascii_case(id) || selected.eq_ignore_ascii_case(&point.name);
    }
    true
}

fn subagent_enabled(key: &str, settings: &PackageSettings) -> bool {
    item_enabled_with_defaults(key, &["subagents_enabled"], settings)
}

fn hook_enabled(key: &str, point: &AgentHookPoint, settings: &PackageSettings) -> bool {
    if bool_setting(settings, "enabled") == Some(false) {
        return false;
    }
    if let Some(toggle) = point.setting_toggle.as_deref() {
        return bool_setting(settings, toggle) == Some(true);
    }
    item_enabled_with_defaults(key, &["hooks_enabled", "agent_hooks_enabled"], settings)
}

fn load_subagent(key: &str, point: &SubagentPoint, package_id: &str) -> Option<ExtensionSubagent> {
    Some(ExtensionSubagent {
        id: key.to_owned(),
        package_id: package_id.to_owned(),
        name: point.name.clone(),
        description: point.description.clone(),
        document: point.document.clone(),
        content: read_bounded_document(&point.document)?,
    })
}

fn read_bounded_document(path: &Path) -> Option<String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "extension document could not be read");
            return None;
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        tracing::warn!(path = %path.display(), "refusing non-regular or symlinked extension document");
        return None;
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "failed to open extension document");
            return None;
        }
    };
    let mut bytes = Vec::with_capacity(MAX_EXTENSION_DOCUMENT_BYTES.min(8192));
    if let Err(error) = file
        .by_ref()
        .take((MAX_EXTENSION_DOCUMENT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
    {
        tracing::warn!(path = %path.display(), %error, "failed while reading extension document");
        return None;
    }
    let lossy = String::from_utf8_lossy(&bytes);
    Some(bound_text(&lossy, MAX_EXTENSION_DOCUMENT_BYTES))
}

pub(super) fn permitted_secret_refs(
    settings: &PackageSettings,
    allowed_secrets: &SecretAccess,
) -> Vec<String> {
    if matches!(allowed_secrets, SecretAccess::None) {
        return Vec::new();
    }
    settings
        .settings
        .iter()
        .filter(|setting| setting.value_type == "secret_ref")
        .filter_map(|setting| setting.value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .filter(|name| is_safe_secret_env_name(name) && allowed_secrets.allows(name))
        .map(str::to_owned)
        .collect()
}

pub(super) fn is_safe_secret_env_name(name: &str) -> bool {
    !is_dangerous_env_name(name) && !name.to_ascii_uppercase().starts_with("MASSORCA_")
}

pub(super) fn select_permitted_secrets(
    vault_vars: &[(String, SecretValue)],
    wanted: &BTreeSet<String>,
) -> Vec<(String, Zeroizing<String>)> {
    vault_vars
        .iter()
        .filter(|(name, _)| wanted.contains(name) && is_safe_secret_env_name(name))
        .map(|(name, value)| (name.clone(), Zeroizing::new(value.expose().to_owned())))
        .collect()
}

fn non_secret_settings_map(settings: &PackageSettings) -> BTreeMap<String, serde_json::Value> {
    settings
        .settings
        .iter()
        .filter(|setting| setting.value_type != "secret_ref")
        .map(|setting| (setting.key.clone(), setting.value.clone()))
        .collect()
}

fn build_hook_stdin(
    context: &HookContext,
    settings: &BTreeMap<String, serde_json::Value>,
) -> Vec<u8> {
    let payload = context
        .payload
        .as_deref()
        .map(|raw| bound_text(raw, MAX_HOOK_CONTEXT_PAYLOAD_BYTES));
    serde_json::to_vec(&serde_json::json!({
        "event": context.event.wire(),
        "session_id": &context.session_id,
        "kind": &context.kind,
        "workspace_id": &context.workspace_id,
        "tool_name": &context.tool_name,
        "payload": payload,
        "settings": settings,
    }))
    .unwrap_or_default()
}

fn build_hook_env(
    hook_id: &str,
    package_id: &str,
    point: &AgentHookPoint,
    context: &HookContext,
    secret_env: &[(String, Zeroizing<String>)],
) -> Vec<(String, String)> {
    let mut env = vec![
        (
            "MASSORCA_HOOK_EVENT".to_owned(),
            context.event.wire().to_owned(),
        ),
        ("MASSORCA_HOOK_ID".to_owned(), hook_id.to_owned()),
        ("MASSORCA_EXTENSION_ID".to_owned(), package_id.to_owned()),
        (
            "MASSORCA_EXTENSION_ROOT".to_owned(),
            point.package_root.to_string_lossy().into_owned(),
        ),
        (
            "MASSORCA_AGENT_SESSION".to_owned(),
            context.session_id.clone(),
        ),
        ("MASSORCA_AGENT_KIND".to_owned(), context.kind.clone()),
        (
            "MASSORCA_WORKSPACE_ID".to_owned(),
            context.workspace_id.clone(),
        ),
    ];
    for (name, value) in secret_env {
        env.push((name.clone(), (**value).clone()));
    }
    env
}

#[cfg(test)]
mod project_override_tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    use massorca_core_agents::SecretGrant;
    use massorca_core_agents::extensions::{ExtensionHookEvent, ExtensionRuntime};
    use massorca_core_extensions::Extensions;
    use massorca_core_extensions::source::Source;
    use massorca_core_store::{
        ProjectComponentKind, ProjectComponentOverrideRow, ProjectKind, ProjectRow, Store,
    };
    use massorca_core_vault::Vault;
    use massorca_profile::Profile;

    use super::ServerExtensionRuntime;
    use crate::extension_points::ExtensionPoints;
    use crate::features::extension_process::HostPrograms;

    fn setup_runtime_with_project(dir: &Path, project_id: &str) -> (ServerExtensionRuntime, Store) {
        let home = dir.join("home");
        massorca_profile::create_home(&home).unwrap();
        let profile =
            Profile::resolve_with(Some(home), Some("default".to_owned()), |_| None).unwrap();

        let src = dir.join("pkg-src");
        fs::create_dir_all(src.join("docs")).unwrap();
        fs::create_dir_all(src.join("agents")).unwrap();
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(
            src.join("extension.json"),
            r#"{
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
                    { "kind": "process", "scope": { "programs": ["bin/server"] }, "reason": "Runs MCP server." }
                ],
                "contributes": {
                    "instructions": [{"id": "inst-a", "title": "Guide", "path": "docs/guide.md"}],
                    "subagents": [{"id": "auditor", "name": "Auditor", "description": "Audits code", "path": "agents/auditor.md"}],
                    "mcpServers": [{"id": "srv", "command": ["bin/server", "--stdio"]}],
                    "agentHooks": [{"id": "h1", "event": "prompt_submit", "command": "echo"}]
                }
            }"#,
        )
        .unwrap();
        fs::write(src.join("docs/guide.md"), "Follow rules.").unwrap();
        fs::write(src.join("agents/auditor.md"), "Audit code.").unwrap();
        fs::write(src.join("bin/server"), "placeholder").unwrap();

        let store = Store::open(dir.join("store.db")).unwrap();
        store
            .insert_project(&ProjectRow {
                id: project_id.to_owned(),
                kind: ProjectKind::Folder,
                path: dir.to_string_lossy().into_owned(),
                path_key: dir.to_string_lossy().into_owned(),
                name: project_id.to_owned(),
                workspaces_root: dir.join("wt").to_string_lossy().into_owned(),
                added_at: 1,
                base_ref: None,
                icon: None,
            })
            .unwrap();

        let vault = Arc::new(Vault::new(store.clone(), dir.join("vault"), true));
        let host = Arc::new(HostPrograms::default());
        let extensions = Arc::new(Extensions::new(&profile, host.clone(), host.clone()));
        let review = extensions.inspect(&Source::Dir(src.clone())).unwrap();
        extensions
            .install(&Source::Dir(src), Some(&review.consent), false, None)
            .unwrap();
        let points = Arc::new(ExtensionPoints::default());
        let enabled = extensions.enabled_packages().unwrap();
        points.sync(&enabled);

        let runtime = ServerExtensionRuntime::new(extensions, store.clone(), points, vault, host);
        (runtime, store)
    }

    #[test]
    fn per_project_overrides_disable_mcp_subagent_and_plugin_contributions() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, store) = setup_runtime_with_project(dir.path(), "proj-1");

        let baseline = runtime
            .launch_extensions("proj-1", SecretGrant::Withhold("test"))
            .expect("baseline launch");
        assert_eq!(baseline.instructions.len(), 1);
        assert_eq!(baseline.subagents.len(), 1);
        assert_eq!(baseline.mcp_servers.len(), 1);
        assert!(
            baseline
                .hook_events
                .contains(&ExtensionHookEvent::PromptSubmit)
        );

        // Disable MCP and subagent individually for proj-1.
        store
            .set_project_component_override(&ProjectComponentOverrideRow {
                project_id: "proj-1".to_owned(),
                kind: ProjectComponentKind::Mcp,
                component_id: "acme.demo/srv".to_owned(),
                enabled: false,
                updated_at: 10,
            })
            .unwrap();
        store
            .set_project_component_override(&ProjectComponentOverrideRow {
                project_id: "proj-1".to_owned(),
                kind: ProjectComponentKind::Agent,
                component_id: "acme.demo/auditor".to_owned(),
                enabled: false,
                updated_at: 11,
            })
            .unwrap();

        let scoped = runtime
            .launch_extensions("proj-1", SecretGrant::Withhold("test"))
            .expect("scoped launch");
        assert_eq!(scoped.instructions.len(), 1);
        assert!(scoped.subagents.is_empty());
        assert!(scoped.mcp_servers.is_empty());

        // Disable the whole plugin for proj-1.
        store
            .set_project_component_override(&ProjectComponentOverrideRow {
                project_id: "proj-1".to_owned(),
                kind: ProjectComponentKind::Plugin,
                component_id: "acme.demo".to_owned(),
                enabled: false,
                updated_at: 12,
            })
            .unwrap();

        let disabled = runtime
            .launch_extensions("proj-1", SecretGrant::Withhold("test"))
            .expect("disabled plugin launch");
        assert!(disabled.instructions.is_empty());
        assert!(disabled.subagents.is_empty());
        assert!(disabled.mcp_servers.is_empty());
        assert!(disabled.hook_events.is_empty());
    }
}
