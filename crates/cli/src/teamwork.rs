//! `massorca teamwork ...`: high-level Teamwork orchestration lifecycle, gate approval, board inspection, and rotation.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand};
use massorca_client::ClientError;
use massorca_protocol::codes;
use massorca_protocol::methods::orchestration::{
    GateListParams, GateResolveParams, GateStatus, IntegrityMode, OrchestrationMode, PauseReason,
    RotateParams, RotateResult, RunArtifact, RunConfigParams, RunCreateParams, RunDetails,
    RunDispatch, RunGate, RunMilestone, RunMutation, RunPhase, RunPhaseParams, RunRef, RunSelector,
    RunTask, TeamworkConfig,
};

use crate::connect::connect;
use crate::error::CliError;
use crate::orchestration::{
    GateStatusArg, IntegrityArg, PauseReasonArg, RequestArgs, SESSION_ENV, TERMINAL_ENV,
    call_error, terminal_for, with_recovery,
};
use crate::output::Output;
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum TeamworkCommand {
    /// Creates and binds a Teamwork Run (`mode: teamwork`).
    Start(StartArgs),
    /// Shows the lifecycle status, phase, and summary counts of a Teamwork Run.
    Status {
        /// Run id.
        run: String,
    },
    /// Pauses a Teamwork Run.
    Pause(PauseArgs),
    /// Resumes a paused Teamwork Run.
    Resume(RunPhaseActionArgs),
    /// Cancels a Teamwork Run.
    Cancel(RunPhaseActionArgs),
    /// Lists Decision Gates of a Teamwork Run.
    Gates(GatesArgs),
    /// Approves (or rejects with `--reject`) a pending Decision Gate.
    Approve(ApproveArgs),
    /// Renders the full Teamwork board: Run state, milestones, task DAG, dispatches, gates, artifacts, and unread inbox count.
    Board {
        /// Run id.
        run: String,
    },
    /// Rotates the Teamwork Orchestrator with a durable handoff artifact while active workers keep running.
    Rotate(RotateArgs),
    /// Updates Teamwork configuration (e.g. `--verification-command`, `--max-parallel`, `--auto-dispatch`) on an existing Run.
    Config(ConfigArgs),
}

