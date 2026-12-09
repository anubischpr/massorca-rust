//! `massorca skills`: `installed` and `roots` (SKL-01) list what the agent tools and the registered projects keep on this
//! host; `preview`, `place`, `unplace` and `managed` (SKL-02) copy a skill into the agents' folders and remove only the
//! copies MassOrca placed. The service does the scans and the writes. `bundled` (SKL-04) lists, installs, refreshes and removes
//! the skills MassOrca ships; `bundled show` prints one the way this build renders it and needs no service.

use clap::Subcommand;
use massorca_client::Client;
use massorca_protocol::codes;
use massorca_protocol::methods::skill_bundled::{
    BundledSkill, BundledSkillState, SkillsBundledInstallParams, SkillsBundledNameParams,
};
use massorca_protocol::methods::skill_delete::{
    SkillDeleteBlockReason, SkillDeleteStatus, SkillsDeleteParams, SkillsDeletePreviewParams,
    SkillsDeletePreviewResult, SkillsDeleteResult, SkillsTrashListResult, SkillsTrashPurgeParams,
    SkillsTrashPurgeResult, SkillsTrashRestoreParams,
};
use massorca_protocol::methods::skill_placement::{
    PlacementAgent, PlacementScope, PlacementState, PlacementTarget, PlacementTopology,
    SkillAgentsParams, SkillPlaceParams, SkillPlacementResult, SkillUnplaceParams,
    SkillsManagedParams, SkillsManagedResult,
};
use massorca_protocol::methods::skills::{
    DiscoveredSkill, SkillSource, SkillsDiscoverParams, SkipReason,
};
use serde::Serialize;

use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::skill_guide::{SKILL_NAME, massorca_skill_text};
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// Lists the skills the agent tools and the registered projects keep on this host.
    Installed,
    /// Lists the skill roots this host reads, and the roots it skipped and why.
    Roots,
    /// Shows what placing a skill for agent tools would do. Changes nothing.
    Preview(PlaceArgs),
    /// Copies a skill the agent tools keep into the chosen agents' folders, and records the copies.
    Place(PlaceArgs),
    /// Removes the copies MassOrca placed for a skill. A copy the user changed is kept.
    Unplace(UnplaceArgs),
    /// Adds agents to, or drops agents from, a placed skill in one scope; the agents not named stay as they are.
    Agents(AgentsArgs),
    /// Lists the skills MassOrca placed on this host.
    Managed,
    /// The skills MassOrca ships: list them, install, refresh or remove one, or show its text (SKL-04).
    #[command(subcommand)]
    Bundled(BundledCommand),
    /// Previews safe deletion of discovered local skills and prints a guard token. Changes nothing.
    DeletePreview {
        /// One or more skill ids from `skills installed`.
        #[arg(required = true)]
        skill_ids: Vec<String>,
    },
    /// Moves eligible local skills into profile trash using a guard token from `skills delete-preview`.
    Delete {
        /// One or more skill ids from `skills installed`.
        #[arg(required = true)]
        skill_ids: Vec<String>,
        /// Guard token returned by `skills delete-preview`.
        #[arg(long, value_name = "TOKEN")]
        guard: Option<String>,
        /// Confirm moving eligible skills to profile trash.
        #[arg(long)]
        yes: bool,
    },
    /// Manages deleted skills kept in profile trash: list, restore, or manually purge.
    #[command(subcommand)]
    Trash(TrashCommand),
}

