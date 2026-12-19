use std::fs;
use std::path::{Path, PathBuf};

use massorca_core_store::{
    OrchestrationArtifactRow, OrchestrationDispatchRow, OrchestrationMilestoneRow,
    OrchestrationRunRow, OrchestrationTaskRow,
};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::orchestration::{
    MAX_POINTER_PROMPT_BYTES, OrchestrationRole, RunPhase,
};

use crate::features::teams::invalid;

pub(super) fn dispatch_dir(profile_dir: &Path, run_id: &str, dispatch_id: &str) -> PathBuf {
    profile_dir
        .join("orchestration")
        .join("runs")
        .join(run_id)
        .join("dispatches")
        .join(dispatch_id)
}

pub(super) fn prompt_path(profile_dir: &Path, run_id: &str, dispatch_id: &str) -> PathBuf {
    dispatch_dir(profile_dir, run_id, dispatch_id).join("PROMPT.md")
}

pub(super) fn owned_paths_file(profile_dir: &Path, run_id: &str, dispatch_id: &str) -> PathBuf {
    dispatch_dir(profile_dir, run_id, dispatch_id).join("owned_paths.json")
}

pub(super) fn write_atomic(path: &Path, content: &str) -> Result<(), ErrorBody> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("dispatch prompt path has no parent directory"))?;
    fs::create_dir_all(parent).map_err(|err| {
        ErrorBody::new(
            massorca_protocol::codes::INTERNAL,
            format!("failed to create directory `{}`: {err}", parent.display()),
        )
    })?;
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("prompt"),
        massorca_core_store::new_id()
    );
    let tmp_path = parent.join(tmp_name);
    fs::write(&tmp_path, content).map_err(|err| {
        ErrorBody::new(
            massorca_protocol::codes::INTERNAL,
            format!("failed to write `{}`: {err}", tmp_path.display()),
        )
    })?;
    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        ErrorBody::new(
            massorca_protocol::codes::INTERNAL,
            format!("failed to move prompt into `{}`: {err}", path.display()),
        )
    })?;
    Ok(())
}

pub(super) fn display_prompt_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
}

/// Builds a compact single-line ASCII pointer prompt strictly `< 512` bytes (`MAX_POINTER_PROMPT_BYTES`)
/// with zero control characters, safe for Windows `.cmd` shims and plain-paste agents.
pub(super) fn build_pointer_prompt(
    prompt_path: &Path,
    task_id: Option<&str>,
    run_id: &str,
    dispatch_id: &str,
    role: OrchestrationRole,
) -> Result<String, ErrorBody> {
    let path_str = display_prompt_path(prompt_path);
    if path_str.contains('"') {
        return Err(invalid(
            "pointer prompt path contains disallowed double-quote character",
        ));
    }
    let full = match task_id {
        Some(tid) => format!(
            "Read \"{path_str}\" and execute task {tid} for run {run_id} (dispatch {dispatch_id}, role {}).",
            role.as_str()
        ),
        None => format!(
            "Read \"{path_str}\" and resume run {run_id} (dispatch {dispatch_id}, role {}).",
            role.as_str()
        ),
    };
    let candidate = if full.len() < MAX_POINTER_PROMPT_BYTES {
        full
    } else if task_id.is_some() {
        format!("Read \"{path_str}\" and execute the teamwork task.")
    } else {
        format!("Read \"{path_str}\" and resume the teamwork run.")
    };

    if candidate.contains(['\r', '\n', '\0']) || candidate.bytes().any(|b| b.is_ascii_control()) {
        return Err(invalid(
            "pointer prompt contains disallowed control characters",
        ));
    }
    if candidate.len() >= MAX_POINTER_PROMPT_BYTES {
        return Err(invalid(format!(
            "pointer prompt is {} bytes (must be < {MAX_POINTER_PROMPT_BYTES})",
            candidate.len()
        )));
    }
    Ok(candidate)
}

