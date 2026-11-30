//! `massorca automations ...`: scheduled automations (decision 0123). Creates, edits, shows, lists, removes, enables and
//! disables them; runs one now and lists its runs (decision 0125). Shows each automation's owner and the orphans, and takes
//! the owner seen on run and edit (AUTO-08).

mod destination;
mod options;
mod text;

use clap::Subcommand;
use massorca_client::Client;
use massorca_protocol::capabilities;
use massorca_protocol::codes;
use massorca_protocol::methods::automations::{
    Automation, AutomationCadence, AutomationCreateParams, AutomationDestination,
    AutomationFencedRef, AutomationOwner, AutomationRef, AutomationRunNowParams,
    AutomationRunsParams, AutomationUpdateParams, AutomationWeekday,
};
use massorca_protocol::methods::workspaces::WorkspaceRef;

pub use options::{CadenceArg, CreateArgs, EditArgs, WeekdayArg, owner_token};

use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum AutomationsCommand {
    /// Creates a scheduled automation in a project. It starts enabled, with its next run from its schedule.
    Create(CreateArgs),
    /// Changes an automation. Only the options given change; `--zone ""` returns it to the host's zone.
    Edit(EditArgs),
    /// Shows one automation, by id or exact name.
    Show {
        /// Automation id or exact name.
        automation: String,
    },
    /// Lists the automations, in creation order.
    List,
    /// Removes an automation. It cannot be restored.
    Remove {
        /// Automation id or exact name.
        automation: String,
        /// The owner token `show` printed; refused when the owner changed since (AUTO-08).
        #[arg(long, value_name = "TOKEN", value_parser = owner_token)]
        expect_owner: Option<AutomationOwner>,
    },
    /// Enables an automation and schedules its next run from now.
    Enable {
        /// Automation id or exact name.
        automation: String,
        /// The owner token `show` printed; refused when the owner changed since (AUTO-08).
        #[arg(long, value_name = "TOKEN", value_parser = owner_token)]
        expect_owner: Option<AutomationOwner>,
    },
    /// Disables an automation; it has no next run until it is enabled.
    Disable {
        /// Automation id or exact name.
        automation: String,
        /// The owner token `show` printed; refused when the owner changed since (AUTO-08).
        #[arg(long, value_name = "TOKEN", value_parser = owner_token)]
        expect_owner: Option<AutomationOwner>,
    },
    /// Runs an automation now. The schedule does not move; `--now` is required.
    Run {
        /// Automation id or exact name.
        automation: String,
        /// Confirms the run now.
        #[arg(long)]
        now: bool,
        /// The owner token `show` printed; the run is refused when the owner changed since (AUTO-08).
        #[arg(long, value_name = "TOKEN", value_parser = owner_token)]
        expect_owner: Option<AutomationOwner>,
    },
    /// Lists an automation's runs, newest first.
    Runs {
        /// Automation id or exact name.
        automation: String,
        /// Runs to list, 1 to 100; 20 when unset.
        #[arg(long)]
        limit: Option<u32>,
        /// Lists the runs numbered below this one, the next page.
        #[arg(long)]
        before: Option<i64>,
    },
}

