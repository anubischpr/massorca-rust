-- Route internal Swarm chatter vs user Conference Room, and track genuine message truncation + session attribution.

ALTER TABLE team_room_messages ADD COLUMN channel TEXT NOT NULL DEFAULT 'conference' CHECK(channel IN ('conference','swarm_board'));
ALTER TABLE team_room_messages ADD COLUMN truncated INTEGER NOT NULL DEFAULT 0 CHECK(truncated IN (0,1));
ALTER TABLE team_room_messages ADD COLUMN session_id TEXT;