#[derive(Debug, Subcommand)]
pub enum TrashCommand {
    /// Lists deleted skills currently kept in profile trash.
    List,
    /// Restores a deleted skill from profile trash back to its original root.
    Restore { trash_id: String },
    /// Permanently deletes trashed skills manually.
    Purge {
        #[arg(conflicts_with = "all")]
        trash_ids: Vec<String>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BundledCommand {
    /// Lists the skills MassOrca ships, and whether each is placed on this host.
    List,
    /// Places a skill MassOrca ships for the chosen agents; without --agent, for every agent folder on this host.
    Install(BundledInstallArgs),
    /// Brings a placed skill MassOrca ships to this build's text. A copy the person changed is kept.
    Refresh(BundledNameArgs),
    /// Removes a skill MassOrca ships from the agent folders it was placed in. A copy the person changed is kept.
    Remove(BundledNameArgs),
    /// Prints a bundled skill's text as this build renders it. The checked-in copy must equal it; no service is needed.
    Show(BundledNameArgs),
}

#[derive(Debug, clap::Args)]
pub struct BundledNameArgs {
    /// The bundled skill's name, as `skills bundled list` shows it.
    pub name: String,
}

#[derive(Debug, clap::Args)]
pub struct BundledInstallArgs {
    /// The bundled skill's name, as `skills bundled list` shows it.
    pub name: String,
    /// An agent to place the skill for; repeat for several. Without it, every agent folder on this host.
    #[arg(long = "agent", value_enum)]
    pub agents: Vec<AgentArg>,
}

#[derive(Debug, clap::Args)]
pub struct PlaceArgs {
    /// The id `skills installed` shows for the skill.
    pub skill_id: String,
    /// An agent to place the skill for; repeat for several.
    #[arg(long = "agent", value_enum, required = true)]
    pub agents: Vec<AgentArg>,
    /// Place the skill in this MassOrca workspace (its id) instead of the home folder.
    #[arg(long = "workspace")]
    pub workspace: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct UnplaceArgs {
    /// The skill's name, as `skills managed` shows it.
    pub name: String,
    /// Remove only this agent's copy; repeat for several. Without it, every copy MassOrca placed goes.
    #[arg(long = "agent", value_enum)]
    pub agents: Vec<AgentArg>,
    /// Remove the copies of this MassOrca workspace (its id) instead of the home folder's.
    #[arg(long = "workspace")]
    pub workspace: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct AgentsArgs {
    /// The skill's name, as `skills managed` shows it.
    pub name: String,
    /// An agent to add to the placed skill, which gets its own folder; repeat for several.
    #[arg(long = "add", value_enum)]
    pub add: Vec<AgentArg>,
    /// An agent to drop from the placed skill, which loses its own copy; repeat for several.
    #[arg(long = "drop", value_enum)]
    pub drop: Vec<AgentArg>,
    /// The MassOrca workspace (its id) whose copies change; without it, the home folder's.
    #[arg(long = "workspace")]
    pub workspace: Option<String>,
}

/// An agent tool a skill can be placed for.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
#[value(rename_all = "lowercase")]
pub enum AgentArg {
    Codex,
    Claude,
    Cursor,
    Gemini,
    Droid,
    Continue,
    Trae,
    Grok,
    Aug,
    Muse,
    Zcode,
    Antigravity,
}

/// The `skills installed` result.
#[derive(Serialize)]
struct Installed<'a> {
    skills: &'a [DiscoveredSkill],
}

/// The `skills roots` result.
#[derive(Serialize)]
struct Roots<'a> {
    sources: &'a [SkillSource],
}

/// Runs one `skills` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: SkillCommand,
    output: Output,
) -> Result<(), CliError> {
    // Why: `bundled show` reads only this build, so it must not start or reach the service.
    if let SkillCommand::Bundled(BundledCommand::Show(args)) = &command {
        return show_bundled(&args.name, output);
    }
    let client = connect(target, autostart).await?;
    run_service_command(&client, command, output).await
}

async fn run_service_command(
    client: &Client,
    command: SkillCommand,
    output: Output,
) -> Result<(), CliError> {
    match command {
        SkillCommand::Installed => {
            let discovery = client
                .skills_discover(&SkillsDiscoverParams::default())
                .await?;
            output.success(
                &Installed {
                    skills: &discovery.skills,
                },
                &skill_lines(&discovery.skills),
            );
        }
        SkillCommand::Roots => {
            let discovery = client
                .skills_discover(&SkillsDiscoverParams::default())
                .await?;
            output.success(
                &Roots {
                    sources: &discovery.sources,
                },
                &root_lines(&discovery.sources),
            );
        }
        SkillCommand::Preview(args) => {
            let result = client.skills_place_preview(&place_params(args)).await?;
            output.success(&result, &placement_lines(&result));
        }
        SkillCommand::Place(args) => {
            let result = client.skills_place(&place_params(args)).await?;
            output.success(&result, &placement_lines(&result));
        }
        SkillCommand::Unplace(args) => {
            let result = client
                .skills_unplace(&SkillUnplaceParams {
                    name: args.name,
                    agents: wire_agents(&args.agents),
                    target: target_of(args.workspace),
                })
                .await?;
            output.success(&result, &placement_lines(&result));
        }
        SkillCommand::Agents(args) => {
            let result = client
                .skills_agents(&SkillAgentsParams {
                    name: args.name,
                    add: wire_agents(&args.add),
                    drop: wire_agents(&args.drop),
                    target: target_of(args.workspace),
                })
                .await?;
            output.success(&result, &placement_lines(&result));
        }
        SkillCommand::Managed => {
            let managed = client
                .skills_managed(&SkillsManagedParams::default())
                .await?;
            output.success(&managed, &managed_lines(&managed));
        }
        SkillCommand::Bundled(command) => run_bundled(client, command, output).await?,
        SkillCommand::DeletePreview { skill_ids } => {
            let res = client
                .skills_delete_preview(&SkillsDeletePreviewParams { skill_ids })
                .await?;
            output.success(&res, &delete_preview_lines(&res));
        }
        SkillCommand::Delete {
            skill_ids,
            guard,
            yes,
        } => {
            if !yes {
                return Err(CliError::new(
                    codes::REQUEST_INVALID_PARAMS,
                    "pass --yes to move the previewed skills to trash",
                    exit::USAGE,
                ));
            }
            let Some(guard_token) = guard.filter(|g| !g.trim().is_empty()) else {
                return Err(CliError::new(
                    codes::SKILL_DELETE_GUARD_MISMATCH,
                    "pass --guard <token> from `skills delete-preview`",
                    exit::USAGE,
                ));
            };
            let res = client
                .skills_delete(&SkillsDeleteParams {
                    skill_ids,
                    guard_token,
                })
                .await?;
            output.success(&res, &delete_result_lines(&res));
        }
        SkillCommand::Trash(cmd) => run_trash(client, cmd, output).await?,
    }
    Ok(())
}

async fn run_trash(client: &Client, cmd: TrashCommand, output: Output) -> Result<(), CliError> {
    match cmd {
        TrashCommand::List => {
            let res = client.skills_trash_list().await?;
            output.success(&res, &trash_list_lines(&res));
        }
        TrashCommand::Restore { trash_id } => {
            let res = client
                .skills_trash_restore(&SkillsTrashRestoreParams { trash_id })
                .await?;
            output.success(
                &res,
                &[format!(
                    "restored {} ({}) to {}",
                    res.name, res.trash_id, res.restored_path
                )],
            );
        }
        TrashCommand::Purge { trash_ids, all } => {
            if !all && trash_ids.is_empty() {
                return Err(CliError::new(
                    codes::REQUEST_INVALID_PARAMS,
                    "pass at least one trash id or --all",
                    exit::USAGE,
                ));
            }
            let res = client
                .skills_trash_purge(&SkillsTrashPurgeParams { trash_ids, all })
                .await?;
            output.success(&res, &purge_lines(&res));
        }
    }
    Ok(())
}

/// Runs one `skills bundled` subcommand. `show` is answered here without the service; the others go to it.
async fn run_bundled(
    client: &Client,
    command: BundledCommand,
    output: Output,
) -> Result<(), CliError> {
    match command {
        BundledCommand::List => {
            let listed = client.skills_bundled_list().await?;
            output.success(&listed, &bundled_lines(&listed.skills));
        }
        BundledCommand::Install(args) => {
            let result = client
                .skills_bundled_install(&SkillsBundledInstallParams {
                    name: args.name,
                    agents: wire_agents(&args.agents),
                })
                .await?;
            output.success(&result, &placement_lines(&result));
        }
        BundledCommand::Refresh(args) => {
            let result = client
                .skills_bundled_refresh(&SkillsBundledNameParams { name: args.name })
                .await?;
            output.success(&result, &placement_lines(&result));
        }
        BundledCommand::Remove(args) => {
            let result = client
                .skills_unplace(&SkillUnplaceParams {
                    name: args.name,
                    agents: Vec::new(),
                    target: Default::default(),
                })
                .await?;
            output.success(&result, &placement_lines(&result));
        }
        BundledCommand::Show(args) => show_bundled(&args.name, output)?,
    }
    Ok(())
}

/// One line per bundled skill: its name, its state on this host, and the agents it is placed for.
fn bundled_lines(skills: &[BundledSkill]) -> Vec<String> {
    if skills.is_empty() {
        return vec!["MassOrca ships no skills".to_owned()];
    }
    skills
        .iter()
        .map(|skill| {
            let state = match skill.state {
                BundledSkillState::NotPlaced => "not installed",
                BundledSkillState::Current => "installed",
                BundledSkillState::Outdated => "update available",
                BundledSkillState::Unknown => "status unknown",
            };
            let agents: Vec<&str> = skill
                .agents
                .iter()
                .map(|agent| agent_name(*agent))
                .collect();
            if agents.is_empty() {
                format!("{}  {state}", skill.name)
            } else {
                format!("{}  {state} for {}", skill.name, agents.join(", "))
            }
        })
        .collect()
}

/// The `bundled show` result: the skill's name and its text.
#[derive(Serialize)]
struct BundledText<'a> {
    name: &'a str,
    text: &'a str,
}

