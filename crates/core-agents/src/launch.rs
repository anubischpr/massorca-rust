//! The launch plan (decisions 0051, 0053, 0054, 0056): what a run of a kind executes, its environment and the hook
//! files it needs. Pure: no file is read or written here, so every mechanism is tested on its own.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use massorca_core_terminal::EnvValue;
use massorca_core_terminal::credential_guard::{CREDENTIAL_GUARD_ENV, CREDENTIAL_GUARD_ON};
use massorca_protocol::methods::agents::MAX_PROMPT_BYTES;
use serde_json::{Value, json};

use crate::extensions::{AgentLaunchExtensions, ExtensionMcpServer, ExtensionSubagent};
use crate::kind::{FastDecl, KindDecl, PasteMode, PromptMode, REF_PLACEHOLDER, StatusMechanism};
use crate::paths;
use crate::provided_env::{EnvOrigin, ProvidedEnv, refused_run_env_name, reserved_name, same_name};

/// The session id, for `massorca agent hook` and other commands run by the agent.
pub const ENV_SESSION: &str = "MASSORCA_AGENT_SESSION";
/// The run's hook token (0053).
pub const ENV_TOKEN: &str = "MASSORCA_AGENT_TOKEN";
pub const ENV_KIND: &str = "MASSORCA_AGENT_KIND";
/// The absolute path of the `massorca` executable that runs the service.
pub const ENV_BIN: &str = "MASSORCA_BIN";

/// The settings file of a `claude-settings` run, in the session's run directory.
pub const CLAUDE_SETTINGS_FILE: &str = "claude-settings.json";
/// Contributed MCP servers config written in the session's run directory when extension MCP servers are active.
pub const MCP_CONFIG_FILE: &str = "mcp-config.json";
/// Contributed subagents manifest written in the session's run directory when extension subagents are active.
pub const SUBAGENTS_FILE: &str = "subagents.json";
/// Path to `mcp-config.json` in the run environment when extension MCP servers are active.
pub const ENV_MCP_CONFIG: &str = "MASSORCA_MCP_CONFIG";
/// Path to `subagents.json` in the run environment when extension subagents are active.
pub const ENV_SUBAGENTS_FILE: &str = "MASSORCA_EXTENSION_SUBAGENTS";
/// The flag a `claude-settings` run passes its settings file with.
const SETTINGS_FLAG: &str = "--settings";
/// The event name `codex-notify` reports at each turn end.
pub const CODEX_TURN_EVENT: &str = "turn-complete";

/// Which run is being planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run<'a> {
    /// The session's first run. `new_ref` is used when the kind assigns the agent's id at launch.
    First {
        prompt: Option<&'a str>,
        new_ref: &'a str,
    },
    /// A new run of an exited session, with the agent's known id.
    Resume { agent_ref: &'a str },
    /// The first run of a session forked from another (decision 0168): the kind's fork form with the source's ref, then
    /// the prompt as a first run takes it. The new run's ref is learned from its reports, never assigned.
    Fork {
        prompt: Option<&'a str>,
        source_ref: &'a str,
    },
}

/// Most bytes of a prompt passed as a launch argument (decision 0168). A Windows command line holds at most 32,767
/// UTF-16 units in all, shared with the program path, the kind's and the caller's arguments, the settings path and the
/// per-launch instructions, and quoting can double a prompt's length; 4 KiB keeps a quoted prompt under a quarter of it.
/// A `.cmd` or `.bat` program has a smaller line, see [`CMD_SHIM_ARGV_PROMPT_MAX_BYTES`]. A longer prompt is typed after
/// the agent is ready when its kind can take it so (see [`plan`]).
pub const ARGV_PROMPT_MAX_BYTES: usize = 4 * 1024;

/// Most bytes of a prompt passed as a launch argument by a `.cmd` or `.bat` program (decision 0168). Such a program runs
/// through `cmd.exe`, whose command line holds 8,191 characters in all, shared with the program path, the arguments and
/// the instructions. Quoting can double a prompt too, so 2 KiB keeps the prompt under half of that line.
pub const CMD_SHIM_ARGV_PROMPT_MAX_BYTES: usize = 2 * 1024;

/// Most bytes of a prompt passed directly in `argv` to a non-shim executable when the kind cannot type it after
/// launch. Keeps the command line well below Windows `CreateProcessW`'s 32,767 UTF-16 code unit limit even with
/// `MAX_PROMPT_BYTES` raised for chat/PTY delivery.
pub const DIRECT_ARGV_PROMPT_MAX_BYTES: usize = 8 * 1024;

/// Everything a plan is built from. `Debug` shows variable names, never a value, the token or the prompt.
#[derive(Clone, Copy)]
pub struct LaunchInput<'a> {
    pub decl: &'a KindDecl,
    /// The resolved program.
    pub program: &'a Path,
    pub session_id: &'a str,
    pub token: &'a str,
    pub run: Run<'a>,
    pub profile_dir: &'a Path,
    pub massorca_bin: &'a Path,
    /// The kind's credential home, only when the profile has one (0056).
    pub credential_home: Option<&'a Path>,
    /// The arguments of the run's permission mode (decision 0083), right after the kind's own.
    pub mode_args: &'a [String],
    pub caller_args: &'a [String],
    /// Variables from the profile's vault (decision 0071): set after the run's own and the credential home, before the
    /// caller's.
    pub provided_env: &'a ProvidedEnv,
    /// The run is marked as holding secrets: it got vault variables now, earlier (the mark is sticky), or through its
    /// parent. Its terminal carries the mark, and the caller's env may not add a dangerous name.
    pub holds_secrets: bool,
    /// The start's own variables with the kind's standing ones under them (decision 0174). Values may be secrets.
    pub caller_env: &'a BTreeMap<String, String>,
    /// The names in `caller_env` whose value came from the kind's standing settings, not from the start (decision 0174,
    /// amendment A5): in a run holding secrets they may be of the endpoint class, while the start's own may not.
    pub standing_env_names: &'a BTreeSet<String>,
    /// MassOrca's per-launch instructions (decision 0161), passed through the kind's `instructions` channel when it
    /// declares one. `None` when the session may not delegate further.
    pub instructions: Option<&'a str>,
    /// The `PATH` the run's terminal inherits from the service, which the run's own `PATH` starts from.
    pub inherited_path: Option<&'a str>,
    /// The kind's fast-mode settings, when the start asked for fast mode (decision 0165). They go on the kind's settings
    /// flag, or into the hook settings file when that file is passed on `--settings` already.
    pub fast: Option<&'a FastDecl>,
    /// Active extension contributions (MCP servers, subagents, extra hooks, Vault `secret_ref` env).
    pub extensions: Option<&'a AgentLaunchExtensions>,
}

impl std::fmt::Debug for LaunchInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchInput")
            .field("kind", &self.decl.id)
            .field("program", &self.program)
            .field("session_id", &self.session_id)
            .field("profile_dir", &self.profile_dir)
            .field("credential_home", &self.credential_home)
            .field("mode_arg_count", &self.mode_args.len())
            .field("caller_arg_count", &self.caller_args.len())
            .field(
                "provided_env_names",
                &self.provided_env.names().collect::<Vec<_>>(),
            )
            .field("holds_secrets", &self.holds_secrets)
            .field(
                "caller_env_names",
                &self.caller_env.keys().collect::<Vec<_>>(),
            )
            .field("standing_env_names", &self.standing_env_names)
            .field("has_instructions", &self.instructions.is_some())
            .field("fast", &self.fast.is_some())
            .field("has_extensions", &self.extensions.is_some())
            .finish_non_exhaustive()
    }
}

/// What to run. Values in `env` may be secrets: never log them.
#[derive(Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Set on top of the terminal environment, in this order of precedence: the caller's values win.
    pub env: BTreeMap<String, EnvValue>,
    /// Inherited variables the run must not see.
    pub remove_env: Vec<String>,
    /// Files to write before the run starts.
    pub files: Vec<(PathBuf, String)>,
    /// The agent's id assigned at this launch.
    pub agent_ref: Option<String>,
    /// A first prompt typed at the run's first idle: the kind takes none at launch (`prompt.mode` `none`), or it does not
    /// fit a launch argument and the kind can take it after launch (decision 0168).
    pub pending_prompt: Option<String>,
    /// Copied to the run's terminal at its creation (decision 0071).
    pub holds_secrets: bool,
    /// Enabled extension MCP servers wired for this launch.
    pub mcp_servers: Vec<ExtensionMcpServer>,
    /// Enabled extension subagents wired for this launch.
    pub subagents: Vec<ExtensionSubagent>,
}

impl std::fmt::Debug for LaunchPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchPlan")
            .field("program", &self.program)
            .field("arg_count", &self.args.len())
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .field("remove_env", &self.remove_env)
            .field(
                "files",
                &self.files.iter().map(|(path, _)| path).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

/// Why a run cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error("the prompt is longer than {MAX_PROMPT_BYTES} bytes")]
    PromptTooLong,
    #[error(
        "the prompt is longer than {CMD_SHIM_ARGV_PROMPT_MAX_BYTES} bytes for a .cmd or .bat program, and the kind cannot take it after launch"
    )]
    ShimPromptTooLong,
    #[error(
        "the prompt is longer than {DIRECT_ARGV_PROMPT_MAX_BYTES} bytes for a launch argument, and the kind cannot take it after launch"
    )]
    ArgvPromptTooLong,
    #[error("the prompt contains a NUL character")]
    PromptHasNul,
    #[error(
        "the prompt contains a control character other than tab, line feed and carriage return"
    )]
    PromptHasControl,
    #[error("the kind declares no resume form")]
    NotResumable,
    #[error("the kind declares no fork form")]
    NotForkable,
    #[error(
        "the vault provides {0}, which the run sets itself or which may not carry a secret; rename that secret"
    )]
    ReservedName(String),
    #[error("the caller's env sets {0}, which a run holding vault secrets may not receive")]
    DangerousCallerEnv(String),
    #[error(
        "the kind's standing settings set {0}, which a run holding vault secrets may not receive; unset it with `massorca agent settings set --unset-env`"
    )]
    DangerousStandingEnv(String),
}

