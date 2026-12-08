//! Unified launch intent (`agent.launch`, capability `agent-launch/1`, decision 0250): combines workspace lookup or
//! creation with starting a terminal or structured chat session and returns a structured launch receipt carrying
//! placement, mode resolution (including non-silent fallback), and initial prompt delivery details.

use massorca_core_agents::{AgentError, SecretGrant, launch as core_launch};
use massorca_core_store::TASK_WORKTREE_REQUEST_PREFIX;
use massorca_protocol::methods::agents::{
    self, AgentLaunchParams, AgentLaunchReceipt, AgentSession, AgentStartParams, BringBackPolicy,
    LaunchDeliveryReceipt, LaunchDeliveryStatus, LaunchMode, LaunchModeReceipt, LaunchPlacement,
    LaunchPlacementKind, LaunchWorkspaceCreate, PackageState,
};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::events::TOPIC_WORKSPACE_CREATED;
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams, WorkspaceSetup};
use massorca_protocol::{ErrorBody, codes};

use crate::context::RequestCtx;
use crate::features::agent_redaction::for_caller;
use crate::features::agents::{agents_for, on_agents, secret_grant};
use crate::features::first_prompt_rename;
use crate::features::workspace_domain::{blocking, for_mutation, publish, shared};
use crate::features::workspace_setup;
use crate::permission::require_run_scope;
use crate::store_blocking;

/// Handles `agent.launch` (capability `agent-launch/1`, decision 0250).
pub(super) async fn launch(
    ctx: RequestCtx,
    params: AgentLaunchParams,
) -> Result<AgentLaunchReceipt, ErrorBody> {
    validate_params(&ctx, &params).await?;

    if let Some(request_id) = params.request_id.as_deref()
        && let Some(replayed) = try_replay(&ctx, &params, request_id).await?
    {
        return Ok(replayed);
    }

    // Check kind declaration before creating a workspace so an unknown, disabled, or invalid kind leaves no orphan.
    if params.project.is_some() {
        precheck_kind(&ctx, &params.kind).await?;
    }

    let placement = resolve_or_create_workspace(&ctx, &params).await?;
    let mut warnings = placement_warnings(&placement);

    let grant = secret_grant(&ctx);
    let (start_params, prompt_len) = build_start_params(&params, placement.workspace_id());
    let (model_for_rename, prompt_for_rename) = (params.model.clone(), params.prompt.clone());

    let (session, mode_receipt) = start_with_mode(
        &ctx,
        params.mode,
        params.fallback,
        params.bring_back_policy,
        start_params,
        grant,
    )
    .await?;
    first_prompt_rename::note_started(
        &ctx.state,
        &session,
        model_for_rename,
        prompt_for_rename.as_deref(),
    );

    let placement = match placement {
        ResolvedPlacement::Selected(placement) => placement,
        ResolvedPlacement::NoProject => conversation_placement(&ctx, &session.workspace_id).await?,
    };
    if mode_receipt.fallback {
        warnings.push(mode_receipt.reason.clone());
    }
    let delivery = delivery_receipt(prompt_len, mode_receipt.actual, false);

    Ok(AgentLaunchReceipt {
        session: for_caller(&ctx, session),
        placement,
        mode: mode_receipt,
        delivery,
        replayed: false,
        warnings,
    })
}

