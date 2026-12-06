-- Imported external agent sessions (decision 0246, HIST-18): source history id and per-workspace deduplication.
ALTER TABLE agent_sessions ADD COLUMN imported_from TEXT;
CREATE UNIQUE INDEX agent_sessions_imported_from
    ON agent_sessions(workspace_id, imported_from)
    WHERE imported_from IS NOT NULL;