/// Refuses prompts over the size limit, with a NUL, or with a control character other than tab, line feed and carriage
/// return (0054, decision 0058): an escape sequence, DEL or a C1 control could make the terminal or the agent act on the
/// text. The text itself never appears in the error.
pub fn check_prompt(text: &str) -> Result<(), LaunchError> {
    if text.len() > MAX_PROMPT_BYTES {
        return Err(LaunchError::PromptTooLong);
    }
    if text.contains('\0') {
        return Err(LaunchError::PromptHasNul);
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err(LaunchError::PromptHasControl);
    }
    Ok(())
}

/// Builds the plan: the kind's args, the mode's args, hook args, the session ref or resume args, the caller's args, then
/// the prompt.
pub fn plan(input: &LaunchInput<'_>) -> Result<LaunchPlan, LaunchError> {
    let decl = input.decl;
    if let Some(name) = reserved_name(input.provided_env, decl).or_else(|| {
        input
            .extensions
            .and_then(|ext| reserved_name(&ext.provided_env, decl))
    }) {
        return Err(LaunchError::ReservedName(name.to_owned()));
    }
    let has_ext_secrets = input
        .extensions
        .is_some_and(|ext| !ext.provided_env.is_empty());
    let holds_secrets = input.holds_secrets || !input.provided_env.is_empty() || has_ext_secrets;
    // A standing variable may be of the endpoint class; the start's own keeps the full refusal (decision 0174, A5).
    if holds_secrets
        && let Some((name, origin)) =
            refused_run_env_name(input.caller_env, input.standing_env_names)
    {
        return Err(match origin {
            EnvOrigin::Caller => LaunchError::DangerousCallerEnv(name.to_owned()),
            EnvOrigin::Standing => LaunchError::DangerousStandingEnv(name.to_owned()),
        });
    }
    let mut args = decl.args.clone();
    args.extend(input.mode_args.iter().cloned());
    let mut files = Vec::new();
    let carries_fast = install_hooks(input, &mut args, &mut files);
    if let Some(fast) = input.fast
        && !carries_fast
    {
        args.push(fast.settings_flag.clone());
        args.push(Value::Object(fast.settings.clone()).to_string());
    }
    if let (Some(channel), Some(text)) = (&decl.instructions, input.instructions) {
        args.extend(channel.args_with(text));
    }
    let (mcp_config_path, subagents_path) = install_extensions(input, &mut args, &mut files);

    let mut agent_ref = None;
    let mut pending_prompt = None;
    let mut prompt_args = Vec::new();
    let first_prompt = match input.run {
        Run::First { prompt, new_ref } => {
            if let Some(assign) = decl.session_ref.as_ref().and_then(|r| r.assign.as_ref()) {
                args.extend(with_ref(assign, new_ref));
                agent_ref = Some(new_ref.to_owned());
            }
            prompt
        }
        Run::Fork { prompt, source_ref } => {
            let fork = decl.fork.as_ref().ok_or(LaunchError::NotForkable)?;
            args.extend(with_ref(fork, source_ref));
            prompt
        }
        Run::Resume { agent_ref: known } => {
            let resume = decl.resume.as_ref().ok_or(LaunchError::NotResumable)?;
            args.extend(with_ref(resume, known));
            None
        }
    };
    if let Some(text) = first_prompt {
        check_prompt(text)?;
        let shim = is_cmd_shim(input.program);
        if decl.prompt.mode == PromptMode::None || types_after_ready(decl, text, shim) {
            pending_prompt = Some(text.to_owned());
        } else if shim && text.len() > CMD_SHIM_ARGV_PROMPT_MAX_BYTES {
            // The kind cannot take it after launch, and the shim's line would overflow cmd.exe's limit (decision 0168).
            return Err(LaunchError::ShimPromptTooLong);
        } else if text.len() > DIRECT_ARGV_PROMPT_MAX_BYTES {
            return Err(LaunchError::ArgvPromptTooLong);
        } else {
            prompt_args = launch_prompt_args(decl, text, shim);
        }
    }
    args.extend(input.caller_args.iter().cloned());
    args.extend(prompt_args);

    let (env, remove_env) =
        environment(input, mcp_config_path.as_deref(), subagents_path.as_deref());
    Ok(LaunchPlan {
        program: input.program.to_path_buf(),
        args,
        env,
        remove_env,
        files,
        agent_ref,
        pending_prompt,
        holds_secrets,
        mcp_servers: input
            .extensions
            .map_or_else(Vec::new, |ext| ext.mcp_servers.clone()),
        subagents: input
            .extensions
            .map_or_else(Vec::new, |ext| ext.subagents.clone()),
    })
}

/// Whether a prompt the kind takes at launch is typed at the run's first idle instead (decision 0168): it is longer than
/// the argument limit of its program ([`ARGV_PROMPT_MAX_BYTES`], or [`CMD_SHIM_ARGV_PROMPT_MAX_BYTES`] for a `.cmd` or
/// `.bat` program) or holds a line break, and the kind reports an idle state to type it on. A multi-line prompt also
/// needs bracketed paste, so its lines are not submitted one by one. Otherwise it stays on the command line: the run is
/// spawned without a shell, so its line breaks reach the agent intact, and [`MAX_PROMPT_BYTES`] keeps it within the
/// platform's limit.
fn types_after_ready(decl: &KindDecl, text: &str, shim: bool) -> bool {
    let multi_line = text.contains(['\n', '\r']);
    let limit = if shim {
        CMD_SHIM_ARGV_PROMPT_MAX_BYTES
    } else {
        ARGV_PROMPT_MAX_BYTES
    };
    let too_long = text.len() > limit;
    decl.reports_idle()
        && (too_long || multi_line)
        && (!multi_line || decl.prompt.paste == PasteMode::Bracketed)
}

/// Whether `program` is a Windows batch file, which `cmd.exe` runs: its command line holds 8,191 characters at most
/// (decision 0168).
fn is_cmd_shim(program: &Path) -> bool {
    program
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        })
}

/// The launch arguments of a prompt in the kind's mode (0054).
fn launch_prompt_args(decl: &KindDecl, text: &str, shim: bool) -> Vec<String> {
    let owned_single_line;
    let prompt_text = if shim && text.contains(['\n', '\r']) {
        // cmd.exe truncates .cmd/.bat arguments at raw line breaks; collapse them cleanly.
        owned_single_line = text
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        owned_single_line.as_str()
    } else {
        text
    };
    let mut prompt_args = Vec::new();
    match decl.prompt.mode {
        PromptMode::Argv => {
            if decl.prompt.separator {
                prompt_args.push("--".to_owned());
            }
            prompt_args.push(prompt_text.to_owned());
        }
        PromptMode::Flag => {
            prompt_args.extend(decl.prompt.flag.clone());
            prompt_args.push(prompt_text.to_owned());
        }
        PromptMode::StartupQuery => {
            prompt_args.extend(
                decl.prompt
                    .flag
                    .as_ref()
                    .map(|flag| format!("{flag}={prompt_text}")),
            );
        }
        PromptMode::None => {}
    }
    prompt_args
}

fn with_ref(args: &[String], agent_ref: &str) -> Vec<String> {
    args.iter()
        .map(|arg| arg.replace(REF_PLACEHOLDER, agent_ref))
        .collect()
}

/// Hooks are installed per run, never globally (0053). Returns whether the settings file it wrote carries the run's fast
/// settings: a `claude-settings` run passes its file on `--settings`, so fast mode merges into that file when the kind's
/// settings flag is `--settings` too (decision 0165), instead of a second `--settings`.
fn install_hooks(
    input: &LaunchInput<'_>,
    args: &mut Vec<String>,
    files: &mut Vec<(PathBuf, String)>,
) -> bool {
    let bin = input.massorca_bin.to_string_lossy();
    match input.decl.status.mechanism {
        StatusMechanism::ClaudeSettings => {
            let path =
                paths::run_dir(input.profile_dir, input.session_id).join(CLAUDE_SETTINGS_FILE);
            let fast = input
                .fast
                .filter(|fast| fast.settings_flag == SETTINGS_FLAG);
            let extra_events: Vec<&str> = input
                .extensions
                .map(|ext| {
                    ext.hook_events
                        .iter()
                        .map(|event| event.claude_event_name())
                        .collect()
                })
                .unwrap_or_default();
            files.push((
                path.clone(),
                claude_settings(&bin, input.decl, fast, &extra_events),
            ));
            args.push(SETTINGS_FLAG.to_owned());
            args.push(path.to_string_lossy().into_owned());
            fast.is_some()
        }
        StatusMechanism::CodexNotify => {
            // A JSON array of strings is also a TOML array: both escape `\` and `"` the same way.
            let command = Value::from(vec![&*bin, "agent", "hook", CODEX_TURN_EVENT]);
            args.push("-c".to_owned());
            args.push(format!("notify={command}"));
            false
        }
        StatusMechanism::EnvCommand | StatusMechanism::None => false,
    }
}

