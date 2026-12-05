CREATE TABLE terminal_references (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    terminal_id TEXT NOT NULL,
    source_workspace_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (workspace_id, terminal_id)
);

CREATE INDEX idx_terminal_references_terminal ON terminal_references(terminal_id);
