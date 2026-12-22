use std::path::{Path, PathBuf};
use std::sync::Arc;

use massorca_core_git::MergeOutcome;
use massorca_core_store::{
    OrchestrationChange, OrchestrationGateRow, OrchestrationTaskRow, ProjectKind,
    WorkspaceParentOrigin, new_id, now_ms,
};
use massorca_core_terminal::shell::EnvSnapshot;
use massorca_core_terminal::terminal_path;
use massorca_core_workspace::RemovalWaivers;
use massorca_protocol::methods::events::{
    TOPIC_WORKSPACE_CREATED, TOPIC_WORKSPACE_REMOVED, TOPIC_WORKSPACE_REMOVING,
    TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::orchestration::{
    self, GateStatus, GateType, MAX_TITLE_LEN, OrchestrationRole, RunTaskStatus,
};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_protocol::{ErrorBody, codes};
use serde_json::json;

use crate::context::AppState;
use crate::features::teams::{blocking_state, store_error};
use crate::features::workspace_domain::{blocking as ws_blocking, for_mutation_in, publish_in};

use super::{
    apply, dispatch_not_found, milestone_not_found, params_hash, parse_config, publish_run_changed,
    stored_run_row,
};

static MERGE_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MergeResolution {
    NotApplicable,
    Merged { commit: String },
    ConflictWorkerSpawned { task_id: String, paths: Vec<String> },
    ConflictGateOpened { gate_id: String, paths: Vec<String> },
    VerificationFailed { error: String },
}

enum IntegrationPlan {
    NotApplicable,
    Existing(String, String),
    NeedsCreate {
        project_id: String,
        base_ws_id: String,
        branch_name: String,
        branch_exists: bool,
        base_branch: Option<String>,
    },
}

enum MergePlan {
    NotApplicable,
    Ready {
        worker_branch: String,
        worker_ws_id: Option<String>,
        worker_summary: Option<String>,
        base_ws_id: String,
        verification_command: Option<String>,
        integrity_mode: String,
        task_id: Option<String>,
    },
}

enum ConflictOutcome {
    WorkerSpawned(String),
    GateOpened(String),
}

pub(super) async fn ensure_integration_branch(
    state: &Arc<AppState>,
    run_id: &str,
) -> Result<Option<(String, String)>, ErrorBody> {
    let run_id_owned = run_id.to_owned();
    let git = state.git.clone();
    let plan = blocking_state(state, move |store, _agents| {
        let run = stored_run_row(store, &run_id_owned)?;
        let (Some(project_id), Some(base_ws_id)) =
            (run.project_id.clone(), run.base_workspace_id.clone())
        else {
            return Ok(IntegrationPlan::NotApplicable);
        };
        let Some(project) = store.get_project(&project_id).map_err(store_error)? else {
            return Ok(IntegrationPlan::NotApplicable);
        };
        if project.kind == ProjectKind::Folder {
            return Ok(IntegrationPlan::NotApplicable);
        }
        if let (Some(branch), Some(ws_id)) = (
            run.integration_branch.clone(),
            run.integration_workspace_id.clone(),
        ) && store.get_workspace(&ws_id).map_err(store_error)?.is_some()
        {
            return Ok(IntegrationPlan::Existing(branch, ws_id));
        }

        let branch_name = format!("teamwork/{}", super::dispatch::run_slug(&run.id));
        let branch_exists = git
            .branch_exists(Path::new(&project.path), &branch_name)
            .map_err(|e| ErrorBody::new(codes::GIT_FAILED, e.to_string()))?;
        let base_branch = store
            .get_workspace(&base_ws_id)
            .map_err(store_error)?
            .and_then(|ws| ws.branch);
        Ok(IntegrationPlan::NeedsCreate {
            project_id,
            base_ws_id,
            branch_name,
            branch_exists,
            base_branch,
        })
    })
    .await?;

    let (project_id, base_ws_id, branch_name, branch_exists, base_branch) = match plan {
        IntegrationPlan::NotApplicable => return Ok(None),
        IntegrationPlan::Existing(branch, ws_id) => return Ok(Some((branch, ws_id))),
        IntegrationPlan::NeedsCreate {
            project_id,
            base_ws_id,
            branch_name,
            branch_exists,
            base_branch,
        } => (
            project_id,
            base_ws_id,
            branch_name,
            branch_exists,
            base_branch,
        ),
    };

    let domain = for_mutation_in(state).await?;
    let run_id_owned = run_id.to_owned();
    let branch_for_ws = branch_name.clone();
    let base_for_parent = base_ws_id.clone();
    let created = ws_blocking(move || {
        let mut created = domain.create_workspace_once(WorkspaceCreateParams {
            project: project_id,
            name: format!("tw-int-{}", super::dispatch::run_slug(&run_id_owned)),
            branch: Some(branch_for_ws),
            base: if branch_exists { None } else { base_branch },
            existing_branch: branch_exists,
            refresh_base: false,
            path: None,
            request_id: Some(format!("teamwork:integration:{run_id_owned}")),
            no_setup: false,
            unique_name: false,
            name_generated: false,
            in_place: false,
            startup_agent: None,
        })?;
        if let Ok(linked) = domain.set_workspace_parent_with_origin(
            &created.workspace.id,
            Some(&base_for_parent),
            WorkspaceParentOrigin::Orchestration,
        ) {
            created.workspace = linked;
        }
        Ok(created)
    })
    .await?;

    if !created.repeated {
        publish_in(state, TOPIC_WORKSPACE_CREATED, &created.workspace.id);
    }

    let ws_id = created.workspace.id;
    let run_id_store = run_id.to_owned();
    let branch_store = branch_name.clone();
    let ws_id_store = ws_id.clone();
    let (_, repeated) = blocking_state(state, move |store, _agents| {
        let current_run = stored_run_row(store, &run_id_store)?;
        let req_id = format!("teamwork:integration-bind:{run_id_store}:{ws_id_store}");
        let hash = params_hash(&json!({
            "run_id": run_id_store,
            "integration_branch": branch_store,
            "integration_workspace_id": ws_id_store,
        }));
        apply(
            store,
            &req_id,
            orchestration::RUN_PHASE,
            &hash,
            OrchestrationChange::UpdateRunPhase {
                run_id: current_run.id,
                phase: current_run.phase,
                pause_reason: current_run.pause_reason,
                clear_pause_reason: false,
                integration_branch: Some(branch_store),
                integration_workspace_id: Some(ws_id_store),
            },
        )
    })
    .await?;

    if !repeated {
        publish_run_changed(state, run_id);
    }

    Ok(Some((branch_name, ws_id)))
}

pub(super) async fn merge_worker_branch(
    state: &Arc<AppState>,
    run_id: &str,
    dispatch_id: &str,
) -> Result<MergeResolution, ErrorBody> {
    let _merge_guard = MERGE_GATE.lock().await;

    let run_id_owned = run_id.to_owned();
    let dispatch_id_owned = dispatch_id.to_owned();
    let plan = blocking_state(state, move |store, _agents| {
        let run = stored_run_row(store, &run_id_owned)?;
        let dispatch = store
            .orchestration_dispatch(&dispatch_id_owned)
            .map_err(store_error)?
            .ok_or_else(|| dispatch_not_found(&dispatch_id_owned))?;
        if dispatch.run_id != run.id {
            return Err(dispatch_not_found(&dispatch_id_owned));
        }

        let role = OrchestrationRole::parse(&dispatch.role);
        if role.is_read_only() || role == OrchestrationRole::Orchestrator {
            return Ok(MergePlan::NotApplicable);
        }
        let Some(worker_branch) = dispatch
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
        else {
            return Ok(MergePlan::NotApplicable);
        };

        let (Some(project_id), Some(base_ws_id)) =
            (run.project_id.clone(), run.base_workspace_id.clone())
        else {
            return Ok(MergePlan::NotApplicable);
        };
        let Some(project) = store.get_project(&project_id).map_err(store_error)? else {
            return Ok(MergePlan::NotApplicable);
        };
        if project.kind == ProjectKind::Folder {
            return Ok(MergePlan::NotApplicable);
        }

        let verification_command = parse_config(&run.config_json)
            .and_then(|cfg| cfg.verification_command)
            .map(|cmd| cmd.trim().to_owned())
            .filter(|cmd| !cmd.is_empty());

        Ok(MergePlan::Ready {
            worker_branch,
            worker_ws_id: dispatch.workspace_id,
            worker_summary: dispatch.summary,
            base_ws_id,
            verification_command,
            integrity_mode: run.integrity_mode,
            task_id: dispatch.task_id,
        })
    })
    .await?;

    let MergePlan::Ready {
        worker_branch,
        worker_ws_id,
        worker_summary,
        base_ws_id,
        verification_command,
        integrity_mode,
        task_id,
    } = plan
    else {
        return Ok(MergeResolution::NotApplicable);
    };

    let Some((integration_branch, integration_ws_id)) =
        ensure_integration_branch(state, run_id).await?
    else {
        return Ok(MergeResolution::NotApplicable);
    };
    if worker_branch == integration_branch {
        return Ok(MergeResolution::NotApplicable);
    }

    let ws_id_lookup = integration_ws_id.clone();
    let integration_dir = blocking_state(state, move |store, _agents| {
        let ws = store
            .get_workspace(&ws_id_lookup)
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::WORKSPACE_NOT_FOUND,
                    format!("integration workspace `{ws_id_lookup}` not found"),
                )
            })?;
        Ok(PathBuf::from(ws.path))
    })
    .await?;

    let git = state.git.clone();
    let dir_for_merge = integration_dir.clone();
    let branch_for_merge = worker_branch.clone();
    let (pre_merge_sha, merge_outcome) = tokio::task::spawn_blocking(move || {
        let pre_merge_sha = git
            .resolve_commit(&dir_for_merge, "HEAD")
            .map_err(|e| ErrorBody::new(codes::GIT_FAILED, e.to_string()))?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::GIT_FAILED,
                    format!(
                        "integration worktree `{}` HEAD names no commit",
                        dir_for_merge.display()
                    ),
                )
            })?;
        let outcome = git
            .merge_no_ff(&dir_for_merge, &branch_for_merge)
            .map_err(|e| ErrorBody::new(codes::GIT_FAILED, e.to_string()))?;
        Ok::<_, ErrorBody>((pre_merge_sha, outcome))
    })
    .await
    .map_err(|e| ErrorBody::new(codes::INTERNAL, e.to_string()))??;

    match merge_outcome {
        MergeOutcome::Merged { commit } => {
            if let Some(cmd) = verification_command {
                let dir_for_verify = integration_dir.clone();
                let cmd_for_verify = cmd.clone();
                let git_binary = state.git.binary().to_path_buf();
                let sha_for_reset = pre_merge_sha.clone();
                let verify_error = tokio::task::spawn_blocking(move || {
                    let failure = run_verification_command(&dir_for_verify, &cmd_for_verify);
                    if let Some(error) = failure {
                        reset_hard(&git_binary, &dir_for_verify, &sha_for_reset)?;
                        return Ok(Some(error));
                    }
                    Ok::<_, ErrorBody>(None)
                })
                .await
                .map_err(|e| ErrorBody::new(codes::INTERNAL, e.to_string()))??;

                if let Some(error) = verify_error {
                    return Ok(MergeResolution::VerificationFailed { error });
                }
            }

            if let Some(ref ws_id) = worker_ws_id
                && ws_id != &base_ws_id
                && ws_id != &integration_ws_id
            {
                remove_worker_worktree(
                    state,
                    ws_id,
                    Some(&integration_ws_id),
                    Some(&integration_dir),
                    Some(&worker_branch),
                    false,
                )
                .await;
            } else {
                delete_worker_branch(state, &integration_dir, &worker_branch, false).await;
            }

            if let Some(ref tid) = task_id {
                sweep_failed_task_worktrees(
                    state,
                    run_id,
                    tid,
                    dispatch_id,
                    &integration_dir,
                    &integration_branch,
                    &integration_ws_id,
                    &base_ws_id,
                )
                .await;
            }

            let dispatch_id_store = dispatch_id.to_owned();
            let commit_store = commit.clone();
            let merged_summary = format_merged_summary(worker_summary.as_deref(), &commit);
            let (_, repeated) = blocking_state(state, move |store, _agents| {
                let req_id = format!("teamwork:merge-summary:{dispatch_id_store}:{commit_store}");
                let hash = params_hash(&json!({
                    "dispatch_id": dispatch_id_store,
                    "commit": commit_store,
                    "summary": merged_summary,
                }));
                apply(
                    store,
                    &req_id,
                    orchestration::WORKER_DONE,
                    &hash,
                    OrchestrationChange::UpdateDispatch {
                        dispatch_id: dispatch_id_store,
                        status: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        prompt_path: None,
                        summary: Some(merged_summary),
                        error: None,
                        last_activity_at: Some(now_ms()),
                        finished_at: None,
                    },
                )
            })
            .await?;

            if !repeated {
                publish_run_changed(state, run_id);
            }

            Ok(MergeResolution::Merged { commit })
        }
        MergeOutcome::Conflict { paths } => {
            let run_id_store = run_id.to_owned();
            let dispatch_id_store = dispatch_id.to_owned();
            let worker_branch_store = worker_branch.clone();
            let worker_ws_store = worker_ws_id.clone();
            let integration_branch_store = integration_branch.clone();
            let integration_ws_store = integration_ws_id.clone();
            let paths_store = paths.clone();

            let outcome = blocking_state(state, move |store, _agents| {
                let task = match &task_id {
                    Some(tid) => store.orchestration_task(tid).map_err(store_error)?,
                    None => None,
                };
                if integrity_mode == "fast"
                    && let Some(ref orig_task) = task
                    && !orig_task.title.starts_with("Resolve merge conflict:")
                {
                    let conflict_task_id = new_id();
                    let owned_paths = super::dispatch::normalize_owned_paths(&paths_store)
                        .unwrap_or_else(|_| paths_store.clone());
                    let owned_paths_json =
                        serde_json::to_string(&owned_paths).unwrap_or_else(|_| "[]".to_owned());
                    let title = truncate_chars(
                        &format!("Resolve merge conflict: {}", orig_task.title),
                        MAX_TITLE_LEN,
                    );
                    let body = format_conflict_task_body(
                        orig_task,
                        &worker_branch_store,
                        worker_ws_store.as_deref(),
                        &integration_branch_store,
                        &integration_ws_store,
                        &paths_store,
                    );
                    let now = now_ms();
                    let conflict_task = OrchestrationTaskRow {
                        id: conflict_task_id.clone(),
                        run_id: run_id_store.clone(),
                        milestone_id: orig_task.milestone_id.clone(),
                        role: OrchestrationRole::Worker.as_str().to_owned(),
                        title,
                        body,
                        status: RunTaskStatus::Ready.as_str().to_owned(),
                        depends_on_json: "[]".to_owned(),
                        owned_paths_json,
                        attempt_count: 0,
                        max_attempts: orig_task.max_attempts.max(1),
                        circuit_broken: false,
                        priority: orig_task.priority.saturating_add(100),
                        created_at: now,
                        updated_at: now,
                    };
                    let req_id = format!("teamwork:conflict-task:{conflict_task_id}");
                    let hash = params_hash(&json!({
                        "dispatch_id": dispatch_id_store,
                        "task_id": conflict_task_id,
                        "paths": paths_store,
                    }));
                    apply(
                        store,
                        &req_id,
                        orchestration::TASK_CREATE,
                        &hash,
                        OrchestrationChange::CreateTask(conflict_task),
                    )?;
                    let conflict_marker = format!("merge_conflict_task:{conflict_task_id}");
                    let mark_req_id = format!(
                        "teamwork:conflict-dispatch:{dispatch_id_store}:{conflict_task_id}"
                    );
                    let mark_hash = params_hash(&json!({
                        "dispatch_id": dispatch_id_store,
                        "error": conflict_marker,
                    }));
                    apply(
                        store,
                        &mark_req_id,
                        orchestration::WORKER_DONE,
                        &mark_hash,
                        OrchestrationChange::UpdateDispatch {
                            dispatch_id: dispatch_id_store,
                            status: Some("completed".to_owned()),
                            session_id: None,
                            workspace_id: None,
                            branch: None,
                            prompt_path: None,
                            summary: None,
                            error: Some(conflict_marker),
                            last_activity_at: Some(now),
                            finished_at: None,
                        },
                    )?;
                    return Ok(ConflictOutcome::WorkerSpawned(conflict_task_id));
                }

                let gate_id = new_id();
                let milestone_id = task.as_ref().and_then(|t| t.milestone_id.clone());
                let title = truncate_chars(
                    &format!("Merge conflict on branch `{worker_branch_store}`"),
                    MAX_TITLE_LEN,
                );
                let body = format_conflict_gate_body(
                    &dispatch_id_store,
                    &worker_branch_store,
                    worker_ws_store.as_deref(),
                    &integration_branch_store,
                    &integration_ws_store,
                    &paths_store,
                );
                let gate = OrchestrationGateRow {
                    id: gate_id.clone(),
                    run_id: run_id_store.clone(),
                    milestone_id,
                    task_id,
                    gate_type: GateType::MergeConflict.as_str().to_owned(),
                    title,
                    body,
                    options_json: serde_json::to_string(&["resolve", "skip"])
                        .unwrap_or_else(|_| "[]".to_owned()),
                    status: GateStatus::Pending.as_str().to_owned(),
                    decision: None,
                    resolved_by: None,
                    created_at: now_ms(),
                    resolved_at: None,
                };
                let req_id = format!("teamwork:conflict-gate:{gate_id}");
                let hash = params_hash(&json!({
                    "dispatch_id": dispatch_id_store,
                    "gate_id": gate_id,
                    "paths": paths_store,
                }));
                apply(
                    store,
                    &req_id,
                    orchestration::GATE_CREATE,
                    &hash,
                    OrchestrationChange::CreateGate {
                        gate,
                        pause_run: true,
                    },
                )?;
                Ok(ConflictOutcome::GateOpened(gate_id))
            })
            .await?;

            if matches!(outcome, ConflictOutcome::GateOpened(_)) {
                let _ = super::purge_run_teamwork_wakeups(state, run_id).await;
            }
            publish_run_changed(state, run_id);

            Ok(match outcome {
                ConflictOutcome::WorkerSpawned(task_id) => {
                    MergeResolution::ConflictWorkerSpawned { task_id, paths }
                }
                ConflictOutcome::GateOpened(gate_id) => {
                    MergeResolution::ConflictGateOpened { gate_id, paths }
                }
            })
        }
    }
}

