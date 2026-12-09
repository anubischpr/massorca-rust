//! `massorca prototype list|show|annotate`: lists, inspects and annotates captured prototype sets
//! (PROTO-02, WS-41, decision 0255).

use std::collections::BTreeMap;

use clap::{Args, Subcommand};
use massorca_protocol::methods::prototypes::{
    PrototypeAnnotateParams, PrototypeAnnotateResult, PrototypeAnnotationAction, PrototypeFileKind,
    PrototypeGetParams, PrototypeList, PrototypeListParams, PrototypePin, PrototypeSet,
};

use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;
use crate::workspace_text;

#[derive(Debug, Subcommand)]
pub enum PrototypeCommand {
    /// Lists captured prototype sets across workspaces, or filtered by workspace, project or agent.
    List(PrototypeListArgs),
    /// Shows one prototype set, its directions, captured files and annotation pins.
    Show(PrototypeShowArgs),
    /// Saves, updates or deletes an element annotation pin on a prototype set.
    Annotate(Box<PrototypeAnnotateArgs>),
}

#[derive(Debug, Args)]
pub struct PrototypeListArgs {
    /// Filter to one workspace (id, name or path).
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// Filter to one project (id, name or path).
    #[arg(short = 'p', long = "project")]
    pub project: Option<String>,
    /// Filter by agent kind (for example `claude`, `codex`, `antigravity`).
    #[arg(long)]
    pub agent: Option<String>,
    /// Include sets marked archived in their manifest.
    #[arg(long = "include-archived")]
    pub include_archived: bool,
}

#[derive(Debug, Args)]
pub struct PrototypeShowArgs {
    /// Prototype request id (for example `20261028-201500-k3f9q2`).
    pub id: String,
    /// Optional workspace id, name or path to disambiguate.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// Include direction HTML contents (in `--json` output).
    #[arg(long = "include-html")]
    pub include_html: bool,
}

#[derive(Debug, Args)]
pub struct PrototypeAnnotateArgs {
    /// Prototype request id (for example `20261028-201500-k3f9q2`).
    pub id: String,
    /// Optional workspace id, name or path to disambiguate.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// Pin id to update or delete.
    #[arg(long = "pin")]
    pub pin_id: Option<String>,
    /// Direction letter (`A`..`Z`). Required when creating a pin.
    #[arg(short = 'd', long = "direction")]
    pub direction: Option<String>,
    /// Direction version number (for example `1` or `2`).
    #[arg(long)]
    pub version: Option<u32>,
    /// Element CSS selector or locator. Required when creating a pin.
    #[arg(short = 's', long = "selector")]
    pub selector: Option<String>,
    /// Element kind (`button`, `badge`, `text`, `box`, `component`).
    #[arg(long = "kind")]
    pub element_kind: Option<String>,
    /// Display label for the pinned element.
    #[arg(long)]
    pub label: Option<String>,
    /// Annotation note text. Pass `""` to clear an existing note.
    #[arg(short = 'n', long = "note")]
    pub note: Option<String>,
    /// Style/token edits as `KEY=VALUE` (repeatable). Pass `KEY=` to remove an edit key.
    #[arg(long = "edit", value_name = "KEY=VALUE")]
    pub edits: Vec<String>,
    /// Replace all existing edits on the pin instead of merging.
    #[arg(long = "replace-edits")]
    pub replace_edits: bool,
    /// Viewport tag (`desktop` or `phone`).
    #[arg(long)]
    pub viewport: Option<String>,
    /// Normalized X coordinate.
    #[arg(long, allow_hyphen_values = true)]
    pub x: Option<f64>,
    /// Normalized Y coordinate.
    #[arg(long, allow_hyphen_values = true)]
    pub y: Option<f64>,
    /// Set-relative screenshot attachment path.
    #[arg(long)]
    pub attachment: Option<String>,
    /// Delete the matching pin instead of saving/updating.
    #[arg(long)]
    pub delete: bool,
}

