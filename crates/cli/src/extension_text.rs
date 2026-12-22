//! Human-readable lines for extension items, install reviews and removals.

use massorca_protocol::methods::extensions::{
    CliPlan, CliPlanState, CliRecord, CliRemoval, CliRemovalAction, ExtensionInstalled,
    ExtensionItem, ExtensionLog, ExtensionRemoved, ExtensionReview, ExtensionRunAction,
    ExtensionRunOutcome, ExtensionSettings, ExtensionState, ItemProblem, KindView, McpServerView,
    Permission, ProgramUpdateCheckState, ProgramUpdatesCheckResult, Risk, RiskLevel, SourceKind,
};

use massorca_protocol::methods::extension_points::ExtensionPointsList;

use crate::workspace_text;

/// Items as a table; `none` is the line for an empty list.
pub fn item_rows(items: &[ExtensionItem], none: &str) -> Vec<String> {
    if items.is_empty() {
        return vec![none.to_owned()];
    }
    let rows = items
        .iter()
        .map(|item| {
            vec![
                item.id.clone(),
                item.version.clone(),
                state_text(item.state).to_owned(),
                risk_text(item.risk.level).to_owned(),
                item.name.clone(),
            ]
        })
        .collect();
    let mut lines = workspace_text::table(&["ID", "VERSION", "STATE", "RISK", "NAME"], rows);
    lines.extend(items.iter().filter_map(|item| {
        item.problem
            .as_ref()
            .map(|problem| format!("{}: {}", item.id, problem_text(problem)))
    }));
    lines
}

/// Formats `extensions.program_updates.check` results as a table plus any per-CLI error lines.
pub fn program_updates_lines(result: &ProgramUpdatesCheckResult) -> Vec<String> {
    if result.items.is_empty() {
        return vec!["no installed packages with CLIs to check".to_owned()];
    }
    let rows = result
        .items
        .iter()
        .map(|item| {
            vec![
                item.id.clone(),
                item.program.clone(),
                item.installed_version
                    .clone()
                    .unwrap_or_else(|| "-".to_owned()),
                item.latest_version
                    .clone()
                    .unwrap_or_else(|| "-".to_owned()),
                program_update_state_text(item.status).to_owned(),
                item.source.clone().unwrap_or_else(|| "-".to_owned()),
            ]
        })
        .collect();
    let mut lines = workspace_text::table(
        &[
            "PACKAGE",
            "PROGRAM",
            "INSTALLED",
            "LATEST",
            "STATUS",
            "SOURCE",
        ],
        rows,
    );
    lines.extend(result.items.iter().filter_map(|item| {
        item.error
            .as_ref()
            .map(|error| format!("{}/{}: {error}", item.id, item.program))
    }));
    lines
}

fn program_update_state_text(state: ProgramUpdateCheckState) -> &'static str {
    match state {
        ProgramUpdateCheckState::UpdateAvailable => "update available",
        ProgramUpdateCheckState::UpToDate => "up to date",
        ProgramUpdateCheckState::NotInstalled => "not installed",
        ProgramUpdateCheckState::Unsupported => "unsupported",
        ProgramUpdateCheckState::Failed => "failed",
        ProgramUpdateCheckState::Unknown => "unknown",
    }
}

/// What detection sees for each agent CLI and host program: the path found, or that none was found, and the PATH it
/// searched.
pub fn doctor_lines(item: &ExtensionItem) -> Vec<String> {
    let mut lines = vec![format!("{} ({})", item.name, item.id)];
    let agents = item.agents.iter().map(|agent| ("agent", agent));
    let programs = item.programs.iter().map(|program| ("program", program));
    for (label, agent) in agents.chain(programs) {
        let Some(cli) = &agent.cli else {
            lines.push(format!("{label} {}: no CLI declared", agent.id));
            continue;
        };
        let found = match (agent.detected, &agent.program_path) {
            (true, Some(path)) => format!("found at {path}"),
            (true, None) => "found (the path is shown to a host administrator only)".to_owned(),
            (false, _) => "not found".to_owned(),
        };
        let source = agent.path_source.as_deref().unwrap_or("unknown");
        lines.push(format!(
            "{label} {}: {} {found}; PATH source: {source}",
            agent.id, cli.binary
        ));
    }
    lines
}