pub(super) async fn create_milestone_checkpoint(
    state: &Arc<AppState>,
    run_id: &str,
    milestone_id: &str,
    seq: i64,
) -> Result<Option<String>, ErrorBody> {
    let run_id_owned = run_id.to_owned();
    let milestone_id_owned = milestone_id.to_owned();
    let applicable = blocking_state(state, move |store, _agents| {
        let run = stored_run_row(store, &run_id_owned)?;
        let milestone = store
            .orchestration_milestone(&milestone_id_owned)
            .map_err(store_error)?
            .ok_or_else(|| milestone_not_found(&milestone_id_owned))?;
        if milestone.run_id != run.id {
            return Err(milestone_not_found(&milestone_id_owned));
        }
        let Some(ref project_id) = run.project_id else {
            return Ok(false);
        };
        if run.base_workspace_id.is_none() {
            return Ok(false);
        }
        let Some(project) = store.get_project(project_id).map_err(store_error)? else {
            return Ok(false);
        };
        Ok(project.kind == ProjectKind::Git)
    })
    .await?;

    if !applicable {
        return Ok(None);
    }

    let Some((_, integration_ws_id)) = ensure_integration_branch(state, run_id).await? else {
        return Ok(None);
    };

    let ws_id_lookup = integration_ws_id.clone();
    let integration_dir = blocking_state(state, move |store, _agents| {
        let ws = store
            .get_workspace(&ws_id_lookup)
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::WORKSPACE_NOT_FOUND,
                    format!("integration workspace `{ws_id_lookup}` not found"),
                )
            })?;
        Ok(PathBuf::from(ws.path))
    })
    .await?;

    let refname = format!("refs/massorca/teamwork/{run_id}/m{seq}");
    let git = state.git.clone();
    let ref_for_git = refname.clone();
    let sha = tokio::task::spawn_blocking(move || {
        git.update_ref(&integration_dir, &ref_for_git, "HEAD")
            .map_err(|e| ErrorBody::new(codes::GIT_FAILED, e.to_string()))
    })
    .await
    .map_err(|e| ErrorBody::new(codes::INTERNAL, e.to_string()))??;

    let run_id_store = run_id.to_owned();
    let milestone_id_store = milestone_id.to_owned();
    let ref_store = refname.clone();
    let sha_store = sha.clone();
    let (_, repeated) = blocking_state(state, move |store, _agents| {
        let req_id =
            format!("teamwork:checkpoint:{run_id_store}:{milestone_id_store}:{seq}:{sha_store}");
        let hash = params_hash(&json!({
            "milestone_id": milestone_id_store,
            "checkpoint_ref": ref_store,
            "sha": sha_store,
        }));
        apply(
            store,
            &req_id,
            orchestration::MILESTONE_UPDATE,
            &hash,
            OrchestrationChange::UpdateMilestoneStatus {
                milestone_id: milestone_id_store,
                status: None,
                checkpoint_ref: Some(ref_store),
            },
        )
    })
    .await?;

    if !repeated {
        publish_run_changed(state, run_id);
    }

    Ok(Some(refname))
}

