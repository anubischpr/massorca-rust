-- Bot Teams Swarm Mode core tables (decision 0250): fixed system roles, concurrency config, missions, ephemeral workers, lane queue, and non-blocking room routing.

CREATE TABLE team_swarm_configs (
    team_id TEXT PRIMARY KEY REFERENCES teams(id) ON DELETE CASCADE,
    max_concurrent_workers INTEGER NOT NULL DEFAULT 5 CHECK(max_concurrent_workers >= 1),
    updated_at INTEGER NOT NULL
);

CREATE TABLE team_system_roles (
    id TEXT PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK(role IN ('coordinator','monitor')),
    character TEXT NOT NULL CHECK(character IN ('square','circle','triangle','hexagon','diamond','blob')),
    kind TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(team_id, role)
);

CREATE INDEX team_system_roles_by_team ON team_system_roles(team_id, role);

CREATE TABLE team_missions (
    id TEXT PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    room_message_id TEXT REFERENCES team_room_messages(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    goal TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('planning','active','completed','failed','cancelled')),
    coordinator_session_id TEXT,
    monitor_state TEXT NOT NULL DEFAULT 'sleeping' CHECK(monitor_state IN ('sleeping','awake')),
    monitor_last_check_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    closed_at INTEGER
);

CREATE INDEX team_missions_by_team ON team_missions(team_id, status, created_at);
CREATE INDEX team_missions_active ON team_missions(status, monitor_state);

CREATE TABLE team_swarm_workers (
    id TEXT PRIMARY KEY,
    team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    mission_id TEXT NOT NULL REFERENCES team_missions(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    brief TEXT NOT NULL,
    character TEXT NOT NULL CHECK(character IN ('square','circle','triangle','hexagon','diamond','blob')),
    kind TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    read_only INTEGER NOT NULL DEFAULT 0 CHECK(read_only IN (0,1)),
    status TEXT NOT NULL CHECK(status IN ('queued','running','completed','failed','archived')),
    task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    session_id TEXT,
    workspace_id TEXT,
    branch TEXT,
    bring_back_status TEXT CHECK(bring_back_status IN ('pending','merged','conflict','skipped','failed')),
    bring_back_commit TEXT,
    bring_back_conflicts TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    closed_at INTEGER,
    UNIQUE(mission_id, name)
);

CREATE INDEX team_swarm_workers_by_team ON team_swarm_workers(team_id, status, created_at);
CREATE INDEX team_swarm_workers_by_mission ON team_swarm_workers(mission_id, created_at);
CREATE INDEX team_swarm_workers_by_session ON team_swarm_workers(session_id);

CREATE TABLE team_mission_tasks (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES team_missions(id) ON DELETE CASCADE,
    team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
    bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
    worker_id TEXT REFERENCES team_swarm_workers(id) ON DELETE SET NULL,
    role TEXT NOT NULL,
    brief TEXT NOT NULL,
    read_only INTEGER NOT NULL DEFAULT 0 CHECK(read_only IN (0,1)),
    queue_state TEXT NOT NULL CHECK(queue_state IN ('queued','running','done','failed','cancelled')),
    queue_position INTEGER NOT NULL,
    workspace_id TEXT,
    branch TEXT,
    bring_back_status TEXT CHECK(bring_back_status IN ('pending','merged','conflict','skipped','failed')),
    bring_back_commit TEXT,
    bring_back_conflicts TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX team_mission_tasks_by_team_queue ON team_mission_tasks(team_id, queue_state, queue_position, created_at);
CREATE INDEX team_mission_tasks_by_mission ON team_mission_tasks(mission_id, queue_position, created_at);
CREATE INDEX team_mission_tasks_by_task ON team_mission_tasks(task_id);

CREATE TABLE team_room_swarm_senders (
    message_id TEXT PRIMARY KEY REFERENCES team_room_messages(id) ON DELETE CASCADE,
    sender_kind TEXT NOT NULL CHECK(sender_kind IN ('coordinator','monitor','worker')),
    sender_id TEXT,
    sender_name TEXT NOT NULL,
    character TEXT NOT NULL CHECK(character IN ('square','circle','triangle','hexagon','diamond','blob'))
);

CREATE TABLE team_room_swarm_routes (
    message_id TEXT PRIMARY KEY REFERENCES team_room_messages(id) ON DELETE CASCADE,
    team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    session_id TEXT,
    project_id TEXT REFERENCES team_projects(id) ON DELETE SET NULL,
    start INTEGER NOT NULL CHECK(start IN (0,1)),
    admin INTEGER NOT NULL CHECK(admin IN (0,1)),
    state TEXT NOT NULL CHECK(state IN ('open','settled')),
    created_at INTEGER NOT NULL
);

CREATE INDEX team_room_swarm_routes_by_session ON team_room_swarm_routes(session_id);
CREATE INDEX team_room_swarm_routes_by_state ON team_room_swarm_routes(state, created_at);

-- Deterministic provisioning for any teams that already exist before Swarm mode.
INSERT OR IGNORE INTO team_swarm_configs (team_id, max_concurrent_workers, updated_at)
SELECT id, 5, created_at FROM teams;

INSERT OR IGNORE INTO team_system_roles (id, team_id, role, character, kind, model, effort, enabled, created_at, updated_at)
SELECT id || ':coordinator', id, 'coordinator', 'hexagon', 'claude', NULL, NULL, 1, created_at, created_at FROM teams;

INSERT OR IGNORE INTO team_system_roles (id, team_id, role, character, kind, model, effort, enabled, created_at, updated_at)
SELECT id || ':monitor', id, 'monitor', 'diamond', 'claude', 'haiku', NULL, 1, created_at, created_at FROM teams;
