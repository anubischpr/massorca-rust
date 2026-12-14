-- Persist Workspace Swarm execution threads (waves) and tasks for Swarm Overview parity.

CREATE TABLE workspace_swarm_threads (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES workspace_swarm_missions(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    wave_index INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','running','done','failed','cancelled')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_workspace_swarm_threads_mission
    ON workspace_swarm_threads (mission_id, wave_index, created_at_ms);

CREATE TABLE workspace_swarm_tasks (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES workspace_swarm_missions(id) ON DELETE CASCADE,
    thread_id TEXT REFERENCES workspace_swarm_threads(id) ON DELETE CASCADE,
    member_name TEXT,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','running','done','failed','cancelled')),
    ordinal INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_workspace_swarm_tasks_mission
    ON workspace_swarm_tasks (mission_id, thread_id, ordinal, created_at_ms);

CREATE INDEX idx_workspace_swarm_tasks_member
    ON workspace_swarm_tasks (mission_id, member_name);
