-- Persist structured browser annotation comments alongside queued prompts.

ALTER TABLE agent_prompt_queue ADD COLUMN annotations_json TEXT;