/// One item in detail.
pub fn item_lines(item: &ExtensionItem) -> Vec<String> {
    let mut lines = vec![
        format!("{} ({}) {}", item.name, item.id, item.version),
        format!("state: {}", state_text(item.state)),
    ];
    lines.extend(item.problem.as_ref().map(problem_text));
    lines.extend([
        format!("publisher: {}", item.publisher),
        item.description.clone(),
    ]);
    if let Some(developer) = &item.listing.developer {
        lines.push(format!("developer: {}", developer.name));
    }
    lines.push(format!("category: {}", item.listing.category));
    lines.extend(risk_lines(&item.risk));
    for permission in &item.permissions {
        lines.push(permission_line(permission));
    }
    let agents = item.agents.iter().map(|agent| ("agent", agent));
    let programs = item.programs.iter().map(|program| ("program", program));
    for (label, agent) in agents.chain(programs) {
        let found = match &agent.program_path {
            Some(path) if agent.detected => format!("detected at {path}"),
            _ => "not detected".to_owned(),
        };
        let by_package = if agent.cli_installed_by_package {
            ", installed by this package"
        } else {
            ""
        };
        lines.push(format!("{label} {}: {found}{by_package}", agent.id));
        if let Some(cli) = &agent.cli {
            let checked = cli
                .source_checked
                .as_deref()
                .map_or_else(String::new, |date| format!(" (checked {date})"));
            lines.push(format!("  vendor install docs: {}{checked}", cli.source));
            if !cli.install.is_empty() {
                lines.push(
                    "  installs the vendor's current release; the version is not pinned".to_owned(),
                );
            }
        }
    }
    if let Some(installed) = &item.installed {
        lines.push(format!(
            "installed from {}:{} (sha256 {})",
            source_kind(installed.source.kind),
            installed.source.reference,
            installed.sha256
        ));
        lines.extend(installed.cli.iter().map(record_line));
    }
    let uninstall = &item.uninstall;
    if uninstall.package_files {
        lines.push("removing deletes the package files".to_owned());
    }
    if uninstall.storage {
        lines.push("removing deletes the package's data".to_owned());
    }
    for binary in &uninstall.cli_binaries {
        lines.push(format!(
            "removing can uninstall the {binary} CLI it installed"
        ));
    }
    for agent in &uninstall.offered_agent_homes {
        lines.push(format!("removing can delete the {agent} credential home"));
    }
    lines
}

/// The install review: what the package is, its risk and permissions, and what runs on this host.
pub fn review_lines(review: &ExtensionReview) -> Vec<String> {
    let mut lines = vec![
        format!(
            "{} ({}) {} by {}",
            review.name, review.id, review.version, review.publisher
        ),
        review.description.clone(),
        format!(
            "source: {}:{}  sha256: {}",
            source_kind(review.source.kind),
            review.source.reference,
            review.sha256
        ),
    ];
    lines.extend(risk_lines(&review.risk));
    if review.permissions.is_empty() {
        lines.push("permissions: none".to_owned());
    } else {
        lines.push("permissions:".to_owned());
        lines.extend(
            review
                .permissions
                .iter()
                .map(|permission| format!("  {}", permission_line(permission))),
        );
    }
    lines.extend(review.kinds.iter().map(kind_line));
    lines.extend(review.mcp_servers.iter().map(mcp_line));
    for plan in &review.cli {
        lines.push(plan_line(plan));
        lines.extend(command_lines(plan));
    }
    lines.push(format!("consent: {}", review.consent));
    lines
}

/// What an install did.
/// A package's runs, oldest first, each followed by the output lines it kept; `none` when it has never run.
/// Each owner with the keys it holds on each point, then the enabled extensions that registered nothing.
pub fn points_lines(points: &ExtensionPointsList) -> Vec<String> {
    let mut lines = Vec::new();
    for owner in &points.owners {
        lines.push(owner.owner.clone());
        for (point, keys) in [
            ("tools", &owner.tools),
            ("skills", &owner.skills),
            ("views", &owner.views),
            ("themes", &owner.themes),
            ("status rules", &owner.status_rules),
            ("mcp servers", &owner.mcp_servers),
            ("agent hooks", &owner.agent_hooks),
            ("instructions", &owner.instructions),
            ("output styles", &owner.output_styles),
            ("subagents", &owner.subagents),
        ] {
            if !keys.is_empty() {
                lines.push(format!("  {point}: {}", keys.join(", ")));
            }
        }
    }
    lines.extend(points.problems.iter().map(|problem| {
        format!(
            "{}: nothing registered ({}): {}",
            problem.id, problem.code, problem.message
        )
    }));
    if lines.is_empty() {
        lines.push("no extension registered on the points".to_owned());
    }
    lines
}