/// A Claude settings document whose hooks run `"<bin>" agent hook <Event>` for each declared event, with the keys of
/// the run's fast settings when it asked for fast mode (decision 0165).
fn claude_settings(
    bin: &str,
    decl: &KindDecl,
    fast: Option<&FastDecl>,
    extra_events: &[&str],
) -> String {
    let quoted = quote_for_shell(bin);
    let event_names: BTreeSet<&str> = decl
        .status
        .events
        .keys()
        .map(String::as_str)
        .chain(extra_events.iter().copied())
        .collect();
    let hooks: serde_json::Map<String, Value> = event_names
        .into_iter()
        .map(|event| {
            let command = format!("{quoted} agent hook {event}");
            (
                event.to_owned(),
                json!([{ "hooks": [{ "type": "command", "command": command }] }]),
            )
        })
        .collect();
    let mut document = json!({ "hooks": hooks });
    // The kind's validation keeps the fast settings from setting `hooks`, so the hooks stay as they are.
    if let (Some(fast), Some(object)) = (fast, document.as_object_mut()) {
        for (key, value) in &fast.settings {
            object.insert(key.clone(), value.clone());
        }
    }
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

/// Writes extension `mcp-config.json` and `subagents.json` into the run directory and adds kind-appropriate
/// launch flags for contributed MCP servers without ever placing secrets into args or files.
fn install_extensions(
    input: &LaunchInput<'_>,
    args: &mut Vec<String>,
    files: &mut Vec<(PathBuf, String)>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let Some(ext) = input.extensions else {
        return (None, None);
    };
    let run_dir = paths::run_dir(input.profile_dir, input.session_id);
    let mcp_path = if ext.mcp_servers.is_empty() {
        None
    } else {
        let mut servers = serde_json::Map::new();
        for server in &ext.mcp_servers {
            let Some((program, server_args)) = server.command.split_first() else {
                continue;
            };
            let mut entry = serde_json::Map::new();
            entry.insert("command".to_owned(), Value::String(program.clone()));
            if !server_args.is_empty() {
                entry.insert("args".to_owned(), json!(server_args));
            }
            if !server.env.is_empty() {
                entry.insert("env".to_owned(), json!(server.env));
            }
            servers.insert(server.id.clone(), Value::Object(entry));
        }
        if servers.is_empty() {
            None
        } else {
            let path = run_dir.join(MCP_CONFIG_FILE);
            let mut text = serde_json::to_string_pretty(&json!({ "mcpServers": servers }))
                .unwrap_or_else(|_| "{\"mcpServers\":{}}".to_owned());
            text.push('\n');
            files.push((path.clone(), text));
            wire_mcp_args(input.decl, input.caller_args, &path, &ext.mcp_servers, args);
            Some(path)
        }
    };
    let subagents_path = if ext.subagents.is_empty() {
        None
    } else {
        let path = run_dir.join(SUBAGENTS_FILE);
        let mut text = serde_json::to_string_pretty(&json!({ "subagents": ext.subagents }))
            .unwrap_or_else(|_| "{\"subagents\":[]}".to_owned());
        text.push('\n');
        files.push((path.clone(), text));
        Some(path)
    };
    (mcp_path, subagents_path)
}

fn wire_mcp_args(
    decl: &KindDecl,
    caller_args: &[String],
    mcp_path: &Path,
    servers: &[ExtensionMcpServer],
    args: &mut Vec<String>,
) {
    if decl.id == "claude" {
        let caller_sets = decl
            .args
            .iter()
            .chain(caller_args)
            .any(|arg| arg == "--mcp-config" || arg == "--strict-mcp-config");
        if !caller_sets {
            args.push("--mcp-config".to_owned());
            args.push(mcp_path.to_string_lossy().into_owned());
        }
        return;
    }
    if decl.id == "codex" {
        let mut used_keys = BTreeSet::new();
        for server in servers {
            let Some((program, server_args)) = server.command.split_first() else {
                continue;
            };
            let key = sanitize_codex_mcp_key(&server.id, &mut used_keys);
            args.push("-c".to_owned());
            args.push(format!(
                "mcp_servers.{key}.command={}",
                toml_edit::Value::from(program.as_str())
            ));
            if !server_args.is_empty() {
                let mut arr = toml_edit::Array::new();
                for arg in server_args {
                    arr.push(arg.as_str());
                }
                args.push("-c".to_owned());
                args.push(format!("mcp_servers.{key}.args={arr}"));
            }
            for (env_name, env_val) in &server.env {
                args.push("-c".to_owned());
                args.push(format!(
                    "mcp_servers.{key}.env.{}={}",
                    toml_key(env_name),
                    toml_edit::Value::from(env_val.as_str())
                ));
            }
        }
    }
}

/// Sanitizes an extension MCP server identifier into a single bare TOML key segment (`[A-Za-z0-9_-]`)
/// so Codex `-c` overrides never split on `.` inside quoted keys, and disambiguates collisions.
fn sanitize_codex_mcp_key(raw: &str, used: &mut BTreeSet<String>) -> String {
    let sanitized: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let base = if sanitized.is_empty() {
        "mcp_server".to_owned()
    } else {
        sanitized
    };
    let mut candidate = base.clone();
    let mut suffix = 2usize;
    while !used.insert(candidate.clone()) {
        candidate = format!("{base}_{suffix}");
        suffix += 1;
    }
    candidate
}

fn toml_key(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        raw.to_owned()
    } else {
        toml_edit::Value::from(raw).to_string()
    }
}