async fn validate_params(ctx: &RequestCtx, params: &AgentLaunchParams) -> Result<(), ErrorBody> {
    if params.kind.trim().is_empty() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "kind must not be empty",
        ));
    }
    if params.mode == LaunchMode::Unknown {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "unknown launch mode",
        ));
    }
    if params.bring_back_policy == Some(BringBackPolicy::Unknown) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "unknown bring_back_policy",
        ));
    }
    if let Some(prompt) = &params.prompt {
        core_launch::check_prompt(prompt)
            .map_err(|error| ErrorBody::from(AgentError::from(error)))?;
    }
    if let Some(request_id) = params.request_id.as_deref() {
        if request_id.is_empty() {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                "request_id must not be empty",
            ));
        }
        if request_id.starts_with(TASK_WORKTREE_REQUEST_PREFIX) {
            return Err(ErrorBody::new(
                codes::WORKSPACE_REQUEST_ID_RESERVED,
                format!(
                    "request id {request_id:?} starts with {TASK_WORKTREE_REQUEST_PREFIX:?}, which only a team task's start uses"
                ),
            ));
        }
    }
    if params.create_if_missing && (params.project.is_none() || params.workspace.is_none()) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "create_if_missing requires both project and workspace",
        ));
    }
    if params.create_workspace.is_some() && params.project.is_none() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "create_workspace requires project",
        ));
    }
    if params.create_workspace.is_some() && params.workspace.is_some() && !params.create_if_missing
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "create_workspace cannot be combined with workspace unless create_if_missing is true",
        ));
    }
    if params.mode == LaunchMode::Chat
        && !params.fallback
        && let Some(name) = terminal_only_option(params)
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("{name} does not apply to a chat session"),
        ));
    }
    if ctx.principal.run().is_some() {
        let kind = params.kind.clone();
        let mode = params.permission_mode.clone();
        on_agents(ctx, move |agents| {
            agents.refuse_requested_bypass(&kind, mode.as_deref())
        })
        .await?;
    }
    Ok(())
}

fn terminal_only_option(params: &AgentLaunchParams) -> Option<&'static str> {
    if params.cols.is_some() {
        Some("cols")
    } else if params.rows.is_some() {
        Some("rows")
    } else if !params.args.is_empty() {
        Some("args")
    } else {
        None
    }
}

async fn precheck_kind(ctx: &RequestCtx, kind_id: &str) -> Result<(), ErrorBody> {
    let kind_id = kind_id.to_owned();
    on_agents(ctx, move |agents| {
        let kinds = agents.kinds();
        let Some(kind) = kinds.kinds.into_iter().find(|k| k.id == kind_id) else {
            return Err(AgentError::new(
                codes::AGENT_KIND_NOT_FOUND,
                format!("no agent kind {kind_id}"),
            ));
        };
        match kind.package.state {
            PackageState::Enabled => {}
            state => {
                let mut error = AgentError::new(
                    codes::AGENT_KIND_NOT_ENABLED,
                    format!("agent kind {kind_id} is not enabled"),
                );
                error.data = Some(serde_json::json!({
                    "kind": kind_id,
                    "package": kind.package.id,
                    "state": state,
                }));
                return Err(error);
            }
        }
        if !kind.problems.is_empty() {
            return Err(AgentError::new(
                codes::AGENT_NOT_INSTALLED,
                format!(
                    "agent kind {kind_id} is invalid: {}",
                    kind.problems.join("; ")
                ),
            ));
        }
        Ok(())
    })
    .await
}

enum ResolvedPlacement {
    Selected(LaunchPlacement),
    NoProject,
}

impl ResolvedPlacement {
    fn workspace_id(&self) -> Option<&str> {
        match self {
            Self::Selected(placement) => Some(&placement.workspace_id),
            Self::NoProject => None,
        }
    }
}

