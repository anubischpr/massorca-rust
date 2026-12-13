//! The text lines of the `orchestration` commands. JSON output is the protocol document itself.

use massorca_protocol::methods::orchestration::{
    ArtifactMutation, AskResult, GateMutation, MessageAckResult, MessageSendResult,
    MilestoneMutation, OrchestrationRun, RequestReceipt, RequestState, ResetResult, RunArtifact,
    RunDetails, RunGate, RunMessage, RunMilestone, RunMutation, RunTask, RunTaskMutation,
    WorkerDoneResult,
};

fn title_of(run: &OrchestrationRun) -> &str {
    if run.title.is_empty() {
        "(untitled)"
    } else {
        &run.title
    }
}

/// A repeated request whose record a reset has removed since.
const GONE: &str = "the request had taken effect, but a reset has removed its record since";

/// `<id>\t<title>`.
pub fn run_line(run: &OrchestrationRun) -> String {
    format!("{}\t{}", run.id, title_of(run))
}

/// `created run <id> (<title>)`, then the binding, and a note when a repeated request id changed nothing.
pub fn run_mutation(mutation: &RunMutation, verb: &str) -> Vec<String> {
    let first = match &mutation.run {
        Some(run) => format!("{verb} run {} ({})", run.id, title_of(run)),
        None => GONE.to_owned(),
    };
    let mut lines = vec![first];
    match (&mutation.terminal, &mutation.session_id) {
        (Some(terminal), _) => lines.push(format!("bound terminal {terminal}")),
        (None, Some(session)) => lines.push(format!("bound session {session}")),
        (None, None) => lines.push("no terminal bound; pass --run to the task commands".to_owned()),
    }
    lines.extend(repeated_note(mutation.repeated, &mutation.request_id));
    lines
}

/// `<id>\t<status>\t<title>`.
pub fn task_line(task: &RunTask) -> String {
    format!("{}\t{}\t{}", task.id, task.status.as_str(), task.title)
}

pub fn task_mutation(mutation: &RunTaskMutation, verb: &str) -> String {
    let line = match &mutation.task {
        Some(task) => format!(
            "{verb} task {} ({}) in run {}: {}",
            task.title,
            task.id,
            task.run_id,
            task.status.as_str()
        ),
        None => GONE.to_owned(),
    };
    match repeated_note(mutation.repeated, &mutation.request_id) {
        Some(note) => format!("{line}; {note}"),
        None => line,
    }
}

fn repeated_note(repeated: bool, request: &str) -> Option<String> {
    repeated.then(|| format!("request {request} had already taken effect; nothing changed"))
}

pub fn run_details(details: &RunDetails) -> Vec<String> {
    let mut lines = vec![
        format!("id: {}", details.run.id),
        format!("title: {}", title_of(&details.run)),
        format!(
            "terminals: {}",
            if details.terminals.is_empty() {
                "none".to_owned()
            } else {
                details.terminals.join(", ")
            }
        ),
    ];
    if details.tasks.is_empty() {
        lines.push("tasks: none".to_owned());
    } else {
        lines.push("tasks:".to_owned());
        lines.extend(
            details
                .tasks
                .iter()
                .map(|task| format!("  {}", task_line(task))),
        );
    }
    lines
}

pub fn receipt_lines(receipt: &RequestReceipt) -> Vec<String> {
    match receipt.state {
        RequestState::Applied => vec![format!(
            "request {} took effect: {} on {}",
            receipt.request_id,
            receipt.method.as_deref().unwrap_or("?"),
            receipt.subject_id.as_deref().unwrap_or("(all)")
        )],
        _ => vec![format!(
            "request {} is unknown: it did not take effect; retrying with the same request id is safe",
            receipt.request_id
        )],
    }
}

pub fn reset_lines(reset: &ResetResult) -> Vec<String> {
    let mut lines = vec![format!(
        "cleared {} runs, {} tasks, {} messages",
        reset.cleared.runs, reset.cleared.tasks, reset.cleared.messages
    )];
    lines.extend(repeated_note(reset.repeated, &reset.request_id));
    lines
}

pub fn milestone_line(milestone: &RunMilestone) -> String {
    format!(
        "{}\t#{}\t{}\t{}",
        milestone.id,
        milestone.seq,
        milestone.status.as_str(),
        milestone.title
    )
}