/// Removes a temporary worker worktree, reparenting exited sessions to `reparent_target_ws_id`
/// before workspace deletion (so `agent_sessions` are never cascade-deleted), and deletes the
/// worker branch against `branch_repo_dir` (e.g. `integration_dir` on `teamwork/<slug>`).
async fn remove_worker_worktree(
    state: &Arc<AppState>,
    ws_id: &str,
    reparent_target_ws_id: Option<&str>,
    branch_repo_dir: Option<&Path>,
    branch_to_delete: Option<&str>,
    force_delete_branch: bool,
) {
    let domain = match for_mutation_in(state).await {
        Ok(domain) => Arc::new(domain),
        Err(error) => {
            tracing::warn!(
                workspace_id = %ws_id,
                code = %error.code,
                "could not acquire workspace domain for worker worktree cleanup: {}",
                error.message
            );
            return;
        }
    };

    let waivers = RemovalWaivers {
        force: true,
        discard_ignored: true,
        forget_orphan: true,
    };

    let selector = ws_id.to_owned();
    let domain_begin = Arc::clone(&domain);
    match ws_blocking(move || domain_begin.begin_remove(&selector, waivers)).await {
        Ok(begun) => {
            publish_in(state, TOPIC_WORKSPACE_REMOVING, &begun.id);

            // Stop any still-exiting agent session/terminal scoped strictly to this temporary worker
            // worktree so Windows directory locks release cleanly, without ever touching
            // massorca-desktop or terminal-host.
            let agents = state.agents.clone();
            let terminals = state.terminals.clone();
            let ws_stop = begun.id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(sessions) = agents.list(Some(&ws_stop)) {
                    for session in sessions {
                        if session.execution.state != TerminalState::Exited {
                            let _ = agents.stop(&session.id, false);
                        }
                    }
                }
                for terminal in terminals.list(Some(&ws_stop)) {
                    if terminal.exit.is_none() {
                        let _ = terminals.kill(&terminal.id, true);
                    }
                }
            })
            .await;

            // Reparent exited worker sessions before `finish_remove_releasing` calls
            // `store.delete_workspace` so `agent_sessions` are preserved and `agent.show` /
            // `agent.status` continue to succeed without `permission.run_scope`.
            if let Some(target_ws_id) = reparent_target_ws_id
                && target_ws_id != begun.id
            {
                let store = state.store.clone();
                let from_ws = begun.id.clone();
                let to_ws = target_ws_id.to_owned();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(err) = store.reparent_exited_sessions_workspace(&from_ws, &to_ws) {
                        tracing::warn!(
                            from_workspace = %from_ws,
                            to_workspace = %to_ws,
                            "failed to reparent exited worker sessions before workspace deletion: {err}"
                        );
                    }
                })
                .await;
            }

            let id_finish = begun.id.clone();
            let domain_finish = Arc::clone(&domain);
            match ws_blocking(move || domain_finish.finish_remove_releasing(&id_finish, waivers))
                .await
            {
                Ok((removed, released)) => {
                    for child in released {
                        publish_in(state, TOPIC_WORKSPACE_UPDATED, &child);
                    }
                    let terminals = state.terminals.clone();
                    let ws_forget = begun.id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        for terminal in terminals.list(Some(&ws_forget)) {
                            let _ = terminals.close(&terminal.id);
                        }
                    })
                    .await;
                    publish_in(state, TOPIC_WORKSPACE_REMOVED, &removed.workspace.id);
                }
                Err(error) => {
                    tracing::warn!(
                        workspace_id = %begun.id,
                        code = %error.code,
                        "finish_remove_releasing failed for worker worktree: {}",
                        error.message
                    );
                }
            }
        }
        Err(error) if error.code == codes::WORKSPACE_NOT_FOUND => {}
        Err(error) => {
            tracing::warn!(
                workspace_id = %ws_id,
                code = %error.code,
                "begin_remove skipped for worker worktree: {}",
                error.message
            );
            return;
        }
    }

    if let (Some(repo_dir), Some(branch)) = (branch_repo_dir, branch_to_delete) {
        delete_worker_branch(state, repo_dir, branch, force_delete_branch).await;
    }
}