/// Runs one `prototype` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: PrototypeCommand,
    output: Output,
) -> Result<(), CliError> {
    let rules = PathRules::for_target(target);
    let client = connect(target, autostart).await?;
    match command {
        PrototypeCommand::List(args) => {
            let workspace = args
                .workspace
                .as_deref()
                .map(|ws| rules.selector(ws))
                .transpose()?;
            let project = args
                .project
                .as_deref()
                .map(|proj| rules.selector(proj))
                .transpose()?;
            let listed = client
                .prototype_list(&PrototypeListParams {
                    workspace,
                    project,
                    agent: args.agent,
                    include_archived: args.include_archived,
                })
                .await?;
            output.success(&listed, &list_lines(&listed));
        }
        PrototypeCommand::Show(args) => {
            let workspace = args
                .workspace
                .as_deref()
                .map(|ws| rules.selector(ws))
                .transpose()?;
            let set = client
                .prototype_get(&PrototypeGetParams {
                    id: args.id,
                    workspace,
                    include_html: args.include_html,
                })
                .await?;
            output.success(&set, &show_lines(&set));
        }
        PrototypeCommand::Annotate(args) => {
            let workspace = args
                .workspace
                .as_deref()
                .map(|ws| rules.selector(ws))
                .transpose()?;
            let edits = parse_edits(&args.edits)?;
            let action = if args.delete {
                PrototypeAnnotationAction::Delete
            } else {
                PrototypeAnnotationAction::Upsert
            };
            let result = client
                .prototype_annotate(&PrototypeAnnotateParams {
                    id: args.id,
                    workspace,
                    action,
                    pin_id: args.pin_id,
                    direction: args.direction,
                    version: args.version,
                    selector: args.selector,
                    element_kind: args.element_kind,
                    label: args.label,
                    note: args.note,
                    edits,
                    replace_edits: args.replace_edits,
                    viewport: args.viewport,
                    x: args.x,
                    y: args.y,
                    attachment: args.attachment,
                })
                .await?;
            output.success(&result, &annotate_lines(&result));
        }
    }
    Ok(())
}

fn parse_edits(raw: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut map = BTreeMap::new();
    for entry in raw {
        let Some((k, v)) = entry.split_once('=') else {
            return Err(CliError::new(
                "usage.invalid_arguments",
                format!("--edit `{entry}` must use KEY=VALUE syntax"),
                exit::USAGE,
            ));
        };
        let key = k.trim();
        if key.is_empty() {
            return Err(CliError::new(
                "usage.invalid_arguments",
                format!("--edit `{entry}` must have a non-empty key"),
                exit::USAGE,
            ));
        }
        map.insert(key.to_owned(), v.to_owned());
    }
    Ok(map)
}

fn list_lines(list: &PrototypeList) -> Vec<String> {
    if list.sets.is_empty() {
        return vec!["(no prototypes)".to_owned()];
    }
    let rows = list
        .sets
        .iter()
        .map(|set| {
            let project = set
                .project_name
                .as_deref()
                .or(set.project_id.as_deref())
                .unwrap_or("-");
            let workspace = set.workspace_name.as_deref().unwrap_or(&set.workspace_id);
            let agent = set.agent.as_deref().unwrap_or("-");
            vec![
                set.id.clone(),
                project.to_owned(),
                workspace.to_owned(),
                agent.to_owned(),
                set.direction_count.to_string(),
                set.pin_count.to_string(),
                if set.archived { "archived" } else { "active" }.to_owned(),
                set.title.clone(),
            ]
        })
        .collect();
    let mut lines = workspace_text::table(
        &[
            "ID",
            "PROJECT",
            "WORKSPACE",
            "AGENT",
            "DIRECTIONS",
            "PINS",
            "STATE",
            "TITLE",
        ],
        rows,
    );
    if list.truncated {
        lines.push("(list truncated at scan cap)".to_owned());
    }
    lines
}