/// Runs one `automations` subcommand.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: AutomationsCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    match command {
        AutomationsCommand::Create(args) => {
            let params = create_params(&client, target, args).await?;
            require_destinations(&client, params.destination.as_ref())?;
            require_launch(&client, params.extra_args.as_deref(), params.reuse_session)?;
            let created = client
                .automation_create(&params)
                .await
                .map_err(|error| too_old(error.into()))?;
            output.success(&created, &[text::automation_line(&created, "created")]);
        }
        AutomationsCommand::Edit(args) => {
            check_time_given(&client, &args).await?;
            let update = update_params(args);
            require_owners(&client, update.expected_owner.as_ref())?;
            require_destinations(&client, update.destination.as_ref())?;
            require_launch(&client, update.extra_args.as_deref(), update.reuse_session)?;
            let edited = client
                .automation_update(&update)
                .await
                .map_err(|error| too_old(error.into()))?;
            output.success(&edited, &[text::automation_line(&edited, "updated")]);
        }
        AutomationsCommand::Show { automation } => {
            let shown = client
                .automation_show(&AutomationRef { automation })
                .await
                .map_err(|error| too_old(error.into()))?;
            output.success(&shown, &text::automation_details(&shown));
        }
        AutomationsCommand::List => {
            let list = client
                .automation_list()
                .await
                .map_err(|error| too_old(error.into()))?;
            let mut lines = if list.automations.is_empty() {
                vec!["no automations".to_owned()]
            } else {
                text::automation_table(&list.automations)
            };
            lines.extend(text::orphan_lines(&list));
            output.success(&list, &lines);
        }
        AutomationsCommand::Remove {
            automation,
            expect_owner,
        } => {
            let removed = switch(&client, Switch::Remove, automation, expect_owner).await?;
            output.success(&removed, &[text::automation_line(&removed, "removed")]);
        }
        AutomationsCommand::Enable {
            automation,
            expect_owner,
        } => {
            let enabled = switch(&client, Switch::Enable, automation, expect_owner).await?;
            output.success(&enabled, &[text::automation_line(&enabled, "enabled")]);
        }
        AutomationsCommand::Disable {
            automation,
            expect_owner,
        } => {
            let disabled = switch(&client, Switch::Disable, automation, expect_owner).await?;
            output.success(&disabled, &[text::automation_line(&disabled, "disabled")]);
        }
        AutomationsCommand::Run {
            automation,
            now,
            expect_owner,
        } => {
            if !now {
                return Err(CliError::new(
                    codes::REQUEST_INVALID_PARAMS,
                    "pass --now to run it now; an automation runs on its own schedule",
                    exit::ERROR,
                ));
            }
            require_owners(&client, expect_owner.as_ref())?;
            let run = match expect_owner {
                Some(owner) => {
                    client
                        .automation_run_now_expecting(&AutomationRunNowParams {
                            automation,
                            expected_owner: Some(owner),
                        })
                        .await
                }
                // Without a token the request stays the plain selector an older host knows.
                None => {
                    client
                        .automation_run_now(&AutomationRef { automation })
                        .await
                }
            }
            .map_err(|error| too_old(error.into()))?;
            output.success(&run, &[text::run_line(&run)]);
        }
        AutomationsCommand::Runs {
            automation,
            limit,
            before,
        } => {
            let list = client
                .automation_runs(&AutomationRunsParams {
                    automation,
                    limit,
                    before,
                })
                .await
                .map_err(|error| too_old(error.into()))?;
            output.success(&list, &text::run_table(&list));
        }
    }
    Ok(())
}

/// The `automation.*` methods are newer than the first Bot Teams methods, and the run methods newer still, so an older
/// host answers them as unknown.
fn too_old(error: CliError) -> CliError {
    if error.code == codes::METHOD_NOT_FOUND {
        return CliError {
            message: "this host is too old for automations; update it".to_owned(),
            ..error
        };
    }
    error
}

/// A destination needs a host that knows `automation-destinations/1`; an older one would drop it.
fn require_destinations(
    client: &Client,
    destination: Option<&AutomationDestination>,
) -> Result<(), CliError> {
    if destination.is_some() && !client.has_capability(capabilities::AUTOMATION_DESTINATIONS) {
        return Err(CliError::new(
            codes::METHOD_NOT_FOUND,
            "this host is too old for automation destinations; update it",
            exit::ERROR,
        ));
    }
    Ok(())
}

/// A daily, hourly, weekdays or weekly schedule needs a time, and a cron automation keeps none. An edit that makes one
/// of those without `--time` is refused here, so the message can name the option to add.
async fn check_time_given(client: &Client, args: &EditArgs) -> Result<(), CliError> {
    let Some(cadence) = args.cadence else {
        return Ok(());
    };
    if args.time.is_some() || matches!(cadence, CadenceArg::Cron) {
        return Ok(());
    }
    let current = client
        .automation_show(&AutomationRef {
            automation: args.automation.clone(),
        })
        .await
        .map_err(|error| too_old(error.into()))?;
    if current.cadence == AutomationCadence::Cron {
        return Err(CliError::new(
            "usage.missing_time",
            format!("{} needs --time HH:MM", schedule_phrase(cadence)),
            exit::USAGE,
        ));
    }
    Ok(())
}

