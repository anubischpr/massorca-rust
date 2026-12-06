# 0246: Import local agent history into a MassOrca workspace

Status: accepted, 2026-12-06. Covers HIST-18 part 1 (Claude Code and Codex import into MassOrca's store and chat journal), amending `0054-prompts-and-resume.md` and `0157-local-agent-history.md`.

## Context

`0157-local-agent-history.md` (`history/1`) added read-only discovery (`history.list` and `history.show`) of Claude Code and Codex conversations on disk, while `0054-prompts-and-resume.md` kept importing external sessions out of Phase 4. Users who started work in Claude Code or Codex outside MassOrca could inspect those transcripts but could not adopt them into a MassOrca workspace to view in chat history or resume under MassOrca session tracking.

## Decision

- **Additive wire (`history-import/1`).** Method `history.import` takes `{ id, workspace, title? }` and returns `{ session, already_imported, imported_messages, complete }`. Like `history.list` and `history.show`, `history.import` requires `Permission::HostAdmin` and is listed in `HOST_WIDE` in `run_guard.rs` so agent runs cannot read or import host-wide conversations that may contain unredacted secrets (`0157`, `0191`).
- **Read-only on vendor logs.** `history::read_for_import` resolves `id` strictly against discovered homes (`history::find` + `log_files::scan_within`), enforcing anti-symlink checks and the existing 64 MiB read / 1 MiB line bounds. It extracts bounded turns (up to 16 KiB per message), title, working folder, timestamps, and the vendor `agent_ref` (`sessionId` / file stem for Claude; `session_meta.payload.id` or rollout UUID fallback for Codex). Vendor `.jsonl` files are never modified or deleted, including when a user runs `agent forget` on an imported session.
- **Copy into MassOrca's chat journal + `agent_sessions`.** Imported Claude Code and Codex sessions are stored as `run_type = 'chat'` rows in `agent_sessions` with `exit_reason = 'exited'` (so they appear as exited, never auto-resume on service restart, and can be resumed on demand) and `agent_ref` populated. Extracted turns are written into `agent_chat_journals` and `agent_chat_items` via `JournalWriter::record_imported_turns`, making `agent list`, `agent.chat.history`, `agent.chat.subscribe`, and `agent resume` work seamlessly.
- **Idempotent deduplication per workspace.** Migration `0241-202612060615_imported_sessions.sql` adds nullable `imported_from TEXT` to `agent_sessions` and a partial unique index `agent_sessions_imported_from ON agent_sessions(workspace_id, imported_from) WHERE imported_from IS NOT NULL`. Re-importing the same `id` into the same workspace returns the existing session with `already_imported: true`. Forgetting the session deletes the row and cascades to its journal, freeing `(workspace_id, imported_from)` for re-import without touching vendor files.
- **CLI.** `massorca history import <id> --workspace <ws> [--title <title>] [--json]`.

## Consequences

- Importing a session copies the bounded prefix read from the vendor log; turns added externally afterwards in the vendor CLI are not automatically synced unless the session is forgotten and re-imported or resumed through MassOrca.
- Desktop UI (`crates/desktop`) and Antigravity `history.jsonl` reference import (`I11-1b`, `I11-2`) follow in separate units.
