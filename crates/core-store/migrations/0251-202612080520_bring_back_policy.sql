-- Bring-back policy and automatic bring-back state on delegated sessions (decision 0251).
ALTER TABLE agent_sessions
    ADD COLUMN bring_back_policy TEXT CHECK(bring_back_policy IS NULL OR bring_back_policy IN ('ask','auto','full'));
ALTER TABLE agent_sessions
    ADD COLUMN bring_back_state TEXT CHECK(bring_back_state IS NULL OR bring_back_state IN ('ready','pending','merged','conflict','blocked'));
ALTER TABLE agent_sessions
    ADD COLUMN bring_back_conflicts TEXT;
ALTER TABLE agent_sessions
    ADD COLUMN bring_back_error TEXT;
