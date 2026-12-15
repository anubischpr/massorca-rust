//! The orchestration commands: Runs, milestones, tasks, group messaging, decision gates, artifacts,
//! request receipts, and reset (decisions 0190 & 0259).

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

const ROLES: [&str; 7] = [
    "orchestrator",
    "explorer",
    "worker",
    "critic",
    "challenger",
    "auditor",
    "success_auditor",
];

const PHASES: [&str; 7] = [
    "planning",
    "awaiting_plan_approval",
    "running",
    "paused",
    "completed",
    "failed",
    "cancelled",
];

const MILESTONE_STATUSES: [&str; 6] = [
    "pending",
    "active",
    "verifying",
    "completed",
    "failed",
    "blocked",
];

const MESSAGE_KINDS: [&str; 7] = [
    "chat",
    "worker_done",
    "question",
    "answer",
    "handoff",
    "system",
    "alert",
];

const GATE_TYPES: [&str; 5] = [
    "plan_approval",
    "escalation",
    "merge_conflict",
    "ask",
    "success_audit",
];

const GATE_STATUSES: [&str; 5] = ["pending", "approved", "rejected", "resolved", "cancelled"];

const ARTIFACT_KINDS: [&str; 7] = [
    "plan",
    "spec",
    "handoff",
    "audit_report",
    "success_audit",
    "diff_summary",
    "note",
];

