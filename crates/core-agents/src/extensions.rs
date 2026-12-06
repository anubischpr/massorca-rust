//! Extension runtime inputs for agent launches and lifecycle hooks.
//!
//! `core-agents` stays decoupled from `core-extensions` and `ext-package`: the server assembles these plain runtime
//! structures from `ExtensionPoints`, per-package settings, and Vault secrets, and implements [`ExtensionRuntime`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use regex::{Regex, escape};
use serde::Serialize;

use crate::provided_env::{ProvidedEnv, SecretGrant};
use crate::sessions::AgentError;

/// Maximum bytes kept from any extension instruction, output style, or subagent document.
pub const MAX_EXTENSION_DOCUMENT_BYTES: usize = 32 * 1024;

/// Maximum bytes forwarded from a hook payload to an extension hook process on stdin.
pub const MAX_HOOK_CONTEXT_PAYLOAD_BYTES: usize = 16 * 1024;

/// Lifecycle hook events supported by extension `agentHooks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionHookEvent {
    SessionStart,
    PromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
    SubagentStop,
}

impl ExtensionHookEvent {
    /// Wire/manifest name of this hook event.
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::PromptSubmit => "prompt_submit",
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::Stop => "stop",
            Self::SubagentStop => "subagent_stop",
        }
    }

    /// Event key used in `claude-settings.json` hooks.
    #[must_use]
    pub const fn claude_event_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::PromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::Stop => "Stop",
            Self::SubagentStop => "SubagentStop",
        }
    }

    /// Parses a wire name or vendor hook event name into [`ExtensionHookEvent`].
    #[must_use]
    pub fn from_wire_or_vendor(name: &str) -> Option<Self> {
        match name {
            "session_start" | "SessionStart" | "start" => Some(Self::SessionStart),
            "prompt_submit" | "UserPromptSubmit" | "prompt" => Some(Self::PromptSubmit),
            "pre_tool_use" | "PreToolUse" => Some(Self::PreToolUse),
            "post_tool_use" | "PostToolUse" => Some(Self::PostToolUse),
            "stop" | "Stop" | "turn-complete" => Some(Self::Stop),
            "subagent_stop" | "SubagentStop" => Some(Self::SubagentStop),
            _ => None,
        }
    }
}

/// An enabled instruction document contributed by an extension.
#[derive(Clone, PartialEq, Eq)]
pub struct ExtensionInstruction {
    pub id: String,
    pub package_id: String,
    pub title: Option<String>,
    pub content: String,
}

impl fmt::Debug for ExtensionInstruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionInstruction")
            .field("id", &self.id)
            .field("package_id", &self.package_id)
            .field("title", &self.title)
            .field("content_bytes", &self.content.len())
            .finish()
    }
}

/// An enabled output style document contributed by an extension.
#[derive(Clone, PartialEq, Eq)]
pub struct ExtensionOutputStyle {
    pub id: String,
    pub package_id: String,
    pub name: String,
    pub description: Option<String>,
    pub content: String,
}

impl fmt::Debug for ExtensionOutputStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionOutputStyle")
            .field("id", &self.id)
            .field("package_id", &self.package_id)
            .field("name", &self.name)
            .field("content_bytes", &self.content.len())
            .finish()
    }
}

/// An enabled subagent definition contributed by an extension.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ExtensionSubagent {
    pub id: String,
    pub package_id: String,
    pub name: String,
    pub description: String,
    pub document: PathBuf,
    pub content: String,
}

impl fmt::Debug for ExtensionSubagent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionSubagent")
            .field("id", &self.id)
            .field("package_id", &self.package_id)
            .field("name", &self.name)
            .field("document", &self.document)
            .field("content_bytes", &self.content.len())
            .finish()
    }
}

