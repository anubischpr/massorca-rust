# Engram Persistent Memory Protocol

Use Engram (`engram-mcp`) to preserve durable engineering knowledge across agent sessions without leaking secrets or cluttering context.

## Session Start & Context Recovery

1. When starting work on an unfamiliar subsystem or resuming a prior task, call `mem_context` to inspect recent session summaries for the current project.
2. Search with `mem_search` using concise domain keywords before re-investigating settled decisions or past bug root causes.
3. Fetch full details only for relevant hits using `mem_get_observation`.

## When to Save Observations (`mem_save`)

When `auto_capture_enabled` is enabled, proactively call `mem_save` after completing any high-signal milestone:

- **Architecture & design decisions**: Chosen approach, alternatives considered, and key tradeoffs.
- **Bug fixes**: Symptom, verified root cause, and where the fix lives.
- **Codebase discoveries & conventions**: Non-obvious invariants, build quirks, or repository patterns.
- **Configuration & environment setup**: Required flags, tooling constraints, or reproducible workflow steps.

Structure observation content concisely:

- `What`: One sentence describing what changed or was learned.
- `Why`: The motivating problem, constraint, or user requirement.
- `Where`: Affected file paths, modules, or symbols.
- `Learned`: Any gotcha or edge case worth remembering.

Use stable `topic_key` identifiers (for example, `architecture/auth-model` or `bugfix/socket-cleanup`) so evolving knowledge updates in place rather than duplicating entries.

## Session Close (`mem_session_summary`)

Before concluding a substantial session or handing off work, save a structured summary via `mem_session_summary` covering:

- **Goal**: What the session aimed to accomplish.
- **Discoveries**: Verified findings, invariants, and gotchas.
- **Accomplished**: Completed changes and verification results.
- **Next Steps**: Remaining tasks or open decisions.
- **Relevant Files**: Key files touched or inspected.

## Security & Secret Hygiene

- Never store API keys, bearer tokens, passwords, private URLs, or raw `.env` values in Engram observations or summaries.
- Remote Engram authentication must use MassOrca's Vault (`auth_token_ref` pointing to a Vault secret name such as `ENGRAM_AUTH_TOKEN`), never a plaintext token in extension settings.
