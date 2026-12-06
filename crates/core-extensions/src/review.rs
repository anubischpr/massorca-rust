//! The install review: what the package is, its risk, its listing, the CLI plan for this host, and the consent
//! fingerprint the install must send back.

use std::path::PathBuf;

use massorca_ext_package::manifest::Manifest;
use massorca_ext_package::manifest::agent::{AgentCli, CliOs};
use massorca_ext_package::risk;
use serde::Serialize;
use serde_json::{Value, json};

use crate::host::ProgramResolver;
use crate::lockfile::LockSource;
use crate::source::{LoadedPackage, sha256_hex};
use crate::views::{KindView, ListingView, McpView, PermissionView, RiskView};

/// Everything the person reviews before an install. Nothing was changed to build it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Review {
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub source: LockSource,
    pub sha256: String,
    pub permissions: Vec<PermissionView>,
    pub risk: RiskView,
    pub listing: ListingView,
    /// Each agent kind's declaration, shown so the person sees what it starts and reads (0062, second review).
    pub kinds: Vec<KindView>,
    /// Each MCP server's command.
    pub mcp_servers: Vec<McpView>,
    pub cli: Vec<CliPlan>,
    /// True when accepting the review also needs `run_installer`.
    pub runs_installer: bool,
    /// The fingerprint to send back as `consent`.
    pub consent: String,
}

/// What the install does about one agent adapter's CLI on this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CliPlan {
    pub agent: String,
    /// `None` when the adapter declares no `cli` block.
    pub binary: Option<String>,
    /// The verify command, which runs after the install; `None` when the built-in documents none.
    pub verify: Option<Vec<String>>,
    /// The uninstall command for this OS, if one is declared.
    pub uninstall: Option<Vec<String>>,
    #[serde(flatten)]
    pub state: PlanState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlanState {
    /// The program already resolves: the install only registers it.
    Detected { path: PathBuf },
    /// The vendor's command for this OS runs, exactly this argv.
    WillRun {
        command: Vec<String>,
        /// npm also runs the install scripts of the package and its dependencies, which the review cannot show.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        runs_package_scripts: bool,
    },
    /// Every step for this OS needs administrator rights: the person runs one of these, MassOrca never does
    /// (decision 0151). The package registers, and the program is found once it is installed.
    Manual { commands: Vec<Vec<String>> },
    /// No `cli` block, or no command for this OS: the package registers, and the CLI stays missing.
    Unsupported,
}

/// Every agent adapter, with its `cli` block if any, then every host program (decision 0151), in declaration order.
pub(crate) fn planned_clis(manifest: &Manifest) -> Vec<(&str, Option<&AgentCli>)> {
    let contributes = &manifest.contributes;
    let adapters = contributes
        .agent_adapters
        .iter()
        .map(|adapter| (adapter.id.as_str(), adapter.cli.as_ref()));
    let programs = contributes
        .host_programs
        .iter()
        .map(|program| (program.id.as_str(), Some(&program.cli)));
    adapters.chain(programs).collect()
}

/// The CLI plan of every agent adapter and host program, in declaration order.
pub fn plan(
    manifest: &Manifest,
    resolver: &dyn ProgramResolver,
    os: Option<CliOs>,
) -> Vec<CliPlan> {
    planned_clis(manifest)
        .into_iter()
        .map(|(id, cli)| CliPlan {
            agent: id.to_owned(),
            binary: cli.map(|cli| cli.binary.clone()),
            verify: cli.and_then(|cli| cli.verify.clone()),
            uninstall: cli.and_then(|cli| {
                cli.uninstall
                    .iter()
                    .find(|step| Some(step.os) == os)
                    .map(|step| step.command.clone())
            }),
            state: cli.map_or(PlanState::Unsupported, |cli| plan_one(cli, resolver, os)),
        })
        .collect()
}

fn plan_one(cli: &AgentCli, resolver: &dyn ProgramResolver, os: Option<CliOs>) -> PlanState {
    if let Some(path) = resolver.resolve(&cli.binary) {
        return PlanState::Detected { path };
    }
    let steps = || cli.install.iter().filter(|step| Some(step.os) == os);
    if let Some(step) = steps().find(|step| !step.manual) {
        return PlanState::WillRun {
            command: step.command.clone(),
            runs_package_scripts: runs_package_scripts(&step.command),
        };
    }
    let commands: Vec<Vec<String>> = steps().map(|step| step.command.clone()).collect();
    if commands.is_empty() {
        PlanState::Unsupported
    } else {
        PlanState::Manual { commands }
    }
}

