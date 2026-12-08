//! The lines `massorca automations` prints (decision 0123): one line per change, a table for the list and the details of
//! one automation. The next run is shown in UTC, as the other commands show their dates.

use massorca_protocol::methods::automations::{
    Automation, AutomationCadence, AutomationDestination, AutomationDestinationKind,
    AutomationList, AutomationOwnerHost, AutomationOwnerState, AutomationOwnership, AutomationRun,
    AutomationRunList, AutomationRunState, AutomationRunUsage, AutomationUsageStatus,
    AutomationWeekday,
};

use crate::time_text::utc_minute;

/// One line for a changed automation: its verb, name, id and project.
pub fn automation_line(automation: &Automation, verb: &str) -> String {
    format!(
        "{verb} automation {} ({}) in {}",
        automation.name,
        automation.id,
        project_text(automation)
    )
}

/// One row per automation: name, schedule, state, id, destination and launch, tab separated.
pub fn automation_table(automations: &[Automation]) -> Vec<String> {
    automations
        .iter()
        .map(|automation| {
            format!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                automation.name,
                schedule_text(automation),
                state_text(automation),
                automation.id,
                destination_text(&automation.destination),
                launch_text(automation)
            )
        })
        .collect()
}

/// The fields of one automation, one per line, then its owner when the host reports one (AUTO-08).
pub fn automation_details(automation: &Automation) -> Vec<String> {
    let mut lines = vec![
        format!("name: {}", automation.name),
        format!("id: {}", automation.id),
        format!("project: {}", project_text(automation)),
        format!("destination: {}", destination_text(&automation.destination)),
        format!("launch: {}", launch_text(automation)),
        format!("agent: {}", automation.agent),
        format!("schedule: {}", schedule_text(automation)),
        format!("state: {}", state_text(automation)),
        format!("grace: {} minutes", automation.grace_minutes),
        format!("prompt: {}", automation.prompt),
    ];
    if let Some(ownership) = &automation.owner {
        lines.extend(owner_lines(ownership));
    }
    lines
}

/// The owner, its state when it is not owned, and the token `run` and `edit` take back.
fn owner_lines(ownership: &AutomationOwnership) -> Vec<String> {
    let host = match &ownership.owner.host {
        AutomationOwnerHost::ThisHost => "this host".to_owned(),
        AutomationOwnerHost::Ssh { target, .. } => format!("SSH target {target}"),
        AutomationOwnerHost::Unknown => "a host this version does not know".to_owned(),
    };
    let mut lines = vec![format!(
        "owner: {host}, revision {}",
        ownership.owner.revision
    )];
    let state = match ownership.state {
        AutomationOwnerState::Owned => None,
        AutomationOwnerState::Orphan => Some("orphan"),
        AutomationOwnerState::Ambiguous => Some("ambiguous"),
        AutomationOwnerState::Unknown => Some("unknown"),
    };
    if let Some(state) = state {
        lines.push(match &ownership.reason {
            Some(reason) => format!("owner state: {state} ({reason})"),
            None => format!("owner state: {state}"),
        });
    }
    lines.push(format!("owner token: {}", ownership.owner.token()));
    lines
}

/// The orphan count and one line per orphan with its reason; nothing when there is none.
pub fn orphan_lines(list: &AutomationList) -> Vec<String> {
    if list.orphan_count == 0 {
        return Vec::new();
    }
    let mut lines = vec![format!("orphans: {}", list.orphan_count)];
    for automation in &list.automations {
        let Some(ownership) = &automation.owner else {
            continue;
        };
        if ownership.state == AutomationOwnerState::Owned {
            continue;
        }
        let reason = ownership
            .reason
            .as_deref()
            .unwrap_or("its owner is unclear");
        lines.push(format!(
            "orphan {} ({}): {reason}",
            automation.name, automation.id
        ));
    }
    lines
}

/// Where the runs work: the project's own place, a new worktree per run, or the existing workspace, by name when it
/// still exists.
pub fn destination_text(destination: &AutomationDestination) -> String {
    match destination.kind {
        AutomationDestinationKind::ProjectDefault => "the project's own place".to_owned(),
        AutomationDestinationKind::ProjectWorktreePerRun => match &destination.base_branch {
            Some(branch) => format!("a new worktree per run from {branch}"),
            None => "a new worktree per run".to_owned(),
        },
        AutomationDestinationKind::ExistingWorkspace => {
            match (&destination.workspace_name, &destination.workspace) {
                (Some(name), Some(id)) => format!("workspace {name} ({id})"),
                (None, Some(id)) => format!("workspace {id} (no longer exists)"),
                _ => "workspace (not set)".to_owned(),
            }
        }
        AutomationDestinationKind::Unknown => "a destination this version does not know".to_owned(),
    }
}

/// How each run launches: the previous session reused, or a fresh one, and the extra arguments added to it.
pub fn launch_text(automation: &Automation) -> String {
    let session = if automation.reuse_session {
        "reuse the previous session"
    } else {
        "fresh session"
    };
    if automation.extra_args.is_empty() {
        session.to_owned()
    } else {
        format!(
            "{session}, extra arguments {}",
            automation.extra_args.join(" ")
        )
    }
}

fn project_text(automation: &Automation) -> String {
    match &automation.project_name {
        Some(name) => name.clone(),
        None => "no project (the project was removed)".to_owned(),
    }
}

