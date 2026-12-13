-- Teamwork M1 (ADR 0259): Teamwork run lifecycle, milestones, task DAG/ownership/circuit-breaker,
-- flat dispatches, inbox messages, decision gates, and structured artifacts.

ALTER TABLE orchestration_runs ADD COLUMN mode TEXT NOT NULL DEFAULT 'manual'
    CHECK(mode IN ('manual','teamwork'));
ALTER TABLE orchestration_runs ADD COLUMN phase TEXT NOT NULL DEFAULT 'running'
    CHECK(phase IN ('planning','awaiting_plan_approval','running','paused','completed','failed','cancelled'));
ALTER TABLE orchestration_runs ADD COLUMN pause_reason TEXT
    CHECK(pause_reason IS NULL OR pause_reason IN ('user','quota','gate','circuit_breaker'));
ALTER TABLE orchestration_runs ADD COLUMN integrity_mode TEXT NOT NULL DEFAULT 'balanced'
    CHECK(integrity_mode IN ('fast','balanced','strict'));
ALTER TABLE orchestration_runs ADD COLUMN integration_branch TEXT;
ALTER TABLE orchestration_runs ADD COLUMN integration_workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL;
ALTER TABLE orchestration_runs ADD COLUMN config_json TEXT NOT NULL DEFAULT '{}';

CREATE INDEX idx_orchestration_runs_phase ON orchestration_runs (mode, phase, created_at);

CREATE TABLE orchestration_milestones (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    title TEXT NOT NULL,
    goal TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending','active','verifying','completed','failed','blocked')),
    checkpoint_ref TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(run_id, seq)
);
CREATE INDEX idx_orchestration_milestones_run ON orchestration_milestones (run_id, seq);

ALTER TABLE orchestration_tasks ADD COLUMN milestone_id TEXT REFERENCES orchestration_milestones(id) ON DELETE SET NULL;
ALTER TABLE orchestration_tasks ADD COLUMN role TEXT NOT NULL DEFAULT 'worker'
    CHECK(role IN ('orchestrator','explorer','worker','critic','challenger','auditor','success_auditor'));
ALTER TABLE orchestration_tasks ADD COLUMN depends_on_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE orchestration_tasks ADD COLUMN owned_paths_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE orchestration_tasks ADD COLUMN attempt_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE orchestration_tasks ADD COLUMN max_attempts INTEGER NOT NULL DEFAULT 3;
ALTER TABLE orchestration_tasks ADD COLUMN circuit_broken INTEGER NOT NULL DEFAULT 0 CHECK(circuit_broken IN (0,1));
ALTER TABLE orchestration_tasks ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;

CREATE INDEX idx_orchestration_tasks_milestone ON orchestration_tasks (run_id, milestone_id, status, priority DESC, created_at);

CREATE TABLE orchestration_dispatches (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    task_id TEXT REFERENCES orchestration_tasks(id) ON DELETE CASCADE,
    role TEXT NOT NULL
        CHECK(role IN ('orchestrator','explorer','worker','critic','challenger','auditor','success_auditor')),
    session_id TEXT UNIQUE REFERENCES agent_sessions(id) ON DELETE SET NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    kind TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    branch TEXT,
    status TEXT NOT NULL DEFAULT 'starting'
        CHECK(status IN ('starting','running','completed','failed','cancelled','lost')),
    attempt INTEGER NOT NULL DEFAULT 1,
    prompt_path TEXT NOT NULL DEFAULT '',
    summary TEXT,
    error TEXT,
    last_activity_at INTEGER,
    started_at INTEGER NOT NULL,
    finished_at INTEGER
);
CREATE INDEX idx_orchestration_dispatches_run ON orchestration_dispatches (run_id, status, started_at);
CREATE INDEX idx_orchestration_dispatches_task ON orchestration_dispatches (task_id, started_at);
CREATE INDEX idx_orchestration_dispatches_session ON orchestration_dispatches (session_id) WHERE session_id IS NOT NULL;

CREATE TABLE orchestration_messages (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    sender_dispatch_id TEXT REFERENCES orchestration_dispatches(id) ON DELETE SET NULL,
    sender_role TEXT NOT NULL,
    recipient TEXT NOT NULL,
    kind TEXT NOT NULL
        CHECK(kind IN ('chat','worker_done','question','answer','handoff','system','alert')),
    task_id TEXT REFERENCES orchestration_tasks(id) ON DELETE SET NULL,
    dispatch_id TEXT REFERENCES orchestration_dispatches(id) ON DELETE SET NULL,
    reply_to_id TEXT REFERENCES orchestration_messages(id) ON DELETE SET NULL,
    body TEXT NOT NULL,
    delivered_at INTEGER,
    read_at INTEGER,
    created_at INTEGER NOT NULL,
    UNIQUE(run_id, seq)
);
CREATE INDEX idx_orchestration_messages_run ON orchestration_messages (run_id, seq);
CREATE INDEX idx_orchestration_messages_unread ON orchestration_messages (run_id, recipient, read_at) WHERE read_at IS NULL;

CREATE TABLE orchestration_gates (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    milestone_id TEXT REFERENCES orchestration_milestones(id) ON DELETE SET NULL,
    task_id TEXT REFERENCES orchestration_tasks(id) ON DELETE SET NULL,
    gate_type TEXT NOT NULL
        CHECK(gate_type IN ('plan_approval','escalation','merge_conflict','ask','success_audit')),
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    options_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending','approved','rejected','resolved','cancelled')),
    decision TEXT,
    resolved_by TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
CREATE INDEX idx_orchestration_gates_run ON orchestration_gates (run_id, status, created_at);

CREATE TABLE orchestration_artifacts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    milestone_id TEXT REFERENCES orchestration_milestones(id) ON DELETE SET NULL,
    task_id TEXT REFERENCES orchestration_tasks(id) ON DELETE SET NULL,
    dispatch_id TEXT REFERENCES orchestration_dispatches(id) ON DELETE SET NULL,
    kind TEXT NOT NULL
        CHECK(kind IN ('plan','spec','handoff','audit_report','success_audit','diff_summary','note')),
    name TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(run_id, kind, name)
);
CREATE INDEX idx_orchestration_artifacts_run ON orchestration_artifacts (run_id, kind, created_at);
