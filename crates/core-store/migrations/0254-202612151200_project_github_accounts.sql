-- The GitHub CLI account a project uses (decision 0262): the `gh` login whose token its clone, git and gh operations
-- take per invocation. One row per project at most; it goes with the project. No token is ever stored here.
CREATE TABLE project_github_accounts (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    login TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