fn schedule_phrase(cadence: CadenceArg) -> &'static str {
    match cadence {
        CadenceArg::Hourly => "an hourly schedule",
        CadenceArg::Daily => "a daily schedule",
        CadenceArg::Weekdays => "a weekdays schedule",
        CadenceArg::Weekly => "a weekly schedule",
        CadenceArg::Cron => "a cron schedule",
    }
}

/// The create params. The destination is the flags given, else the MassOrca workspace the current directory is in, which
/// then also names the project when no `--project` is given (decision 0127).
async fn create_params(
    client: &Client,
    target: &Target,
    args: CreateArgs,
) -> Result<AutomationCreateParams, CliError> {
    let paths = PathRules::for_target(target);
    let (destination, enclosing_project) = match destination::from_flags(
        args.workspace.clone(),
        args.new_worktree,
        args.base_branch.clone(),
    ) {
        Some(given) => (Some(given), None),
        None if destination::default_allowed(
            client.has_capability(capabilities::AUTOMATION_DESTINATIONS),
            paths.is_remote(),
        ) =>
        {
            match destination::enclosing(client, paths).await? {
                Some(workspace) => (
                    Some(destination::existing(&workspace)),
                    Some(workspace.project_id),
                ),
                None => (None, None),
            }
        }
        // An older host would refuse the destination, so the create keeps its own place and needs --project.
        None => (None, None),
    };
    let project = match (
        args.project.clone(),
        enclosing_project,
        args.workspace.as_deref(),
    ) {
        (Some(project), _, _) | (None, Some(project), _) => project,
        (None, None, Some(workspace)) => {
            client
                .workspace_show(&WorkspaceRef {
                    workspace: workspace.to_owned(),
                })
                .await?
                .project_id
        }
        (None, None, None) => {
            return Err(CliError::new(
                "usage.missing_project",
                "pass --project, or run inside a MassOrca worktree to use its project",
                exit::USAGE,
            ));
        }
    };
    Ok(AutomationCreateParams {
        project,
        name: args.name,
        prompt: args.prompt,
        agent: args.agent,
        cadence: args.cadence.into(),
        time: args.time,
        weekday: args.weekday.map(AutomationWeekday::from),
        cron: args.cron,
        zone: args.zone,
        grace_minutes: args.grace,
        creation_key: args.creation_key,
        destination,
        extra_args: extra_args_of(args.extra_arg),
        reuse_session: reuse_of(args.reuse_session, args.fresh_session),
    })
}

fn update_params(args: EditArgs) -> AutomationUpdateParams {
    AutomationUpdateParams {
        automation: args.automation,
        project: args.project,
        name: args.name,
        prompt: args.prompt,
        agent: args.agent,
        cadence: args.cadence.map(AutomationCadence::from),
        time: args.time,
        weekday: args.weekday.map(AutomationWeekday::from),
        cron: args.cron,
        zone: args.zone,
        grace_minutes: args.grace,
        destination: destination::from_flags(args.workspace, args.new_worktree, args.base_branch),
        extra_args: if args.no_extra_args {
            Some(Vec::new())
        } else {
            extra_args_of(args.extra_arg)
        },
        reuse_session: reuse_of(args.reuse_session, args.fresh_session),
        expected_owner: args.expect_owner,
    }
}

/// A change of an automation that takes the owner seen: remove, enable or disable.
#[derive(Clone, Copy)]
enum Switch {
    Remove,
    Enable,
    Disable,
}