/// Formats an installed extension's declared settings and current values.
pub fn settings_lines(settings: &ExtensionSettings) -> Vec<String> {
    if settings.settings.is_empty() {
        return vec![format!("{} declares no settings", settings.id)];
    }
    settings
        .settings
        .iter()
        .map(|item| {
            let default_note = if item.is_default { ", default" } else { "" };
            let choices = item
                .choices
                .as_ref()
                .map(|list| format!(" [choices: {}]", list.join(", ")))
                .unwrap_or_default();
            format!(
                "{} = {} ({}{}){}",
                item.key,
                render_setting_value(&item.value),
                item.value_type,
                default_note,
                choices
            )
        })
        .collect()
}

/// Renders one JSON setting value for terminal display: strings bare, other JSON values serialized.
pub fn render_setting_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn run_lines(log: &ExtensionLog, none: &str) -> Vec<String> {
    if log.runs.is_empty() {
        return vec![none.to_owned()];
    }
    let mut lines = Vec::new();
    for run in &log.runs {
        let versions = match (&run.from_version, &run.to_version) {
            (Some(from), Some(to)) => format!("{from} -> {to}"),
            (None, Some(to)) => to.clone(),
            (Some(from), None) => format!("{from} -> removed"),
            (None, None) => String::new(),
        };
        let line = format!(
            "{} {} {} {}",
            run.at_ms,
            action_text(run.action),
            versions,
            outcome_text(run.outcome)
        );
        lines.push(line.trim_end().to_owned());
        lines.extend(run.output.iter().map(|line| format!("    {line}")));
    }
    lines
}

fn action_text(action: ExtensionRunAction) -> &'static str {
    match action {
        ExtensionRunAction::Install => "install",
        ExtensionRunAction::Update => "update",
        ExtensionRunAction::Rollback => "rollback",
        ExtensionRunAction::Remove => "remove",
        ExtensionRunAction::Reinstall => "reinstall",
        ExtensionRunAction::Unknown => "unknown",
    }
}

fn outcome_text(outcome: ExtensionRunOutcome) -> &'static str {
    match outcome {
        ExtensionRunOutcome::Ok => "ok",
        ExtensionRunOutcome::Failed => "failed",
        ExtensionRunOutcome::Unknown => "unknown",
    }
}

pub fn installed_lines(installed: &ExtensionInstalled) -> Vec<String> {
    let mut lines = vec![format!("installed {} {}", installed.id, installed.version)];
    lines.extend(installed.cli.iter().map(record_line));
    lines
}

/// What a removal did, including anything it could not undo.
pub fn removed_lines(removed: &ExtensionRemoved) -> Vec<String> {
    let mut lines = vec![format!("removed {} {}", removed.id, removed.version)];
    for failure in &removed.failures {
        lines.push(format!(
            "not undone: {}: {} ({})",
            failure.owner, failure.message, failure.code
        ));
    }
    lines.extend(removed.cli.iter().map(removal_line));
    lines
}

pub fn state_text(state: ExtensionState) -> &'static str {
    match state {
        ExtensionState::Available => "available",
        ExtensionState::Enabled => "enabled",
        ExtensionState::Disabled => "disabled",
        ExtensionState::Unknown => "unknown",
    }
}

/// An installed package whose files cannot be trusted: the message and its stable code.
fn problem_text(problem: &ItemProblem) -> String {
    format!("problem: {} ({})", problem.message, problem.code)
}

fn risk_text(level: RiskLevel) -> &'static str {
    match level {
        RiskLevel::Low => "low",
        RiskLevel::Medium => "medium",
        RiskLevel::High => "high",
        RiskLevel::Unknown => "unknown",
    }
}

fn source_kind(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Catalogue => "catalogue",
        SourceKind::Dir => "dir",
        SourceKind::File => "file",
        SourceKind::Unknown => "unknown",
    }
}

fn risk_lines(risk: &Risk) -> Vec<String> {
    let mut lines = vec![format!("risk: {}", risk_text(risk.level))];
    lines.extend(risk.reasons.iter().map(|reason| {
        format!(
            "  {}: {}: {}",
            risk_text(reason.level),
            reason.subject,
            reason.copy
        )
    }));
    lines
}

fn permission_line(permission: &Permission) -> String {
    let scope = permission
        .scope
        .as_ref()
        .map_or_else(String::new, |scope| format!(" [{}]", scope.join(", ")));
    format!("{}{scope}: {}", permission.kind, permission.reason)
}

