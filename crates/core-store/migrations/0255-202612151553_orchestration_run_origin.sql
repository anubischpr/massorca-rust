-- The invoking session is historical, not a binding that follows rotations.
ALTER TABLE orchestration_runs ADD COLUMN origin_session_id TEXT;