fn role_contract(role: OrchestrationRole) -> &'static str {
    match role {
        OrchestrationRole::Orchestrator => {
            "You are the Teamwork Orchestrator. Plan milestones and task DAGs, dispatch flat workers with disjoint owned_paths, monitor inbox messages and decision gates, and call `massorca orchestration rotate` before context exhaustion. Never implement worker edits yourself."
        }
        OrchestrationRole::Explorer => {
            "You are a read-only Explorer. Inspect code, tests, and schemas without modifying workspace files, write findings as an artifact or message, and report completion with `worker-done`."
        }
        OrchestrationRole::Worker => {
            "You are a Teamwork Worker. Implement the task strictly within your assigned `owned_paths`, run targeted tests, commit or leave clean state in your assigned workspace, and finish by calling `massorca orchestration worker-done`."
        }
        OrchestrationRole::Critic => {
            "You are a read-only Critic. Challenge assumptions, inspect diffs/tests without editing workspace files, record findings via `artifact-write` / `message-send`, and finish with `worker-done`."
        }
        OrchestrationRole::Challenger => {
            "You are a read-only Challenger. Probe edge cases, concurrency, error handling, and security invariants without modifying files, and report via `worker-done`."
        }
        OrchestrationRole::Auditor => {
            "You are a read-only Milestone Auditor. Verify all milestone tasks, tests, and integration readiness against specs without modifying files, write an `audit_report` artifact, and finish with `worker-done`."
        }
        OrchestrationRole::SuccessAuditor => {
            "You are a read-only Final Success Auditor. Independently verify the end-to-end Run deliverables against ORIGINAL_REQUEST / SPEC without modifying files, write a `success_audit` artifact, and finish with `worker-done`."
        }
        OrchestrationRole::Unknown => "Execute the assigned orchestration role safely.",
    }
}

