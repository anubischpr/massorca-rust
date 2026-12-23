use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use std::time::Duration;

use massorca_core_agents::{Agents, SecretGrant};
use massorca_core_store::{
    OrchestrationChange, OrchestrationDispatchRow, OrchestrationGateRow, OrchestrationMessageRow,
    OrchestrationOutcome, ProjectKind as StoreProjectKind, Store, WorkspaceParentOrigin, new_id,
    now_ms,
};
use massorca_core_workspace::RemovalWaivers;
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::events::{
    TOPIC_WORKSPACE_CREATED, TOPIC_WORKSPACE_REMOVED, TOPIC_WORKSPACE_REMOVING,
    TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::orchestration::{
    self, DispatchList, DispatchListParams, DispatchParams, DispatchPreview, DispatchResult,
    DispatchStatus, GateStatus, GateType, MessageKind, OrchestrationRole,
};
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_protocol::{ErrorBody, codes};
use serde_json::{Value, json};

use crate::context::{AppState, RequestCtx};
use crate::features::agent_routing;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::features::usage;
use crate::features::workspace_domain::{blocking as ws_blocking, for_mutation_in, publish_in};
use crate::permission::{Permission, Principal, authorize, require_run_scope};

use super::{
    apply, check_selector_place_scope, check_selector_place_scope_with, dispatch_view, earlier,
    params_hash, parse_json_vec, preamble, publish_run_changed, request_id_of,
    require_receipt_scope, run_view, selected_run_row,
};

static DISPATCH_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn short_id(id: &str) -> String {
    let clean: String = id.chars().filter(|ch| ch.is_ascii_alphanumeric()).collect();
    let start = clean.len().saturating_sub(10);
    clean[start..].to_ascii_lowercase()
}

pub(super) fn run_slug(run_id: &str) -> String {
    let clean: String = run_id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect();
    if clean.is_empty() {
        "run".to_owned()
    } else {
        let start = clean.len().saturating_sub(12);
        clean[start..].to_ascii_lowercase()
    }
}

pub(super) fn normalize_owned_paths(raw: &[String]) -> Result<Vec<String>, ErrorBody> {
    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for entry in raw {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(invalid("owned_paths entries must not be empty"));
        }
        if trimmed.contains('\0') {
            return Err(invalid("owned_paths must not contain NUL characters"));
        }
        let slash = trimmed.replace('\\', "/");
        if slash.starts_with('/')
            || (slash.len() >= 2
                && slash.as_bytes()[0].is_ascii_alphabetic()
                && slash.as_bytes()[1] == b':')
        {
            return Err(invalid(format!(
                "owned path `{entry}` must be relative to the workspace"
            )));
        }
        let mut parts = Vec::new();
        for seg in slash.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                return Err(invalid(format!(
                    "owned path `{entry}` must not contain `..`"
                )));
            }
            parts.push(seg);
        }
        let clean = if parts.is_empty() || parts == ["*"] || parts == ["**"] {
            "*".to_owned()
        } else {
            parts.join("/")
        };
        if seen.insert(clean.clone()) {
            normalized.push(clean);
        }
    }
    Ok(normalized)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GlobAtom {
    Lit(char),
    AnyOne,
    AnySeq,
}

fn parse_segment_atoms(seg: &str) -> Vec<GlobAtom> {
    let mut atoms = Vec::with_capacity(seg.len());
    for ch in seg.chars() {
        match ch {
            '*' => {
                if !matches!(atoms.last(), Some(GlobAtom::AnySeq)) {
                    atoms.push(GlobAtom::AnySeq);
                }
            }
            '?' => atoms.push(GlobAtom::AnyOne),
            other => atoms.push(GlobAtom::Lit(other)),
        }
    }
    atoms
}

fn segment_globs_overlap(seg_a: &str, seg_b: &str) -> bool {
    if seg_a == seg_b || seg_a == "*" || seg_b == "*" {
        return true;
    }
    let a = parse_segment_atoms(seg_a);
    let b = parse_segment_atoms(seg_b);
    let m = a.len();
    let n = b.len();
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[m][n] = true;
    for i in (0..=m).rev() {
        for j in (0..=n).rev() {
            if i == m && j == n {
                continue;
            }
            dp[i][j] = if i < m && a[i] == GlobAtom::AnySeq {
                dp[i + 1][j] || (j < n && dp[i][j + 1])
            } else if j < n && b[j] == GlobAtom::AnySeq {
                dp[i][j + 1] || (i < m && dp[i + 1][j])
            } else if i < m && j < n {
                let compat = matches!((a[i], b[j]), (GlobAtom::AnyOne, _) | (_, GlobAtom::AnyOne))
                    || a[i] == b[j];
                compat && dp[i + 1][j + 1]
            } else {
                false
            };
        }
    }
    dp[0][0]
}

