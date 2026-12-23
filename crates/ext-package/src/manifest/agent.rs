//! Agent packages (`agentAdapters`) and MCP servers (`mcpServers`): the process tier of §3.
//!
//! The package declares what to run. It never parses the agent declaration's fields (core-agents does), and it never
//! bundles a vendor binary: a `cli` block names how the CLI is obtained, and the install runs only after the user
//! confirms.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::contributes::{list, required};
use super::settings::SettingType;
use super::{Manifest, is_https_url};
use crate::display_chars;
use crate::error::{Problems, at};
use crate::ids;
use crate::permission::PermissionKind;

/// Agent ids reserved to the publisher `massorca`, which ships the built-in agents of 0050.
pub const RESERVED_AGENT_IDS: [&str; 4] = ["claude", "codex", "antigravity", "gentle-shell"];

/// The publisher allowed to use the reserved agent ids.
pub const RESERVED_PUBLISHER: &str = "massorca";

/// The programs a vendor install, update or uninstall command may start, on every OS (0062, second review; 0265). A
/// command names one of these bare, never a path; the manifest refuses any other, and the runner refuses it again
/// before it runs.
pub const VENDOR_PROGRAMS: [&str; 6] = ["winget", "brew", "npm", "powershell", "bash", "agy"];

/// Whether a cli block declares a vendor command or update source: an install, an update, an uninstall, a verify, or an
/// update source. Only a built-in may (0062, V1; 0265).
pub fn declares_vendor_commands(cli: &AgentCli) -> bool {
    cli.verify.is_some()
        || cli.update_source.is_some()
        || !cli.install.is_empty()
        || !cli.update.is_empty()
        || !cli.uninstall.is_empty()
}

/// Whether a vendor command's argv starts with an allowlisted program.
pub fn is_vendor_program(argv: &[String]) -> bool {
    argv.first()
        .is_some_and(|program| VENDOR_PROGRAMS.contains(&program.as_str()))
}

/// Why an uninstall command may not run, or `None` when it may. A vendor's `self-uninstall` never runs: it deletes the
/// program's data by default (decision 0155). An uninstall starts an allowlisted program, never the CLI's own binary.
pub fn uninstall_refusal(argv: &[String]) -> Option<&'static str> {
    if argv.iter().any(|part| part.contains("self-uninstall")) {
        Some("a vendor's self-uninstall deletes its data, so MassOrca never runs it")
    } else if is_vendor_program(argv) {
        None
    } else {
        Some("its program is not on the vendor allowlist")
    }
}

/// Whether an id or publisher is the first party's: publisher `massorca` or an id `massorca.*`. Only the built-in
/// catalogue may ship these; a package from any other source that claims one is refused (0062).
pub fn reserves_identity(id: &str, publisher: &str) -> bool {
    publisher == RESERVED_PUBLISHER || crate::ids::publisher_of(id) == Some(RESERVED_PUBLISHER)
}

/// An agent CLI the package drives. `kind` points at the agent declaration file, `agents/<id>.json`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentAdapter {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub cli: Option<AgentCli>,
}

/// Where MassOrca checks for the latest published version of a host CLI (decision 0265).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UpdateSource {
    /// Latest version from the npm registry (`https://registry.npmjs.org/<package>/latest`).
    Npm { package: String },
    /// Latest release tag from GitHub Releases (`owner/repo`).
    #[serde(rename_all = "camelCase")]
    GithubRelease {
        repo: String,
        #[serde(default, alias = "tag_prefix", skip_serializing_if = "Option::is_none")]
        tag_prefix: Option<String>,
    },
    /// Latest version from the Windows Package Manager (`winget`) catalogue.
    Winget { id: String },
    /// Latest Node.js LTS release from `https://nodejs.org/dist/index.json`.
    NodeLts,
}

/// How the vendor CLI is obtained. Nothing here is bundled with the package.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCli {
    pub binary: String,
    /// Checked after the install. Absent when the vendor documents no check: the install then succeeds when the binary
    /// resolves.
    #[serde(default)]
    pub verify: Option<Vec<String>>,
    pub source: String,
    /// The day the vendor's install docs were read, `YYYY-MM-DD`, so a stale source is visible.
    #[serde(default, rename = "sourceChecked")]
    pub source_checked: Option<String>,
    /// Where MassOrca checks for the latest published version of this CLI (decision 0265).
    #[serde(default, rename = "updateSource")]
    pub update_source: Option<UpdateSource>,
    #[serde(default)]
    pub install: Vec<CliStep>,
    /// The vendor's update command (decisions 0151, 0265).
    #[serde(default)]
    pub update: Vec<CliStep>,
    #[serde(default)]
    pub uninstall: Vec<CliStep>,
}