/// Prints the bundled skill's text as this build renders it: the checked-in part with this build's command reference, the text
/// a placed copy holds. Only the MassOrca skill is bundled.
fn show_bundled(name: &str, output: Output) -> Result<(), CliError> {
    if name != SKILL_NAME {
        return Err(CliError::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("no bundled skill is named {name:?}"),
            exit::USAGE,
        ));
    }
    let text = massorca_skill_text();
    output.success(
        &BundledText { name, text: &text },
        &text.lines().map(str::to_owned).collect::<Vec<_>>(),
    );
    Ok(())
}

fn place_params(args: PlaceArgs) -> SkillPlaceParams {
    SkillPlaceParams {
        skill_id: args.skill_id,
        agents: wire_agents(&args.agents),
        target: target_of(args.workspace),
    }
}

/// The scope a `--workspace` id names: the workspace's folder, else the home folder.
fn target_of(workspace: Option<String>) -> PlacementTarget {
    match workspace {
        Some(id) => PlacementTarget {
            scope: PlacementScope::Workspace,
            workspace_id: Some(id),
        },
        None => PlacementTarget::default(),
    }
}

pub(crate) fn wire_agents(agents: &[AgentArg]) -> Vec<PlacementAgent> {
    agents
        .iter()
        .map(|agent| match agent {
            AgentArg::Codex => PlacementAgent::Codex,
            AgentArg::Claude => PlacementAgent::Claude,
            AgentArg::Cursor => PlacementAgent::Cursor,
            AgentArg::Gemini => PlacementAgent::Gemini,
            AgentArg::Droid => PlacementAgent::Droid,
            AgentArg::Continue => PlacementAgent::Continue,
            AgentArg::Trae => PlacementAgent::Trae,
            AgentArg::Grok => PlacementAgent::Grok,
            AgentArg::Aug => PlacementAgent::Aug,
            AgentArg::Muse => PlacementAgent::Muse,
            AgentArg::Zcode => PlacementAgent::Zcode,
            AgentArg::Antigravity => PlacementAgent::Antigravity,
        })
        .collect()
}