fn object(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": properties })
}

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    let text = json!({ "type": "string" });
    let integer = json!({ "type": "integer" });
    let boolean = json!({ "type": "boolean" });
    let text_array = json!({ "type": "array", "items": { "type": "string" } });
    vec![
        command(
            "orchestration.run-create",
            "Create an orchestration run and bind the calling coordinator terminal or session to it",
            "orchestration.run_create",
            object(
                &[],
                json!({
                    "title": text,
                    "terminal": text,
                    "session_id": text,
                    "project": text,
                    "workspace": text,
                    "mode": { "type": "string", "enum": ["manual", "teamwork"] },
                    "integrity_mode": { "type": "string", "enum": ["fast", "balanced", "strict"] },
                    "auto_dispatch": boolean,
                    "request_id": text
                }),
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
            "Show an orchestration run with its tasks, milestones, dispatches, gates, artifacts, and bound terminals",
            "orchestration.run_show",
            object(&["run"], json!({ "run": text })),
        ),
        command(
            "orchestration.run-phase",
            "Transition the lifecycle phase of an orchestration run",
            "orchestration.run_phase",
            object(
                &["phase"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "phase": { "type": "string", "enum": PHASES },
                    "pause_reason": { "type": "string", "enum": ["user", "quota", "gate", "circuit_breaker"] },
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.milestone-create",
            "Create a milestone in an orchestration run",
            "orchestration.milestone_create",
            object(
                &["title"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "title": text,
                    "goal": text,
                    "seq": integer,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.milestone-list",
            "List milestones of an orchestration run",
            "orchestration.milestone_list",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "status": { "type": "string", "enum": MILESTONE_STATUSES }
                }),
            ),
        ),
        command(
            "orchestration.milestone-update",
            "Update the status or checkpoint reference of a milestone",
            "orchestration.milestone_update",
            object(
                &["milestone"],
                json!({
                    "milestone": text,
                    "status": { "type": "string", "enum": MILESTONE_STATUSES },
                    "checkpoint_ref": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.task-create",
            "Create a task in an orchestration run",
            "orchestration.task_create",
            object(
                &["title"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "title": text,
                    "body": text,
                    "milestone_id": text,
                    "role": { "type": "string", "enum": ROLES },
                    "depends_on": text_array,
                    "owned_paths": text_array,
                    "max_attempts": integer,
                    "priority": integer,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.task-list",
            "List the tasks of an orchestration run, oldest first",
            "orchestration.task_list",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "milestone_id": text,
                    "status": { "type": "string", "enum": STATUSES }
                }),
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
            "orchestration.message-send",
            "Send a durable message to a dispatch, orchestrator, user, or group selector (@all, @idle, @role:, @kind:, @worktree:)",
            "orchestration.message_send",
            object(
                &["recipient", "body"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "recipient": text,
                    "kind": { "type": "string", "enum": MESSAGE_KINDS },
                    "sender_role": { "type": "string", "enum": ROLES },
                    "sender_dispatch_id": text,
                    "task_id": text,
                    "dispatch_id": text,
                    "reply_to_id": text,
                    "body": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.message-list",
            "List durable inbox messages of an orchestration run",
            "orchestration.message_list",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "recipient": text,
                    "since_seq": integer,
                    "unread_only": boolean,
                    "limit": integer
                }),
            ),
        ),
        command(
            "orchestration.message-ack",
            "Mark unread messages of an orchestration run as read",
            "orchestration.message_ack",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "recipient": text,
                    "message_ids": text_array,
                    "up_to_seq": integer,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.worker-done",
            "Report completion or failure of an active worker dispatch with session fencing",
            "orchestration.worker_done",
            object(
                &[],
                json!({
                    "dispatch_id": text,
                    "session_id": text,
                    "success": boolean,
                    "summary": text,
                    "error": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.ask",
            "Open a blocking ask gate and await a decision from the orchestrator or operator",
            "orchestration.ask",
            object(
                &["title"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "milestone_id": text,
                    "task_id": text,
                    "title": text,
                    "body": text,
                    "options": text_array,
                    "timeout_ms": integer,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.gate-create",
            "Create a decision gate on an orchestration run",
            "orchestration.gate_create",
            object(
                &["gate_type", "title"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "milestone_id": text,
                    "task_id": text,
                    "gate_type": { "type": "string", "enum": GATE_TYPES },
                    "title": text,
                    "body": text,
                    "options": text_array,
                    "pause_run": boolean,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.gate-list",
            "List decision gates of an orchestration run",
            "orchestration.gate_list",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "status": { "type": "string", "enum": GATE_STATUSES }
                }),
            ),
        ),
        command(
            "orchestration.gate-resolve",
            "Resolve a pending decision gate",
            "orchestration.gate_resolve",
            object(
                &["gate", "status"],
                json!({
                    "gate": text,
                    "status": { "type": "string", "enum": ["approved", "rejected", "resolved", "cancelled"] },
                    "decision": text,
                    "resolved_by": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.artifact-write",
            "Create or update a structured artifact on an orchestration run",
            "orchestration.artifact_write",
            object(
                &["kind", "name", "content"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "milestone_id": text,
                    "task_id": text,
                    "dispatch_id": text,
                    "kind": { "type": "string", "enum": ARTIFACT_KINDS },
                    "name": text,
                    "content": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.artifact-read",
            "Read a structured artifact by id or (kind, name)",
            "orchestration.artifact_read",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "artifact": text,
                    "kind": { "type": "string", "enum": ARTIFACT_KINDS },
                    "name": text
                }),
            ),
        ),
        command(
            "orchestration.artifact-list",
            "List structured artifacts of an orchestration run",
            "orchestration.artifact_list",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "kind": { "type": "string", "enum": ARTIFACT_KINDS },
                    "milestone_id": text
                }),
            ),
        ),
        command(
            "orchestration.dispatch",
            "Dispatch a Teamwork agent for a task with file-backed PROMPT.md and worktree/path isolation",
            "orchestration.dispatch",
            object(
                &["task"],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "task": text,
                    "role": { "type": "string", "enum": ROLES },
                    "kind": text,
                    "model": text,
                    "effort": text,
                    "owned_paths": text_array,
                    "dry_run": boolean,
                    "preview_preamble": boolean,
                    "request_id": text
                }),
            ),
        ),
        command(
            "orchestration.dispatch-list",
            "List dispatches of an orchestration run",
            "orchestration.dispatch_list",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "task_id": text,
                    "status": { "type": "string", "enum": ["starting", "running", "completed", "failed", "cancelled", "lost"] }
                }),
            ),
        ),
        command(
            "orchestration.rotate",
            "Rotate the Teamwork orchestrator with a durable handoff artifact while active workers keep running",
            "orchestration.rotate",
            object(
                &[],
                json!({
                    "run": text,
                    "terminal": text,
                    "session_id": text,
                    "summary": text,
                    "next_steps": text,
                    "kind": text,
                    "model": text,
                    "effort": text,
                    "request_id": text
                }),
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
        command(
            "teamwork.start",
            "Create and bind a Teamwork Run",
            "orchestration.run_create",
            object(
                &[],
                json!({
                    "title": text,
                    "project": text,
                    "workspace": text,
                    "integrity_mode": { "type": "string", "enum": ["fast", "balanced", "strict"] },
                    "max_parallel": integer,
                    "verification_command": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "teamwork.status",
            "Show lifecycle status and summary counts of a Teamwork Run",
            "orchestration.run_show",
            object(&["run"], json!({ "run": text })),
        ),
        command(
            "teamwork.pause",
            "Pause a Teamwork Run",
            "orchestration.run_phase",
            object(
                &["run"],
                json!({
                    "run": text,
                    "reason": { "type": "string", "enum": ["user", "quota", "gate", "circuit_breaker"] },
                    "request_id": text
                }),
            ),
        ),
        command(
            "teamwork.resume",
            "Resume a paused Teamwork Run",
            "orchestration.run_phase",
            object(&["run"], json!({ "run": text, "request_id": text })),
        ),
        command(
            "teamwork.cancel",
            "Cancel a Teamwork Run",
            "orchestration.run_phase",
            object(&["run"], json!({ "run": text, "request_id": text })),
        ),
        command(
            "teamwork.gates",
            "List Decision Gates of a Teamwork Run",
            "orchestration.gate_list",
            object(
                &["run"],
                json!({
                    "run": text,
                    "status": { "type": "string", "enum": GATE_STATUSES }
                }),
            ),
        ),
        command(
            "teamwork.approve",
            "Approve or reject a pending Teamwork Decision Gate",
            "orchestration.gate_resolve",
            object(
                &["gate"],
                json!({
                    "gate": text,
                    "reject": boolean,
                    "decision": text,
                    "resolved_by": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "teamwork.board",
            "Render the full Teamwork board for a Run",
            "orchestration.run_show",
            object(&["run"], json!({ "run": text })),
        ),
        command(
            "teamwork.rotate",
            "Rotate the Teamwork Orchestrator with a durable handoff artifact",
            "orchestration.rotate",
            object(
                &["run"],
                json!({
                    "run": text,
                    "summary": text,
                    "next_steps": text,
                    "kind": text,
                    "model": text,
                    "effort": text,
                    "request_id": text
                }),
            ),
        ),
        command(
            "teamwork.config",
            "Update Teamwork configuration on an existing Run",
            "orchestration.run_config",
            object(
                &["run"],
                json!({
                    "run": text,
                    "max_parallel": integer,
                    "verification_command": text,
                    "clear_verification_command": boolean,
                    "auto_dispatch": boolean,
                    "stall_threshold_ms": integer,
                    "quota_pause_pct": { "type": "number" },
                    "quota_resume_pct": { "type": "number" },
                    "request_id": text
                }),
            ),
        ),
    ]
}