fn plan_line(plan: &CliPlan) -> String {
    let binary = plan.binary.as_deref().unwrap_or("-");
    match &plan.state {
        CliPlanState::Detected { path } => format!(
            "cli {} ({binary}): found{}, nothing runs",
            plan.agent,
            path.as_ref()
                .map_or_else(String::new, |path| format!(" at {path}"))
        ),
        CliPlanState::WillRun {
            command,
            runs_package_scripts,
        } => format!(
            "cli {} ({binary}): not found; installing runs this vendor command: {}. Installs the vendor's current release; the version is not pinned.{}",
            plan.agent,
            command_text(command),
            if *runs_package_scripts {
                " npm also runs the install scripts of the package and its dependencies, which this review cannot show."
            } else {
                ""
            }
        ),
        CliPlanState::Manual { commands } => format!(
            "cli {} ({binary}): not found; it needs administrator rights, so run this command yourself (MassOrca never runs it): {}",
            plan.agent,
            commands
                .iter()
                .map(|command| command_text(command))
                .collect::<Vec<_>>()
                .join(" or ")
        ),
        CliPlanState::Unsupported => format!(
            "cli {} ({binary}): not found, and no vendor command for this system; the agent registers without it",
            plan.agent
        ),
        CliPlanState::Unknown => format!("cli {}: a plan this client does not know", plan.agent),
    }
}

fn record_line(record: &CliRecord) -> String {
    match &record.installer {
        Some(run) => format!(
            "cli {}: installed by the package with `{}`, exit {}",
            record.agent,
            command_text(&run.command),
            run.exit_code
                .map_or_else(|| "none".to_owned(), |code| code.to_string())
        ),
        None if record.detected_before_install => {
            format!("cli {}: found on this host, nothing ran", record.agent)
        }
        None => format!("cli {}: missing", record.agent),
    }
}

/// What removing the CLI does beyond this package: it stops working outside MassOrca too. Every uninstall offer and
/// confirmation for a CLI says it.
pub const UNINSTALL_CLI_WARNING: &str =
    "This removes the CLI from this computer, so it stops working outside MassOrca too.";

fn removal_line(removal: &CliRemoval) -> String {
    let cli = format!("cli {} ({})", removal.agent, removal.binary);
    match &removal.action {
        CliRemovalAction::LeftAlone => {
            format!("{cli}: left alone, the package did not install it")
        }
        CliRemovalAction::NoCommand => {
            format!("{cli}: installed by the package, but it declares no uninstall command here")
        }
        CliRemovalAction::Offered { command } => format!(
            "{cli}: installed by the package; run `{}` to uninstall it, or remove with --uninstall-cli --yes. {UNINSTALL_CLI_WARNING}",
            command_text(command)
        ),
        CliRemovalAction::Ran { command, .. } => {
            format!("{cli}: uninstalled with `{}`", command_text(command))
        }
        CliRemovalAction::Failed { command, message } => format!(
            "{cli}: uninstall `{}` failed: {message}",
            command_text(command)
        ),
        CliRemovalAction::Unknown => format!("{cli}: an action this client does not know"),
    }
}