async fn resolve_or_create_workspace(
    ctx: &RequestCtx,
    params: &AgentLaunchParams,
) -> Result<ResolvedPlacement, ErrorBody> {
    match (params.workspace.as_deref(), params.project.as_deref()) {
        (Some(workspace_sel), None) => {
            let domain = shared(ctx);
            let selector = workspace_sel.to_owned();
            let workspace = blocking(move || domain.show_workspace(&selector)).await?;
            require_run_scope(
                &ctx.principal,
                agents::LAUNCH,
                Some(&workspace.id),
                Some(&workspace.project_id),
            )?;
            Ok(ResolvedPlacement::Selected(existing_placement(&workspace)))
        }
        (Some(workspace_sel), Some(project_sel)) => {
            let domain = shared(ctx);
            let project_selector = project_sel.to_owned();
            let ws_selector = workspace_sel.to_owned();
            let (project, found) = blocking(move || {
                let project = domain.show_project(&project_selector)?;
                let in_project = domain.list_workspaces(Some(&project.id))?;
                let matched = in_project
                    .into_iter()
                    .find(|ws| ws.id == ws_selector || ws.name == ws_selector)
                    .or_else(|| {
                        domain
                            .show_workspace(&ws_selector)
                            .ok()
                            .filter(|ws| ws.project_id == project.id)
                    });
                Ok((project, matched))
            })
            .await?;
            if let Some(workspace) = found {
                require_run_scope(
                    &ctx.principal,
                    agents::LAUNCH,
                    Some(&workspace.id),
                    Some(&workspace.project_id),
                )?;
                return Ok(ResolvedPlacement::Selected(existing_placement(&workspace)));
            }
            if !params.create_if_missing {
                return Err(ErrorBody::new(
                    codes::WORKSPACE_NOT_FOUND,
                    format!(
                        "no workspace named {workspace_sel:?} in project {:?}",
                        project.name
                    ),
                ));
            }
            require_run_scope(&ctx.principal, agents::LAUNCH, None, Some(&project.id))?;
            let create = params.create_workspace.clone().unwrap_or_default();
            let create = LaunchWorkspaceCreate {
                name: create.name.or_else(|| Some(workspace_sel.to_owned())),
                ..create
            };
            let placement =
                create_workspace_for_launch(ctx, &project.id, create, params.request_id.as_deref())
                    .await?;
            Ok(ResolvedPlacement::Selected(placement))
        }
        (None, Some(project_sel)) => {
            let domain = shared(ctx);
            let selector = project_sel.to_owned();
            let project = blocking(move || domain.show_project(&selector)).await?;
            require_run_scope(&ctx.principal, agents::LAUNCH, None, Some(&project.id))?;
            let create = params.create_workspace.clone().unwrap_or_default();
            let placement =
                create_workspace_for_launch(ctx, &project.id, create, params.request_id.as_deref())
                    .await?;
            Ok(ResolvedPlacement::Selected(placement))
        }
        (None, None) => {
            require_run_scope(&ctx.principal, agents::LAUNCH, None, None)?;
            Ok(ResolvedPlacement::NoProject)
        }
    }
}

fn existing_placement(workspace: &Workspace) -> LaunchPlacement {
    LaunchPlacement {
        kind: LaunchPlacementKind::Existing,
        workspace_id: workspace.id.clone(),
        workspace_name: workspace.name.clone(),
        workspace_kind: workspace.kind,
        project_id: Some(workspace.project_id.clone()),
        branch: workspace.branch.clone(),
        base_refresh: None,
        setup: None,
        reused: true,
    }
}

async fn create_workspace_for_launch(
    ctx: &RequestCtx,
    project_id: &str,
    options: LaunchWorkspaceCreate,
    request_id: Option<&str>,
) -> Result<LaunchPlacement, ErrorBody> {
    let no_setup = options.no_setup;
    let create_params = WorkspaceCreateParams {
        project: project_id.to_owned(),
        name: options.name.unwrap_or_default(),
        branch: options.branch,
        base: options.base,
        existing_branch: options.existing_branch,
        refresh_base: options.refresh_base,
        path: options.path,
        request_id: request_id.map(workspace_request_id),
        no_setup,
        unique_name: options.unique_name,
        name_generated: options.name_generated,
        in_place: options.in_place,
        startup_agent: None,
    };
    let domain = for_mutation(ctx).await?;
    let created = blocking(move || domain.create_workspace_once(create_params)).await?;
    let mut workspace = created.workspace;
    publish(ctx, TOPIC_WORKSPACE_CREATED, &workspace.id);
    if !created.repeated && !workspace.in_place {
        workspace.setup = workspace_setup::start(ctx, &workspace, no_setup).await;
    }
    Ok(LaunchPlacement {
        kind: LaunchPlacementKind::Created,
        workspace_id: workspace.id,
        workspace_name: workspace.name,
        workspace_kind: workspace.kind,
        project_id: Some(workspace.project_id),
        branch: workspace.branch,
        base_refresh: workspace.base_refresh,
        setup: workspace.setup,
        reused: created.repeated,
    })
}