fn skill_lines(skills: &[DiscoveredSkill]) -> Vec<String> {
    if skills.is_empty() {
        return vec!["no skills found".to_owned()];
    }
    skills
        .iter()
        .map(|skill| match &skill.description {
            Some(description) => format!("{}  {}  {description}", skill.name, skill.source_label),
            None => format!("{}  {}", skill.name, skill.source_label),
        })
        .collect()
}

fn root_lines(sources: &[SkillSource]) -> Vec<String> {
    sources
        .iter()
        .map(|source| {
            let state = match (source.exists, source.skipped_reason) {
                (_, Some(SkipReason::Missing)) | (false, None) => "missing",
                (_, Some(SkipReason::Unreadable)) => "unreadable",
                (_, Some(SkipReason::Truncated)) => "truncated",
                (_, Some(SkipReason::Unknown)) => "skipped",
                (true, None) => "read",
            };
            format!("{}  {state}", source.label)
        })
        .collect()
}

/// The skill's name, then one line per agent with what happened for it.
fn placement_lines(result: &SkillPlacementResult) -> Vec<String> {
    let mut lines = vec![result.name.clone()];
    lines.extend(result.agents.iter().map(|row| {
        let path = row
            .path
            .as_deref()
            .map(|path| format!("  {path}"))
            .unwrap_or_default();
        let via = match row.topology {
            Some(PlacementTopology::Alias) => " via alias",
            Some(PlacementTopology::Copy) => " via copy",
            _ => "",
        };
        format!(
            "  {}  {}{via}{path}",
            agent_name(row.agent),
            state_text(row.state)
        )
    }));
    lines
}

fn managed_lines(managed: &SkillsManagedResult) -> Vec<String> {
    if managed.skills.is_empty() {
        return vec!["no skills placed by MassOrca".to_owned()];
    }
    managed
        .skills
        .iter()
        .map(|skill| {
            let agents: Vec<&str> = skill
                .agents
                .iter()
                .map(|row| agent_name(row.agent))
                .collect();
            if agents.is_empty() {
                format!("{}  canonical copy only", skill.name)
            } else {
                format!("{}  {}", skill.name, agents.join(", "))
            }
        })
        .collect()
}

