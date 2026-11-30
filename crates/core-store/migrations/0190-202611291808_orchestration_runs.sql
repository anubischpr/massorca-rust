-- Orchestration Runs (CLI-12, decision 0190): Runs, their tasks, the coordinator terminals bound to them, and the
-- request ids of the mutations that took effect, which `orchestration.request_show` reads. A reset never removes a
-- request id, so a retried mutation never applies twice.
CREATE TABLE orchestration_runs (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE orchestration_tasks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending','ready','dispatched','completed','failed','blocked')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX orchestration_tasks_by_run ON orchestration_tasks (run_id, created_at);
CREATE TABLE orchestration_bindings (
    terminal_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    bound_at INTEGER NOT NULL
);
CREATE INDEX orchestration_bindings_by_run ON orchestration_bindings (run_id);
CREATE TABLE orchestration_requests (
    request_id TEXT PRIMARY KEY,
    method TEXT NOT NULL,
    run_id TEXT,
    subject_id TEXT,
    params_hash TEXT NOT NULL DEFAULT '',
    detail TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