async fn delete_worker_branch(
    state: &Arc<AppState>,
    repo_dir: &Path,
    branch: &str,
    force_if_unmerged: bool,
) {
    let git = state.git.clone();
    let dir = repo_dir.to_path_buf();
    let branch_owned = branch.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        if !git.branch_exists(&dir, &branch_owned).unwrap_or(false) {
            return;
        }
        match git.delete_branch_if_merged(&dir, &branch_owned) {
            Ok(true) => {}
            Ok(false) if force_if_unmerged => {
                let reference = format!("refs/heads/{branch_owned}");
                if let Ok(Some(commit)) = git.resolve_commit(&dir, &reference)
                    && let Err(err) = git.delete_branch_at(&dir, &branch_owned, &commit)
                {
                    tracing::warn!(
                        branch = %branch_owned,
                        "failed to force-delete temporary worker branch: {err}"
                    );
                }
            }
            Ok(false) => {
                tracing::debug!(
                    branch = %branch_owned,
                    repo = %dir.display(),
                    "worker branch not merged into target HEAD; skipping branch deletion"
                );
            }
            Err(err) => {
                tracing::warn!(
                    branch = %branch_owned,
                    repo = %dir.display(),
                    "failed to delete merged worker branch: {err}"
                );
            }
        }
    })
    .await;
}

