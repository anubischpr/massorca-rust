-- foreign_keys_off
ALTER TABLE orchestration_runs ADD COLUMN project_id TEXT REFERENCES projects(id) ON DELETE CASCADE;
ALTER TABLE orchestration_runs ADD COLUMN base_workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL;
CREATE INDEX idx_orchestration_runs_project ON orchestration_runs (project_id, created_at);

CREATE TABLE orchestration_bindings_new (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    terminal_id TEXT UNIQUE,
    session_id TEXT UNIQUE,
    bound_at INTEGER NOT NULL,
    CHECK(terminal_id IS NOT NULL OR session_id IS NOT NULL)
);
INSERT INTO orchestration_bindings_new (id, run_id, terminal_id, session_id, bound_at)
SELECT 'term:' || terminal_id, run_id, terminal_id, NULL, bound_at FROM orchestration_bindings;
DROP TABLE orchestration_bindings;
ALTER TABLE orchestration_bindings_new RENAME TO orchestration_bindings;
CREATE INDEX orchestration_bindings_by_run ON orchestration_bindings (run_id);
CREATE UNIQUE INDEX idx_orchestration_bindings_terminal ON orchestration_bindings (terminal_id) WHERE terminal_id IS NOT NULL;
CREATE UNIQUE INDEX idx_orchestration_bindings_session ON orchestration_bindings (session_id) WHERE session_id IS NOT NULL;
