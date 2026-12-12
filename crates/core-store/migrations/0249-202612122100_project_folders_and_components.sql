-- Project folders (local or paired host) and per-project Marketplace component overrides (plugins, MCPs, skills, agents).

CREATE TABLE project_folders (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    host_id TEXT,
    label TEXT,
    added_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX idx_project_folders_unique
    ON project_folders (project_id, COALESCE(host_id, ''), path);

CREATE INDEX idx_project_folders_project
    ON project_folders (project_id);

CREATE TABLE project_component_overrides (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    component_kind TEXT NOT NULL CHECK(component_kind IN ('plugin','mcp','skill','agent')),
    component_id TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(project_id, component_kind, component_id)
);

CREATE INDEX idx_project_component_overrides_project
    ON project_component_overrides (project_id);