/// `path` in double quotes. On Unix the characters a POSIX shell expands inside double quotes are escaped; Windows
/// paths cannot contain `"`, and their backslashes are separators.
fn quote_for_shell(path: &str) -> String {
    if cfg!(windows) {
        return format!("\"{path}\"");
    }
    let mut quoted = String::from("\"");
    for character in path.chars() {
        if matches!(character, '\\' | '"' | '$' | '`') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

/// The run identity a launch sets (decision 0160): a value inherited by the service or given by the caller is never
/// passed through, so a run never carries another session's identity.
pub const RUN_IDENTITY_ENV: [&str; 3] = [ENV_SESSION, ENV_TOKEN, ENV_KIND];

/// The vendor session markers the built-in kinds declare in `strip_inherited_env` (decision 0160). The service drops
/// them from the environment every terminal starts from, so they are absent rather than empty; a kind installed later
/// still has its own list emptied at launch. A test keeps this list equal to the built-in declarations.
pub const INHERITED_VENDOR_MARKERS: &[&str] = &[
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDECODE",
];

/// Whether `name` is one of [`INHERITED_VENDOR_MARKERS`], compared as the platform compares variable names.
#[must_use]
pub fn is_inherited_vendor_marker(name: &str) -> bool {
    INHERITED_VENDOR_MARKERS
        .iter()
        .any(|marker| same_name(marker, name))
}

/// Whether `name` is one of [`RUN_IDENTITY_ENV`], compared without case on Windows.
#[must_use]
pub fn is_run_identity(name: &str) -> bool {
    RUN_IDENTITY_ENV
        .iter()
        .any(|identity| same_name(identity, name))
}

/// The credential home when there is one, the provided variables, the caller's, then the run's own identity, which
/// nothing overrides; and what to strip: the credentials' `strip_env` with a home, then the kind's
/// `strip_inherited_env` (decision 0160). A name the launch sets is set, not stripped: a provided name in `strip_env` was
/// granted by the vault.
fn environment(
    input: &LaunchInput<'_>,
    mcp_config_path: Option<&Path>,
    subagents_path: Option<&Path>,
) -> (BTreeMap<String, EnvValue>, Vec<String>) {
    let mut env = BTreeMap::new();
    let value = |text: &str| EnvValue::new(text.to_owned());
    env.insert(
        ENV_BIN.to_owned(),
        value(&input.massorca_bin.to_string_lossy()),
    );
    let mut remove_env = Vec::new();
    if let (Some(home), Some(credentials)) = (input.credential_home, &input.decl.credentials) {
        env.insert(credentials.home_env.clone(), value(&home.to_string_lossy()));
        remove_env = credentials
            .strip_env
            .iter()
            .filter(|name| !input.caller_env.keys().any(|set| same_name(set, name)))
            .cloned()
            .collect();
    }
    for (name, value) in input.provided_env.iter().chain(
        input
            .extensions
            .into_iter()
            .flat_map(|ext| ext.provided_env.iter()),
    ) {
        env.retain(|existing, _| !same_name(existing, name));
        remove_env.retain(|stripped| !same_name(stripped, name));
        env.insert(name.to_owned(), EnvValue::new(value.to_owned()));
    }
    for (name, caller_value) in input.caller_env {
        env.retain(|existing, _| !same_name(existing, name));
        env.insert(name.clone(), value(caller_value));
    }
    env.retain(|existing, _| !is_run_identity(existing));
    env.insert(ENV_SESSION.to_owned(), value(input.session_id));
    env.insert(ENV_TOKEN.to_owned(), value(input.token));
    env.insert(ENV_KIND.to_owned(), value(&input.decl.id));
    if let Some(path) = mcp_config_path {
        env.retain(|existing, _| !same_name(existing, ENV_MCP_CONFIG));
        env.insert(ENV_MCP_CONFIG.to_owned(), value(&path.to_string_lossy()));
    }
    if let Some(path) = subagents_path {
        env.retain(|existing, _| !same_name(existing, ENV_SUBAGENTS_FILE));
        env.insert(
            ENV_SUBAGENTS_FILE.to_owned(),
            value(&path.to_string_lossy()),
        );
    }
    // Last, so neither the caller nor a vault grant can switch the git guard off (TERM-24).
    env.retain(|existing, _| !same_name(existing, CREDENTIAL_GUARD_ENV));
    env.insert(CREDENTIAL_GUARD_ENV.to_owned(), value(CREDENTIAL_GUARD_ON));
    for name in &input.decl.strip_inherited_env {
        let set = env.keys().any(|existing| same_name(existing, name));
        if !set && !remove_env.iter().any(|stripped| same_name(stripped, name)) {
            remove_env.push(name.clone());
        }
    }
    with_massorca_on_path(input, &mut env);
    (env, remove_env)
}

/// Puts the folder of the `massorca` executable first on the run's `PATH` (decision 0161), so the agent can run
/// `massorca`: in front of the `PATH` the caller or the vault set, else the inherited one. The rest is kept as it is, and
/// a folder that is already first is not added again.
fn with_massorca_on_path(input: &LaunchInput<'_>, env: &mut BTreeMap<String, EnvValue>) {
    let Some(folder) = input
        .massorca_bin
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    else {
        return;
    };
    let folder = folder.to_string_lossy();
    let separator = if cfg!(windows) { ';' } else { ':' };
    let current = env
        .iter()
        .find(|(name, _)| same_name(name, PATH_ENV))
        .map(|(_, value)| value.as_str().to_owned())
        .or_else(|| input.inherited_path.map(str::to_owned))
        .unwrap_or_default();
    let first = current.split(separator).next().unwrap_or_default();
    let already_first = if cfg!(windows) {
        first
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(folder.trim_end_matches(['\\', '/']))
    } else {
        first.trim_end_matches('/') == folder.trim_end_matches('/')
    };
    let path = if already_first {
        current
    } else if current.is_empty() {
        folder.into_owned()
    } else {
        format!("{folder}{separator}{current}")
    };
    env.retain(|name, _| !same_name(name, PATH_ENV));
    env.insert(PATH_ENV.to_owned(), EnvValue::new(path));
}

/// The search path variable a run's `PATH` is set under; Windows compares the name without case.
const PATH_ENV: &str = "PATH";

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::catalog::built_ins;

    struct Fixture {
        decl: KindDecl,
        program: PathBuf,
        profile: PathBuf,
        bin: PathBuf,
        home: Option<PathBuf>,
        mode_args: Vec<String>,
        caller_args: Vec<String>,
        provided: ProvidedEnv,
        holds_secrets: bool,
        caller_env: BTreeMap<String, String>,
        standing_env_names: BTreeSet<String>,
        instructions: Option<String>,
        inherited_path: Option<String>,
        fast: Option<FastDecl>,
        extensions: Option<AgentLaunchExtensions>,
    }

    impl Fixture {
        fn new(decl: KindDecl) -> Self {
            Self {
                decl,
                program: PathBuf::from("/opt/agents/agent"),
                profile: PathBuf::from("/data/profiles/default"),
                bin: PathBuf::from("/opt/mass orca/massorca"),
                home: None,
                mode_args: Vec::new(),
                caller_args: Vec::new(),
                provided: ProvidedEnv::default(),
                holds_secrets: false,
                caller_env: BTreeMap::new(),
                standing_env_names: BTreeSet::new(),
                instructions: None,
                inherited_path: None,
                fast: None,
                extensions: None,
            }
        }

        fn plan(&self, run: Run<'_>) -> Result<LaunchPlan, LaunchError> {
            plan(&self.input(run))
        }

        fn input<'a>(&'a self, run: Run<'a>) -> LaunchInput<'a> {
            LaunchInput {
                decl: &self.decl,
                program: &self.program,
                session_id: "s-1",
                token: "t0k3n",
                run,
                profile_dir: &self.profile,
                massorca_bin: &self.bin,
                credential_home: self.home.as_deref(),
                mode_args: &self.mode_args,
                caller_args: &self.caller_args,
                provided_env: &self.provided,
                holds_secrets: self.holds_secrets,
                caller_env: &self.caller_env,
                standing_env_names: &self.standing_env_names,
                instructions: self.instructions.as_deref(),
                inherited_path: self.inherited_path.as_deref(),
                fast: self.fast.as_ref(),
                extensions: self.extensions.as_ref(),
            }
        }

        fn first(&self, prompt: Option<&str>) -> LaunchPlan {
            self.plan(Run::First {
                prompt,
                new_ref: "r-1",
            })
            .expect("plans")
        }
    }

    fn built_in(id: &str) -> KindDecl {
        built_ins().into_iter().find(|kind| kind.id == id).unwrap()
    }

    fn kind(value: serde_json::Value) -> KindDecl {
        KindDecl::from_json(&value.to_string()).unwrap()
    }

    fn fake(prompt: serde_json::Value) -> KindDecl {
        kind(json!({
            "id": "fake", "name": "Fake", "program": ["fake"], "args": ["--plain"],
            "prompt": prompt, "status": { "mechanism": "env-command", "events": { "stop": "done" } }
        }))
    }

    /// The fast settings `kind` declares in the claude form: `{"fastMode": true}` on `--settings`.
    fn fast_settings(flag: &str) -> FastDecl {
        serde_json::from_value(json!({ "settings": { "fastMode": true }, "settings_flag": flag }))
            .expect("fast settings parse")
    }

    #[test]
    fn claude_fast_mode_joins_its_hook_settings_file_and_passes_one_settings_flag() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.fast = Some(fast_settings("--settings"));
        let plan = fixture.first(Some("go"));
        let settings = paths::run_dir(&fixture.profile, "s-1").join(CLAUDE_SETTINGS_FILE);
        let flags = plan.args.iter().filter(|arg| *arg == "--settings").count();
        assert_eq!(
            flags, 1,
            "one --settings, carrying hooks and fast mode: {:?}",
            plan.args
        );
        assert_eq!(plan.args[1], settings.to_string_lossy());
        assert_eq!(plan.files.len(), 1);
        let document: Value = serde_json::from_str(&plan.files[0].1).expect("valid JSON");
        assert_eq!(document["fastMode"], json!(true));
        assert!(
            document["hooks"]["Stop"].is_array(),
            "the hooks stay: {document}"
        );
    }

    #[test]
    fn a_kind_without_hook_settings_gets_its_fast_settings_as_one_json_argument() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        fixture.fast = Some(fast_settings("--settings"));
        let plan = fixture.first(Some("fix it"));
        assert_eq!(
            plan.args,
            ["--plain", "--settings", "{\"fastMode\":true}", "fix it"]
        );
        assert!(plan.files.is_empty());
    }

    #[test]
    fn fast_settings_on_another_flag_are_passed_on_it_beside_the_hook_settings() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.fast = Some(fast_settings("--config"));
        let plan = fixture.first(None);
        let settings = paths::run_dir(&fixture.profile, "s-1").join(CLAUDE_SETTINGS_FILE);
        let document: Value = serde_json::from_str(&plan.files[0].1).expect("valid JSON");
        assert!(document.get("fastMode").is_none(), "{document}");
        let at = plan
            .args
            .iter()
            .position(|arg| arg == "--config")
            .expect("the fast settings flag");
        assert_eq!(plan.args[at + 1], "{\"fastMode\":true}");
        assert_eq!(plan.args[1], settings.to_string_lossy());
    }

    #[test]
    fn no_fast_settings_leave_the_launch_unchanged() {
        let fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        let plan = fixture.first(Some("fix it"));
        assert_eq!(plan.args, ["--plain", "fix it"]);
    }

    #[test]
    fn argv_mode_puts_the_prompt_last_after_the_caller_args() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        fixture.caller_args = vec!["--model".to_owned(), "x".to_owned()];
        let plan = fixture.first(Some("fix it"));
        assert_eq!(plan.args, ["--plain", "--model", "x", "fix it"]);
        assert_eq!(plan.program, PathBuf::from("/opt/agents/agent"));
        assert!(plan.files.is_empty(), "env-command installs nothing");
        assert_eq!(plan.agent_ref, None);
    }

    #[test]
    fn mode_args_follow_the_kind_args_on_a_first_run_and_a_resume() {
        let mut fixture = Fixture::new(built_in("codex"));
        fixture.mode_args = vec!["--sandbox".to_owned(), "read-only".to_owned()];
        let first = fixture.first(Some("go"));
        assert_eq!(&first.args[..2], ["--sandbox", "read-only"]);
        assert_eq!(first.args.last().map(String::as_str), Some("go"));
        let resumed = fixture.plan(Run::Resume { agent_ref: "r-9" }).unwrap();
        assert_eq!(&resumed.args[..2], ["--sandbox", "read-only"]);
        assert_eq!(&resumed.args[resumed.args.len() - 2..], ["resume", "r-9"]);
    }

    #[test]
    fn argv_mode_with_a_separator_puts_dashes_before_the_prompt() {
        let fixture = Fixture::new(fake(json!({ "mode": "argv", "separator": true })));
        assert_eq!(fixture.first(Some("-x")).args, ["--plain", "--", "-x"]);
        assert_eq!(
            fixture.first(None).args,
            ["--plain"],
            "no prompt, no separator"
        );
    }

    /// A `.cmd` or `.bat` program keeps an argument prompt under its line limit: a longer one waits for the agent's
    /// first idle, and a kind that cannot type it is refused (decision 0168). Any other program keeps the larger limit.
    #[test]
    fn a_cmd_shim_keeps_its_argument_prompt_under_the_line_limit() {
        let idle_kind = || {
            kind(json!({
                "id": "fake", "name": "Fake", "program": ["fake"], "prompt": { "mode": "argv" },
                "status": { "mechanism": "env-command", "events": { "start": "idle" } }
            }))
        };
        let mut fixture = Fixture::new(idle_kind());
        fixture.program = PathBuf::from("C:/agents/agent.cmd");
        let past_limit = "x".repeat(CMD_SHIM_ARGV_PROMPT_MAX_BYTES + 1);
        let held = fixture.first(Some(&past_limit));
        assert_eq!(held.pending_prompt.as_deref(), Some(past_limit.as_str()));
        assert!(!held.args.contains(&past_limit), "{:?}", held.args);

        let within = "x".repeat(CMD_SHIM_ARGV_PROMPT_MAX_BYTES);
        assert_eq!(fixture.first(Some(&within)).args.last(), Some(&within));

        let mut batch = Fixture::new(idle_kind());
        batch.program = PathBuf::from("C:/agents/agent.bat");
        assert_eq!(
            batch
                .plan(Run::First {
                    prompt: Some(&past_limit),
                    new_ref: "r-1",
                })
                .unwrap()
                .pending_prompt,
            Some(past_limit.clone())
        );

        let plain = Fixture::new(kind(json!({
            "id": "fake", "name": "Fake", "program": ["fake"], "prompt": { "mode": "argv" }
        })));
        let mut refused = plain;
        refused.program = PathBuf::from("C:/agents/agent.cmd");
        assert_eq!(
            refused.plan(Run::First {
                prompt: Some(&past_limit),
                new_ref: "r-1",
            }),
            Err(LaunchError::ShimPromptTooLong),
            "a kind that cannot type the prompt leaves it no line"
        );

        fixture.program = PathBuf::from("/opt/agents/agent");
        assert!(
            fixture.first(Some(&past_limit)).args.contains(&past_limit),
            "a program that is no batch file keeps the larger limit"
        );
    }

    #[test]
    fn startup_query_mode_hands_the_prompt_as_one_flag_token_after_the_caller_args() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "startup-query", "flag": "--query" })));
        fixture.caller_args = vec!["--model".to_owned(), "x".to_owned()];
        let plan = fixture.first(Some("-x then go"));
        assert_eq!(plan.args, ["--plain", "--model", "x", "--query=-x then go"]);
        assert_eq!(
            plan.pending_prompt, None,
            "the agent submits the query itself, so nothing is typed later"
        );
        assert_eq!(fixture.first(None).args, ["--plain", "--model", "x"]);
    }

    #[test]
    fn flag_mode_puts_the_flag_before_the_prompt() {
        let fixture = Fixture::new(built_in("antigravity"));
        assert_eq!(
            fixture.first(Some("hello")).args,
            ["--prompt-interactive", "hello"]
        );
    }

    #[test]
    fn none_mode_keeps_the_prompt_for_later() {
        let plan = Fixture::new(fake(json!({ "mode": "none" }))).first(Some("later"));
        assert_eq!(plan.args, ["--plain"]);
        assert_eq!(plan.pending_prompt.as_deref(), Some("later"));
    }

    #[test]
    fn prompts_over_the_limit_or_with_nul_are_refused() {
        let fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        let long = "a".repeat(MAX_PROMPT_BYTES + 1);
        let refused = fixture.plan(Run::First {
            prompt: Some(&long),
            new_ref: "r",
        });
        assert_eq!(refused, Err(LaunchError::PromptTooLong));
        let at_limit = "a".repeat(MAX_PROMPT_BYTES);
        assert!(check_prompt(&at_limit).is_ok());
        assert_eq!(check_prompt("a\0b"), Err(LaunchError::PromptHasNul));
    }

    #[test]
    fn prompts_over_direct_argv_limit_route_after_ready_or_fail_when_kind_cannot_type() {
        let medium = "a".repeat(DIRECT_ARGV_PROMPT_MAX_BYTES + 1);
        assert!(check_prompt(&medium).is_ok());

        let idle_kind = kind(json!({
            "id": "fake", "name": "Fake", "program": ["fake"], "prompt": { "mode": "argv" },
            "status": { "mechanism": "env-command", "events": { "start": "idle" } }
        }));
        let held = Fixture::new(idle_kind).first(Some(&medium));
        assert_eq!(held.pending_prompt.as_deref(), Some(medium.as_str()));
        assert!(!held.args.contains(&medium));

        let non_idle = Fixture::new(fake(json!({ "mode": "argv" })));
        let refused = non_idle.plan(Run::First {
            prompt: Some(&medium),
            new_ref: "r",
        });
        assert_eq!(refused, Err(LaunchError::ArgvPromptTooLong));
    }

    /// Escape sequences, DEL and the C1 controls never reach an agent in a prompt: a spliced paste marker, a plain ESC and
    /// a CSI (U+009B) are refused. Tabs and line breaks are allowed (decision 0058).
    #[test]
    fn controls_are_refused_except_tab_and_line_breaks() {
        for refused in [
            "\x1b[20\x1b[201~1~",
            "\x1b",
            "\u{9b}",
            "\u{7f}",
            "\u{85}",
            "\u{9f}",
            "\x07",
        ] {
            assert_eq!(
                check_prompt(refused),
                Err(LaunchError::PromptHasControl),
                "{refused:?} must be refused"
            );
        }
        for accepted in [
            "a\tb",
            "line one\nline two\r\n",
            "héllo — 日本語 🙂",
            "\u{a0}",
        ] {
            assert!(
                check_prompt(accepted).is_ok(),
                "{accepted:?} must be accepted"
            );
        }
    }

    #[test]
    fn claude_assigns_its_ref_and_writes_a_settings_file_for_its_hooks() {
        let fixture = Fixture::new(built_in("claude"));
        let plan = fixture.first(Some("go"));
        let settings = paths::run_dir(&fixture.profile, "s-1").join(CLAUDE_SETTINGS_FILE);
        assert_eq!(
            plan.args,
            [
                "--settings".to_owned(),
                settings.to_string_lossy().into_owned(),
                "--session-id".to_owned(),
                "r-1".to_owned(),
                "go".to_owned()
            ]
        );
        assert_eq!(plan.agent_ref.as_deref(), Some("r-1"));
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].0, settings);
        let document: Value = serde_json::from_str(&plan.files[0].1).expect("valid JSON");
        let hooks = document["hooks"].as_object().unwrap();
        let mut events: Vec<&str> = hooks.keys().map(String::as_str).collect();
        events.sort_unstable();
        assert_eq!(
            events,
            [
                "Notification",
                "PreToolUse",
                "SessionStart",
                "Stop",
                "UserPromptSubmit"
            ]
        );
        let command = hooks["Stop"][0]["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(hooks["Stop"][0]["hooks"][0]["type"], "command");
        assert_eq!(command, "\"/opt/mass orca/massorca\" agent hook Stop");
    }

    #[cfg(unix)]
    #[test]
    fn shell_quoting_escapes_what_double_quotes_expand() {
        assert_eq!(quote_for_shell("/a b/$x\"`\\"), "\"/a b/\\$x\\\"\\`\\\\\"");
    }

    #[test]
    fn codex_gets_its_notify_command_as_an_escaped_array() {
        let mut fixture = Fixture::new(built_in("codex"));
        fixture.bin = PathBuf::from("C:\\Program Files\\Mass\"Orca\\massorca.exe");
        let plan = fixture.first(Some("go"));
        assert_eq!(plan.args[0], "-c");
        assert_eq!(
            plan.args[1],
            "notify=[\"C:\\\\Program Files\\\\Mass\\\"Orca\\\\massorca.exe\",\"agent\",\"hook\",\"turn-complete\"]"
        );
        assert_eq!(&plan.args[2..], ["go"]);
        assert_eq!(plan.agent_ref, None, "Codex's ref is learned, not assigned");
        assert!(plan.files.is_empty());
    }

    #[test]
    fn resume_uses_the_known_ref_and_no_prompt() {
        let fixture = Fixture::new(built_in("gentle-shell"));
        let plan = fixture.plan(Run::Resume { agent_ref: "abc" }).unwrap();
        assert_eq!(plan.args, ["--", "--session", "abc"]);
        let claude = Fixture::new(built_in("claude"));
        let plan = claude.plan(Run::Resume { agent_ref: "abc" }).unwrap();
        assert_eq!(&plan.args[2..], ["--resume", "abc"]);
        let no_resume = Fixture::new(fake(json!({ "mode": "argv" })));
        assert_eq!(
            no_resume.plan(Run::Resume { agent_ref: "abc" }),
            Err(LaunchError::NotResumable)
        );
    }

    #[test]
    fn the_run_environment_names_the_session_and_the_binary() {
        let plan = Fixture::new(fake(json!({ "mode": "argv" }))).first(None);
        assert_eq!(plan.env[ENV_SESSION].as_str(), "s-1");
        assert_eq!(plan.env[ENV_TOKEN].as_str(), "t0k3n");
        assert_eq!(plan.env[ENV_KIND].as_str(), "fake");
        assert_eq!(plan.env[ENV_BIN].as_str(), "/opt/mass orca/massorca");
        assert!(plan.remove_env.is_empty());
    }

    /// The `PATH` separator and the folder of the fixture's `massorca`.
    const SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };
    const BIN_FOLDER: &str = "/opt/mass orca";

    #[test]
    fn the_run_path_starts_with_the_massorca_folder_and_keeps_the_rest() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        fixture.inherited_path = Some(format!("/usr/bin{SEPARATOR}/bin"));
        let plan = fixture.first(None);
        assert_eq!(
            plan.env[PATH_ENV].as_str(),
            format!("{BIN_FOLDER}{SEPARATOR}/usr/bin{SEPARATOR}/bin")
        );

        // Already first: not added again.
        fixture.inherited_path = Some(format!("{BIN_FOLDER}{SEPARATOR}/usr/bin"));
        assert_eq!(
            fixture.first(None).env[PATH_ENV].as_str(),
            format!("{BIN_FOLDER}{SEPARATOR}/usr/bin")
        );

        // Nothing inherited: the folder alone.
        fixture.inherited_path = None;
        assert_eq!(fixture.first(None).env[PATH_ENV].as_str(), BIN_FOLDER);

        // A caller's PATH is the one the folder goes in front of.
        fixture.inherited_path = Some("/usr/bin".to_owned());
        let caller_name = if cfg!(windows) { "Path" } else { "PATH" };
        fixture
            .caller_env
            .insert(caller_name.to_owned(), "/caller/bin".to_owned());
        let plan = fixture.first(None);
        let paths: Vec<_> = plan
            .env
            .iter()
            .filter(|(name, _)| same_name(name, PATH_ENV))
            .map(|(_, value)| value.as_str().to_owned())
            .collect();
        assert_eq!(paths, [format!("{BIN_FOLDER}{SEPARATOR}/caller/bin")]);
    }

    #[test]
    fn instructions_go_through_the_declared_channel_only_when_given() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.instructions = Some("be brief".to_owned());
        let plan = fixture.first(Some("go"));
        let at = plan
            .args
            .iter()
            .position(|arg| arg == "--append-system-prompt")
            .expect("the channel's flag");
        assert_eq!(plan.args[at + 1], "be brief");
        assert_eq!(plan.args.last().map(String::as_str), Some("go"));
        let resumed = fixture.plan(Run::Resume { agent_ref: "abc" }).unwrap();
        assert!(resumed.args.iter().any(|arg| arg == "be brief"));

        fixture.instructions = None;
        let plan = fixture.first(Some("go"));
        assert!(!plan.args.iter().any(|arg| arg == "--append-system-prompt"));

        // A kind without a channel gets no text.
        let mut antigravity = Fixture::new(built_in("antigravity"));
        antigravity.instructions = Some("be brief".to_owned());
        assert!(
            !antigravity
                .first(None)
                .args
                .iter()
                .any(|arg| arg.contains("be brief"))
        );
    }

    #[test]
    fn codex_gets_the_text_as_developer_instructions_beside_the_callers_own_settings() {
        let mut fixture = Fixture::new(built_in("codex"));
        fixture.instructions = Some("be brief".to_owned());
        fixture.caller_args = ["-c", "model_reasoning_effort=high"]
            .map(str::to_owned)
            .to_vec();
        let plan = fixture.first(Some("go"));
        let settings: Vec<&str> = plan
            .args
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .map(|pair| pair[1].as_str())
            .collect();
        assert!(
            settings.contains(&"developer_instructions=\"be brief\""),
            "{:?}",
            plan.args
        );
        assert!(
            settings.contains(&"model_reasoning_effort=high"),
            "{:?}",
            plan.args
        );
        assert_eq!(plan.args.last().map(String::as_str), Some("go"));
    }

    #[test]
    fn gentle_shell_gets_the_text_on_its_own_flag_before_the_resume_separator() {
        let mut fixture = Fixture::new(built_in("gentle-shell"));
        fixture.instructions = Some("be brief".to_owned());
        let first = fixture.first(Some("go"));
        assert_eq!(first.args, ["--append-system-prompt", "be brief", "go"]);
        let resumed = fixture.plan(Run::Resume { agent_ref: "abc" }).unwrap();
        assert_eq!(
            resumed.args,
            [
                "--append-system-prompt",
                "be brief",
                "--",
                "--session",
                "abc"
            ]
        );
    }

    #[test]
    fn every_run_asks_its_terminal_for_the_git_credential_guard() {
        let plan = Fixture::new(fake(json!({ "mode": "argv" }))).first(None);
        assert_eq!(plan.env[CREDENTIAL_GUARD_ENV].as_str(), CREDENTIAL_GUARD_ON);
    }

    #[test]
    fn a_caller_cannot_switch_the_git_credential_guard_off() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.caller_env = BTreeMap::from([(CREDENTIAL_GUARD_ENV.to_owned(), "off".to_owned())]);
        let plan = fixture.first(None);
        assert_eq!(plan.env[CREDENTIAL_GUARD_ENV].as_str(), CREDENTIAL_GUARD_ON);
    }

    #[test]
    fn a_credential_home_sets_its_variable_and_strips_keys() {
        let mut fixture = Fixture::new(built_in("claude"));
        let without = fixture.first(None);
        assert!(!without.env.contains_key("CLAUDE_CONFIG_DIR"));
        assert_eq!(
            without.remove_env, CLAUDE_INHERITED,
            "no home, only the inherited markers are stripped"
        );

        fixture.home = Some(PathBuf::from("/data/profiles/default/agents/homes/claude"));
        let with = fixture.first(None);
        assert_eq!(
            with.env["CLAUDE_CONFIG_DIR"].as_str(),
            "/data/profiles/default/agents/homes/claude"
        );
        assert_eq!(
            with.remove_env[..3],
            [
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN"
            ]
        );
        assert_eq!(with.remove_env[3..], CLAUDE_INHERITED);
    }

    /// The inherited markers the built-in claude kind strips (decision 0160).
    const CLAUDE_INHERITED: [&str; 4] = [
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_BRIDGE_SESSION_ID",
        "CLAUDECODE",
    ];

    #[test]
    fn inherited_markers_are_stripped_from_every_run_unless_the_launch_sets_them() {
        let mut fixture = Fixture::new(kind(json!({
            "id": "fake", "name": "Fake", "program": ["fake"],
            "resume": ["--resume", "{ref}"], "session_ref": { "learn": "id" },
            "strip_inherited_env": ["PARENT_STAMP", "PARENT_ID", "SHARED"]
        })));
        fixture.caller_env = BTreeMap::from([("SHARED".to_owned(), "mine".to_owned())]);
        let first = fixture.first(None);
        assert_eq!(first.remove_env, ["PARENT_STAMP", "PARENT_ID"]);
        assert_eq!(
            first.env["SHARED"].as_str(),
            "mine",
            "a name the launch sets is set"
        );
        // A resume carries no caller env (docs/architecture/agents.md), so every listed name is stripped.
        fixture.caller_env.clear();
        let resumed = fixture.plan(Run::Resume { agent_ref: "r-9" }).unwrap();
        assert_eq!(resumed.remove_env, ["PARENT_STAMP", "PARENT_ID", "SHARED"]);
    }

    #[test]
    fn the_run_identity_is_the_launch_s_own_whatever_the_caller_sets() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        fixture.caller_env = BTreeMap::from([
            (ENV_SESSION.to_owned(), "other-session".to_owned()),
            (ENV_TOKEN.to_owned(), "other-token".to_owned()),
            (ENV_KIND.to_owned(), "other-kind".to_owned()),
        ]);
        let plan = fixture.first(None);
        assert_eq!(plan.env[ENV_SESSION].as_str(), "s-1");
        assert_eq!(plan.env[ENV_TOKEN].as_str(), "t0k3n");
        assert_eq!(plan.env[ENV_KIND].as_str(), "fake");
    }

    #[test]
    fn the_caller_env_comes_last_and_is_never_stripped() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.home = Some(PathBuf::from("/home-dir"));
        fixture.caller_env = BTreeMap::from([
            ("ANTHROPIC_API_KEY".to_owned(), "explicit".to_owned()),
            ("CLAUDE_CONFIG_DIR".to_owned(), "/elsewhere".to_owned()),
        ]);
        let plan = fixture.first(None);
        assert_eq!(plan.env["ANTHROPIC_API_KEY"].as_str(), "explicit");
        assert_eq!(plan.env["CLAUDE_CONFIG_DIR"].as_str(), "/elsewhere");
        assert!(
            !plan
                .remove_env
                .iter()
                .any(|name| name == "ANTHROPIC_API_KEY")
        );
    }

    fn provided(pairs: &[(&str, &str)]) -> ProvidedEnv {
        ProvidedEnv::new(
            pairs
                .iter()
                .map(|(name, value)| {
                    (
                        (*name).to_owned(),
                        zeroize::Zeroizing::new((*value).to_owned()),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn provided_variables_come_after_the_home_and_before_the_caller() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.home = Some(PathBuf::from("/home-dir"));
        fixture.provided = provided(&[("API_URL", "from-vault"), ("SHARED", "from-vault")]);
        fixture.caller_env = BTreeMap::from([("SHARED".to_owned(), "from-caller".to_owned())]);
        let plan = fixture.first(None);
        assert_eq!(plan.env["API_URL"].as_str(), "from-vault");
        assert_eq!(
            plan.env["SHARED"].as_str(),
            "from-caller",
            "the caller wins"
        );
        assert_eq!(plan.env["CLAUDE_CONFIG_DIR"].as_str(), "/home-dir");
    }

    #[test]
    fn a_provided_strip_env_name_is_set_and_not_stripped() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.home = Some(PathBuf::from("/home-dir"));
        fixture.provided = provided(&[("ANTHROPIC_API_KEY", "granted")]);
        let plan = fixture.first(None);
        assert_eq!(plan.env["ANTHROPIC_API_KEY"].as_str(), "granted");
        assert!(
            !plan
                .remove_env
                .iter()
                .any(|name| name == "ANTHROPIC_API_KEY")
        );
        assert!(
            plan.remove_env
                .iter()
                .any(|name| name == "ANTHROPIC_AUTH_TOKEN")
        );
    }

    #[test]
    fn a_provided_massorca_or_home_variable_is_refused() {
        for name in [
            "MASSORCA_X",
            "MASSORCA_AGENT_TOKEN",
            "CLAUDE_CONFIG_DIR",
            "NODE_OPTIONS",
            "ANTHROPIC_BASE_URL",
        ] {
            let mut fixture = Fixture::new(built_in("claude"));
            fixture.provided = provided(&[(name, "placeholder-value")]);
            let refused = fixture
                .plan(Run::First {
                    prompt: None,
                    new_ref: "r-1",
                })
                .unwrap_err();
            assert_eq!(refused, LaunchError::ReservedName(name.to_owned()));
            assert!(!refused.to_string().contains("placeholder-value"));
        }
    }

    #[test]
    fn a_run_holding_secrets_refuses_a_dangerous_caller_variable() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.caller_env = BTreeMap::from([("NODE_OPTIONS".to_owned(), "--x".to_owned())]);
        assert!(
            fixture
                .plan(Run::First {
                    prompt: None,
                    new_ref: "r-1"
                })
                .is_ok()
        );
        fixture.provided = provided(&[("API_URL", "from-vault")]);
        let refused = fixture
            .plan(Run::First {
                prompt: None,
                new_ref: "r-1",
            })
            .unwrap_err();
        assert_eq!(
            refused,
            LaunchError::DangerousCallerEnv("NODE_OPTIONS".to_owned())
        );
    }

    #[test]
    fn a_run_marked_only_by_inheritance_refuses_a_dangerous_caller_variable_and_marks_its_terminal()
    {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.holds_secrets = true;
        let plan = fixture.first(None);
        assert!(plan.holds_secrets, "the terminal is created marked");
        fixture.caller_env =
            BTreeMap::from([("https_proxy".to_owned(), "http://proxy.invalid".to_owned())]);
        let refused = fixture
            .plan(Run::First {
                prompt: None,
                new_ref: "r-1",
            })
            .unwrap_err();
        assert_eq!(
            refused,
            LaunchError::DangerousCallerEnv("https_proxy".to_owned())
        );
    }

    #[test]
    fn a_standing_endpoint_reaches_a_run_holding_secrets() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.holds_secrets = true;
        fixture.caller_env = BTreeMap::from([
            (
                "ANTHROPIC_BASE_URL".to_owned(),
                "http://127.0.0.1:9/".to_owned(),
            ),
            (
                "https_proxy".to_owned(),
                "http://proxy.example.invalid:8080".to_owned(),
            ),
        ]);
        fixture.standing_env_names =
            BTreeSet::from(["ANTHROPIC_BASE_URL".to_owned(), "https_proxy".to_owned()]);
        let plan = fixture.first(None);
        assert_eq!(
            plan.env
                .get("ANTHROPIC_BASE_URL")
                .map(|value| value.as_str()),
            Some("http://127.0.0.1:9/")
        );
        assert!(plan.env.contains_key("https_proxy"));
    }

    #[test]
    fn a_standing_injection_name_is_still_refused_in_a_run_holding_secrets() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.holds_secrets = true;
        fixture.caller_env = BTreeMap::from([("LD_PRELOAD".to_owned(), "/x.so".to_owned())]);
        fixture.standing_env_names = BTreeSet::from(["LD_PRELOAD".to_owned()]);
        let refused = fixture
            .plan(Run::First {
                prompt: None,
                new_ref: "r-1",
            })
            .unwrap_err();
        assert_eq!(
            refused,
            LaunchError::DangerousStandingEnv("LD_PRELOAD".to_owned())
        );
        assert!(!refused.to_string().contains("/x.so"), "{refused}");
    }

    #[test]
    fn a_caller_endpoint_keeps_the_full_refusal_beside_a_standing_one() {
        let mut fixture = Fixture::new(built_in("claude"));
        fixture.holds_secrets = true;
        fixture.caller_env = BTreeMap::from([
            (
                "ANTHROPIC_BASE_URL".to_owned(),
                "http://127.0.0.1:9/".to_owned(),
            ),
            (
                "OPENAI_BASE_URL".to_owned(),
                "http://127.0.0.1:10/".to_owned(),
            ),
        ]);
        // Only the first came from the standing settings; the second is the start's own `--env`.
        fixture.standing_env_names = BTreeSet::from(["ANTHROPIC_BASE_URL".to_owned()]);
        let refused = fixture
            .plan(Run::First {
                prompt: None,
                new_ref: "r-1",
            })
            .unwrap_err();
        assert_eq!(
            refused,
            LaunchError::DangerousCallerEnv("OPENAI_BASE_URL".to_owned())
        );
    }

    #[test]
    fn debug_of_the_input_shows_names_and_never_values() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        fixture.provided = provided(&[("API_KEY", "provided-placeholder")]);
        fixture.caller_env =
            BTreeMap::from([("FAKE_BASE_URL".to_owned(), "http://127.0.0.1:9/".to_owned())]);
        fixture.standing_env_names = BTreeSet::from(["FAKE_BASE_URL".to_owned()]);
        let debug = format!(
            "{:?}",
            fixture.input(Run::First {
                prompt: Some("secret prompt"),
                new_ref: "r-1",
            })
        );
        assert!(debug.contains("FAKE_BASE_URL"), "{debug}");
        for value in [
            "127.0.0.1",
            "provided-placeholder",
            "t0k3n",
            "secret prompt",
        ] {
            assert!(!debug.contains(value), "{value} in {debug}");
        }
    }

    #[test]
    fn debug_output_shows_no_values() {
        let mut fixture = Fixture::new(fake(json!({ "mode": "argv" })));
        fixture.provided = provided(&[("API_KEY", "provided-placeholder")]);
        let plan = fixture.first(Some("secret prompt"));
        let debug = format!("{plan:?}");
        assert!(
            !debug.contains("t0k3n")
                && !debug.contains("secret prompt")
                && !debug.contains("provided-placeholder"),
            "{debug}"
        );
    }

    /// A kind whose first idle is reported, so a prompt can be typed after launch (decision 0168).
    fn ready_kind(prompt: serde_json::Value) -> KindDecl {
        kind(json!({
            "id": "fake", "name": "Fake", "program": ["fake"], "args": ["--plain"],
            "prompt": prompt,
            "session_ref": { "learn": "session_id" },
            "fork": ["--fork", "{ref}"],
            "status": { "mechanism": "env-command", "events": { "start": "idle", "stop": "done" } }
        }))
    }

    #[test]
    fn a_prompt_longer_than_an_argument_is_typed_at_the_first_idle_when_the_kind_reports_one() {
        let long = "a".repeat(ARGV_PROMPT_MAX_BYTES + 1);
        let plan = Fixture::new(ready_kind(json!({ "mode": "argv" }))).first(Some(&long));
        assert_eq!(plan.args, ["--plain"], "nothing on the command line");
        assert_eq!(plan.pending_prompt.as_deref(), Some(long.as_str()));

        let at_limit = "a".repeat(ARGV_PROMPT_MAX_BYTES);
        let plan = Fixture::new(ready_kind(json!({ "mode": "argv" }))).first(Some(&at_limit));
        assert_eq!(
            plan.args.last(),
            Some(&at_limit),
            "a prompt at the limit rides the command"
        );
        assert_eq!(plan.pending_prompt, None);

        let flagged = Fixture::new(ready_kind(json!({ "mode": "flag", "flag": "--prompt" })))
            .first(Some(&long));
        assert_eq!(flagged.args, ["--plain"], "a flag prompt falls back too");
        assert_eq!(flagged.pending_prompt.as_deref(), Some(long.as_str()));
    }

    #[test]
    fn a_multi_line_prompt_is_typed_at_the_first_idle_only_with_bracketed_paste() {
        let text = "line one\nline two";
        let bracketed = Fixture::new(ready_kind(json!({ "mode": "argv", "paste": "bracketed" })))
            .first(Some(text));
        assert_eq!(bracketed.args, ["--plain"]);
        assert_eq!(bracketed.pending_prompt.as_deref(), Some(text));

        // Plain paste would submit each line on its own, so the prompt stays one argument.
        let plain = Fixture::new(ready_kind(json!({ "mode": "argv" }))).first(Some(text));
        assert_eq!(plain.args, ["--plain", text]);
        assert_eq!(plain.pending_prompt, None);
    }

    #[test]
    fn a_kind_that_reports_no_idle_keeps_a_long_or_multi_line_prompt_on_the_command_line() {
        let fixture = Fixture::new(fake(json!({ "mode": "argv", "paste": "bracketed" })));
        let long = "a".repeat(ARGV_PROMPT_MAX_BYTES + 1);
        let plan = fixture.first(Some(&long));
        assert_eq!(plan.args.last(), Some(&long));
        assert_eq!(plan.pending_prompt, None);
        let plan = fixture.first(Some("a\nb"));
        assert_eq!(plan.args.last().map(String::as_str), Some("a\nb"));
        assert_eq!(plan.pending_prompt, None);

        let mut shim = Fixture::new(fake(json!({ "mode": "argv" })));
        shim.program = PathBuf::from("C:/agents/codex.cmd");
        let shim_plan = shim.first(Some("line one\r\nline two\nline three"));
        assert_eq!(
            shim_plan.args.last().map(String::as_str),
            Some("line one line two line three")
        );
    }

    #[test]
    fn a_fork_takes_the_fork_form_with_the_source_ref_and_assigns_no_ref() {
        let mut decl = ready_kind(json!({ "mode": "argv" }));
        decl.session_ref = Some(
            serde_json::from_value(
                json!({ "assign": ["--session-id", "{ref}"], "learn": "session_id" }),
            )
            .unwrap(),
        );
        let fixture = Fixture::new(decl);
        let plan = fixture
            .plan(Run::Fork {
                prompt: Some("go on"),
                source_ref: "src-1",
            })
            .unwrap();
        assert_eq!(plan.args, ["--plain", "--fork", "src-1", "go on"]);
        assert_eq!(
            plan.agent_ref, None,
            "the fork's ref is learned from its run"
        );

        let no_fork = Fixture::new(fake(json!({ "mode": "argv" })));
        assert_eq!(
            no_fork.plan(Run::Fork {
                prompt: None,
                source_ref: "src-1",
            }),
            Err(LaunchError::NotForkable)
        );
    }

    #[test]
    fn extension_mcp_servers_subagents_hooks_and_vault_secrets_are_wired_safely() {
        use crate::extensions::{ExtensionHookEvent, ExtensionMcpServer, ExtensionSubagent};

        let mut fixture = Fixture::new(built_in("claude"));
        fixture.extensions = Some(AgentLaunchExtensions {
            mcp_servers: vec![ExtensionMcpServer {
                id: "acme.engram/engram".to_owned(),
                server_id: "engram".to_owned(),
                package_id: "acme.engram".to_owned(),
                command: vec!["engram-mcp".to_owned(), "--stdio".to_owned()],
                env: BTreeMap::from([(
                    "MASSORCA_EXT_SETTING_URL".to_owned(),
                    "https://engram.example".to_owned(),
                )]),
            }],
            subagents: vec![ExtensionSubagent {
                id: "acme.all/reviewer".to_owned(),
                package_id: "acme.all".to_owned(),
                name: "Reviewer".to_owned(),
                description: "Reviews code.".to_owned(),
                document: PathBuf::from("subagents/reviewer.md"),
                content: "# Reviewer\n".to_owned(),
            }],
            hook_events: BTreeSet::from([
                ExtensionHookEvent::PostToolUse,
                ExtensionHookEvent::SubagentStop,
            ]),
            provided_env: provided(&[("ENGRAM_TOKEN", "secret-vault-value-9911")]),
            ..AgentLaunchExtensions::default()
        });

        let plan = fixture.first(Some("go"));
        assert!(
            plan.holds_secrets,
            "extension vault env marks holds_secrets"
        );
        assert_eq!(plan.env["ENGRAM_TOKEN"].as_str(), "secret-vault-value-9911");
        let mcp_path = paths::run_dir(&fixture.profile, "s-1").join(MCP_CONFIG_FILE);
        let subagents_path = paths::run_dir(&fixture.profile, "s-1").join(SUBAGENTS_FILE);
        assert_eq!(
            plan.env[ENV_MCP_CONFIG].as_str(),
            mcp_path.to_string_lossy()
        );
        assert_eq!(
            plan.env[ENV_SUBAGENTS_FILE].as_str(),
            subagents_path.to_string_lossy()
        );
        assert!(
            plan.args
                .windows(2)
                .any(|pair| { pair[0] == "--mcp-config" && pair[1] == mcp_path.to_string_lossy() })
        );

        let mcp_file = plan
            .files
            .iter()
            .find(|(path, _)| *path == mcp_path)
            .expect("mcp-config.json written");
        assert!(!mcp_file.1.contains("secret-vault-value-9911"));
        let parsed_mcp: Value = serde_json::from_str(&mcp_file.1).expect("valid mcp json");
        assert_eq!(
            parsed_mcp["mcpServers"]["acme.engram/engram"]["command"],
            "engram-mcp"
        );
        assert_eq!(
            parsed_mcp["mcpServers"]["acme.engram/engram"]["args"],
            json!(["--stdio"])
        );

        let settings_file = plan
            .files
            .iter()
            .find(|(path, _)| path.ends_with(CLAUDE_SETTINGS_FILE))
            .expect("claude-settings.json written");
        let parsed_settings: Value =
            serde_json::from_str(&settings_file.1).expect("valid settings");
        assert!(parsed_settings["hooks"]["PostToolUse"].is_array());
        assert!(parsed_settings["hooks"]["SubagentStop"].is_array());

        let debug = format!("{plan:?}");
        assert!(!debug.contains("secret-vault-value-9911"));
    }

    #[test]
    fn codex_wires_extension_mcp_servers_via_config_overrides() {
        use crate::extensions::ExtensionMcpServer;

        let mut fixture = Fixture::new(built_in("codex"));
        fixture.extensions = Some(AgentLaunchExtensions {
            mcp_servers: vec![ExtensionMcpServer {
                id: "acme.fs/fs-srv".to_owned(),
                server_id: "fs-srv".to_owned(),
                package_id: "acme.fs".to_owned(),
                command: vec!["fs-mcp".to_owned(), "--ro".to_owned()],
                env: BTreeMap::new(),
            }],
            ..AgentLaunchExtensions::default()
        });
        let plan = fixture.first(Some("go"));
        assert!(
            plan.args
                .contains(&"mcp_servers.acme_fs_fs-srv.command=\"fs-mcp\"".to_owned()),
            "expected sanitized bare TOML MCP key in args: {:?}",
            plan.args
        );
        assert!(
            plan.args
                .contains(&"mcp_servers.acme_fs_fs-srv.args=[\"--ro\"]".to_owned()),
            "expected sanitized bare TOML MCP args key: {:?}",
            plan.args
        );
    }

    #[test]
    fn codex_sanitizes_codegraph_mcp_keys_without_dots_quotes_or_collisions() {
        use crate::extensions::ExtensionMcpServer;

        let mut fixture = Fixture::new(built_in("codex"));
        fixture.extensions = Some(AgentLaunchExtensions {
            mcp_servers: vec![
                ExtensionMcpServer {
                    id: "codegraph.codegraph/codegraph-mcp".to_owned(),
                    server_id: "codegraph-mcp".to_owned(),
                    package_id: "codegraph.codegraph".to_owned(),
                    command: vec!["codegraph-mcp".to_owned(), "--stdio".to_owned()],
                    env: BTreeMap::from([(
                        "MASSORCA_EXT_SETTING_INDEX".to_owned(),
                        "enabled".to_owned(),
                    )]),
                },
                ExtensionMcpServer {
                    id: "codegraph/codegraph.codegraph-mcp".to_owned(),
                    server_id: "codegraph-mcp".to_owned(),
                    package_id: "codegraph".to_owned(),
                    command: vec!["codegraph-alt".to_owned()],
                    env: BTreeMap::new(),
                },
                ExtensionMcpServer {
                    id: "codegraph".to_owned(),
                    server_id: "codegraph".to_owned(),
                    package_id: "other".to_owned(),
                    command: vec!["cg-short".to_owned()],
                    env: BTreeMap::new(),
                },
            ],
            ..AgentLaunchExtensions::default()
        });
        let plan = fixture.first(Some("go"));

        let mcp_overrides: Vec<&str> = plan
            .args
            .windows(2)
            .filter_map(|pair| {
                (pair[0] == "-c" && pair[1].starts_with("mcp_servers.")).then_some(pair[1].as_str())
            })
            .collect();
        assert!(!mcp_overrides.is_empty());

        for override_arg in &mcp_overrides {
            let after_prefix = override_arg
                .strip_prefix("mcp_servers.")
                .expect("mcp_servers prefix");
            let (key_seg, _) = after_prefix
                .split_once('.')
                .expect("field separator after single server key segment");
            assert!(
                !key_seg.is_empty()
                    && !key_seg.contains('.')
                    && !key_seg.contains('"')
                    && !key_seg.contains('\'')
                    && !key_seg.contains('/')
                    && key_seg
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
                "invalid codex MCP key segment '{key_seg}' in '{override_arg}'"
            );
        }

        assert!(
            mcp_overrides.contains(
                &"mcp_servers.codegraph_codegraph_codegraph-mcp.command=\"codegraph-mcp\""
            ),
            "{mcp_overrides:?}"
        );
        assert!(
            mcp_overrides
                .contains(&"mcp_servers.codegraph_codegraph_codegraph-mcp.args=[\"--stdio\"]"),
            "{mcp_overrides:?}"
        );
        assert!(
            mcp_overrides.contains(&"mcp_servers.codegraph_codegraph_codegraph-mcp.env.MASSORCA_EXT_SETTING_INDEX=\"enabled\""),
            "{mcp_overrides:?}"
        );
        assert!(
            mcp_overrides.contains(
                &"mcp_servers.codegraph_codegraph_codegraph-mcp_2.command=\"codegraph-alt\""
            ),
            "{mcp_overrides:?}"
        );
        assert!(
            mcp_overrides.contains(&"mcp_servers.codegraph.command=\"cg-short\""),
            "{mcp_overrides:?}"
        );
    }
}