fn show_lines(full: &PrototypeSet) -> Vec<String> {
    let set = &full.set;
    let mut lines = vec![format!("prototype {}: {}", set.id, set.title)];
    lines.push(format!(
        "workspace: {} ({})",
        set.workspace_name.as_deref().unwrap_or(&set.workspace_id),
        set.workspace_id
    ));
    if let Some(proj) = set.project_name.as_deref().or(set.project_id.as_deref()) {
        lines.push(format!("project: {proj}"));
    }
    if let Some(agent) = &set.agent {
        lines.push(format!("agent: {agent}"));
    }
    if let Some(session_id) = &set.session_id {
        lines.push(format!("session: {session_id}"));
    }
    lines.push(format!("folder: {}", set.folder));
    if let Some(main) = &set.main_direction {
        lines.push(format!("main direction: {main}"));
    }
    if set.archived {
        lines.push("archived: yes".to_owned());
    }
    if let Some(mode) = &set.design_system_mode {
        let ver = set
            .design_system_version
            .map(|v| format!(" (v{v})"))
            .unwrap_or_default();
        lines.push(format!("design system: {mode}{ver}"));
    }

    if !set.directions.is_empty() {
        lines.push("directions:".to_owned());
        for dir in &set.directions {
            let name = dir.name.as_deref().unwrap_or("-");
            let mut flags = Vec::new();
            if dir.is_main {
                flags.push("main");
            }
            if dir.starred {
                flags.push("starred");
            }
            let flag_text = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            let tradeoff = dir
                .tradeoff
                .as_deref()
                .map(|t| format!(" — {t}"))
                .unwrap_or_default();
            lines.push(format!(
                "  {} ({} v{}): {}{}{}",
                dir.letter, dir.file, dir.latest_version, name, flag_text, tradeoff
            ));
        }
    }

    if !full.captured_files.is_empty() {
        lines.push("captured files:".to_owned());
        for file in &full.captured_files {
            lines.push(format!(
                "  {} ({}, {} bytes)",
                file.path,
                file_kind_word(file.kind),
                file.size_bytes
            ));
        }
    }

    if !full.pins.is_empty() {
        lines.push("pins:".to_owned());
        for pin in &full.pins {
            lines.push(format!("  {}", format_pin_line(pin)));
        }
    }
    lines
}

fn annotate_lines(result: &PrototypeAnnotateResult) -> Vec<String> {
    let verb = match result.action {
        PrototypeAnnotationAction::Upsert => "saved pin",
        PrototypeAnnotationAction::Delete => "deleted pin",
        PrototypeAnnotationAction::Unknown => "updated pin",
    };
    let mut lines = Vec::new();
    if let Some(pin) = &result.pin {
        lines.push(format!("{verb} on {}: {}", result.id, format_pin_line(pin)));
    } else {
        lines.push(format!("{verb} on {}", result.id));
    }
    lines.push(format!("total pins: {}", result.pins.len()));
    lines
}

fn format_pin_line(pin: &PrototypePin) -> String {
    let mut parts = vec![format!("{} [{}] {}", pin.id, pin.direction, pin.selector)];
    if let Some(note) = &pin.note {
        parts.push(format!("note={note:?}"));
    }
    if !pin.edits.is_empty() {
        let edits: Vec<String> = pin.edits.iter().map(|(k, v)| format!("{k}={v}")).collect();
        parts.push(format!("edits=[{}]", edits.join(", ")));
    }
    parts.join(" ")
}

fn file_kind_word(kind: PrototypeFileKind) -> &'static str {
    match kind {
        PrototypeFileKind::Html => "html",
        PrototypeFileKind::Manifest => "manifest",
        PrototypeFileKind::Directions => "directions",
        PrototypeFileKind::Annotations => "annotations",
        PrototypeFileKind::MergePlan => "merge-plan",
        PrototypeFileKind::Attachment => "attachment",
        PrototypeFileKind::Other => "other",
        PrototypeFileKind::Unknown => "unknown",
    }
}
