-- Creator host-admin privilege for automatic resume after a service restart (decision 0054, amendment 2026-12-06).
-- Fail-closed: default 0, backfilled to 1 only where the session already received vault secrets.
ALTER TABLE agent_sessions ADD COLUMN starts_as_admin INTEGER NOT NULL DEFAULT 0 CHECK(starts_as_admin IN (0,1));
UPDATE agent_sessions SET starts_as_admin = 1 WHERE holds_secrets = 1;