/// Sends a remove, enable or disable, with the owner seen when one is given. Without a token the request stays the plain
/// selector an older host knows.
async fn switch(
    client: &Client,
    change: Switch,
    automation: String,
    expect_owner: Option<AutomationOwner>,
) -> Result<Automation, CliError> {
    require_fence(|name| client.has_capability(name), expect_owner.as_ref())?;
    let done = match expect_owner {
        Some(owner) => {
            let params = AutomationFencedRef {
                automation,
                expected_owner: Some(owner),
            };
            match change {
                Switch::Remove => client.automation_remove_expecting(&params).await,
                Switch::Enable => client.automation_enable_expecting(&params).await,
                Switch::Disable => client.automation_disable_expecting(&params).await,
            }
        }
        None => {
            let params = AutomationRef { automation };
            match change {
                Switch::Remove => client.automation_remove(&params).await,
                Switch::Enable => client.automation_enable(&params).await,
                Switch::Disable => client.automation_disable(&params).await,
            }
        }
    };
    done.map_err(|error| too_old(error.into()))
}

/// An expected owner on enable, disable or remove needs a host that offers `automation-owner-fence/1`; one with only
/// `automation-owners/1` would ignore it and change the automation whatever its owner.
fn require_fence(
    offers: impl Fn(&str) -> bool,
    owner: Option<&AutomationOwner>,
) -> Result<(), CliError> {
    if owner.is_some() && !offers(capabilities::AUTOMATION_OWNER_FENCE) {
        return Err(CliError::new(
            codes::METHOD_NOT_FOUND,
            "this host is too old to check the owner on enable, disable or remove; update it",
            exit::ERROR,
        ));
    }
    Ok(())
}

/// An expected owner needs a host that knows `automation-owners/1`; an older one would drop it and run blindly.
fn require_owners(client: &Client, owner: Option<&AutomationOwner>) -> Result<(), CliError> {
    if owner.is_some() && !client.has_capability(capabilities::AUTOMATION_OWNERS) {
        return Err(CliError::new(
            codes::METHOD_NOT_FOUND,
            "this host is too old for automation owners; update it",
            exit::ERROR,
        ));
    }
    Ok(())
}

/// The extra arguments a create or edit gives; none when no option was given.
fn extra_args_of(args: Vec<String>) -> Option<Vec<String>> {
    (!args.is_empty()).then_some(args)
}

/// Session reuse as the flags set it: on, off, or unchanged when neither flag is given.
fn reuse_of(reuse: bool, fresh: bool) -> Option<bool> {
    match (reuse, fresh) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

/// The launch options need a host that knows `automation-launch/1`; an older one would drop them.
fn require_launch(
    client: &Client,
    extra_args: Option<&[String]>,
    reuse: Option<bool>,
) -> Result<(), CliError> {
    let given = extra_args.is_some() || reuse.is_some();
    if given && !client.has_capability(capabilities::AUTOMATION_LAUNCH) {
        return Err(CliError::new(
            codes::METHOD_NOT_FOUND,
            "this host is too old for automation launch options; update it",
            exit::ERROR,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use massorca_protocol::capabilities;
    use massorca_protocol::codes;
    use massorca_protocol::methods::automations::{AutomationOwner, AutomationOwnerHost};

    use super::require_fence;

    fn owner() -> AutomationOwner {
        AutomationOwner {
            authority: "host-id".to_owned(),
            host: AutomationOwnerHost::ThisHost,
            revision: 1,
        }
    }

    #[test]
    fn an_expected_owner_is_refused_against_a_host_with_only_automation_owners() {
        let owners_only = |name: &str| name == capabilities::AUTOMATION_OWNERS;
        let refused = require_fence(owners_only, Some(&owner())).unwrap_err();
        assert_eq!(refused.code, codes::METHOD_NOT_FOUND);
        assert!(refused.message.contains("too old"), "{}", refused.message);
        assert!(
            require_fence(owners_only, None).is_ok(),
            "without a token the plain selector still goes"
        );
        let fenced = |name: &str| name == capabilities::AUTOMATION_OWNER_FENCE;
        assert!(require_fence(fenced, Some(&owner())).is_ok());
    }
}
