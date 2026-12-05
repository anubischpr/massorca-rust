-- The parent workspace of a workspace and how its link was made (decision 0202). Both start unset, so every row that
-- exists before this step has no parent and no row is rewritten. A removed parent clears its children's links (ON DELETE
-- SET NULL), so a link never names a workspace that is gone; the origin is read only together with a parent.
ALTER TABLE workspaces ADD COLUMN parent_workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL;
ALTER TABLE workspaces ADD COLUMN parent_origin TEXT;
