//! The text lines of the `orchestration` commands. JSON output is the protocol document itself.

use massorca_protocol::methods::orchestration::{
    OrchestrationRun, RequestReceipt, RequestState, ResetResult, RunDetails, RunMutation, RunTask,
    RunTaskMutation,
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
    match &mutation.terminal {
        Some(terminal) => lines.push(format!("bound terminal {terminal}")),
        None => lines.push("no terminal bound; pass --run to the task commands".to_owned()),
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
