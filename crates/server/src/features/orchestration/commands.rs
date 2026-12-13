//! The orchestration commands: Runs, their tasks, request receipts and reset (CLI-12, decision 0190). The retired
//! `coordinator-start` and `coordinator-stop` make no request, so they have no descriptor.

use serde_json::{Value, json};

use crate::commands::{CommandDescriptor, command, no_args};

const STATUSES: [&str; 6] = [
    "pending",
    "ready",
    "dispatched",
    "completed",
    "failed",
    "blocked",
];

fn object(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": properties })
}

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    let text = json!({ "type": "string" });
    vec![
        command(
            "orchestration.run-create",
            "Create an orchestration run and bind the calling coordinator terminal or session to it",
            "orchestration.run_create",
            object(
                &[],
                json!({ "title": text, "terminal": text, "session_id": text, "project": text, "workspace": text, "request_id": text }),
            ),
        ),
        command(
            "orchestration.run-use",
            "Bind the calling coordinator terminal or session to an existing orchestration run",
            "orchestration.run_use",
            object(
                &["run"],
                json!({ "run": text, "terminal": text, "session_id": text, "request_id": text }),
            ),
        ),
        command(
            "orchestration.run-current",
            "Show the orchestration run the calling terminal or session is bound to",
            "orchestration.run_current",
            object(&[], json!({ "terminal": text, "session_id": text })),
        ),
        command(
            "orchestration.run-list",
            "List orchestration runs, oldest first",
            "orchestration.run_list",
            no_args(),
        ),
        command(
            "orchestration.run-show",
            "Show an orchestration run with its tasks and bound terminals",
            "orchestration.run_show",
            object(&["run"], json!({ "run": text })),
        ),
        command(
            "orchestration.task-create",
            "Create a pending task in an orchestration run",
            "orchestration.task_create",
            object(
                &["title"],
                json!({ "run": text, "terminal": text, "session_id": text, "title": text, "body": text, "request_id": text }),
            ),
        ),
        command(
            "orchestration.task-list",
            "List the tasks of an orchestration run, oldest first",
            "orchestration.task_list",
            object(
                &[],
                json!({ "run": text, "terminal": text, "session_id": text, "status": { "type": "string", "enum": STATUSES } }),
            ),
        ),
        command(
            "orchestration.task-update",
            "Change the status of an orchestration task",
            "orchestration.task_update",
            object(
                &["task", "status"],
                json!({ "task": text, "status": { "type": "string", "enum": STATUSES }, "request_id": text }),
            ),
        ),
        command(
            "orchestration.request-show",
            "Show whether an orchestration mutation with this request id took effect",
            "orchestration.request_show",
            object(&["request_id"], json!({ "request_id": text })),
        ),
        command(
            "orchestration.reset",
            "Clear one orchestration state scope: all, tasks or messages",
            "orchestration.reset",
            object(
                &["scope"],
                json!({ "scope": { "type": "string", "enum": ["all", "tasks", "messages"] }, "request_id": text }),
            ),
        ),
    ]
}