fn agent_name(agent: PlacementAgent) -> &'static str {
    match agent {
        PlacementAgent::Codex => "codex",
        PlacementAgent::Claude => "claude",
        PlacementAgent::Cursor => "cursor",
        PlacementAgent::Gemini => "gemini",
        PlacementAgent::Droid => "droid",
        PlacementAgent::Continue => "continue",
        PlacementAgent::Trae => "trae",
        PlacementAgent::Grok => "grok",
        PlacementAgent::Aug => "aug",
        PlacementAgent::Muse => "muse",
        PlacementAgent::Zcode => "zcode",
        PlacementAgent::Antigravity => "antigravity",
        PlacementAgent::Unknown => "unknown agent",
    }
}

fn state_text(state: PlacementState) -> &'static str {
    match state {
        PlacementState::Canonical => "reads the canonical copy",
        PlacementState::Create => "would place",
        PlacementState::Placed => "placed",
        PlacementState::AlreadyPlaced => "already placed",
        PlacementState::Removed => "removed",
        PlacementState::SkippedExisting => "skipped: a folder you own is there",
        PlacementState::SkippedModified => "skipped: changed since MassOrca placed it",
        PlacementState::SkippedCopyFailed => "skipped: the copy failed",
        PlacementState::Unknown => "unknown state",
    }
}

fn delete_preview_lines(res: &SkillsDeletePreviewResult) -> Vec<String> {
    let mut lines: Vec<String> = res
        .entries
        .iter()
        .map(|e| {
            let status = if e.eligible {
                "eligible".to_owned()
            } else {
                format!("blocked ({})", reason_str(e.block_reason))
            };
            format!("{}  {}  {status}", e.skill_id, e.name)
        })
        .collect();
    if let Some(t) = &res.guard_token {
        lines.push(format!("guard_token: {t}"));
    }
    lines
}

fn delete_result_lines(res: &SkillsDeleteResult) -> Vec<String> {
    res.entries
        .iter()
        .map(|e| match e.status {
            SkillDeleteStatus::Deleted => format!(
                "{}  {}  deleted ({})",
                e.skill_id,
                e.name,
                e.trash_id.as_deref().unwrap_or("")
            ),
            SkillDeleteStatus::Skipped => format!(
                "{}  {}  skipped ({})",
                e.skill_id,
                e.name,
                reason_str(e.block_reason)
            ),
            SkillDeleteStatus::Failed => format!(
                "{}  {}  failed ({})",
                e.skill_id,
                e.name,
                e.error.as_deref().unwrap_or("error")
            ),
            SkillDeleteStatus::Unknown => format!("{}  {}  unknown", e.skill_id, e.name),
        })
        .collect()
}

fn trash_list_lines(res: &SkillsTrashListResult) -> Vec<String> {
    if res.entries.is_empty() {
        return vec!["trash is empty".to_owned()];
    }
    res.entries
        .iter()
        .map(|e| format!("{}  {}  {}", e.trash_id, e.name, e.original_path))
        .collect()
}

fn purge_lines(res: &SkillsTrashPurgeResult) -> Vec<String> {
    if res.purged_ids.is_empty() && res.failed.is_empty() {
        return vec!["nothing purged".to_owned()];
    }
    let mut lines: Vec<String> = res
        .purged_ids
        .iter()
        .map(|id| format!("purged {id}"))
        .collect();
    lines.extend(
        res.failed
            .iter()
            .map(|f| format!("failed {} ({})", f.trash_id, f.error)),
    );
    lines
}

fn reason_str(reason: Option<SkillDeleteBlockReason>) -> &'static str {
    match reason {
        Some(SkillDeleteBlockReason::NotFound) => "not_found",
        Some(SkillDeleteBlockReason::Bundled) => "bundled",
        Some(SkillDeleteBlockReason::Plugin) => "plugin",
        Some(SkillDeleteBlockReason::Symlink) => "symlink",
        Some(SkillDeleteBlockReason::OutsideRoots) => "outside_roots",
        Some(SkillDeleteBlockReason::Unreadable) => "unreadable",
        Some(SkillDeleteBlockReason::Unknown) | None => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use clap::ValueEnum;

    use super::*;

    #[test]
    fn agent_antigravity_names_the_antigravity_placement_id() {
        let arg = AgentArg::from_str("antigravity", false).expect("an --agent value");
        let wire = wire_agents(&[arg]);
        assert_eq!(
            serde_json::to_value(wire[0]).expect("encodes"),
            "antigravity"
        );
        assert_eq!(agent_name(wire[0]), "antigravity");
        assert!(AgentArg::from_str("gentle-shell", false).is_err());
    }
}
