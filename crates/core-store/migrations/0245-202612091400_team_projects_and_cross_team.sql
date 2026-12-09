-- Project linked teams and archiving (Fix #14), plus cross-team Coordinator delegation traceability (Fix #11).

ALTER TABLE team_projects ADD COLUMN archived_at INTEGER;

CREATE TABLE team_project_links (
    project_id TEXT NOT NULL REFERENCES team_projects(id) ON DELETE CASCADE,
    team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (project_id, team_id)
);

CREATE INDEX team_project_links_by_team ON team_project_links(team_id, created_at);

ALTER TABLE team_missions ADD COLUMN origin_team_id TEXT REFERENCES teams(id) ON DELETE SET NULL;
ALTER TABLE team_missions ADD COLUMN origin_room_message_id TEXT REFERENCES team_room_messages(id) ON DELETE SET NULL;

ALTER TABLE team_room_swarm_routes ADD COLUMN origin_team_id TEXT REFERENCES teams(id) ON DELETE SET NULL;
ALTER TABLE team_room_swarm_routes ADD COLUMN origin_room_message_id TEXT REFERENCES team_room_messages(id) ON DELETE SET NULL;

ALTER TABLE team_room_messages ADD COLUMN origin_team_id TEXT REFERENCES teams(id) ON DELETE SET NULL;
ALTER TABLE team_room_messages ADD COLUMN source_team_name TEXT;