/// Sweeps orphaned failed-attempt worktrees and temporary branches for `task_id` once a subsequent
/// attempt merges cleanly into `integration_branch`.
#[expect(
    clippy::too_many_arguments,
    reason = "sweeps failed-attempt worktrees and branches while guarding integration and base targets"
)]
async fn sweep_failed_task_worktrees(
    state: &Arc<AppState>,
    run_id: &str,
    task_id: &str,
    current_dispatch_id: &str,
    integration_dir: &Path,
    integration_branch: &str,
    integration_ws_id: &str,
    base_ws_id: &str,
) {
    let run_id_owned = run_id.to_owned();
    let task_id_owned = task_id.to_owned();
    let failed = match blocking_state(state, move |store, _agents| {
        store
            .orchestration_task_failed_dispatches(&run_id_owned, &task_id_owned)
            .map_err(store_error)
    })
    .await
    {
        Ok(rows) => rows,
        Err(_) => return,
    };

    let temp_branch_prefix = format!("teamwork/{}-", super::dispatch::run_slug(run_id));
    for disp in failed {
        if disp.id == current_dispatch_id {
            continue;
        }
        let branch_to_delete = disp
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| {
                !b.is_empty() && *b != integration_branch && b.starts_with(&temp_branch_prefix)
            })
            .map(str::to_owned);
        if let Some(ref ws_id) = disp.workspace_id
            && ws_id != base_ws_id
            && ws_id != integration_ws_id
        {
            remove_worker_worktree(
                state,
                ws_id,
                Some(integration_ws_id),
                Some(integration_dir),
                branch_to_delete.as_deref(),
                true,
            )
            .await;
        } else if let Some(ref branch) = branch_to_delete {
            delete_worker_branch(state, integration_dir, branch, true).await;
        }
    }
}