/// A program on the host that a tool package installs and tracks, such as Git (decision 0151).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostProgram {
    pub id: String,
    pub cli: AgentCli,
}

impl Manifest {
    /// Every CLI the package names, agent adapters first, then host programs, by contribution id.
    pub fn program_clis(&self) -> impl Iterator<Item = (&str, &AgentCli)> {
        let adapters = self
            .contributes
            .agent_adapters
            .iter()
            .filter_map(|adapter| Some((adapter.id.as_str(), adapter.cli.as_ref()?)));
        let programs = self
            .contributes
            .host_programs
            .iter()
            .map(|program| (program.id.as_str(), &program.cli));
        adapters.chain(programs)
    }

    /// The CLI of the agent adapter or host program `id`.
    pub fn cli_of(&self, id: &str) -> Option<&AgentCli> {
        self.program_clis()
            .find(|(cli_id, _)| *cli_id == id)
            .map(|(_, cli)| cli)
    }
}

/// One command for one operating system, as argv.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliStep {
    pub os: CliOs,
    pub command: Vec<String>,
    /// A step that needs administrator rights: shown for the person to run, never run by MassOrca (decision 0151).
    /// Only an install step may be manual, and an OS may list several manual steps, such as apt and dnf.
    #[serde(default)]
    pub manual: bool,
}

/// The operating systems a CLI step may target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CliOs {
    Windows,
    Linux,
    Macos,
}

/// An MCP server the core launches and offers to agents.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub id: String,
    pub command: Vec<String>,
}

/// The agent lifecycle events a package hook may subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentHookEvent {
    SessionStart,
    PromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
    SubagentStop,
}

impl AgentHookEvent {
    /// The wire/manifest name of this hook event.
    pub fn wire(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::PromptSubmit => "prompt_submit",
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::Stop => "stop",
            Self::SubagentStop => "subagent_stop",
        }
    }
}

/// A lifecycle hook contributed to agent runs, executed via `core-agents`'s gated hook path.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AgentHook {
    pub id: String,
    pub event: AgentHookEvent,
    #[serde(default)]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, alias = "setting_toggle")]
    pub setting_toggle: Option<String>,
}

