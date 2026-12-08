//! `automation.run_now` and `automation.runs` (decision 0125, AUTO-04). A manual run starts at once and does not move
//! the schedule; one that cannot start, its destination refused (decision 0127), is still written to the history, so the
//! person sees why.

use massorca_core_store::{AutomationRow, AutomationRunRow, Store, now_ms, run_state};
use massorca_protocol::methods::automations::{
    self, AutomationOwner, AutomationRun, AutomationRunList, AutomationRunNowParams,
    AutomationRunsParams, DEFAULT_RUNS_LIMIT, MAX_RUNS_LIMIT,
};
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_WORKSPACE_CREATED};
use massorca_protocol::{ErrorBody, codes};

use super::calls::readable_automation;
use super::destination::{Refusal, refusal};
use super::launch::dispatch;
use super::launch_options::session_refusal;
use super::ownership::{fence_run, lost_fence};
use super::run_scope;
use super::runs::{TRIGGER_MANUAL, placed_run, prune, publish, run_view};
use super::selectors::automation;
use crate::context::RequestCtx;
use crate::features::teams::{blocking, store_error};
use crate::features::workspace_domain::for_mutation;
use crate::permission::Principal;

pub(super) async fn run_now(
    ctx: RequestCtx,
    params: AutomationRunNowParams,
) -> Result<AutomationRun, ErrorBody> {
    let workspaces = for_mutation(&ctx).await?;
    let principal = ctx.principal.clone();
    let usual_homes = ctx.state.usual_homes.clone();
    let (run, made) = blocking(&ctx, move |store, agents| {
        let row = automation(store, &params.automation)?;
        // A run starts automations of its own scope only, before anything is recorded (decision 0191).
        run_scope(&principal, automations::RUN_NOW, row.project_id.as_deref())?;
        let (run, revision) = record(store, &row, params.expected_owner.as_ref(), |row| {
            refusal(&workspaces, row).or_else(|| session_refusal(store, agents, row))
        })?;
        let starts = run.state == run_state::DISPATCHING;
        let made = if starts {
            dispatch(
                store,
                agents,
                &workspaces,
                &usual_homes,
                &row,
                &run,
                revision,
            )
        } else {
            None
        };
        prune(store, &row.id);
        let stored = store
            .get_automation_run(&run.id)
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::AUTOMATION_NOT_FOUND,
                    "the automation was removed while it ran",
                )
            })?;
        Ok((run_view(&stored), made))
    })
    .await?;
    if let Some(workspace) = made {
        ctx.state.events.publish(ChangeEvent {
            topic: TOPIC_WORKSPACE_CREATED.to_owned(),
            id: workspace,
        });
    }
    publish(&ctx.state, &run.automation_id);
    Ok(run)
}

pub(super) async fn runs(
    ctx: RequestCtx,
    params: AutomationRunsParams,
) -> Result<AutomationRunList, ErrorBody> {
    let limit = params
        .limit
        .unwrap_or(DEFAULT_RUNS_LIMIT)
        .clamp(1, MAX_RUNS_LIMIT);
    let limit = usize::try_from(limit).unwrap_or(1);
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        automation_runs(store, &principal, &params, limit)
    })
    .await
}

/// `automation.runs` for `principal`: a run reads only its own project's automation (decision 0191, G-d).
pub(super) fn automation_runs(
    store: &Store,
    principal: &Principal,
    params: &AutomationRunsParams,
    limit: usize,
) -> Result<AutomationRunList, ErrorBody> {
    let row = readable_automation(store, principal, automations::RUNS, &params.automation)?;
    let mut rows = store
        .list_automation_runs(&row.id, limit + 1, params.before)
        .map_err(store_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    Ok(AutomationRunList {
        next_before: more.then(|| rows.last().map(|run| run.number)).flatten(),
        runs: rows.iter().map(run_view).collect(),
    })
}

/// Records a manual run of `row` while its owner is the one the caller echoed, and owned (AUTO-08): an orphan or a stale
/// owner is refused before anything is recorded. Returns the run and the owner's revision it was recorded at, which its
/// start checks again.
pub(super) fn record(
    store: &Store,
    row: &AutomationRow,
    expected: Option<&AutomationOwner>,
    refuse: impl FnOnce(&AutomationRow) -> Option<Refusal>,
) -> Result<(AutomationRunRow, i64), ErrorBody> {
    let revision = fence_run(store, &row.id, expected)?;
    let seen = super::ownership::ownership(store, &row.id)?.map(|ownership| ownership.owner);
    let now = now_ms();
    let mut run = placed_run(row, TRIGGER_MANUAL, now, refuse(row), now);
    let starts = run.state == run_state::DISPATCHING;
    if !store
        .insert_automation_run_if_owned(&mut run, starts.then_some(now), Some(revision))
        .map_err(store_error)?
    {
        return Err(match seen {
            Some(seen) => lost_fence(store, &row.id, &seen, true),
            None => lost_fence_unknown(),
        });
    }
    Ok((run, revision))
}

fn lost_fence_unknown() -> ErrorBody {
    ErrorBody::new(
        codes::AUTOMATION_FENCING_REQUIRED,
        "the automation's owner changed while the run was recorded; read it again",
    )
}