/// `npm install` runs the lifecycle scripts of the package and its dependencies unless scripts are turned off.
fn runs_package_scripts(command: &[String]) -> bool {
    command.first().is_some_and(|program| program == "npm")
        && command
            .get(1)
            .is_some_and(|verb| matches!(verb.as_str(), "install" | "i"))
}

/// The consent fingerprint: SHA-256 over the id, the version, the package hash, the sorted permissions, the planned
/// installer commands, and each CLI's verify and uninstall commands for `os`. Encoded as a JSON array so it never
/// depends on map ordering.
pub fn fingerprint(
    manifest: &Manifest,
    sha256: &str,
    plan: &[CliPlan],
    os: Option<CliOs>,
) -> String {
    let mut permissions: Vec<Value> = manifest
        .permissions
        .iter()
        .map(|permission| {
            let view = PermissionView::of(permission);
            let scope = view.scope.map(|mut scope| {
                scope.sort();
                scope
            });
            json!([view.kind, scope])
        })
        .collect();
    permissions.sort_by_key(Value::to_string);
    let installers: Vec<Value> = plan
        .iter()
        .filter_map(|entry| match &entry.state {
            PlanState::WillRun { command, .. } => Some(json!([entry.agent, command])),
            _ => None,
        })
        .collect();
    let step_for = |steps: &'_ [massorca_ext_package::manifest::agent::CliStep]| {
        steps
            .iter()
            .find(|step| Some(step.os) == os)
            .map(|step| step.command.clone())
    };
    let lifecycle: Vec<Value> = manifest
        .program_clis()
        .map(|(id, cli)| {
            let uninstall = step_for(&cli.uninstall);
            // Packages without an update command keep the fingerprint they had before 0151.
            match step_for(&cli.update) {
                Some(update) => json!([id, cli.verify, uninstall, update]),
                None => json!([id, cli.verify, uninstall]),
            }
        })
        .collect();
    let mut agent_hooks: Vec<Value> = manifest
        .contributes
        .agent_hooks
        .iter()
        .map(|hook| {
            json!([
                hook.id,
                hook.event.wire(),
                hook.matcher,
                hook.command,
                hook.args,
                hook.setting_toggle,
            ])
        })
        .collect();
    agent_hooks.sort_by_key(Value::to_string);
    let document = if agent_hooks.is_empty() {
        json!([
            "massorca.consent/2",
            manifest.id,
            manifest.version.to_string(),
            sha256.to_ascii_lowercase(),
            permissions,
            installers,
            lifecycle
        ])
    } else {
        json!([
            "massorca.consent/2",
            manifest.id,
            manifest.version.to_string(),
            sha256.to_ascii_lowercase(),
            permissions,
            installers,
            lifecycle,
            agent_hooks
        ])
    };
    sha256_hex(document.to_string().as_bytes())
}

/// Builds the review of a loaded package for this host.
pub fn review(
    package: &LoadedPackage,
    resolver: &dyn ProgramResolver,
    os: Option<CliOs>,
) -> Review {
    let manifest = &package.manifest;
    let cli = plan(manifest, resolver, os);
    let consent = fingerprint(manifest, &package.sha256, &cli, os);
    Review {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.to_string(),
        publisher: manifest.publisher.clone(),
        description: manifest.description.clone(),
        source: package.source.clone(),
        sha256: package.sha256.clone(),
        permissions: manifest
            .permissions
            .iter()
            .map(PermissionView::of)
            .collect(),
        risk: RiskView::of(&risk::assess(manifest)),
        listing: ListingView::of(manifest),
        kinds: manifest
            .contributes
            .agent_adapters
            .iter()
            .map(|adapter| {
                KindView::of(
                    &adapter.id,
                    package.files.get(&adapter.kind).map(Vec::as_slice),
                    // A built-in's internal names stay out of the review (0062, V3).
                    package.source.kind == crate::lockfile::SourceKind::Catalogue,
                )
            })
            .collect(),
        mcp_servers: McpView::of(manifest),
        runs_installer: cli
            .iter()
            .any(|entry| matches!(entry.state, PlanState::WillRun { .. })),
        cli,
        consent,
    }
}

/// The consent fingerprint of an uninstall: SHA-256 over the commands the removal would run, as one JSON array. A removal
/// runs them only when the person accepts exactly these (0062, V2).
pub fn uninstall_fingerprint(commands: &[Vec<String>]) -> String {
    sha256_hex(
        json!(["massorca.uninstall/1", commands])
            .to_string()
            .as_bytes(),
    )
}