/// Checks the process-tier contributions: they need a `process` permission, and their ids and files must be sound.
pub(crate) fn validate(manifest: &Manifest, problems: &mut Problems) {
    let adapters = &manifest.contributes.agent_adapters;
    let servers = &manifest.contributes.mcp_servers;
    let has_process = manifest
        .permissions
        .iter()
        .any(|permission| permission.kind == PermissionKind::Process);
    if !has_process && !adapters.is_empty() {
        problems.add(
            "/contributes/agentAdapters",
            "agent adapters need a process permission",
        );
    }
    if !has_process && !manifest.contributes.host_programs.is_empty() {
        problems.add(
            "/contributes/hostPrograms",
            "host programs need a process permission",
        );
    }
    if !has_process && !servers.is_empty() {
        problems.add(
            "/contributes/mcpServers",
            "MCP servers need a process permission",
        );
    }
    list(
        adapters,
        "agentAdapters",
        "id",
        ids::is_kind_id,
        |adapter| adapter.id.as_str(),
        problems,
        |adapter, here, problems| {
            if RESERVED_AGENT_IDS.contains(&adapter.id.as_str())
                && manifest.publisher != RESERVED_PUBLISHER
            {
                problems.add(
                    at(here, "id"),
                    format!(
                        "`{}` is reserved to publisher {RESERVED_PUBLISHER}",
                        adapter.id
                    ),
                );
            }
            let expected = format!("agents/{}.json", adapter.id);
            if adapter.kind != expected {
                problems.add(at(here, "kind"), format!("must be exactly `{expected}`"));
            }
            if let Some(cli) = &adapter.cli {
                validate_cli(cli, &at(here, "cli"), problems);
            }
        },
    );
    list(
        &manifest.contributes.host_programs,
        "hostPrograms",
        "id",
        ids::is_kind_id,
        |program| program.id.as_str(),
        problems,
        |program, here, problems| {
            if adapters.iter().any(|adapter| adapter.id == program.id) {
                problems.add(at(here, "id"), "repeats an agent adapter id");
            }
            validate_cli(&program.cli, &at(here, "cli"), problems);
        },
    );
    list(
        servers,
        "mcpServers",
        "id",
        ids::is_contribution_id,
        |server| server.id.as_str(),
        problems,
        |server, here, problems| {
            check_argv(&server.command, &at(here, "command"), problems);
        },
    );
    list(
        &manifest.contributes.agent_hooks,
        "agentHooks",
        "id",
        ids::is_contribution_id,
        |hook| hook.id.as_str(),
        problems,
        |hook, here, problems| {
            if let Some(matcher) = &hook.matcher {
                required(matcher, &at(here, "matcher"), problems);
                check_no_hidden_text(matcher, &at(here, "matcher"), problems);
            }
            required(&hook.command, &at(here, "command"), problems);
            check_no_hidden_text(&hook.command, &at(here, "command"), problems);
            for (index, arg) in hook.args.iter().enumerate() {
                check_no_hidden_text(arg, &at(&at(here, "args"), index), problems);
            }
            if let Some(toggle) = &hook.setting_toggle {
                let pointer = at(here, "settingToggle");
                if !ids::is_setting_key(toggle) {
                    problems.add(pointer, format!("`{toggle}` is not a valid key"));
                } else {
                    let declared = manifest
                        .contributes
                        .settings
                        .iter()
                        .find(|setting| setting.key == *toggle);
                    match declared {
                        Some(setting) if setting.value_type == SettingType::Boolean => {}
                        Some(_) => problems.add(
                            pointer,
                            format!("`{toggle}` must be a boolean setting in contributes.settings"),
                        ),
                        None => problems.add(
                            pointer,
                            format!("`{toggle}` is not declared in contributes.settings"),
                        ),
                    }
                }
            }
        },
    );
}

fn check_no_hidden_text(text: &str, pointer: &str, problems: &mut Problems) {
    if display_chars::hidden_char(text).is_some() {
        problems.add(pointer, crate::manifest::HIDDEN_TEXT);
    }
}

fn validate_cli(cli: &AgentCli, base: &str, problems: &mut Problems) {
    if !is_bare_program(&cli.binary) {
        problems.add(
            at(base, "binary"),
            "must be a bare program name with no path separators",
        );
    }
    if let Some(verify) = &cli.verify {
        match verify.first() {
            None => problems.add(
                at(base, "verify"),
                "must be a non-empty argv starting with the binary",
            ),
            Some(first) if *first != cli.binary => {
                problems.add(
                    at(base, "verify"),
                    format!("must start with the binary `{}`", cli.binary),
                );
            }
            Some(_) => {}
        }
        check_argv(verify, &at(base, "verify"), problems);
    }
    if let Some(checked) = &cli.source_checked
        && !is_date(checked)
    {
        problems.add(at(base, "sourceChecked"), "must be a date, YYYY-MM-DD");
    }
    if !is_https_url(&cli.source) {
        problems.add(
            at(base, "source"),
            "must be an https URL to the vendor's official install docs",
        );
    }
    if let Some(update_source) = &cli.update_source {
        validate_update_source(update_source, &at(base, "updateSource"), problems);
    }
    check_steps(&cli.install, &at(base, "install"), true, false, problems);
    check_steps(&cli.update, &at(base, "update"), false, false, problems);
    check_steps(
        &cli.uninstall,
        &at(base, "uninstall"),
        false,
        true,
        problems,
    );
}

/// Checks a list of steps. An install starts an allowlisted program; an uninstall must pass [`uninstall_refusal`].
fn check_steps(
    steps: &[CliStep],
    base: &str,
    manual_allowed: bool,
    uninstall: bool,
    problems: &mut Problems,
) {
    let mut seen = HashSet::new();
    let mut manual_os = HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        let here = at(base, index);
        check_argv(&step.command, &at(&here, "command"), problems);
        if step.manual {
            if !manual_allowed {
                problems.add(at(&here, "manual"), "only an install step may be manual");
            }
            manual_os.insert(step.os);
            continue;
        }
        if !seen.insert(step.os) {
            problems.add(
                at(&here, "os"),
                "has one entry per operating system in this list",
            );
        }
        let refusal = if uninstall {
            uninstall_refusal(&step.command).map(str::to_owned)
        } else if is_vendor_program(&step.command) {
            None
        } else {
            Some(format!(
                "must start with an allowlisted program: {}",
                VENDOR_PROGRAMS.join(", ")
            ))
        };
        if let Some(message) = refusal {
            problems.add(at(&here, "command"), message);
        }
    }
    for (index, step) in steps.iter().enumerate() {
        if !step.manual && manual_os.contains(&step.os) {
            problems.add(
                at(&at(base, index), "os"),
                "an operating system has either a run step or manual steps",
            );
        }
    }
}

