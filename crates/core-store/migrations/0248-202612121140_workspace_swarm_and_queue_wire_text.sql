-- Support transparent command wire prompts, internal wakeups, and persistent Workspace Swarm boards.

ALTER TABLE agent_prompt_queue ADD COLUMN wire_text TEXT;
ALTER TABLE agent_prompt_queue ADD COLUMN internal INTEGER NOT NULL DEFAULT 0 CHECK(internal IN (0,1));

CREATE TABLE workspace_swarm_missions (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    coordinator_session_id TEXT NOT NULL,
    title TEXT NOT NULL,
    goal TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','completed','closed')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    closed_at_ms INTEGER
);

CREATE INDEX idx_workspace_swarm_missions_coordinator
    ON workspace_swarm_missions (coordinator_session_id, status);

CREATE INDEX idx_workspace_swarm_missions_workspace
    ON workspace_swarm_missions (workspace_id, status);

CREATE TABLE workspace_swarm_members (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES workspace_swarm_missions(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('coordinator','monitor','worker','verifier')),
    session_id TEXT,
    kind TEXT,
    model TEXT,
    effort TEXT,
    task_title TEXT,
    state TEXT NOT NULL CHECK(state IN ('working','waiting','done','stopped','killed','awake','sleeping')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(mission_id, name)
);

CREATE INDEX idx_workspace_swarm_members_mission
    ON workspace_swarm_members (mission_id);

CREATE INDEX idx_workspace_swarm_members_session
    ON workspace_swarm_members (session_id);

CREATE TABLE workspace_swarm_board_messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    mission_id TEXT NOT NULL REFERENCES workspace_swarm_missions(id) ON DELETE CASCADE,
    sender TEXT NOT NULL,
    text TEXT NOT NULL,
    signal TEXT,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_workspace_swarm_board_messages_mission_seq
    ON workspace_swarm_board_messages (mission_id, seq);
