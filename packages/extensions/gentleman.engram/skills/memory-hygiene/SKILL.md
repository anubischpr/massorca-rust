---
name: memory-hygiene
description: Curate, structure, and audit persistent Engram memories with stable topic keys, concise observations, and strict secret hygiene.
---

# Memory Hygiene

Use this skill when saving, updating, or auditing persistent project memories in Engram.

## 1. Observation Structure

Write compact, self-contained observations that future sessions can act on immediately:

- **Title**: Start with a clear verb and subject (for example, `Document extension permission validation rules`).
- **Type**: Classify accurately (`decision`, `architecture`, `bugfix`, `discovery`, `pattern`, `config`).
- **Body**: Keep to `What`, `Why`, `Where`, and `Learned`. Omit speculative claims or unverified guesses.

## 2. Topic Keys & Upserts

- Prefer a stable `topic_key` (`<category>/<kebab-topic>`) when a subject evolves over multiple sessions.
- Use `mem_suggest_topic_key` when unsure whether an existing topic key covers the concept.
- Use `mem_update` when correcting or refining a known observation ID instead of creating a duplicate record.

## 3. Signal-to-Noise Discipline

- Do not record routine file reads, trivial status chatter, or ephemeral test outputs.
- Save only verified facts: exact file paths, symbol names, root causes, and invariants observed directly in source or command output.
- Group related edits from one task into a single cohesive observation unless a sub-issue has an independent root cause.

## 4. Secret & Privacy Scrubbing

- Never persist credentials, Vault values, authorization headers, private hostnames, or user home paths.
- Reference configuration only by setting key or Vault secret name (for example, `auth_token_ref` -> `ENGRAM_AUTH_TOKEN`).
