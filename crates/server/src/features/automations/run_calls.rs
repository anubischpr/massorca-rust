//! `automation.run_now` and `automation.runs` (decision 0125, AUTO-04). A manual run starts at once and does not move
//! the schedule; one that cannot start, its destination refused (decision 0127), is still written to the history, so the
//! person sees why.

use massorca_core_store::{now_ms, run_state};
use massorca_protocol::methods::automations::{
    self, AutomationRun, AutomationRunList, AutomationRunNowParams, AutomationRunsParams,
    DEFAULT_RUNS_LIMIT, MAX_RUNS_LIMIT,
};
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_WORKSPACE_CREATED};
use massorca_protocol::{ErrorBody, codes};

use super::destination::refusal;
use super::launch::dispatch;
use super::launch_options::session_refusal;
use super::ownership::{fence_run, lost_fence};
use super::run_scope;
use super::runs::{TRIGGER_MANUAL, placed_run, prune, publish, run_view};
use super::selectors::automation;
use crate::context::RequestCtx;
use crate::features::teams::{blocking, store_error};
use crate::features::workspace_domain::for_mutation;

pub(super) async fn run_now(
    ctx: RequestCtx,
    params: AutomationRunNowParams,
) -> Result<AutomationRun, ErrorBody> {
    let workspaces = for_mutation(&ctx).await?;
    let principal = ctx.principal.clone();
    let (run, made) = blocking(&ctx, move |store, agents| {
        let row = automation(store, &params.automation)?;
        run_scope(&principal, automations::RUN_NOW, row.project_id.as_deref())?;
        // An orphan or a stale owner is refused before anything is recorded (AUTO-08).
        let revision = fence_run(store, &row.id, params.expected_owner.as_ref())?;
        let seen = super::ownership::ownership(store, &row.id)?.map(|ownership| ownership.owner);
        let now = now_ms();
        let refused = refusal(&workspaces, &row).or_else(|| session_refusal(store, agents, &row));
        let mut run = placed_run(&row, TRIGGER_MANUAL, now, refused, now);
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
        let made = if starts {
            dispatch(store, agents, &workspaces, &row, &run)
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
    blocking(&ctx, move |store, _agents| {
        let row = automation(store, &params.automation)?;
        let mut rows = store
            .list_automation_runs(&row.id, limit + 1, params.before)
            .map_err(store_error)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        Ok(AutomationRunList {
            next_before: more.then(|| rows.last().map(|run| run.number)).flatten(),
            runs: rows.iter().map(run_view).collect(),
        })
    })
    .await
}

fn lost_fence_unknown() -> ErrorBody {
    ErrorBody::new(
        codes::AUTOMATION_FENCING_REQUIRED,
        "the automation's owner changed while the run was recorded; read it again",
    )
}