/// Sweeps all temporary worker worktrees and temporary worker branches (`teamwork/<slug>-*`) for a
/// completed or cancelled Run, while preserving the integration worktree (`tw-int-*`), integration
/// branch (`teamwork/<slug>`), and base workspace.
pub(super) async fn sweep_run_worker_worktrees(state: &Arc<AppState>, run_id: &str) {
    struct RunSweepPlan {
        base_ws_id: Option<String>,
        integration_ws_id: Option<String>,
        integration_branch: Option<String>,
        repo_dir: PathBuf,
        dispatches: Vec<(Option<String>, Option<String>)>,
    }

    let run_id_owned = run_id.to_owned();
    let plan = match blocking_state(state, move |store, _agents| {
        let Some(run) = store
            .orchestration_run(&run_id_owned)
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        let Some(ref project_id) = run.project_id else {
            return Ok(None);
        };
        let Some(project) = store.get_project(project_id).map_err(store_error)? else {
            return Ok(None);
        };
        if project.kind != ProjectKind::Git {
            return Ok(None);
        }
        let repo_dir = run
            .integration_workspace_id
            .as_deref()
            .and_then(|ws_id| store.get_workspace(ws_id).ok().flatten())
            .map(|ws| PathBuf::from(ws.path))
            .unwrap_or_else(|| PathBuf::from(project.path));
        let dispatches = store
            .orchestration_dispatches(&run.id, None, None)
            .map_err(store_error)?
            .into_iter()
            .filter(|d| d.role != OrchestrationRole::Orchestrator.as_str())
            .map(|d| (d.workspace_id, d.branch))
            .collect();
        Ok(Some(RunSweepPlan {
            base_ws_id: run.base_workspace_id,
            integration_ws_id: run.integration_workspace_id,
            integration_branch: run.integration_branch,
            repo_dir,
            dispatches,
        }))
    })
    .await
    {
        Ok(Some(plan)) => plan,
        _ => return,
    };

    let reparent_target = plan
        .integration_ws_id
        .as_deref()
        .or(plan.base_ws_id.as_deref());
    let temp_branch_prefix = format!("teamwork/{}-", super::dispatch::run_slug(run_id));

    for (ws_opt, branch_opt) in plan.dispatches {
        let branch_to_delete = branch_opt
            .as_deref()
            .map(str::trim)
            .filter(|b| {
                !b.is_empty()
                    && plan.integration_branch.as_deref() != Some(*b)
                    && b.starts_with(&temp_branch_prefix)
            })
            .map(str::to_owned);
        if let Some(ref ws_id) = ws_opt
            && plan.base_ws_id.as_deref() != Some(ws_id.as_str())
            && plan.integration_ws_id.as_deref() != Some(ws_id.as_str())
        {
            remove_worker_worktree(
                state,
                ws_id,
                reparent_target,
                Some(&plan.repo_dir),
                branch_to_delete.as_deref(),
                true,
            )
            .await;
        } else if let Some(ref branch) = branch_to_delete {
            delete_worker_branch(state, &plan.repo_dir, branch, true).await;
        }
    }
}