fn glob_patterns_overlap_with_case(a: &str, b: &str, case_insensitive: bool) -> bool {
    if a == "*" || b == "*" {
        return true;
    }
    let a_norm: Cow<'_, str> = if case_insensitive {
        Cow::Owned(a.to_ascii_lowercase())
    } else {
        Cow::Borrowed(a)
    };
    let b_norm: Cow<'_, str> = if case_insensitive {
        Cow::Owned(b.to_ascii_lowercase())
    } else {
        Cow::Borrowed(b)
    };
    if a_norm == b_norm {
        return true;
    }
    let segs_a: Vec<&str> = a_norm.split('/').collect();
    let segs_b: Vec<&str> = b_norm.split('/').collect();
    let a_is_dir = segs_a
        .last()
        .is_some_and(|s| !s.contains('*') && !s.contains('?'));
    let b_is_dir = segs_b
        .last()
        .is_some_and(|s| !s.contains('*') && !s.contains('?'));
    let m = segs_a.len();
    let n = segs_b.len();
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[m][n] = true;
    for i in (0..=m).rev() {
        for j in (0..=n).rev() {
            if i == m && j == n {
                continue;
            }
            dp[i][j] = if i == m {
                a_is_dir || (segs_b[j] == "**" && dp[m][j + 1])
            } else if j == n {
                b_is_dir || (segs_a[i] == "**" && dp[i + 1][n])
            } else if segs_a[i] == "**" || segs_b[j] == "**" {
                dp[i + 1][j] || dp[i][j + 1]
            } else {
                segment_globs_overlap(segs_a[i], segs_b[j]) && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

fn glob_patterns_overlap(a: &str, b: &str) -> bool {
    glob_patterns_overlap_with_case(a, b, cfg!(any(windows, target_os = "macos")))
}

pub(super) fn paths_overlap(a: &[String], b: &[String]) -> Option<(String, String)> {
    let a_eff: Vec<&str> = if a.is_empty() {
        vec!["*"]
    } else {
        a.iter().map(String::as_str).collect()
    };
    let b_eff: Vec<&str> = if b.is_empty() {
        vec!["*"]
    } else {
        b.iter().map(String::as_str).collect()
    };
    for pa in &a_eff {
        for pb in &b_eff {
            if glob_patterns_overlap(pa, pb) {
                return Some(((*pa).to_owned(), (*pb).to_owned()));
            }
        }
    }
    None
}

fn load_dispatch_owned_paths(
    profile_dir: &Path,
    store: &Store,
    dispatch: &OrchestrationDispatchRow,
) -> Result<Vec<String>, ErrorBody> {
    let override_file = preamble::owned_paths_file(profile_dir, &dispatch.run_id, &dispatch.id);
    if let Ok(raw) = fs::read_to_string(&override_file)
        && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw)
    {
        return normalize_owned_paths(&parsed);
    }
    let Some(ref task_id) = dispatch.task_id else {
        return Ok(Vec::new());
    };
    let task = store.orchestration_task(task_id).map_err(store_error)?;
    match task {
        Some(t) => normalize_owned_paths(&parse_json_vec(&t.owned_paths_json)),
        None => Ok(Vec::new()),
    }
}

pub(super) fn check_writer_conflicts(
    profile_dir: &Path,
    store: &Store,
    run_id: &str,
    project_kind: Option<StoreProjectKind>,
    role: OrchestrationRole,
    effective_paths: &[String],
) -> Result<(), ErrorBody> {
    if role.is_read_only() {
        return Ok(());
    }
    let live = store
        .orchestration_live_dispatches(run_id)
        .map_err(store_error)?;
    for existing in live {
        let existing_role = OrchestrationRole::parse(&existing.role);
        if existing_role == OrchestrationRole::Orchestrator || existing_role.is_read_only() {
            continue;
        }
        if project_kind == Some(StoreProjectKind::Folder) {
            return Err(ErrorBody {
                code: codes::ORCHESTRATION_PATH_OVERLAP.to_owned(),
                message: format!(
                    "folder projects serialize writing workers; live dispatch `{}` is already active",
                    existing.id
                ),
                data: Some(json!({ "conflicting_dispatch": existing.id })),
            });
        }
        let other_paths = load_dispatch_owned_paths(profile_dir, store, &existing)?;
        if let Some((path, other_path)) = paths_overlap(effective_paths, &other_paths) {
            return Err(ErrorBody {
                code: codes::ORCHESTRATION_PATH_OVERLAP.to_owned(),
                message: format!(
                    "owned path `{path}` overlaps live dispatch `{}` path `{other_path}`",
                    existing.id
                ),
                data: Some(json!({
                    "conflicting_dispatch": existing.id,
                    "path": path,
                    "other_path": other_path,
                })),
            });
        }
    }
    Ok(())
}

fn build_dependencies(
    store: &Store,
    run_id: &str,
    depends_on: &[String],
) -> Result<Vec<preamble::DependencyContext>, ErrorBody> {
    let mut deps = Vec::new();
    for dep_id in depends_on {
        let Some(dep_task) = store.orchestration_task(dep_id).map_err(store_error)? else {
            continue;
        };
        let dispatches = store
            .orchestration_dispatches(run_id, Some(dep_id), None)
            .map_err(store_error)?;
        let latest_summary = dispatches
            .iter()
            .rev()
            .find_map(|d| d.summary.clone().filter(|s| !s.trim().is_empty()));
        let artifacts = store
            .orchestration_artifacts(run_id, None, None)
            .map_err(store_error)?
            .into_iter()
            .filter(|a| a.task_id.as_deref() == Some(dep_id.as_str()))
            .collect();
        deps.push(preamble::DependencyContext {
            task_id: dep_task.id,
            title: dep_task.title,
            status: dep_task.status,
            latest_summary,
            artifacts,
        });
    }
    Ok(deps)
}

#[expect(
    clippy::too_many_arguments,
    reason = "ensures run integration workspace and branch from prepared run metadata"
)]
async fn ensure_integration_workspace(
    state: &AppState,
    run_id: &str,
    project_id: &str,
    project_path: &str,
    base_ws_id: &str,
    current_branch: Option<String>,
    current_ws_id: Option<String>,
    current_phase: &str,
    current_pause_reason: Option<String>,
) -> Result<(String, String), ErrorBody> {
    if let (Some(branch), Some(ws_id)) = (current_branch.clone(), current_ws_id.clone()) {
        return Ok((branch, ws_id));
    }

    let branch_name = current_branch.unwrap_or_else(|| format!("teamwork/{}", run_slug(run_id)));
    let store = state.store.clone();
    let git = state.git.clone();
    let base_ws_id_owned = base_ws_id.to_owned();
    let project_path_owned = project_path.to_owned();
    let branch_check = branch_name.clone();
    let (branch_exists, base_branch) = tokio::task::spawn_blocking(move || {
        let base_ws = store
            .get_workspace(&base_ws_id_owned)
            .map_err(store_error)?;
        let base_branch = base_ws.and_then(|ws| ws.branch);
        let exists = git
            .branch_exists(Path::new(&project_path_owned), &branch_check)
            .map_err(|e| ErrorBody::new(codes::GIT_FAILED, e.to_string()))?;
        Ok::<_, ErrorBody>((exists, base_branch))
    })
    .await
    .map_err(|e| ErrorBody::new(codes::INTERNAL, e.to_string()))??;

    let domain = for_mutation_in(state).await?;
    let project_id_owned = project_id.to_owned();
    let run_id_owned = run_id.to_owned();
    let branch_for_ws = branch_name.clone();
    let base_for_parent = base_ws_id.to_owned();
    let created = ws_blocking(move || {
        let mut created = domain.create_workspace_once(WorkspaceCreateParams {
            project: project_id_owned,
            name: format!("tw-int-{}", run_slug(&run_id_owned)),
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
    let store = state.store.clone();
    let run_id_owned = run_id.to_owned();
    let phase_owned = current_phase.to_owned();
    let branch_store = branch_name.clone();
    let ws_id_store = ws_id.clone();
    tokio::task::spawn_blocking(move || {
        store
            .apply_orchestration_change(
                &format!("teamwork:integration-bind:{run_id_owned}"),
                orchestration::RUN_PHASE,
                &format!("int:{run_id_owned}"),
                OrchestrationChange::UpdateRunPhase {
                    run_id: run_id_owned,
                    phase: phase_owned,
                    pause_reason: current_pause_reason,
                    clear_pause_reason: false,
                    integration_branch: Some(branch_store),
                    integration_workspace_id: Some(ws_id_store),
                },
                now_ms(),
            )
            .map_err(store_error)
    })
    .await
    .map_err(|e| ErrorBody::new(codes::INTERNAL, e.to_string()))??;

    Ok((branch_name, ws_id))
}

struct PreparedDispatch {
    run: massorca_core_store::OrchestrationRunRow,
    task: massorca_core_store::OrchestrationTaskRow,
    role: OrchestrationRole,
    kind: String,
    model: Option<String>,
    effort: Option<String>,
    routing_note: Option<String>,
    routing_utilization_pct: Option<f64>,
    routing_tie_break: Option<String>,
    permission_mode: Option<String>,
    allow_read_only_bypass: bool,
    _reservation: Option<agent_routing::KindReservation>,
    effective_paths: Vec<String>,
    project_kind: Option<StoreProjectKind>,
    project_id: Option<String>,
    project_path: Option<String>,
    milestone: Option<massorca_core_store::OrchestrationMilestoneRow>,
    dependencies: Vec<preamble::DependencyContext>,
}

/// Counts historical non-orchestrator, non-cancelled dispatches per kind in the current Teamwork Run,
/// returning `(per_kind_counts, total_count)` for SW-02 run-history fairness and rotation seeding.
fn run_history_kind_counts(
    dispatches: &[OrchestrationDispatchRow],
) -> (HashMap<String, usize>, usize) {
    let mut counts = HashMap::new();
    let mut total = 0usize;
    for dispatch in dispatches {
        if dispatch.role == "orchestrator" || dispatch.status == DispatchStatus::Cancelled.as_str()
        {
            continue;
        }
        *counts.entry(dispatch.kind.clone()).or_insert(0) += 1;
        total += 1;
    }
    (counts, total)
}

async fn blocking_with_principal<T, F>(
    state: &AppState,
    principal: &Principal,
    call: F,
) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Store, &Agents) -> Result<T, ErrorBody> + Send + 'static,
{
    let store = state.store.clone();
    let agents = state.agents.for_caller(principal.run().cloned());
    let work = state.activity.enter();
    match tokio::task::spawn_blocking(move || {
        let _work = work;
        call(&store, &agents)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the orchestration task failed: {error}"),
        )),
    }
}

fn secret_grant_for(principal: &Principal) -> SecretGrant {
    if principal.run().is_some() {
        SecretGrant::Withhold(
            "vault secrets go only to runs the owner's own client starts, not an agent run",
        )
    } else if authorize(principal, Permission::HostAdmin).is_ok() {
        SecretGrant::Provide
    } else {
        SecretGrant::Withhold("vault secrets require host-admin scope")
    }
}

async fn rollback_remove_workspace(state: &AppState, ws_id: String) {
    let Ok(domain) = for_mutation_in(state).await.map(Arc::new) else {
        return;
    };
    let domain_begin = Arc::clone(&domain);
    let selector = ws_id.clone();
    let Ok(begun) =
        ws_blocking(move || domain_begin.begin_remove(&selector, RemovalWaivers::FORCE)).await
    else {
        return;
    };
    publish_in(state, TOPIC_WORKSPACE_REMOVING, &begun.id);
    let begun_id = begun.id.clone();
    if let Ok((removed, released)) =
        ws_blocking(move || domain.finish_remove_releasing(&begun_id, RemovalWaivers::FORCE)).await
    {
        for child in &released {
            publish_in(state, TOPIC_WORKSPACE_UPDATED, child);
        }
        let terminals = state.terminals.clone();
        let ws_for_terms = begun.id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for terminal in terminals.list(Some(&ws_for_terms)) {
                let _ = terminals.close(&terminal.id);
            }
        })
        .await;
        publish_in(state, TOPIC_WORKSPACE_REMOVED, &removed.workspace.id);
    }
}