pub(super) struct DependencyContext {
    pub(super) task_id: String,
    pub(super) title: String,
    pub(super) status: String,
    pub(super) latest_summary: Option<String>,
    pub(super) artifacts: Vec<OrchestrationArtifactRow>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders complete PROMPT.md from run, milestone, task, owned paths, dependencies, and role"
)]
pub(super) fn render_dispatch_prompt(
    run: &OrchestrationRunRow,
    milestone: Option<&OrchestrationMilestoneRow>,
    task: &OrchestrationTaskRow,
    dispatch_id: &str,
    role: OrchestrationRole,
    attempt: u32,
    owned_paths: &[String],
    dependencies: &[DependencyContext],
) -> String {
    let mut out = String::new();
    out.push_str("# Teamwork Dispatch Prompt\n\n");
    if role.is_read_only() {
        out.push_str(massorca_core_agents::sessions::READ_ONLY_DELEGATION_INSTRUCTION);
        out.push_str("\n\n");
    }
    out.push_str("## Metadata\n");
    out.push_str(&format!("- Run ID: `{}`\n", run.id));
    if !run.title.is_empty() {
        out.push_str(&format!("- Run Title: {}\n", run.title));
    }
    out.push_str(&format!("- Integrity Mode: `{}`\n", run.integrity_mode));
    out.push_str(&format!("- Dispatch ID: `{dispatch_id}`\n"));
    out.push_str(&format!("- Role: `{}`\n", role.as_str()));
    out.push_str(&format!("- Read-Only: `{}`\n", role.is_read_only()));
    out.push_str(&format!("- Task ID: `{}`\n", task.id));
    out.push_str(&format!("- Task Title: {}\n", task.title));
    out.push_str(&format!(
        "- Attempt: `{attempt}` / `{}`\n",
        task.max_attempts
    ));
    if let Some(ms) = milestone {
        out.push_str(&format!(
            "- Milestone: `{}` (#{}: {})\n",
            ms.id, ms.seq, ms.title
        ));
        if !ms.goal.is_empty() {
            out.push_str(&format!("- Milestone Goal: {}\n", ms.goal));
        }
    }

    out.push_str("\n## Role Contract\n");
    out.push_str(role_contract(role));
    out.push('\n');

    out.push_str("\n## Owned Paths\n");
    if role.is_read_only() {
        out.push_str(
            "- Read-only role: do NOT modify, create, or delete workspace files or run git write commands.\n",
        );
    } else if owned_paths.is_empty() {
        out.push_str("- Exclusive single-writer scope (`*`)\n");
    } else {
        for path in owned_paths {
            out.push_str(&format!("- `{path}`\n"));
        }
    }

    out.push_str("\n## Task Specification\n");
    if task.body.trim().is_empty() {
        out.push_str(&task.title);
    } else {
        out.push_str(task.body.trim());
    }
    out.push('\n');

    if !dependencies.is_empty() {
        out.push_str("\n## Upstream Dependencies\n");
        for dep in dependencies {
            out.push_str(&format!(
                "### `{}` — {} (`{}`)\n",
                dep.task_id, dep.title, dep.status
            ));
            if let Some(summary) = &dep.latest_summary
                && !summary.trim().is_empty()
            {
                out.push_str(&format!("- Latest summary: {}\n", summary.trim()));
            }
            for art in &dep.artifacts {
                out.push_str(&format!(
                    "- Artifact `{}` (`{}` / `{}`):\n\n{}\n\n",
                    art.id, art.kind, art.name, art.content
                ));
            }
        }
    }

    out.push_str("\n## MassOrca Orchestration CLI Protocol\n");
    out.push_str(&format!(
        "- Report success when finished:\n  `massorca orchestration worker-done --dispatch {dispatch_id} --summary \"<concise verified outcome>\"`\n"
    ));
    out.push_str(&format!(
        "- Report failure if blocked:\n  `massorca orchestration worker-done --dispatch {dispatch_id} --failed --error \"<root cause>\"`\n"
    ));
    out.push_str(&format!(
        "- Message orchestrator or siblings:\n  `massorca orchestration message-send --run {} --to orchestrator --body \"<update>\"`\n",
        run.id
    ));
    out.push_str(&format!(
        "- Check incoming messages:\n  `massorca orchestration message-list --run {} --recipient {dispatch_id} --unread-only`\n",
        run.id
    ));
    out.push_str(&format!(
        "- Ask a blocking question when a product decision is needed:\n  `massorca orchestration ask --run {} \"<question>\"`\n",
        run.id
    ));
    out.push_str(&format!(
        "- Write an artifact:\n  `massorca orchestration artifact-write --run {} --task {} --dispatch {dispatch_id} --kind note --name <NAME> --content \"...\"`\n",
        run.id, task.id
    ));
    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders orchestrator rotation handoff markdown from run snapshot slices"
)]
pub(super) fn render_handoff_markdown(
    run: &OrchestrationRunRow,
    seq: usize,
    summary: Option<&str>,
    next_steps: Option<&str>,
    milestones: &[OrchestrationMilestoneRow],
    tasks: &[OrchestrationTaskRow],
    live_dispatches: &[OrchestrationDispatchRow],
    open_gates: &[massorca_core_store::OrchestrationGateRow],
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# Orchestrator Rotation Handoff (rotation-{seq})\n\n"
    ));
    out.push_str(&format!("- Run ID: `{}`\n", run.id));
    if !run.title.is_empty() {
        out.push_str(&format!("- Run Title: {}\n", run.title));
    }
    out.push_str(&format!("- Phase: `{}`\n", run.phase));
    out.push_str(&format!("- Integrity Mode: `{}`\n", run.integrity_mode));

    if let Some(summary) = summary
        && !summary.trim().is_empty()
    {
        out.push_str("\n## Summary\n");
        out.push_str(summary.trim());
        out.push('\n');
    }
    if let Some(next) = next_steps
        && !next.trim().is_empty()
    {
        out.push_str("\n## Next Steps\n");
        out.push_str(next.trim());
        out.push('\n');
    }

    out.push_str("\n## Milestones\n");
    if milestones.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for m in milestones {
            out.push_str(&format!(
                "- #{} `{}` — {} (`{}`)\n",
                m.seq, m.id, m.title, m.status
            ));
        }
    }

    out.push_str("\n## Task Board Snapshot\n");
    if tasks.is_empty() {
        out.push_str("- (no tasks)\n");
    } else {
        for t in tasks {
            out.push_str(&format!(
                "- `{}` [{}] {} (role={}, attempts={}/{})\n",
                t.id, t.status, t.title, t.role, t.attempt_count, t.max_attempts
            ));
        }
    }

    out.push_str("\n## Live Worker Dispatches\n");
    let workers: Vec<&OrchestrationDispatchRow> = live_dispatches
        .iter()
        .filter(|d| d.role != "orchestrator")
        .collect();
    if workers.is_empty() {
        out.push_str("- (no active worker dispatches)\n");
    } else {
        for d in workers {
            out.push_str(&format!(
                "- `{}` role=`{}` status=`{}` task=`{}` session=`{}`\n",
                d.id,
                d.role,
                d.status,
                d.task_id.as_deref().unwrap_or("-"),
                d.session_id.as_deref().unwrap_or("-")
            ));
        }
    }

    out.push_str("\n## Pending Decision Gates\n");
    if open_gates.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for g in open_gates {
            out.push_str(&format!("- `{}` [{}] {}\n", g.id, g.gate_type, g.title));
        }
    }
    out
}