fn run_verification_command(dir: &Path, command_str: &str) -> Option<String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = massorca_process::command("cmd");
        c.args(["/C", command_str]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = massorca_process::command("sh");
        c.args(["-c", command_str]);
        c
    };

    // Merge and expand machine + user registry PATH on Windows (TERM-17), including any remaining
    // `%VAR%` references (e.g. `%NVM_SYMLINK%` from REG_SZ or inherited PATH), so tools like
    // nvm4w/node/pnpm installed in the user environment resolve reliably from the service.
    let base_env = EnvSnapshot::current();
    let (resolved_env, _) = terminal_path::start_environment(&base_env);
    if let Some(path) = resolved_env.get("PATH") {
        let expanded = terminal_path::expand_path_references(path, &base_env);
        cmd.env("PATH", expanded);
    }

    cmd.current_dir(dir);
    match cmd.output() {
        Ok(output) if output.status.success() => None,
        Ok(output) => {
            let code = output
                .status
                .code()
                .map_or_else(|| "signal".to_owned(), |c| c.to_string());
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            if detail.is_empty() {
                Some(format!(
                    "verification command `{command_str}` exited with status {code}"
                ))
            } else {
                Some(format!(
                    "verification command `{command_str}` exited with status {code}: {detail}"
                ))
            }
        }
        Err(error) => Some(format!(
            "failed to run verification command `{command_str}`: {error}"
        )),
    }
}

