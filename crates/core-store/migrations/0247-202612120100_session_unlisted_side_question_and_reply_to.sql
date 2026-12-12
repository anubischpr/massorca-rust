-- Support unlisted ephemeral side-question sessions and referential reply metadata on queued prompts.

ALTER TABLE agent_sessions ADD COLUMN unlisted INTEGER NOT NULL DEFAULT 0 CHECK(unlisted IN (0,1));
ALTER TABLE agent_sessions ADD COLUMN side_question_of TEXT;
ALTER TABLE agent_prompt_queue ADD COLUMN reply_to_json TEXT;
