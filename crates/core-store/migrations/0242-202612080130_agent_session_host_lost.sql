-- foreign_keys_off
-- Allow `host_lost` in agent_sessions.exit_reason for terminal-host loss fallback (I5-6).
CREATE TABLE agent_sessions_new (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES agent_sessions(id) ON DELETE SET NULL,
    title TEXT,
    read_only INTEGER NOT NULL,
    agent_ref TEXT,
    terminal_id TEXT,
    request_id TEXT UNIQUE,
    created_at INTEGER NOT NULL,
    exit_code INTEGER,
    exit_signal TEXT,
    exit_reason TEXT CHECK(exit_reason IN ('exited','killed','service_stopped','host_lost')),
    exited_at INTEGER,
    activity TEXT CHECK(activity IN ('working','waiting','idle','done')),
    activity_outcome TEXT CHECK(activity_outcome IN ('success','failure','cancelled','interrupted')),
    activity_source TEXT CHECK(activity_source IN ('hook','process','output')),
    activity_at INTEGER,
    result TEXT,
    brought_back_at INTEGER,
    holds_secrets INTEGER NOT NULL DEFAULT 0 CHECK(holds_secrets IN (0,1)),
    permission_mode TEXT,
    mode_confirmed INTEGER NOT NULL DEFAULT 0 CHECK(mode_confirmed IN (0,1)),
    mode_source TEXT CHECK(mode_source IS NULL OR mode_source IN ('vendor_default','chosen')),
    pending_permission_mode TEXT,
    activity_seen_at INTEGER,
    retained INTEGER NOT NULL DEFAULT 0 CHECK(retained IN (0,1)),
    released_at INTEGER,
    run_type TEXT NOT NULL DEFAULT 'terminal' CHECK(run_type IN ('terminal','chat')),
    run_id TEXT,
    archived_at INTEGER,
    model TEXT,
    effort TEXT,
    forked_from TEXT,
    starts_as_admin INTEGER NOT NULL DEFAULT 0 CHECK(starts_as_admin IN (0,1)),
    imported_from TEXT
);
INSERT INTO agent_sessions_new (
    id, kind, workspace_id, parent_id, title, read_only, agent_ref, terminal_id, request_id,
    created_at, exit_code, exit_signal, exit_reason, exited_at, activity, activity_outcome,
    activity_source, activity_at, result, brought_back_at, holds_secrets, permission_mode,
    mode_confirmed, mode_source, pending_permission_mode, activity_seen_at, retained,
    released_at, run_type, run_id, archived_at, model, effort, forked_from, starts_as_admin,
    imported_from
)
SELECT
    id, kind, workspace_id, parent_id, title, read_only, agent_ref, terminal_id, request_id,
    created_at, exit_code, exit_signal, exit_reason, exited_at, activity, activity_outcome,
    activity_source, activity_at, result, brought_back_at, holds_secrets, permission_mode,
    mode_confirmed, mode_source, pending_permission_mode, activity_seen_at, retained,
    released_at, run_type, run_id, archived_at, model, effort, forked_from, starts_as_admin,
    imported_from
FROM agent_sessions;
DROP TABLE agent_sessions;
ALTER TABLE agent_sessions_new RENAME TO agent_sessions;
CREATE INDEX agent_sessions_by_workspace ON agent_sessions(workspace_id, created_at);
CREATE INDEX agent_sessions_by_parent ON agent_sessions(parent_id);
CREATE UNIQUE INDEX agent_sessions_imported_from
    ON agent_sessions(workspace_id, imported_from)
    WHERE imported_from IS NOT NULL;