async fn conversation_placement(
    ctx: &RequestCtx,
    workspace_id: &str,
) -> Result<LaunchPlacement, ErrorBody> {
    let domain = shared(ctx);
    let id = workspace_id.to_owned();
    let workspace = blocking(move || domain.show_workspace(&id)).await?;
    Ok(LaunchPlacement {
        kind: LaunchPlacementKind::Conversation,
        workspace_id: workspace.id,
        workspace_name: workspace.name,
        workspace_kind: workspace.kind,
        project_id: None,
        branch: None,
        base_refresh: None,
        setup: None,
        reused: false,
    })
}

fn placement_warnings(placement: &ResolvedPlacement) -> Vec<String> {
    let ResolvedPlacement::Selected(placement) = placement else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    if let Some(massorca_protocol::methods::workspaces::BaseRefresh::Failed { reason }) =
        &placement.base_refresh
    {
        warnings.push(format!(
            "base not refreshed, created workspace from the local copy: {reason}"
        ));
    }
    match &placement.setup {
        Some(WorkspaceSetup::Untrusted { reason, .. }) => {
            warnings.push(format!("workspace setup skipped: {reason}"));
        }
        Some(WorkspaceSetup::Failed { reason }) => {
            warnings.push(format!("workspace setup did not start: {reason}"));
        }
        _ => {}
    }
    warnings
}

fn build_start_params(
    params: &AgentLaunchParams,
    workspace_id: Option<&str>,
) -> (AgentStartParams, Option<usize>) {
    let prompt_len = params.prompt.as_ref().map(String::len);
    let start = AgentStartParams {
        workspace: workspace_id.map(str::to_owned),
        kind: params.kind.clone(),
        prompt: params.prompt.clone(),
        args: params.args.clone(),
        env: params.env.clone(),
        read_only: params.read_only,
        title: params.title.clone(),
        cols: params.cols,
        rows: params.rows,
        request_id: params.request_id.as_deref().map(agent_request_id),
        permission_mode: params.permission_mode.clone(),
        model: params.model.clone(),
        effort: params.effort.clone(),
        fast: params.fast,
        account: params.account.clone(),
        trust_vendor_home: params.trust_vendor_home,
    };
    (start, prompt_len)
}