/// An argv for display. A part with anything but plain characters is quoted with Rust escaping, so quotes, spaces,
/// control characters and look-alike Unicode cannot blur where one argument ends. It is never run from this text.
pub fn command_text(command: &[String]) -> String {
    command
        .iter()
        .map(|part| {
            let plain = !part.is_empty()
                && part.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '@' | '+' | ',')
                });
            if plain {
                part.clone()
            } else {
                format!("{part:?}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What an agent kind of the package starts and reads, so the review shows it beyond the package hash (0062).
fn kind_line(kind: &KindView) -> String {
    if !kind.readable {
        return format!(
            "agent kind {}: its declaration is not readable JSON",
            kind.id
        );
    }
    let mut parts = vec![format!(
        "agent kind {}: starts {}",
        kind.id,
        if kind.program.is_empty() {
            "no program".to_owned()
        } else {
            command_text(&kind.program)
        }
    )];
    if !kind.args.is_empty() {
        parts.push(format!("args {}", command_text(&kind.args)));
    }
    if !kind.env.is_empty() {
        parts.push(format!("env {}", kind.env.join(", ")));
    }
    if kind.own_credential_home {
        parts.push("its own credential home".to_owned());
    }
    if let Some(home) = &kind.credential_home_env {
        parts.push(format!("credential home in {home}"));
    }
    if !kind.credential_files.is_empty() {
        parts.push(format!(
            "credential files {}",
            kind.credential_files.join(", ")
        ));
    }
    parts.join("; ")
}

/// An MCP server the package starts for agents, with its command.
fn mcp_line(server: &McpServerView) -> String {
    format!(
        "mcp server {}: starts {}",
        server.id,
        command_text(&server.command)
    )
}

/// The verify and uninstall commands of one CLI, quoted, so the person reads every command the install or removal can
/// run on this system (0062, V2).
fn command_lines(plan: &CliPlan) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(verify) = &plan.verify {
        lines.push(format!("  verify: {}", command_text(verify)));
    }
    if let Some(uninstall) = &plan.uninstall {
        lines.push(format!(
            "  uninstall on this system: {}",
            command_text(uninstall)
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::extension_points::{
        ExtensionPointOwner, ExtensionPointProblem, ExtensionPointsList,
    };
    use massorca_protocol::methods::extensions::{
        ProgramUpdateCheckState, ProgramUpdateStatus, ProgramUpdatesCheckResult,
    };

    use super::{points_lines, program_updates_lines};

    #[test]
    fn program_updates_lines_renders_table_and_errors() {
        let empty = ProgramUpdatesCheckResult {
            checked_at_ms: 1,
            items: Vec::new(),
        };
        assert_eq!(
            program_updates_lines(&empty),
            ["no installed packages with CLIs to check"]
        );

        let result = ProgramUpdatesCheckResult {
            checked_at_ms: 2,
            items: vec![
                ProgramUpdateStatus {
                    id: "massorca.git".to_owned(),
                    program: "git".to_owned(),
                    binary: "git".to_owned(),
                    installed_version: Some("2.49.0.windows.1".to_owned()),
                    latest_version: Some("2.56.1.2".to_owned()),
                    status: ProgramUpdateCheckState::UpdateAvailable,
                    installed_by_package: false,
                    can_update: true,
                    source: Some("github:git-for-windows/git".to_owned()),
                    error: None,
                },
                ProgramUpdateStatus {
                    id: "massorca.claude".to_owned(),
                    program: "claude".to_owned(),
                    binary: "claude".to_owned(),
                    installed_version: None,
                    latest_version: None,
                    status: ProgramUpdateCheckState::Failed,
                    installed_by_package: false,
                    can_update: true,
                    source: Some("npm:@anthropic-ai/claude-code".to_owned()),
                    error: Some("upstream returned HTTP 503".to_owned()),
                },
            ],
        };
        let lines = program_updates_lines(&result);
        assert!(lines[0].contains("PACKAGE"), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("massorca.git") && line.contains("update available")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line == "massorca.claude/claude: upstream returned HTTP 503"),
            "{lines:?}"
        );
    }

    #[test]
    fn points_list_each_owner_s_keys_and_the_packages_that_registered_nothing() {
        let points = ExtensionPointsList {
            owners: vec![ExtensionPointOwner {
                owner: "ext:acme.all".to_owned(),
                skills: vec!["acme.all/review".to_owned()],
                status_rules: vec!["acme.all/waiting".to_owned()],
                mcp_servers: vec!["acme.all/fs".to_owned()],
                agent_hooks: vec!["acme.all/guard".to_owned()],
                instructions: vec!["acme.all/style".to_owned()],
                output_styles: vec!["acme.all/terse".to_owned()],
                subagents: vec!["acme.all/reviewer".to_owned()],
                ..ExtensionPointOwner::default()
            }],
            problems: vec![ExtensionPointProblem {
                id: "acme.bad".to_owned(),
                code: "extension.tampered".to_owned(),
                message: "the files of acme.bad cannot be trusted".to_owned(),
            }],
        };
        assert_eq!(
            points_lines(&points),
            [
                "ext:acme.all",
                "  skills: acme.all/review",
                "  status rules: acme.all/waiting",
                "  mcp servers: acme.all/fs",
                "  agent hooks: acme.all/guard",
                "  instructions: acme.all/style",
                "  output styles: acme.all/terse",
                "  subagents: acme.all/reviewer",
                "acme.bad: nothing registered (extension.tampered): the files of acme.bad cannot be trusted",
            ]
        );
        assert_eq!(
            points_lines(&ExtensionPointsList::default()),
            ["no extension registered on the points"]
        );
    }
}