pub(super) async fn dispatch(
    ctx: RequestCtx,
    params: DispatchParams,
) -> Result<DispatchResult, ErrorBody> {
    dispatch_with_state(&ctx.state, &ctx.principal, params).await
}

pub(super) async fn dispatch_with_state(
    state: &Arc<AppState>,
    principal: &Principal,
    params: DispatchParams,
) -> Result<DispatchResult, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let selector = params.selector.clone();
    let explicit_role = params.role;
    let explicit_kind = optional_text(params.kind);
    let explicit_model = optional_text(params.model);
    let explicit_effort = optional_text(params.effort);
    let param_owned_paths = normalize_owned_paths(&params.owned_paths)?;
    let dry_run = params.dry_run || params.preview_preamble;
    let preview_preamble = params.preview_preamble;
    let task_id = params.task.trim().to_owned();
    if task_id.is_empty() {
        return Err(invalid("task must not be empty"));
    }

    let mut hash_obj = serde_json::Map::from_iter([
        ("run".to_owned(), json!(selector.run)),
        ("terminal".to_owned(), json!(selector.terminal)),
        ("session_id".to_owned(), json!(selector.session_id)),
        ("task".to_owned(), json!(task_id)),
        ("dry_run".to_owned(), json!(dry_run)),
    ]);
    if let Some(role) = explicit_role {
        hash_obj.insert("role".to_owned(), json!(role.as_str()));
    }
    if let Some(ref k) = explicit_kind {
        hash_obj.insert("kind".to_owned(), json!(k));
    }
    if let Some(ref m) = explicit_model {
        hash_obj.insert("model".to_owned(), json!(m));
    }
    if let Some(ref e) = explicit_effort {
        hash_obj.insert("effort".to_owned(), json!(e));
    }
    if !param_owned_paths.is_empty() {
        hash_obj.insert("owned_paths".to_owned(), json!(param_owned_paths));
    }
    let hash = params_hash(&Value::Object(hash_obj));
    let method = orchestration::DISPATCH;

    check_selector_place_scope_with(state, principal, &selector, method).await?;
    let _dispatch_guard = if !dry_run {
        Some(DISPATCH_GATE.lock().await)
    } else {
        None
    };

    if !dry_run {
        let principal_check = principal.clone();
        let req_check = request.clone();
        let hash_check = hash.clone();
        let existing = blocking_with_principal(state, principal, move |store, _agents| {
            let Some(receipt) = earlier(store, &req_check, method, &hash_check)? else {
                return Ok(None);
            };
            require_receipt_scope(store, &principal_check, method, &receipt)?;
            let dispatch = store
                .orchestration_dispatch(receipt.subject_id.as_deref().unwrap_or_default())
                .map_err(store_error)?
                .map(dispatch_view);
            Ok(Some(DispatchResult {
                request_id: req_check,
                repeated: true,
                dry_run: false,
                dispatch,
                preview: None,
            }))
        })
        .await?;
        if let Some(result) = existing {
            return Ok(result);
        }
    }

    let principal_prep = principal.clone();
    let profile_dir = state.profile.dir().to_path_buf();
    let is_auto_kind = explicit_kind
        .as_deref()
        .is_none_or(|k| k.eq_ignore_ascii_case("auto"));
    if is_auto_kind {
        usage::refresh_missing_or_stale(state, Duration::from_secs(3)).await;
    }
    let snapshots = state.usage.cached_snapshots(now_ms());
    let prepared = blocking_with_principal(state, principal, move |store, agents| {
        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal_prep,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let task = store
            .orchestration_task(&task_id)
            .map_err(store_error)?
            .ok_or_else(|| super::task_not_found(&task_id))?;
        if task.run_id != run.id {
            return Err(super::task_not_found(&task_id));
        }
        if run.phase != "running" {
            return Err(ErrorBody::new(
                codes::ORCHESTRATION_INVALID_TRANSITION,
                format!(
                    "cannot dispatch task `{}` while run `{}` is in phase `{}`",
                    task.id, run.id, run.phase
                ),
            ));
        }
        if task.circuit_broken {
            return Err(ErrorBody::new(
                codes::ORCHESTRATION_CIRCUIT_BROKEN,
                format!(
                    "task `{}` is circuit-broken after {} failures",
                    task.id, task.attempt_count
                ),
            ));
        }
        let depends_on = parse_json_vec(&task.depends_on_json);
        match task.status.as_str() {
            "ready" => {}
            "pending" => {
                for dep_id in &depends_on {
                    let dep_completed = store
                        .orchestration_task(dep_id)
                        .map_err(store_error)?
                        .is_some_and(|d| d.run_id == run.id && d.status == "completed");
                    if !dep_completed {
                        return Err(ErrorBody::new(
                            codes::ORCHESTRATION_INVALID_TRANSITION,
                            format!(
                                "cannot dispatch task `{}`: dependency `{dep_id}` is not completed",
                                task.id
                            ),
                        ));
                    }
                }
            }
            other => {
                return Err(ErrorBody::new(
                    codes::ORCHESTRATION_INVALID_TRANSITION,
                    format!("cannot dispatch task `{}` in status `{other}`", task.id),
                ));
            }
        }

        let role = explicit_role.unwrap_or_else(|| OrchestrationRole::parse(&task.role));
        if role == OrchestrationRole::Unknown {
            return Err(invalid("role must not be unknown"));
        }
        if role == OrchestrationRole::Orchestrator {
            return Err(invalid(
                "orchestrator role uses orchestration.rotate instead of orchestration.dispatch",
            ));
        }

        let effective_paths = if role.is_read_only() {
            Vec::new()
        } else if !param_owned_paths.is_empty() {
            param_owned_paths
        } else {
            normalize_owned_paths(&parse_json_vec(&task.owned_paths_json))?
        };

        let project = match &run.project_id {
            Some(pid) => store.get_project(pid).map_err(store_error)?,
            None => None,
        };
        let project_kind = project.as_ref().map(|p| p.kind);
        let project_id = project.as_ref().map(|p| p.id.clone());
        let project_path = project.as_ref().map(|p| p.path.clone());

        check_writer_conflicts(
            &profile_dir,
            store,
            &run.id,
            project_kind,
            role,
            &effective_paths,
        )?;

        let live = store
            .orchestration_live_dispatches(&run.id)
            .map_err(store_error)?;
        let run_bindings = store
            .orchestration_run_bindings(&run.id)
            .unwrap_or_default();
        let reference_session_id = live
            .iter()
            .rev()
            .find(|d| d.role == "orchestrator")
            .and_then(|d| d.session_id.clone())
            .or_else(|| run_bindings.iter().find_map(|b| b.session_id.clone()))
            .or_else(|| principal_prep.run().map(|r| r.session.clone()));

        let brief = if task.body.is_empty() {
            task.title.clone()
        } else {
            format!("{}\n{}", task.title, task.body)
        };
        let (
            kind,
            model,
            effort,
            reservation,
            routing_note,
            routing_utilization_pct,
            routing_tie_break,
        ) = match explicit_kind {
            Some(kind_name) if !kind_name.eq_ignore_ascii_case("auto") => {
                // Validate kind exists before creating worktrees or dispatches.
                let _ = agents.kinds();
                agents.declared_kind(&kind_name).map_err(ErrorBody::from)?;
                let (model, effort) = agent_routing::select_teamwork_model_and_effort(
                    agents,
                    &kind_name,
                    None,
                    role.as_str(),
                    &brief,
                    role.is_read_only(),
                    explicit_model.as_deref(),
                    explicit_effort.as_deref(),
                );
                (kind_name, model, effort, None, None, None, None)
            }
            _ => {
                let mut ignored_session_ids: HashSet<String> = live
                    .iter()
                    .filter(|d| d.role == "orchestrator")
                    .filter_map(|d| d.session_id.clone())
                    .collect();
                for binding in &run_bindings {
                    if let Some(sid) = &binding.session_id {
                        ignored_session_ids.insert(sid.clone());
                    }
                }
                if let Some(origin_sid) = &run.origin_session_id {
                    ignored_session_ids.insert(origin_sid.clone());
                }
                let already_counted: HashSet<String> = agents
                    .active_working_session_kinds()
                    .into_keys()
                    .filter(|sid| !ignored_session_ids.contains(sid))
                    .collect();
                let batch_loads = super::effective_dispatch_loads(&already_counted, &live);
                let all_dispatches = store
                    .orchestration_dispatches(&run.id, None, None)
                    .map_err(store_error)?;
                let (run_history, total_history) = run_history_kind_counts(&all_dispatches);
                let max_parallel = super::parse_config(&run.config_json)
                    .unwrap_or_default()
                    .clamped_max_parallel();
                let balance = agent_routing::TeamworkBalance {
                    max_parallel,
                    run_history,
                    rotation_seed: agent_routing::teamwork_rotation_seed(&run.id, total_history),
                    ignored_session_ids,
                };
                let fallback_kind = reference_session_id
                    .as_deref()
                    .and_then(|sid| agents.show(sid).ok())
                    .map(|s| s.kind);
                let routed = agent_routing::route_teamwork_worker_balanced(
                    agents,
                    store,
                    run.project_id.as_deref(),
                    role.as_str(),
                    &brief,
                    role.is_read_only(),
                    fallback_kind.as_deref(),
                    explicit_model.as_deref(),
                    explicit_effort.as_deref(),
                    &snapshots,
                    now_ms(),
                    &batch_loads,
                    &[],
                    !dry_run,
                    Some(&balance),
                )?;
                (
                    routed.kind,
                    routed.model,
                    routed.effort,
                    routed._reservation,
                    Some(routed.decision_note),
                    Some(routed.decision.utilization_pct),
                    routed.decision.tie_break_used,
                )
            }
        };
        let permission_mode = reference_session_id
            .as_deref()
            .and_then(|sid| agents.inherit_permission_mode_for(sid, &kind, role.is_read_only()));
        let allow_read_only_bypass = role.is_read_only()
            && reference_session_id
                .as_deref()
                .is_some_and(|sid| agents.session_is_bypass(sid));

        let milestone = match &task.milestone_id {
            Some(mid) => store.orchestration_milestone(mid).map_err(store_error)?,
            None => None,
        };
        let deps = build_dependencies(store, &run.id, &parse_json_vec(&task.depends_on_json))?;

        Ok(PreparedDispatch {
            run,
            task,
            role,
            kind,
            model,
            effort,
            routing_note,
            routing_utilization_pct,
            routing_tie_break,
            permission_mode,
            allow_read_only_bypass,
            _reservation: reservation,
            effective_paths,
            project_kind,
            project_id,
            project_path,
            milestone,
            dependencies: deps,
        })
    })
    .await?;

    let attempt = u32::try_from(prepared.task.attempt_count + 1).unwrap_or(u32::MAX);
    let preview_dispatch_id = new_id();
    let planned_prompt_path =
        preamble::prompt_path(state.profile.dir(), &prepared.run.id, &preview_dispatch_id);
    let full_prompt = preamble::render_dispatch_prompt(
        &prepared.run,
        prepared.milestone.as_ref(),
        &prepared.task,
        &preview_dispatch_id,
        prepared.role,
        attempt,
        &prepared.effective_paths,
        &prepared.dependencies,
    );
    let pointer_prompt = preamble::build_pointer_prompt(
        &planned_prompt_path,
        Some(&prepared.task.id),
        &prepared.run.id,
        &preview_dispatch_id,
        prepared.role,
    )?;

    if let Some(ref note) = prepared.routing_note {
        tracing::info!(
            run_id = %prepared.run.id,
            task_id = %prepared.task.id,
            dispatch_id = %preview_dispatch_id,
            role = %prepared.role.as_str(),
            kind = %prepared.kind,
            model = ?prepared.model,
            effort = ?prepared.effort,
            utilization_pct = ?prepared.routing_utilization_pct,
            tie_break = ?prepared.routing_tie_break,
            dry_run,
            routing_note = %note,
            "teamwork dispatch routing decision"
        );
    }

    if dry_run {
        return Ok(DispatchResult {
            request_id: request,
            repeated: false,
            dry_run: true,
            dispatch: None,
            preview: Some(DispatchPreview {
                run_id: prepared.run.id,
                task_id: prepared.task.id,
                role: prepared.role,
                kind: prepared.kind,
                model: prepared.model,
                effort: prepared.effort,
                read_only: prepared.role.is_read_only(),
                owned_paths: prepared.effective_paths,
                prompt_path: Some(preamble::display_prompt_path(&planned_prompt_path)),
                pointer_prompt: Some(pointer_prompt),
                full_prompt: preview_preamble.then_some(full_prompt),
            }),
        });
    }

    let _dispatch_reservation = prepared._reservation;
    let dispatch_id = preview_dispatch_id;
    let base_ws_id = prepared
        .run
        .base_workspace_id
        .clone()
        .ok_or_else(|| invalid("teamwork dispatch requires a run with base_workspace_id"))?;

    let (target_ws_id, target_branch, created_worker_ws_id) =
        if !prepared.role.is_read_only() && prepared.project_kind == Some(StoreProjectKind::Git) {
            let project_id = prepared
                .project_id
                .clone()
                .ok_or_else(|| invalid("git dispatch requires project_id on run"))?;
            let project_path = prepared
                .project_path
                .clone()
                .ok_or_else(|| invalid("git dispatch requires project path"))?;
            let (integration_branch, _) = ensure_integration_workspace(
                state,
                &prepared.run.id,
                &project_id,
                &project_path,
                &base_ws_id,
                prepared.run.integration_branch.clone(),
                prepared.run.integration_workspace_id.clone(),
                &prepared.run.phase,
                prepared.run.pause_reason.clone(),
            )
            .await?;

            let domain = for_mutation_in(state).await?;
            let dshort = short_id(&dispatch_id);
            let rslug = run_slug(&prepared.run.id);
            let req_ws = format!("teamwork:dispatch:{dispatch_id}");
            let base_for_parent = base_ws_id.clone();
            let created = ws_blocking(move || {
                let mut created = domain.create_workspace_once(WorkspaceCreateParams {
                    project: project_id,
                    name: format!("tw-{dshort}"),
                    branch: Some(format!("teamwork/{rslug}-{dshort}")),
                    base: Some(integration_branch),
                    existing_branch: false,
                    refresh_base: false,
                    path: None,
                    request_id: Some(req_ws),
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
            let created_ws = (!created.repeated).then(|| created.workspace.id.clone());
            if !created.repeated {
                publish_in(state, TOPIC_WORKSPACE_CREATED, &created.workspace.id);
            }
            (created.workspace.id, created.workspace.branch, created_ws)
        } else if prepared.role.is_read_only() {
            let ws = prepared
                .run
                .integration_workspace_id
                .clone()
                .unwrap_or(base_ws_id);
            (ws, None, None)
        } else {
            (base_ws_id, None, None)
        };

    if let Err(err) = preamble::write_atomic(&planned_prompt_path, &full_prompt) {
        if let Some(ws_id) = created_worker_ws_id {
            rollback_remove_workspace(state, ws_id).await;
        }
        return Err(err);
    }
    if !prepared.role.is_read_only() {
        let owned_file =
            preamble::owned_paths_file(state.profile.dir(), &prepared.run.id, &dispatch_id);
        let owned_json =
            serde_json::to_string(&prepared.effective_paths).unwrap_or_else(|_| "[]".to_owned());
        if let Err(err) = preamble::write_atomic(&owned_file, &owned_json) {
            if let Some(ws_id) = created_worker_ws_id {
                rollback_remove_workspace(state, ws_id).await;
            }
            return Err(err);
        }
    }

    let prompt_path_str = preamble::display_prompt_path(&planned_prompt_path);
    let now = now_ms();
    let row = OrchestrationDispatchRow {
        id: dispatch_id.clone(),
        run_id: prepared.run.id.clone(),
        task_id: Some(prepared.task.id.clone()),
        role: prepared.role.as_str().to_owned(),
        session_id: None,
        workspace_id: Some(target_ws_id.clone()),
        kind: prepared.kind.clone(),
        model: prepared.model.clone(),
        effort: prepared.effort.clone(),
        branch: target_branch,
        status: DispatchStatus::Starting.as_str().to_owned(),
        attempt: i64::from(attempt),
        prompt_path: prompt_path_str,
        summary: None,
        error: None,
        last_activity_at: Some(now),
        started_at: now,
        finished_at: None,
    };

    let req_create = request.clone();
    let hash_create = hash.clone();
    let create_res = blocking_with_principal(state, principal, move |store, _agents| {
        let (receipt, repeated) = apply(
            store,
            &req_create,
            method,
            &hash_create,
            OrchestrationChange::CreateDispatch(row),
        )?;
        let stored = store
            .orchestration_dispatch(receipt.subject_id.as_deref().unwrap_or_default())
            .map_err(store_error)?;
        Ok((repeated, stored))
    })
    .await;
    let (repeated, created_row) = match create_res {
        Ok(res) => res,
        Err(err) => {
            if let Some(ws_id) = created_worker_ws_id {
                rollback_remove_workspace(state, ws_id).await;
            }
            return Err(err);
        }
    };

    if repeated {
        return Ok(DispatchResult {
            request_id: request,
            repeated: true,
            dry_run: false,
            dispatch: created_row.map(dispatch_view),
            preview: None,
        });
    }

    let grant = secret_grant_for(principal);
    let mut teamwork_env = BTreeMap::new();
    teamwork_env.insert("MASSORCA_RUN_ID".to_owned(), prepared.run.id.clone());
    teamwork_env.insert("MASSORCA_TASK_ID".to_owned(), prepared.task.id.clone());
    teamwork_env.insert("MASSORCA_DISPATCH_ID".to_owned(), dispatch_id.clone());
    teamwork_env.insert(
        "MASSORCA_ROLE".to_owned(),
        prepared.role.as_str().to_owned(),
    );
    let start_params = AgentStartParams {
        account: None,
        kind: prepared.kind,
        workspace: Some(target_ws_id),
        prompt: Some(pointer_prompt),
        args: Vec::new(),
        env: BTreeMap::new(),
        read_only: prepared.role.is_read_only(),
        cols: None,
        rows: None,
        permission_mode: prepared.permission_mode,
        model: prepared.model,
        effort: prepared.effort,
        fast: None,
        trust_vendor_home: None,
        unlisted: true,
        side_question_of: None,
        wire_prompt: None,
        title: Some(format!(
            "[{}] {}",
            prepared.role.as_str(),
            prepared.task.title
        )),
        request_id: Some(format!("teamwork:dispatch:{dispatch_id}")),
    };

    let allow_read_only_bypass = prepared.allow_read_only_bypass;
    let start_res = blocking_with_principal(state, principal, move |_store, agents| {
        agents
            .start_teamwork_session(start_params, teamwork_env, grant, allow_read_only_bypass)
            .map_err(ErrorBody::from)
    })
    .await;

    let run_id_for_event = prepared.run.id.clone();
    let routing_note = prepared.routing_note;
    match start_res {
        Ok(session) => {
            let disp_id = dispatch_id.clone();
            let sid = session.id.clone();
            let settled_res = blocking_with_principal(state, principal, move |store, agents| {
                if let Some(ref note) = routing_note {
                    agents.record_run_note(&sid, note);
                }
                let ts = now_ms();
                apply(
                    store,
                    &format!("teamwork:dispatch-running:{disp_id}"),
                    method,
                    &format!("running:{disp_id}:{sid}"),
                    OrchestrationChange::UpdateDispatch {
                        dispatch_id: disp_id.clone(),
                        status: Some(DispatchStatus::Running.as_str().to_owned()),
                        session_id: Some(sid),
                        workspace_id: None,
                        branch: None,
                        prompt_path: None,
                        summary: None,
                        error: None,
                        last_activity_at: Some(ts),
                        finished_at: None,
                    },
                )?;
                let row = store
                    .orchestration_dispatch(&disp_id)
                    .map_err(store_error)?
                    .map(dispatch_view);
                Ok(row)
            })
            .await;

            let settled = match settled_res {
                Ok(row) => row,
                Err(err) => {
                    let stop_sid = session.id;
                    let _ = blocking_with_principal(state, principal, move |_store, agents| {
                        let _ = agents.stop(&stop_sid, true);
                        Ok(())
                    })
                    .await;
                    let (tripped, attempt_count) = rollback_failed_dispatch(
                        state,
                        principal,
                        &run_id_for_event,
                        prepared.role,
                        &dispatch_id,
                        &prepared.task.id,
                        created_worker_ws_id,
                        err.message.clone(),
                    )
                    .await;
                    publish_run_changed(state, &run_id_for_event);
                    if tripped {
                        let attempt_suffix =
                            attempt_count.map_or_else(String::new, |n| format!(" (attempt {n})"));
                        let wake_text = format!(
                            "[Teamwork worker_done (failed{attempt_suffix}) [CIRCUIT BREAKER] for run {run_id_for_event}]: {}",
                            err.message
                        );
                        let _ = super::wake_orchestrator(
                            state,
                            &run_id_for_event,
                            &wake_text,
                            &format!("dispatch-start-cb:{dispatch_id}"),
                        )
                        .await;
                    }
                    return Err(err);
                }
            };

            publish_run_changed(state, &run_id_for_event);
            Ok(DispatchResult {
                request_id: request,
                repeated: false,
                dry_run: false,
                dispatch: settled,
                preview: None,
            })
        }
        Err(err) => {
            let (tripped, attempt_count) = rollback_failed_dispatch(
                state,
                principal,
                &run_id_for_event,
                prepared.role,
                &dispatch_id,
                &prepared.task.id,
                created_worker_ws_id,
                err.message.clone(),
            )
            .await;
            publish_run_changed(state, &run_id_for_event);
            if tripped {
                let attempt_suffix =
                    attempt_count.map_or_else(String::new, |n| format!(" (attempt {n})"));
                let wake_text = format!(
                    "[Teamwork worker_done (failed{attempt_suffix}) [CIRCUIT BREAKER] for run {run_id_for_event}]: {}",
                    err.message
                );
                let _ = super::wake_orchestrator(
                    state,
                    &run_id_for_event,
                    &wake_text,
                    &format!("dispatch-start-cb:{dispatch_id}"),
                )
                .await;
            }
            Err(err)
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "settles failed dispatch start through circuit breaker and cleans temporary worker worktree"
)]
async fn rollback_failed_dispatch(
    state: &AppState,
    principal: &Principal,
    run_id: &str,
    role: OrchestrationRole,
    dispatch_id: &str,
    task_id: &str,
    created_worker_ws_id: Option<String>,
    msg: String,
) -> (bool, Option<i64>) {
    let run_id_owned = run_id.to_owned();
    let role_str = role.as_str().to_owned();
    let disp_id = dispatch_id.to_owned();
    let tid = task_id.to_owned();
    let outcome = blocking_with_principal(state, principal, move |store, _agents| {
        let ts = now_ms();
        let escalation_gate = OrchestrationGateRow {
            id: new_id(),
            run_id: run_id_owned.clone(),
            milestone_id: None,
            task_id: Some(tid.clone()),
            gate_type: GateType::Escalation.as_str().to_owned(),
            title: String::new(),
            body: msg.clone(),
            options_json: serde_json::to_string(&["retry", "skip", "abort"])
                .unwrap_or_else(|_| "[]".to_owned()),
            status: GateStatus::Pending.as_str().to_owned(),
            decision: None,
            resolved_by: None,
            created_at: ts,
            resolved_at: None,
        };
        let message = OrchestrationMessageRow {
            id: new_id(),
            run_id: run_id_owned,
            seq: 0,
            sender_dispatch_id: Some(disp_id.clone()),
            sender_role: role_str,
            recipient: "orchestrator".to_owned(),
            kind: MessageKind::WorkerDone.as_str().to_owned(),
            task_id: Some(tid),
            dispatch_id: Some(disp_id.clone()),
            reply_to_id: None,
            body: msg.clone(),
            delivered_at: Some(ts),
            read_at: None,
            created_at: ts,
        };
        let settled = store
            .apply_orchestration_change(
                &format!("teamwork:dispatch-start-fail:{disp_id}"),
                orchestration::WORKER_DONE,
                "",
                OrchestrationChange::WorkerDone {
                    dispatch_id: disp_id,
                    expected_session_id: None,
                    success: false,
                    summary: None,
                    error: Some(msg),
                    escalation_gate: Some(escalation_gate),
                    message: Some(message),
                },
                ts,
            )
            .map_err(store_error)?;
        if let OrchestrationOutcome::Applied(receipt) = settled {
            let detail: Value = serde_json::from_str(&receipt.detail).unwrap_or(Value::Null);
            let tripped = detail["gate_id"].as_str().is_some();
            let attempts = detail["attempt_count"].as_i64();
            return Ok((tripped, attempts));
        }
        Ok((false, None))
    })
    .await
    .unwrap_or((false, None));
    if let Some(ws_id) = created_worker_ws_id {
        rollback_remove_workspace(state, ws_id).await;
    }
    outcome
}

pub(super) async fn dispatch_list(
    ctx: RequestCtx,
    params: DispatchListParams,
) -> Result<DispatchList, ErrorBody> {
    let status = match params.status {
        Some(DispatchStatus::Unknown) => {
            let words: Vec<&str> = DispatchStatus::ALL.iter().map(|s| s.as_str()).collect();
            return Err(invalid(format!(
                "dispatch status must be one of: {}",
                words.join(", ")
            )));
        }
        Some(other) => Some(other.as_str().to_owned()),
        None => None,
    };
    let task_id = optional_text(params.task_id);
    let selector = params.selector;
    let method = orchestration::DISPATCH_LIST;
    check_selector_place_scope(&ctx, &selector, method).await?;
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let dispatches = store
            .orchestration_dispatches(&run.id, task_id.as_deref(), status.as_deref())
            .map_err(store_error)?
            .into_iter()
            .map(dispatch_view)
            .collect();
        Ok(DispatchList {
            run: run_view(run),
            dispatches,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_owned_paths_handles_dots_slashes_and_rejections() {
        assert_eq!(
            normalize_owned_paths(&["./.".to_owned()]).expect("./."),
            vec!["*"]
        );
        assert_eq!(
            normalize_owned_paths(&[".".to_owned(), "./".to_owned()]).expect("dot"),
            vec!["*"]
        );
        assert_eq!(
            normalize_owned_paths(&[
                "./src/./foo\\bar.rs".to_owned(),
                "src/foo/bar.rs".to_owned()
            ])
            .expect("dedup"),
            vec!["src/foo/bar.rs"]
        );
        for bad in [
            "",
            "   ",
            "../x",
            "src/../x",
            "/etc/passwd",
            "C:\\temp\\a",
            "a\0b",
        ] {
            assert!(
                normalize_owned_paths(&[bad.to_owned()]).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn glob_patterns_overlap_handles_globs_prefixes_and_case_sensitivity() {
        assert!(glob_patterns_overlap_with_case(
            "src/*.rs",
            "src/lib.rs",
            false
        ));
        assert!(glob_patterns_overlap_with_case(
            "crates/a/**",
            "crates/a/src/lib.rs",
            false
        ));
        assert!(!glob_patterns_overlap_with_case(
            "src/*.rs",
            "src/sub/lib.rs",
            false
        ));
        assert!(!glob_patterns_overlap_with_case(
            "src/*.ts", "src/*.rs", false
        ));
        assert!(!glob_patterns_overlap_with_case(
            "src/foo",
            "src/foobar",
            false
        ));
        assert!(glob_patterns_overlap_with_case("src/a*", "src/*b", false));
        assert!(glob_patterns_overlap_with_case(
            "src/**/a*",
            "src/sub/*b",
            false
        ));
        assert!(glob_patterns_overlap_with_case("src/a?c", "src/abc", false));
        assert!(!glob_patterns_overlap_with_case("src/a?c", "src/ab", false));
        assert!(!glob_patterns_overlap_with_case(
            "**/*.rs", "**/*.ts", false
        ));
        assert!(glob_patterns_overlap_with_case("v1.0", "v1.0/a.rs", false));

        // Case-insensitivity for Windows/macOS vs exact case for Linux.
        assert!(glob_patterns_overlap_with_case(
            "Src/Lib.rs",
            "src/lib.rs",
            true
        ));
        assert!(glob_patterns_overlap_with_case(
            "SRC/*.RS",
            "src/lib.rs",
            true
        ));
        assert!(!glob_patterns_overlap_with_case(
            "Src/Lib.rs",
            "src/lib.rs",
            false
        ));
        assert!(!glob_patterns_overlap_with_case(
            "SRC/*.RS",
            "src/lib.rs",
            false
        ));
    }

    #[test]
    fn run_history_kind_counts_skips_orchestrator_and_cancelled_dispatches() {
        let mk = |id: &str, role: &str, kind: &str, status: &str| OrchestrationDispatchRow {
            id: id.to_owned(),
            run_id: "run-1".to_owned(),
            task_id: Some("t1".to_owned()),
            role: role.to_owned(),
            session_id: None,
            workspace_id: None,
            kind: kind.to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: status.to_owned(),
            attempt: 1,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(1_000),
            started_at: 1_000,
            finished_at: None,
        };
        let dispatches = vec![
            mk("d-orch", "orchestrator", "antigravity", "running"),
            mk("d-1", "worker", "codex", "completed"),
            mk("d-2", "worker", "claude", "running"),
            mk("d-3", "auditor", "antigravity", "failed"),
            mk("d-4", "worker", "claude", "cancelled"),
            mk("d-5", "worker", "codex", "lost"),
        ];
        let (counts, total) = run_history_kind_counts(&dispatches);
        assert_eq!(total, 4);
        assert_eq!(counts.get("codex"), Some(&2));
        assert_eq!(counts.get("claude"), Some(&1));
        assert_eq!(counts.get("antigravity"), Some(&1));
    }
}