#[derive(Debug, Args)]
pub struct StartArgs {
    /// What the Teamwork Run is for.
    #[arg(long, value_name = "TEXT")]
    pub title: Option<String>,
    /// Project id, name, or path for scoping the Run.
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
    /// Workspace id, name, or path for scoping the Run.
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
    /// Verification and gate strictness (`fast`, `balanced`, or `strict`).
    #[arg(long, value_enum, value_name = "INTEGRITY")]
    pub integrity_mode: Option<IntegrityArg>,
    /// Maximum concurrent worker dispatches (`1..=16`, default `3`).
    #[arg(long, value_name = "N")]
    pub max_parallel: Option<usize>,
    /// Optional verification command executed in the integration worktree after merging worker branches.
    #[arg(long, value_name = "CMD")]
    pub verification_command: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct PauseArgs {
    /// Run id.
    pub run: String,
    /// Why the Run is being paused (defaults to `user`).
    #[arg(long, value_enum, value_name = "REASON")]
    pub reason: Option<PauseReasonArg>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct RunPhaseActionArgs {
    /// Run id.
    pub run: String,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct GatesArgs {
    /// Run id.
    pub run: String,
    /// Filter by gate status.
    #[arg(long, value_enum, value_name = "STATUS")]
    pub status: Option<GateStatusArg>,
}

#[derive(Debug, Args)]
pub struct ApproveArgs {
    /// Gate id.
    pub gate: String,
    /// Reject the gate instead of approving it.
    #[arg(long)]
    pub reject: bool,
    /// Optional decision note or choice.
    #[arg(long, value_name = "TEXT")]
    pub decision: Option<String>,
    /// Optional resolver label (e.g. `user` or `orchestrator`).
    #[arg(long, value_name = "WHO")]
    pub resolved_by: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct RotateArgs {
    /// Run id.
    pub run: String,
    /// Handoff summary for the incoming Orchestrator.
    #[arg(long, value_name = "TEXT")]
    pub summary: Option<String>,
    /// Recommended next steps for the incoming Orchestrator.
    #[arg(long, value_name = "TEXT")]
    pub next_steps: Option<String>,
    /// Agent kind id for the new Orchestrator, or `auto`.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
    /// Model id override for the new Orchestrator.
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Reasoning effort override for the new Orchestrator.
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    /// Run id.
    pub run: String,
    /// Maximum concurrent worker dispatches (`1..=16`).
    #[arg(long, value_name = "N")]
    pub max_parallel: Option<usize>,
    /// Verification command executed in the integration worktree after merging worker branches.
    #[arg(long, value_name = "CMD")]
    pub verification_command: Option<String>,
    /// Clears the run's post-merge verification command.
    #[arg(long)]
    pub clear_verification_command: bool,
    /// Enables or disables automatic supervisor dispatch of ready tasks.
    #[arg(long, value_name = "BOOL")]
    pub auto_dispatch: Option<bool>,
    /// PTY silence threshold in milliseconds before stall alerts fire.
    #[arg(long, value_name = "MS")]
    pub stall_threshold_ms: Option<i64>,
    /// Utilization percentage at or above which Teamwork pauses active runs.
    #[arg(long, value_name = "PCT")]
    pub quota_pause_pct: Option<f64>,
    /// Utilization percentage below which quota-paused runs auto-resume.
    #[arg(long, value_name = "PCT")]
    pub quota_resume_pct: Option<f64>,
    #[command(flatten)]
    pub request: RequestArgs,
}

fn generated_request_id() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("tw-{nanos:x}-{:x}-{count}", std::process::id())
}

fn request_id(args: RequestArgs) -> String {
    args.request_id.unwrap_or_else(generated_request_id)
}

fn mutation_error(error: ClientError, request: &str) -> CliError {
    let error = call_error(error);
    if error.code == codes::ORCHESTRATION_MIGRATION_REQUIRED {
        return error;
    }
    with_recovery(error, request)
}

fn calling_place(target: &Target) -> (Option<String>, Option<String>) {
    let home = std::env::var("MASSORCA_HOME").ok();
    let profile = std::env::var("MASSORCA_PROFILE").ok();
    let terminal = terminal_for(
        target,
        std::env::var(TERMINAL_ENV).ok(),
        home.clone(),
        profile.clone(),
    );
    let session_id = if terminal.is_none() {
        terminal_for(target, std::env::var(SESSION_ENV).ok(), home, profile)
    } else {
        None
    };
    (terminal, session_id)
}

pub async fn execute(
    target: &Target,
    autostart: bool,
    command: TeamworkCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    match command {
        TeamworkCommand::Start(args) => {
            let request = request_id(args.request);
            let (terminal, session_id) = calling_place(target);
            let config = if args.max_parallel.is_some() || args.verification_command.is_some() {
                let mut cfg = TeamworkConfig::default();
                if let Some(max_parallel) = args.max_parallel {
                    cfg.max_parallel = max_parallel.clamp(1, 16);
                }
                if let Some(cmd) = args.verification_command {
                    let trimmed = cmd.trim();
                    if !trimmed.is_empty() {
                        cfg.verification_command = Some(trimmed.to_owned());
                    }
                }
                Some(cfg)
            } else {
                None
            };
            let params = RunCreateParams {
                title: args.title,
                terminal,
                session_id,
                project: args.project,
                workspace: args.workspace,
                mode: Some(OrchestrationMode::Teamwork),
                integrity_mode: args.integrity_mode.map(IntegrityMode::from),
                config,
                auto_dispatch: None,
                request_id: Some(request.clone()),
            };
            let created = client
                .orchestration_run_create(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&created, &run_mutation_lines(&created, "started"));
        }
        TeamworkCommand::Status { run } => {
            let details = client
                .orchestration_run_show(&RunRef { run })
                .await
                .map_err(call_error)?;
            output.success(&details, &status_lines(&details));
        }
        TeamworkCommand::Pause(args) => {
            let request = request_id(args.request);
            let params = RunPhaseParams {
                selector: RunSelector {
                    run: Some(args.run),
                    ..Default::default()
                },
                phase: RunPhase::Paused,
                pause_reason: args.reason.map(PauseReason::from),
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_run_phase(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &run_mutation_lines(&updated, "paused"));
        }
        TeamworkCommand::Resume(args) => {
            let request = request_id(args.request);
            let params = RunPhaseParams {
                selector: RunSelector {
                    run: Some(args.run),
                    ..Default::default()
                },
                phase: RunPhase::Running,
                pause_reason: None,
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_run_phase(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &run_mutation_lines(&updated, "resumed"));
        }
        TeamworkCommand::Cancel(args) => {
            let request = request_id(args.request);
            let params = RunPhaseParams {
                selector: RunSelector {
                    run: Some(args.run),
                    ..Default::default()
                },
                phase: RunPhase::Cancelled,
                pause_reason: None,
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_run_phase(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &run_mutation_lines(&updated, "cancelled"));
        }
        TeamworkCommand::Gates(args) => {
            let params = GateListParams {
                selector: RunSelector {
                    run: Some(args.run),
                    ..Default::default()
                },
                status: args.status.map(GateStatus::from),
            };
            let list = client
                .orchestration_gate_list(&params)
                .await
                .map_err(call_error)?;
            let lines = if list.gates.is_empty() {
                vec!["no gates".to_owned()]
            } else {
                list.gates.iter().map(gate_line).collect()
            };
            output.success(&list, &lines);
        }
        TeamworkCommand::Approve(args) => {
            let request = request_id(args.request);
            let status = if args.reject {
                GateStatus::Rejected
            } else {
                GateStatus::Approved
            };
            let params = GateResolveParams {
                gate: args.gate,
                status,
                decision: args.decision,
                resolved_by: args.resolved_by,
                request_id: Some(request.clone()),
            };
            let resolved = client
                .orchestration_gate_resolve(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            let verb = if args.reject { "rejected" } else { "approved" };
            let lines = match &resolved.gate {
                Some(gate) => vec![format!(
                    "{verb} gate {} ({}): {}",
                    gate.title,
                    gate.id,
                    gate.status.as_str()
                )],
                None => vec![format!("{verb} gate")],
            };
            output.success(&resolved, &lines);
        }
        TeamworkCommand::Board { run } => {
            let details = client
                .orchestration_run_show(&RunRef { run })
                .await
                .map_err(call_error)?;
            output.success(&details, &board_lines(&details));
        }
        TeamworkCommand::Rotate(args) => {
            let request = request_id(args.request);
            let params = RotateParams {
                selector: RunSelector {
                    run: Some(args.run),
                    ..Default::default()
                },
                summary: args.summary,
                next_steps: args.next_steps,
                kind: args.kind,
                model: args.model,
                effort: args.effort,
                request_id: Some(request.clone()),
            };
            let rotated = client
                .orchestration_rotate(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&rotated, &rotate_lines(&rotated));
        }
        TeamworkCommand::Config(args) => {
            let request = request_id(args.request);
            let params = RunConfigParams {
                selector: RunSelector {
                    run: Some(args.run),
                    ..Default::default()
                },
                config: None,
                max_parallel: args.max_parallel,
                stall_threshold_ms: args.stall_threshold_ms,
                ask_timeout_ms: None,
                quota_pause_pct: args.quota_pause_pct,
                quota_resume_pct: args.quota_resume_pct,
                verification_command: args.verification_command,
                clear_verification_command: args.clear_verification_command,
                auto_dispatch: args.auto_dispatch,
                request_id: Some(request.clone()),
            };
            let updated = client
                .orchestration_run_config(&params)
                .await
                .map_err(|error| mutation_error(error, &request))?;
            output.success(&updated, &run_mutation_lines(&updated, "configured"));
        }
    }
    Ok(())
}

fn title_of(title: &str) -> &str {
    if title.is_empty() {
        "(untitled)"
    } else {
        title
    }
}

fn run_mutation_lines(mutation: &RunMutation, verb: &str) -> Vec<String> {
    let mut lines = Vec::new();
    match &mutation.run {
        Some(run) => {
            let phase = run.phase.map(RunPhase::as_str).unwrap_or("unknown");
            lines.push(format!(
                "{verb} teamwork run {} ({}) [phase={phase}]",
                run.id,
                title_of(&run.title)
            ));
        }
        None => lines.push(format!("{verb} teamwork run")),
    }
    if let Some(terminal) = &mutation.terminal {
        lines.push(format!("bound terminal {terminal}"));
    } else if let Some(session) = &mutation.session_id {
        lines.push(format!("bound session {session}"));
    }
    if mutation.repeated {
        lines.push(format!(
            "request {} had already taken effect; nothing changed",
            mutation.request_id
        ));
    }
    lines
}

fn status_lines(details: &RunDetails) -> Vec<String> {
    let run = &details.run;
    let mode = run.mode.map(OrchestrationMode::as_str).unwrap_or("manual");
    let phase = run.phase.map(RunPhase::as_str).unwrap_or("unknown");
    let integrity = run
        .integrity_mode
        .map(IntegrityMode::as_str)
        .unwrap_or("balanced");
    let mut lines = vec![
        format!("id: {}", run.id),
        format!("title: {}", title_of(&run.title)),
        format!("mode: {mode}  phase: {phase}  integrity: {integrity}"),
    ];
    if let Some(reason) = run.pause_reason {
        lines.push(format!("pause_reason: {}", reason.as_str()));
    }
    if let Some(branch) = &run.integration_branch {
        lines.push(format!("integration_branch: {branch}"));
    }
    let pending_gates = details
        .gates
        .iter()
        .filter(|g| g.status == GateStatus::Pending)
        .count();
    lines.push(format!(
        "milestones: {}  tasks: {}  dispatches: {}  pending_gates: {}  artifacts: {}  unread_messages: {}",
        details.milestones.len(),
        details.tasks.len(),
        details.dispatches.len(),
        pending_gates,
        details.artifacts.len(),
        details.unread_messages
    ));
    lines
}

fn board_lines(details: &RunDetails) -> Vec<String> {
    let mut lines = status_lines(details);
    if !details.milestones.is_empty() {
        lines.push("milestones:".to_owned());
        lines.extend(
            details
                .milestones
                .iter()
                .map(|m| format!("  {}", milestone_line(m))),
        );
    }
    if !details.tasks.is_empty() {
        lines.push("tasks:".to_owned());
        lines.extend(details.tasks.iter().map(|t| format!("  {}", task_line(t))));
    }
    if !details.dispatches.is_empty() {
        lines.push("dispatches:".to_owned());
        lines.extend(
            details
                .dispatches
                .iter()
                .map(|d| format!("  {}", dispatch_line(d))),
        );
    }
    if !details.gates.is_empty() {
        lines.push("gates:".to_owned());
        lines.extend(details.gates.iter().map(|g| format!("  {}", gate_line(g))));
    }
    if !details.artifacts.is_empty() {
        lines.push("artifacts:".to_owned());
        lines.extend(
            details
                .artifacts
                .iter()
                .map(|a| format!("  {}", artifact_line(a))),
        );
    }
    lines
}

fn milestone_line(m: &RunMilestone) -> String {
    let chk = m
        .checkpoint_ref
        .as_deref()
        .map(|r| format!("\tref={r}"))
        .unwrap_or_default();
    format!(
        "{}\t#{}\t{}\t{}{chk}",
        m.id,
        m.seq,
        m.status.as_str(),
        m.title
    )
}

fn task_line(t: &RunTask) -> String {
    let role = t.role.map(|r| r.as_str()).unwrap_or("worker");
    let paths = if t.owned_paths.is_empty() {
        "-".to_owned()
    } else {
        t.owned_paths.join(",")
    };
    format!(
        "{}\t{}\t{}\tattempts={}/{}\tpaths={}\t{}",
        t.id,
        role,
        t.status.as_str(),
        t.attempt_count,
        t.max_attempts,
        paths,
        t.title
    )
}

fn dispatch_line(d: &RunDispatch) -> String {
    format!(
        "{}\t{}\t{}\t{}\ttask={}\tsession={}",
        d.id,
        d.role.as_str(),
        d.status.as_str(),
        d.kind,
        d.task_id.as_deref().unwrap_or("-"),
        d.session_id.as_deref().unwrap_or("-")
    )
}

fn gate_line(g: &RunGate) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        g.id,
        g.gate_type.as_str(),
        g.status.as_str(),
        g.title
    )
}

fn artifact_line(a: &RunArtifact) -> String {
    format!("{}\t{}\t{}", a.id, a.kind.as_str(), a.name)
}

fn rotate_lines(result: &RotateResult) -> Vec<String> {
    let mut lines = vec![format!(
        "rotated orchestrator in run {}: new dispatch {} (kind={}, status={})",
        result.run.id,
        result.new_dispatch.id,
        result.new_dispatch.kind,
        result.new_dispatch.status.as_str()
    )];
    if let Some(prev) = &result.previous_dispatch_id {
        lines.push(format!("retired previous orchestrator dispatch {prev}"));
    }
    if let Some(handoff) = &result.handoff_artifact {
        lines.push(format!(
            "wrote handoff artifact {} ({})",
            handoff.id, handoff.name
        ));
    }
    if let Some(sid) = &result.new_dispatch.session_id {
        lines.push(format!("session: {sid}"));
    }
    if result.repeated {
        lines.push(format!(
            "request {} had already taken effect; nothing changed",
            result.request_id
        ));
    }
    lines
}
