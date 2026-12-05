-- Manual one-line row name for workspaces (decision 0230). Every existing row starts unset and no row is rewritten.
ALTER TABLE workspaces ADD COLUMN row_name TEXT;