pub fn milestone_mutation(mutation: &MilestoneMutation, verb: &str) -> String {
    let line = match &mutation.milestone {
        Some(m) => format!(
            "{verb} milestone {} ({}) in run {}: {}",
            m.title,
            m.id,
            m.run_id,
            m.status.as_str()
        ),
        None => GONE.to_owned(),
    };
    match repeated_note(mutation.repeated, &mutation.request_id) {
        Some(note) => format!("{line}; {note}"),
        None => line,
    }
}

pub fn message_line(message: &RunMessage) -> String {
    let read_state = if message.read_at_ms.is_some() {
        "read"
    } else {
        "unread"
    };
    format!(
        "#{}\t{}\t{} -> {}\t{}\t{}\t{}",
        message.seq,
        message.id,
        message.sender_role,
        message.recipient,
        message.kind.as_str(),
        read_state,
        message.body
    )
}

pub fn message_send_lines(result: &MessageSendResult) -> Vec<String> {
    let mut lines = if result.messages.is_empty() {
        vec!["no messages delivered".to_owned()]
    } else {
        let mut out = vec![format!(
            "sent {} message(s) to {}{}",
            result.messages.len(),
            result.recipients.join(", "),
            if result.woke_orchestrator {
                " (woke orchestrator)"
            } else {
                ""
            }
        )];
        out.extend(result.messages.iter().map(message_line));
        out
    };
    lines.extend(repeated_note(result.repeated, &result.request_id));
    lines
}

pub fn message_ack_lines(result: &MessageAckResult) -> Vec<String> {
    let mut lines = vec![format!("acknowledged {} message(s)", result.acked)];
    lines.extend(repeated_note(result.repeated, &result.request_id));
    lines
}

pub fn worker_done_lines(result: &WorkerDoneResult) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(dispatch) = &result.dispatch {
        lines.push(format!(
            "dispatch {} finished with status {}",
            dispatch.id,
            dispatch.status.as_str()
        ));
    }
    if let Some(task) = &result.task {
        lines.push(format!("task {} is now {}", task.id, task.status.as_str()));
    }
    if let Some(gate) = &result.gate {
        lines.push(format!("opened gate {} ({})", gate.id, gate.title));
    }
    if lines.is_empty() {
        lines.push(GONE.to_owned());
    }
    lines.extend(repeated_note(result.repeated, &result.request_id));
    lines
}

pub fn gate_line(gate: &RunGate) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        gate.id,
        gate.gate_type.as_str(),
        gate.status.as_str(),
        gate.title
    )
}

pub fn gate_mutation(mutation: &GateMutation, verb: &str) -> String {
    let line = match &mutation.gate {
        Some(gate) => format!(
            "{verb} gate {} ({}): {}",
            gate.title,
            gate.id,
            gate.status.as_str()
        ),
        None => GONE.to_owned(),
    };
    match repeated_note(mutation.repeated, &mutation.request_id) {
        Some(note) => format!("{line}; {note}"),
        None => line,
    }
}

pub fn ask_lines(result: &AskResult) -> Vec<String> {
    let mut lines = vec![format!(
        "gate {} resolved with status {}{}",
        result.gate.id,
        result.gate.status.as_str(),
        result
            .decision
            .as_deref()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default()
    )];
    lines.extend(repeated_note(result.repeated, &result.request_id));
    lines
}

pub fn artifact_line(artifact: &RunArtifact) -> String {
    format!(
        "{}\t{}\t{}",
        artifact.id,
        artifact.kind.as_str(),
        artifact.name
    )
}

pub fn artifact_mutation(mutation: &ArtifactMutation, verb: &str) -> String {
    let line = match &mutation.artifact {
        Some(artifact) => format!(
            "{verb} artifact {} ({}:{}) in run {}",
            artifact.id,
            artifact.kind.as_str(),
            artifact.name,
            artifact.run_id
        ),
        None => GONE.to_owned(),
    };
    match repeated_note(mutation.repeated, &mutation.request_id) {
        Some(note) => format!("{line}; {note}"),
        None => line,
    }
}

pub fn artifact_read_lines(artifact: &RunArtifact) -> Vec<String> {
    vec![
        format!(
            "artifact {} ({}:{})",
            artifact.id,
            artifact.kind.as_str(),
            artifact.name
        ),
        artifact.content.clone(),
    ]
}