async fn start_with_mode(
    ctx: &RequestCtx,
    preferred: LaunchMode,
    allow_fallback: bool,
    bring_back_policy: Option<BringBackPolicy>,
    mut start_params: AgentStartParams,
    grant: SecretGrant,
) -> Result<(AgentSession, LaunchModeReceipt), ErrorBody> {
    match preferred {
        LaunchMode::Terminal => {
            let session = on_agents(ctx, move |agents| {
                agents.start_with_policy(start_params, bring_back_policy, grant)
            })
            .await?;
            let actual = session.run;
            let receipt = LaunchModeReceipt {
                actual,
                preferred,
                fallback: false,
                reason_code: Some(if actual == RunType::Chat {
                    "chat_started".to_owned()
                } else {
                    "terminal_requested".to_owned()
                }),
                reason: if actual == RunType::Chat {
                    "Started as a structured chat session.".to_owned()
                } else {
                    "Started in a terminal session as requested.".to_owned()
                },
            };
            Ok((session, receipt))
        }
        LaunchMode::Chat | LaunchMode::Auto => {
            let can_fallback = preferred == LaunchMode::Auto || allow_fallback;
            if has_terminal_only_options(&start_params) {
                if !can_fallback {
                    return Err(ErrorBody::new(
                        codes::REQUEST_INVALID_PARAMS,
                        "cols, rows and args do not apply to a chat session",
                    ));
                }
                let session = on_agents(ctx, move |agents| {
                    agents.start_with_policy(start_params, bring_back_policy, grant)
                })
                .await?;
                let actual = session.run;
                let receipt = LaunchModeReceipt {
                    actual,
                    preferred,
                    fallback: actual == RunType::Terminal,
                    reason_code: Some("terminal_only_options".to_owned()),
                    reason: "Fell back to a terminal session because terminal-only arguments or dimensions were provided.".to_owned(),
                };
                return Ok((session, receipt));
            }

            let chat_attempt = on_agents(ctx, {
                let params = start_params.clone();
                move |agents| {
                    agents.start_chat_session_with_policy(params, bring_back_policy, grant)
                }
            })
            .await;

            match chat_attempt {
                Ok(session) => {
                    let actual = session.run;
                    let receipt = LaunchModeReceipt {
                        actual,
                        preferred,
                        fallback: false,
                        reason_code: Some(match preferred {
                            LaunchMode::Auto => "chat_selected".to_owned(),
                            _ => "chat_requested".to_owned(),
                        }),
                        reason: match preferred {
                            LaunchMode::Auto => {
                                "Selected structured chat because the agent kind supports it."
                                    .to_owned()
                            }
                            _ => "Started as a structured chat session as requested.".to_owned(),
                        },
                    };
                    Ok((session, receipt))
                }
                Err(error) if error.code == codes::AGENT_CHAT_UNSUPPORTED && can_fallback => {
                    start_params.args = Vec::new();
                    let kind = start_params.kind.clone();
                    let session = on_agents(ctx, move |agents| {
                        agents.start_with_policy(start_params, bring_back_policy, grant)
                    })
                    .await?;
                    let actual = session.run;
                    let receipt = LaunchModeReceipt {
                        actual,
                        preferred,
                        fallback: actual == RunType::Terminal,
                        reason_code: Some("chat_unsupported".to_owned()),
                        reason: format!(
                            "Fell back to a terminal session because kind {kind} does not support structured chat ({}).",
                            error.message
                        ),
                    };
                    Ok((session, receipt))
                }
                Err(error) => Err(error),
            }
        }
        LaunchMode::Unknown => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "unknown launch mode",
        )),
    }
}

fn has_terminal_only_options(params: &AgentStartParams) -> bool {
    params.cols.is_some() || params.rows.is_some() || !params.args.is_empty()
}

fn delivery_receipt(
    prompt_len: Option<usize>,
    actual: RunType,
    replayed: bool,
) -> LaunchDeliveryReceipt {
    let Some(bytes) = prompt_len else {
        return LaunchDeliveryReceipt {
            status: LaunchDeliveryStatus::None,
            bytes: None,
            detail: None,
        };
    };
    let bytes = Some(bytes as u64);
    if replayed {
        return LaunchDeliveryReceipt {
            status: LaunchDeliveryStatus::Unconfirmed,
            bytes,
            detail: Some(
                "replayed prior launch; the initial prompt was already submitted and is not resent"
                    .to_owned(),
            ),
        };
    }
    match actual {
        RunType::Chat => LaunchDeliveryReceipt {
            status: LaunchDeliveryStatus::SentToChat,
            bytes,
            detail: Some("sent as the opening message of the structured chat".to_owned()),
        },
        RunType::Terminal | RunType::Unknown => LaunchDeliveryReceipt {
            status: LaunchDeliveryStatus::HandedToTerminal,
            bytes,
            detail: Some("passed to the terminal agent at launch".to_owned()),
        },
    }
}

