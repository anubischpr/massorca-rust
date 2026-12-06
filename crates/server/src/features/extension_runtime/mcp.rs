use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use massorca_core_agents::extensions::{AgentLaunchExtensions, ExtensionMcpServer};
use massorca_core_agents::{AgentError, ProvidedEnv, SecretGrant};
use massorca_core_extensions::package_settings::{PackageSettingValue, PackageSettings};
use massorca_core_vault::{Vault, is_dangerous_env_name};
use massorca_protocol::codes;

use super::{
    item_enabled_with_defaults, permitted_secret_refs, select_permitted_secrets, short_id,
};
use crate::extension_points::McpServerPoint;

pub(super) fn mcp_server_enabled(key: &str, settings: &PackageSettings) -> bool {
    item_enabled_with_defaults(key, &["mcp_enabled", "mcp_servers_enabled"], settings)
}

pub(super) fn build_mcp_server(
    key: &str,
    point: &McpServerPoint,
    settings: &PackageSettings,
) -> Option<ExtensionMcpServer> {
    if !point.process_permitted {
        tracing::warn!(
            mcp_server = %key,
            "skipping extension MCP server without process permission"
        );
        return None;
    }
    let mut command = point.command.clone();
    let program = command.first_mut()?;
    if program.contains(['/', '\\']) || Path::new(program).is_absolute() {
        let resolved = resolve_package_relative_program(&point.package_root, program)?;
        *program = resolved.to_string_lossy().into_owned();
    }
    let mut env = BTreeMap::new();
    for setting in &settings.settings {
        if setting.value_type == "secret_ref" {
            continue;
        }
        let Some(rendered) = render_non_secret_setting(setting) else {
            continue;
        };
        let env_name = format!(
            "MASSORCA_EXT_SETTING_{}",
            setting.key.to_ascii_uppercase().replace('-', "_")
        );
        if !is_dangerous_env_name(&env_name) {
            env.insert(env_name, rendered);
        }
    }
    Some(ExtensionMcpServer {
        id: key.to_owned(),
        server_id: short_id(key).to_owned(),
        package_id: settings.id.clone(),
        command,
        env,
    })
}

pub(super) fn apply_vault_secrets(
    vault: &Vault,
    project_id: &str,
    grant: SecretGrant,
    requested_secrets: &BTreeSet<String>,
    out: &mut AgentLaunchExtensions,
) -> Result<(), AgentError> {
    if grant != SecretGrant::Provide || requested_secrets.is_empty() {
        return Ok(());
    }
    let vault_vars = vault.environment_for(project_id).map_err(|error| {
        AgentError::new(
            codes::AGENT_SECRETS_UNAVAILABLE,
            format!("extension secret resolution failed: {error}"),
        )
    })?;
    let resolved = select_permitted_secrets(&vault_vars, requested_secrets);
    if !resolved.is_empty() {
        out.provided_env = ProvidedEnv::new(resolved);
    }
    Ok(())
}

fn resolve_package_relative_program(package_root: &Path, program: &str) -> Option<PathBuf> {
    let rel = Path::new(program);
    if rel.is_absolute() {
        tracing::warn!(%program, "refusing absolute MCP server command");
        return None;
    }
    let mut resolved = package_root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                tracing::warn!(%program, "refusing path-escaping MCP server command");
                return None;
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&resolved)
        && meta.file_type().is_symlink()
    {
        tracing::warn!(path = %resolved.display(), "refusing symlinked MCP server command");
        return None;
    }
    Some(resolved)
}

fn render_non_secret_setting(setting: &PackageSettingValue) -> Option<String> {
    match &setting.value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Null | serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            None
        }
    }
}

pub(super) fn collect_mcp_secrets(
    point: &McpServerPoint,
    settings: &PackageSettings,
    requested_secrets: &mut BTreeSet<String>,
) {
    for secret_name in permitted_secret_refs(settings, &point.allowed_secrets) {
        requested_secrets.insert(secret_name);
    }
}