/// An enabled MCP server contributed by an extension.
///
/// `env` holds only non-secret setting values; Vault `secret_ref` values travel exclusively through
/// [`AgentLaunchExtensions::provided_env`].
#[derive(Clone, PartialEq, Eq)]
pub struct ExtensionMcpServer {
    pub id: String,
    pub server_id: String,
    pub package_id: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl fmt::Debug for ExtensionMcpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionMcpServer")
            .field("id", &self.id)
            .field("server_id", &self.server_id)
            .field("package_id", &self.package_id)
            .field("command_len", &self.command.len())
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Resolved extension contributions for one agent launch.
#[derive(Clone, Default)]
pub struct AgentLaunchExtensions {
    pub instructions: Vec<ExtensionInstruction>,
    pub output_styles: Vec<ExtensionOutputStyle>,
    pub subagents: Vec<ExtensionSubagent>,
    pub mcp_servers: Vec<ExtensionMcpServer>,
    pub hook_events: BTreeSet<ExtensionHookEvent>,
    pub provided_env: ProvidedEnv,
}

impl fmt::Debug for AgentLaunchExtensions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentLaunchExtensions")
            .field("instructions", &self.instructions.len())
            .field("output_styles", &self.output_styles.len())
            .field("subagents", &self.subagents.len())
            .field("mcp_servers", &self.mcp_servers.len())
            .field("hook_events", &self.hook_events)
            .field(
                "provided_env_names",
                &self.provided_env.names().collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// Bounded context passed to [`ExtensionRuntime::dispatch_hook`].
#[derive(Clone)]
pub struct HookContext {
    pub event: ExtensionHookEvent,
    pub session_id: String,
    pub kind: String,
    pub workspace_id: String,
    pub workspace_path: Option<PathBuf>,
    pub tool_name: Option<String>,
    pub payload: Option<String>,
    /// True only when the session's run was granted Vault secrets by a HostAdmin owner client.
    pub may_access_secrets: bool,
}

impl fmt::Debug for HookContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HookContext")
            .field("event", &self.event)
            .field("session_id", &self.session_id)
            .field("kind", &self.kind)
            .field("workspace_id", &self.workspace_id)
            .field("tool_name", &self.tool_name)
            .field("payload_bytes", &self.payload.as_ref().map(String::len))
            .field("may_access_secrets", &self.may_access_secrets)
            .finish()
    }
}

/// Host bridge supplying active extension contributions, settings, and hook execution to [`crate::Agents`].
pub trait ExtensionRuntime: Send + Sync {
    /// Resolves enabled instructions, output styles, subagents, MCP servers, and Vault `secret_ref` env vars
    /// for a launch in `project_id`.
    ///
    /// # Errors
    /// Fails when Vault secret resolution fails while `grant` is [`SecretGrant::Provide`].
    fn launch_extensions(
        &self,
        project_id: &str,
        grant: SecretGrant,
    ) -> Result<AgentLaunchExtensions, AgentError>;

    /// Lists enabled contributed subagents alongside existing launch context.
    fn subagents(&self) -> Vec<ExtensionSubagent>;

    /// Dispatches matching enabled `agentHooks` for `context`. Failures and timeouts are logged and never crash.
    fn dispatch_hook(&self, context: &HookContext);
}

/// Truncates `text` to at most `max_bytes` on a UTF-8 char boundary.
#[must_use]
pub fn bound_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Extracts the matcher target from a hook payload JSON or falls back to the agent kind where appropriate.
#[must_use]
pub fn extract_hook_target(
    event: ExtensionHookEvent,
    kind: &str,
    payload: Option<&str>,
) -> Option<String> {
    let parsed = payload.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    let field = |keys: &[&str]| -> Option<String> {
        let obj = parsed.as_ref()?.as_object()?;
        keys.iter().find_map(|key| {
            obj.get(*key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|val| !val.is_empty())
                .map(str::to_owned)
        })
    };
    match event {
        ExtensionHookEvent::PreToolUse | ExtensionHookEvent::PostToolUse => {
            field(&["tool_name", "tool", "name", "matcher"])
        }
        ExtensionHookEvent::SubagentStop => field(&[
            "agent_type",
            "subagent_type",
            "agent",
            "name",
            "tool_name",
            "matcher",
        ])
        .or_else(|| Some(kind.to_owned())),
        ExtensionHookEvent::SessionStart
        | ExtensionHookEvent::PromptSubmit
        | ExtensionHookEvent::Stop => {
            field(&["matcher", "kind", "source"]).or_else(|| Some(kind.to_owned()))
        }
    }
}