/// A non-empty argv with no control characters, which could hide part of the command in the review.
fn check_argv(argv: &[String], pointer: &str, problems: &mut Problems) {
    if argv.first().is_none_or(|program| program.trim().is_empty()) {
        problems.add(pointer, "must be a non-empty argv");
    }
    if argv.iter().any(|part| part.chars().any(char::is_control)) {
        problems.add(pointer, "must not contain a control character");
    }
    if argv
        .iter()
        .any(|part| part.chars().any(display_chars::is_format))
    {
        problems.add(pointer, "must not contain a format character");
    }
}

/// `YYYY-MM-DD` with a month of 01 to 12 and a day of 01 to 31.
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let number = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .and_then(|part| std::str::from_utf8(part).ok()?.parse::<u32>().ok())
    };
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && digits(0..4)
        && digits(5..7)
        && digits(8..10)
        && number(5..7).is_some_and(|month| (1..=12).contains(&month))
        && number(8..10).is_some_and(|day| (1..=31).contains(&day))
}

/// Validates a structured `updateSource` declaration (decision 0265).
fn validate_update_source(source: &UpdateSource, base: &str, problems: &mut Problems) {
    match source {
        UpdateSource::Npm { package } => {
            if !is_npm_package_name(package) {
                problems.add(
                    at(base, "package"),
                    "must be a valid npm package name (e.g. `pkg` or `@scope/pkg`)",
                );
            }
        }
        UpdateSource::GithubRelease { repo, tag_prefix } => {
            if !is_github_repo(repo) {
                problems.add(
                    at(base, "repo"),
                    "must be a GitHub repository in `owner/repo` form",
                );
            }
            if let Some(prefix) = tag_prefix
                && !is_tag_prefix(prefix)
            {
                problems.add(
                    at(base, "tagPrefix"),
                    "must be a non-empty tag prefix with no whitespace or control characters",
                );
            }
        }
        UpdateSource::Winget { id } => {
            if !is_winget_id(id) {
                problems.add(
                    at(base, "id"),
                    "must be a valid winget package id (e.g. `Publisher.Package`)",
                );
            }
        }
        UpdateSource::NodeLts => {}
    }
}

/// An npm package name: either `name` or `@scope/name`, lowercase ASCII segments with no traversal.
fn is_npm_package_name(text: &str) -> bool {
    let segment = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.starts_with('.')
            && !part.starts_with('_')
            && part
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.'))
    };
    if text.is_empty() || text.len() > 214 {
        return false;
    }
    if let Some(rest) = text.strip_prefix('@') {
        let Some((scope, name)) = rest.split_once('/') else {
            return false;
        };
        !name.contains('/') && segment(scope) && segment(name)
    } else {
        !text.contains('/') && segment(text)
    }
}

/// A GitHub `owner/repo` slug: exactly one `/`, non-empty ASCII segments, no `.` or `..`.
fn is_github_repo(text: &str) -> bool {
    let Some((owner, repo)) = text.split_once('/') else {
        return false;
    };
    let part = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    !repo.contains('/') && part(owner) && part(repo)
}

/// A tag prefix such as `"v"`: non-empty, short, and free of whitespace, control, or format chars.
fn is_tag_prefix(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 32
        && text
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !display_chars::is_format(c))
}

/// A winget package identifier such as `Git.Git` or `OpenJS.NodeJS.LTS`.
fn is_winget_id(text: &str) -> bool {
    if text.is_empty() || text.len() > 128 || !text.contains('.') {
        return false;
    }
    text.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

/// A program name with no path separator, drive or whitespace, so it is resolved on `PATH` only.
fn is_bare_program(text: &str) -> bool {
    let mut bytes = text.bytes();
    text.len() <= 64
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'))
}