pub(super) fn render_rotation_prompt(
    run: &OrchestrationRunRow,
    new_dispatch_id: &str,
    handoff_artifact_id: &str,
    handoff_name: &str,
    handoff_markdown: &str,
) -> String {
    let mut out = String::new();
    out.push_str("# Teamwork Orchestrator Rotation Prompt\n\n");
    out.push_str(&format!("- Run ID: `{}`\n", run.id));
    out.push_str(&format!("- New Dispatch ID: `{new_dispatch_id}`\n"));
    out.push_str(&format!(
        "- Role: `{}`\n",
        OrchestrationRole::Orchestrator.as_str()
    ));
    out.push_str(&format!(
        "- Current Phase: `{}`\n",
        RunPhase::parse(&run.phase).as_str()
    ));
    out.push_str(&format!(
        "- Handoff Artifact: `{handoff_artifact_id}` (`handoff` / `{handoff_name}`)\n\n"
    ));
    out.push_str("## Role Contract\n");
    out.push_str(role_contract(OrchestrationRole::Orchestrator));
    out.push_str("\n\n");
    out.push_str(handoff_markdown);
    out.push_str("\n## Orchestrator CLI Commands\n");
    out.push_str(&format!(
        "- Inspect full run board:\n  `massorca orchestration run-show {}`\n",
        run.id
    ));
    out.push_str(&format!(
        "- Read unread inbox messages:\n  `massorca orchestration message-list --run {} --unread-only`\n",
        run.id
    ));
    out.push_str(&format!(
        "- Dispatch next ready task:\n  `massorca orchestration dispatch --run {} --task <TASK_ID>`\n",
        run.id
    ));
    out.push_str(&format!(
        "- Rotate again before context exhaustion:\n  `massorca orchestration rotate --run {} --summary \"<handoff>\"`\n",
        run.id
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_prompt_handles_boundary_lengths_utf8_quotes_and_control_chars() {
        let short_path = Path::new("runs/r1/dispatches/d1/PROMPT.md");
        let p = build_pointer_prompt(
            short_path,
            Some("t1"),
            "r1",
            "d1",
            OrchestrationRole::Worker,
        )
        .expect("short pointer prompt");
        assert!(p.len() < MAX_POINTER_PROMPT_BYTES);
        assert!(p.contains("execute task t1 for run r1"));

        let orch_p = build_pointer_prompt(
            short_path,
            None,
            "r1",
            "d1",
            OrchestrationRole::Orchestrator,
        )
        .expect("short orchestrator pointer prompt");
        assert!(orch_p.len() < MAX_POINTER_PROMPT_BYTES);
        assert!(orch_p.contains("resume run r1"));

        // Long path (> 420 bytes) triggers fallback format which is still < 512 bytes.
        let med_dir = "a".repeat(430);
        let med_path = PathBuf::from(format!("{med_dir}/PROMPT.md"));
        let fallback = build_pointer_prompt(
            &med_path,
            Some("task-with-very-long-id"),
            "run-with-very-long-id",
            "dispatch-with-very-long-id",
            OrchestrationRole::Worker,
        )
        .expect("fallback stays < 512");
        assert!(fallback.len() < MAX_POINTER_PROMPT_BYTES);
        assert!(fallback.ends_with("and execute the teamwork task."));

        // Exact 511-byte vs 512-byte boundary on fallback ("Read \"\" and execute the teamwork task." is 38 bytes).
        let overhead = "Read \"\" and execute the teamwork task.".len();
        let exact_511_len = MAX_POINTER_PROMPT_BYTES - 1 - overhead;
        let path_511 = PathBuf::from("b".repeat(exact_511_len));
        let ok_511 =
            build_pointer_prompt(&path_511, Some("t1"), "r1", "d1", OrchestrationRole::Worker)
                .expect("511 bytes allowed");
        assert_eq!(ok_511.len(), MAX_POINTER_PROMPT_BYTES - 1);

        let path_512 = PathBuf::from("b".repeat(exact_511_len + 1));
        let err_512 =
            build_pointer_prompt(&path_512, Some("t1"), "r1", "d1", OrchestrationRole::Worker)
                .expect_err("512 bytes rejected");
        assert_eq!(
            err_512.code,
            massorca_protocol::codes::REQUEST_INVALID_PARAMS
        );

        // Multi-byte UTF-8: < 512 chars, >= 512 bytes -> rejected.
        let utf8_path = PathBuf::from("é".repeat(260));
        assert!(utf8_path.to_string_lossy().chars().count() < MAX_POINTER_PROMPT_BYTES);
        assert!(utf8_path.to_string_lossy().len() >= MAX_POINTER_PROMPT_BYTES);
        let utf8_err = build_pointer_prompt(
            &utf8_path,
            Some("t1"),
            "r1",
            "d1",
            OrchestrationRole::Worker,
        )
        .expect_err("utf8 byte count >= 512 rejected");
        assert_eq!(
            utf8_err.code,
            massorca_protocol::codes::REQUEST_INVALID_PARAMS
        );

        // Double quotes and control characters are rejected.
        for bad in [
            "dir/\"evil\"/PROMPT.md",
            "dir/line\nbreak/PROMPT.md",
            "dir/cr\rbreak/PROMPT.md",
            "dir/esc\x1b/PROMPT.md",
        ] {
            let err = build_pointer_prompt(
                Path::new(bad),
                Some("t1"),
                "r1",
                "d1",
                OrchestrationRole::Worker,
            )
            .expect_err("bad char rejected");
            assert_eq!(err.code, massorca_protocol::codes::REQUEST_INVALID_PARAMS);
        }
    }
}
