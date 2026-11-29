-- Automation launch options (AUTO-06): extra arguments, session reuse, the previous session a run started fresh after, and
-- when a reusing run's prompt was recorded, after which only a later Done completes it.
ALTER TABLE automations ADD COLUMN extra_args TEXT;
ALTER TABLE automations ADD COLUMN reuse_session INTEGER NOT NULL DEFAULT 0 CHECK(reuse_session IN (0,1));
ALTER TABLE automation_runs ADD COLUMN fallback_from_session TEXT;
ALTER TABLE automation_runs ADD COLUMN reuse_baseline_ms INTEGER;
