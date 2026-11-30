-- Whether a workspace is archived or pinned (decision 0187). Both start off, so every row that exists before this step
-- reads as neither; no row is rewritten.
ALTER TABLE workspaces ADD COLUMN archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1));
ALTER TABLE workspaces ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1));