async fn try_replay(
    ctx: &RequestCtx,
    params: &AgentLaunchParams,
    request_id: &str,
) -> Result<Option<AgentLaunchReceipt>, ErrorBody> {
    let agent_req = agent_request_id(request_id);
    let existing = store_blocking::run(&ctx.state, move |store| {
        store.find_agent_session_by_request_id(&agent_req)
    })
    .await?;
    let Some(row) = existing else {
        return Ok(None);
    };

    let agents = agents_for(ctx);
    let session_id = row.id.clone();
    let session = tokio::task::spawn_blocking(move || agents.show(&session_id))
        .await
        .map_err(|error| {
            ErrorBody::new(codes::INTERNAL, format!("the agents task failed: {error}"))
        })?
        .map_err(ErrorBody::from)?;

    let domain = shared(ctx);
    let ws_id = session.workspace_id.clone();
    let workspace = blocking(move || domain.show_workspace(&ws_id)).await?;
    require_run_scope(
        &ctx.principal,
        agents::LAUNCH,
        Some(&workspace.id),
        Some(&workspace.project_id),
    )?;

    let ws_req = workspace_request_id(request_id);
    let project_id = workspace.project_id.clone();
    let workspace_id = workspace.id.clone();
    let (listed_project, created_here) = store_blocking::run(&ctx.state, move |store| {
        let listed = store.get_listed_project(&project_id)?.is_some();
        let created = store
            .find_workspace_by_request_id(&ws_req)?
            .is_some_and(|row| row.id == workspace_id);
        Ok((listed, created))
    })
    .await?;

    let placement = if !listed_project {
        LaunchPlacement {
            kind: LaunchPlacementKind::Conversation,
            workspace_id: workspace.id,
            workspace_name: workspace.name,
            workspace_kind: workspace.kind,
            project_id: None,
            branch: None,
            base_refresh: None,
            setup: None,
            reused: true,
        }
    } else {
        LaunchPlacement {
            kind: if created_here {
                LaunchPlacementKind::Created
            } else {
                LaunchPlacementKind::Existing
            },
            workspace_id: workspace.id,
            workspace_name: workspace.name,
            workspace_kind: workspace.kind,
            project_id: Some(workspace.project_id),
            branch: workspace.branch,
            base_refresh: None,
            setup: None,
            reused: true,
        }
    };
    Ok(Some(build_replay_receipt(ctx, params, session, placement)))
}

fn build_replay_receipt(
    ctx: &RequestCtx,
    params: &AgentLaunchParams,
    session: AgentSession,
    placement: LaunchPlacement,
) -> AgentLaunchReceipt {
    let actual = session.run;
    let preferred = params.mode;
    let fallback = preferred != LaunchMode::Terminal && actual == RunType::Terminal;
    let (reason_code, reason) = match (actual, fallback) {
        (RunType::Chat, _) => (
            "replayed_chat",
            "Replayed an earlier structured chat launch with the same request_id.",
        ),
        (_, true) => (
            "replayed_terminal_fallback",
            "Replayed an earlier launch with the same request_id that fell back to a terminal session.",
        ),
        _ => (
            "replayed_terminal",
            "Replayed an earlier terminal launch with the same request_id.",
        ),
    };
    let delivery = delivery_receipt(params.prompt.as_ref().map(String::len), actual, true);
    AgentLaunchReceipt {
        session: for_caller(ctx, session),
        placement,
        mode: LaunchModeReceipt {
            actual,
            preferred,
            fallback,
            reason_code: Some(reason_code.to_owned()),
            reason: reason.to_owned(),
        },
        delivery,
        replayed: true,
        warnings: Vec::new(),
    }
}

fn workspace_request_id(request: &str) -> String {
    format!("agent.launch:{request}:workspace")
}

fn agent_request_id(request: &str) -> String {
    format!("agent.launch:{request}:agent")
}
