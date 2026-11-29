-- Automation owners (AUTO-08, decision 0125 amendment): this service's stable host id, the SSH targets an owner may
-- name with their registration generation, and the owner of each automation with its classification. Rows stored
-- before this step get their owner from the classification the store runs when it opens.
CREATE TABLE service_host (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    host_id TEXT NOT NULL
);
INSERT INTO service_host (id, host_id) VALUES (1, lower(hex(randomblob(16))));
CREATE TABLE ssh_targets (
    id TEXT PRIMARY KEY,
    generation INTEGER NOT NULL DEFAULT 1 CHECK(generation >= 1),
    registered INTEGER NOT NULL DEFAULT 1 CHECK(registered IN (0,1)),
    updated_at INTEGER NOT NULL
);
-- `host_kind` has no CHECK: a kind another build wrote reads as ambiguous instead of failing the open.
CREATE TABLE automation_owners (
    automation_id TEXT PRIMARY KEY REFERENCES automations(id) ON DELETE CASCADE,
    host_kind TEXT NOT NULL,
    ssh_target TEXT,
    ssh_generation INTEGER,
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
    state TEXT NOT NULL CHECK(state IN ('owned','orphan','ambiguous')),
    reason TEXT
);