/// Evaluates an optional regex or glob hook matcher against `target`.
///
/// - `None` or `"*"` matches every occurrence.
/// - Pure glob patterns (e.g. `mcp__*`, `*.rs`) are converted to anchored regexes.
/// - Regex patterns (e.g. `Edit|Write`, `^Bash$`) are anchored as full matches; invalid regexes fail closed.
#[must_use]
pub fn matches_hook_pattern(pattern: Option<&str>, target: Option<&str>) -> bool {
    let Some(pattern) = pattern.map(str::trim).filter(|p| !p.is_empty()) else {
        return true;
    };
    if pattern == "*" {
        return true;
    }
    let Some(target) = target else {
        return false;
    };
    let regex = if is_plain_glob(pattern) {
        glob_to_regex(pattern)
    } else {
        Regex::new(&format!("^(?:{pattern})$"))
    };
    regex.is_ok_and(|re| re.is_match(target))
}

fn is_plain_glob(pattern: &str) -> bool {
    let has_glob = pattern.contains(['*', '?']);
    let has_regex = pattern.contains(".*")
        || pattern.contains(".+")
        || pattern.contains(['[', ']', '(', ')', '|', '^', '$', '\\', '{', '}']);
    has_glob && !has_regex
}

fn glob_to_regex(pattern: &str) -> Result<Regex, regex::Error> {
    let mut out = String::from("^");
    for ch in pattern.chars() {
        match ch {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            other => out.push_str(&escape(&other.to_string())),
        }
    }
    out.push('$');
    Regex::new(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_event_maps_wire_and_vendor_names() {
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("SessionStart"),
            Some(ExtensionHookEvent::SessionStart)
        );
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("UserPromptSubmit"),
            Some(ExtensionHookEvent::PromptSubmit)
        );
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("PreToolUse"),
            Some(ExtensionHookEvent::PreToolUse)
        );
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("PostToolUse"),
            Some(ExtensionHookEvent::PostToolUse)
        );
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("turn-complete"),
            Some(ExtensionHookEvent::Stop)
        );
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("SubagentStop"),
            Some(ExtensionHookEvent::SubagentStop)
        );
        assert_eq!(
            ExtensionHookEvent::from_wire_or_vendor("Notification"),
            None
        );
    }

    #[test]
    fn hook_matcher_supports_regex_glob_and_wildcard() {
        assert!(matches_hook_pattern(None, None));
        assert!(matches_hook_pattern(Some("*"), None));
        assert!(matches_hook_pattern(Some("Edit|Write"), Some("Edit")));
        assert!(!matches_hook_pattern(Some("Edit|Write"), Some("MultiEdit")));
        assert!(matches_hook_pattern(
            Some("mcp__*"),
            Some("mcp__engram__search")
        ));
        assert!(!matches_hook_pattern(Some("mcp__*"), Some("Bash")));
        assert!(!matches_hook_pattern(Some("Bash"), None));
        assert!(!matches_hook_pattern(Some("[invalid"), Some("Bash")));
    }

    #[test]
    fn extract_hook_target_reads_tool_name_from_payload() {
        assert_eq!(
            extract_hook_target(
                ExtensionHookEvent::PreToolUse,
                "claude",
                Some(r#"{"tool_name":"Bash"}"#)
            ),
            Some("Bash".to_owned())
        );
        assert_eq!(
            extract_hook_target(ExtensionHookEvent::PreToolUse, "claude", None),
            None
        );
        assert_eq!(
            extract_hook_target(ExtensionHookEvent::SessionStart, "claude", None),
            Some("claude".to_owned())
        );
    }

    #[test]
    fn bound_text_respects_utf8_boundaries() {
        assert_eq!(bound_text("héllo", 2), "h");
        assert_eq!(bound_text("hello", 10), "hello");
    }
}