fn schedule_text(automation: &Automation) -> String {
    let time = automation.time.as_str();
    let when = match automation.cadence {
        AutomationCadence::Hourly => {
            format!("hourly at :{}", time.get(3..).unwrap_or_default())
        }
        AutomationCadence::Daily => format!("daily at {time}"),
        AutomationCadence::Weekdays => format!("weekdays at {time}"),
        AutomationCadence::Weekly => {
            format!("weekly {} at {time}", weekday_word(automation.weekday))
        }
        AutomationCadence::Cron => {
            format!("cron {}", automation.cron.as_deref().unwrap_or_default())
        }
        AutomationCadence::Unknown => "unknown cadence".to_owned(),
    };
    let zone = match (&automation.zone, &automation.zone_used) {
        (Some(zone), _) => zone.clone(),
        (None, Some(used)) => format!("host zone ({used})"),
        (None, None) => "host zone".to_owned(),
    };
    format!("{when} {zone}")
}

fn state_text(automation: &Automation) -> String {
    if !automation.enabled {
        return "disabled".to_owned();
    }
    match automation.next_run_at_ms {
        Some(next) => format!("next run {}", utc_minute(next)),
        None => "no next run".to_owned(),
    }
}

fn weekday_word(day: Option<AutomationWeekday>) -> &'static str {
    match day {
        Some(AutomationWeekday::Monday) => "monday",
        Some(AutomationWeekday::Tuesday) => "tuesday",
        Some(AutomationWeekday::Wednesday) => "wednesday",
        Some(AutomationWeekday::Thursday) => "thursday",
        Some(AutomationWeekday::Friday) => "friday",
        Some(AutomationWeekday::Saturday) => "saturday",
        Some(AutomationWeekday::Sunday) => "sunday",
        Some(AutomationWeekday::Unknown) | None => "day ?",
    }
}

/// One line for a run: its number, state, when it stands for, token usage when known, and why it did not run when it did not.
pub fn run_line(run: &AutomationRun) -> String {
    let mut line = format!(
        "run {} {} for {}",
        run.number,
        run_state_text(run.state),
        utc_minute(run.scheduled_for_ms)
    );
    if run.occurrences > 1 {
        line.push_str(&format!(" ({} occurrences)", run.occurrences));
    }
    if let Some(usage) = usage_text(&run.usage) {
        line.push_str(&format!(" ({usage})"));
    }
    if let Some(reason) = &run.reason {
        line.push_str(&format!(": {reason}"));
    }
    line
}

fn usage_text(usage: &AutomationRunUsage) -> Option<String> {
    if usage.status != AutomationUsageStatus::Known {
        return None;
    }
    match (usage.input_tokens, usage.output_tokens) {
        (Some(input), Some(output)) => Some(format!("{input} in, {output} out tokens")),
        (Some(input), None) => Some(format!("{input} in tokens")),
        (None, Some(output)) => Some(format!("{output} out tokens")),
        (None, None) => None,
    }
}

/// One row per run, newest first, then the cursor of the next page when there is one.
pub fn run_table(list: &AutomationRunList) -> Vec<String> {
    if list.runs.is_empty() {
        return vec!["no runs".to_owned()];
    }
    let mut lines: Vec<String> = list.runs.iter().map(run_line).collect();
    if let Some(before) = list.next_before {
        lines.push(format!("more: --before {before}"));
    }
    lines
}

fn run_state_text(state: AutomationRunState) -> &'static str {
    match state {
        AutomationRunState::Pending => "pending",
        AutomationRunState::Dispatching => "starting",
        AutomationRunState::Dispatched => "running",
        AutomationRunState::Completed => "completed",
        AutomationRunState::SkippedPrecheck => "skipped (precheck)",
        AutomationRunState::SkippedMissed => "missed",
        AutomationRunState::SkippedUnavailable => "not started",
        AutomationRunState::SkippedNeedsInteractiveAuth => "skipped (needs sign-in)",
        AutomationRunState::DispatchFailed => "failed",
        AutomationRunState::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::automations::{
        AutomationRun, AutomationRunState, AutomationRunTrigger, AutomationRunUsage,
        AutomationUsageStatus,
    };

    use super::run_line;

    #[test]
    fn run_line_includes_known_token_counts_and_omits_unavailable_usage() {
        let base = AutomationRun {
            id: "r1".to_owned(),
            automation_id: "a1".to_owned(),
            number: 1,
            trigger: AutomationRunTrigger::Manual,
            state: AutomationRunState::Completed,
            scheduled_for_ms: 0,
            occurrences: 1,
            outcome: None,
            session_id: None,
            workspace_id: None,
            reason: None,
            reason_code: None,
            result: None,
            usage: AutomationRunUsage {
                status: AutomationUsageStatus::Unavailable,
                reason: Some("the agent session reports no token usage".to_owned()),
                input_tokens: None,
                output_tokens: None,
            },
            started_at_ms: None,
            ended_at_ms: None,
            created_at_ms: 0,
            fallback_from_session: None,
        };
        assert_eq!(run_line(&base), "run 1 completed for 1970-01-01 00:00 UTC");

        let known = AutomationRun {
            usage: AutomationRunUsage {
                status: AutomationUsageStatus::Known,
                reason: None,
                input_tokens: Some(120),
                output_tokens: Some(45),
            },
            ..base
        };
        assert_eq!(
            run_line(&known),
            "run 1 completed for 1970-01-01 00:00 UTC (120 in, 45 out tokens)"
        );
    }
}