fn reset_hard(git_binary: &Path, dir: &Path, sha: &str) -> Result<(), ErrorBody> {
    let mut cmd = massorca_process::command(git_binary);
    for safe_dir in safe_directories(dir) {
        cmd.arg("-c").arg(format!("safe.directory={safe_dir}"));
    }
    let output = cmd
        .args(["reset", "--hard", sha])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .current_dir(dir)
        .output()
        .map_err(|e| {
            ErrorBody::new(
                codes::GIT_FAILED,
                format!("failed to execute git reset --hard: {e}"),
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(ErrorBody::new(
            codes::GIT_FAILED,
            format!("git reset --hard {sha} failed: {stderr}"),
        ));
    }
    Ok(())
}

fn safe_directories(dir: &Path) -> Vec<String> {
    let mut dirs = Vec::new();
    let canonical =
        dunce::canonicalize(dir).unwrap_or_else(|_| dunce::simplified(dir).to_path_buf());
    let mut push_slash = |path: &Path| {
        let slash = dunce::simplified(path).to_string_lossy().replace('\\', "/");
        if !slash.is_empty() && !dirs.iter().any(|existing| existing == &slash) {
            dirs.push(slash);
        }
    };
    push_slash(&canonical);
    let simplified = dunce::simplified(dir);
    if simplified != canonical.as_path() {
        push_slash(simplified);
    }
    for ancestor in canonical.ancestors() {
        let dot_git = ancestor.join(".git");
        if dot_git.exists() {
            push_slash(ancestor);
            break;
        }
    }
    dirs
}

fn format_merged_summary(existing: Option<&str>, commit: &str) -> String {
    let short = &commit[..commit.len().min(12)];
    let marker = format!("merged:{short}");
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prev) if prev.contains(&marker) => prev.to_owned(),
        Some(prev) => format!("{prev} ({marker})"),
        None => marker,
    }
}

fn format_conflict_task_body(
    orig_task: &OrchestrationTaskRow,
    worker_branch: &str,
    worker_ws_id: Option<&str>,
    integration_branch: &str,
    integration_ws_id: &str,
    paths: &[String],
) -> String {
    let path_list = paths
        .iter()
        .map(|p| format!("- `{p}`"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Merging worker branch `{worker_branch}` (workspace `{}`) into integration branch `{integration_branch}` (workspace `{integration_ws_id}`) stopped on conflicts.\n\n\
         Original task: `{}` — {}\n\n\
         Conflicting paths:\n{path_list}\n\n\
         Reconcile the changes from `{worker_branch}` within the owned paths and report completion via `massorca orchestration worker-done`.",
        worker_ws_id.unwrap_or("unknown"),
        orig_task.id,
        orig_task.title,
    )
}

fn format_conflict_gate_body(
    dispatch_id: &str,
    worker_branch: &str,
    worker_ws_id: Option<&str>,
    integration_branch: &str,
    integration_ws_id: &str,
    paths: &[String],
) -> String {
    let path_list = paths
        .iter()
        .map(|p| format!("- `{p}`"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Merging dispatch `{dispatch_id}` branch `{worker_branch}` (workspace `{}`) into integration branch `{integration_branch}` (workspace `{integration_ws_id}`) stopped on conflicts. The worker worktree has been preserved.\n\n\
         Conflicting paths:\n{path_list}",
        worker_ws_id.unwrap_or("unknown"),
    )
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_verification_command_succeeds_with_resolved_path_and_reports_failures() {
        let dir = tempfile::tempdir().expect("tempdir");
        #[cfg(windows)]
        let ok_cmd = "echo verification-ok";
        #[cfg(not(windows))]
        let ok_cmd = "echo verification-ok";
        assert_eq!(run_verification_command(dir.path(), ok_cmd), None);

        #[cfg(windows)]
        let fail_cmd = "echo boom 1>&2 & exit /B 7";
        #[cfg(not(windows))]
        let fail_cmd = "echo boom >&2; exit 7";
        let err =
            run_verification_command(dir.path(), fail_cmd).expect("failing command returns error");
        assert!(err.contains("7"), "expected exit code in error: {err}");
        assert!(
            err.contains("boom"),
            "expected stderr detail in error: {err}"
        );

        // Verify %VAR% expansion resolves unexpanded PATH entries (e.g. %NVM_SYMLINK% on Windows).
        let synthetic = EnvSnapshot::from_pairs([("NVM_SYMLINK", r"C:\nvm4w\nodejs")]);
        assert_eq!(
            terminal_path::expand_path_references(r"%NVM_SYMLINK%;C:\Windows", &synthetic),
            r"C:\nvm4w\nodejs;C:\Windows"
        );

        // On Windows hosts with nvm4w installed, `node --version` must resolve even if process PATH
        // still contains unexpanded `%NVM_SYMLINK%`.
        #[cfg(windows)]
        if std::path::Path::new(r"C:\nvm4w\nodejs\node.exe").exists() {
            assert_eq!(
                run_verification_command(dir.path(), "node --version"),
                None,
                "verification_command must resolve node.exe via expanded Windows registry PATH"
            );
        }
    }
}
