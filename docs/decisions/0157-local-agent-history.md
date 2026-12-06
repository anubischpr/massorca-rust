# 0157: Local agent history, read-only, from the vendor logs

Status: accepted, 2026-11-28. Covers HIST-03 (local discovery of Claude Code and Codex conversations) in
`docs/inventory/coverage.md`, on top of the sessions of 0051 and the usage readers of 0154.

## Context

MassOrca lists the sessions it starts (`agent.list`). Conversations a person had with Claude Code or Codex
outside MassOrca stayed invisible: the inventory had no discovery, and 0054 kept importing them out of Phase 4.
Both CLIs already write their conversations to their own folders on this machine: Claude Code under
`projects/<folder>/<session>.jsonl` below its config folder, Codex under `sessions/YYYY/MM/DD/rollout-*.jsonl` below
`CODEX_HOME`. The usage readers (0154) already find those folders and read them with bounds.

## Decision

- **Read-only discovery, no import.** The service lists and reads the logs where it runs. Nothing is copied into
  the store, nothing is written to a vendor folder, and a conversation found here is not a MassOrca session: it
  cannot be resumed from here. Importing stays out of scope (0054).
- **Reader contract.** `history::HistoryReader` is one agent kind's log format: its folder under the vendor config
  folder, its depth, and what one log line says (a message, the working folder, a title the vendor wrote). Claude
  and Codex readers ship in core. A new agent implements the trait and joins `history::readers()`; listing,
  paging and the bounds are shared.
- **Without setup.** A kind's folders are, in order: the usual vendor folder (`CLAUDE_CONFIG_DIR`, else
  `<home>/.claude`; `CODEX_HOME`, else `<home>/.codex`), the kind's credential home when it exists (0056), and
  each account's home (0059). A folder listed twice is listed once. The service reads `CODEX_HOME` at its start
  from the environment; the explicit starts used by tests do not read it.
- **Bounds per call.** 1,000 newest log files across all folders, from a walk that visits at most 100,000 folder
  entries per log folder walked, nested folders included; 64 MiB of log read; lines longer than 1 MiB are
  skipped unread (as usage). A message in a page is cut at 16 KiB; a page holds at most 200 messages (50 by
  default) and 512 KiB of text, and `next_offset` says where the next page starts. A listing that a bound cut says
  so in `truncated`; a page whose read a bound cut says so in `complete`.
- **What is read.** Only `projects/**.jsonl` and `sessions/**.jsonl`, never a credential or configuration file.
  Links at the log folder are refused and links inside are not followed, as the usage readers do. A log file is
  opened without following a link, so a file swapped for one after the walk is refused. A conversation
  id is `<kind>/<home>/<session>`, and `show` matches it against the files the walk found: no path is built from
  an id. Sidechains, meta lines, tool calls and results, and the text the Codex CLI injects make no message.
- **Wire.** Capability `history/1`, methods `history.list` and `history.show`, both host-admin permission and refused to agent runs (host-wide, decision 0191), additive;
  error `history.not_found`. The result of `list` is newest first and carries the title, the working folder and
  the times, never the message texts.
- **CLI.** `massorca history list [--agent claude|codex]` and `massorca history show <id> [--offset N] [--limit N]`,
  both with `--host`.

## Alternatives

- **Import the conversations into the store.** Rejected: 0054 keeps import out of Phase 4, and a copy would need a
  schema and would go stale when the CLI writes more.
- **Watch the logs and index them.** Rejected for now: listing on demand within fixed bounds answers the question
  without a background reader or a schema.
- **Read only the usual folder.** Rejected: accounts and the credential home hold conversations too.

## Consequences

- The texts are the host user's own conversations: titles are the first prompt, and a message can hold a key or
  token the person pasted. Nothing redacts them; tool calls and results, where command output lands, are already
  left out. As with agent text that may hold secrets (0071), only a host-admin caller reads history: the local owner
  and a paired device with host administration. No setting keeps history on the host alone; the owner confirms the
  gate in `docs/design/pending-owner-review.md`.
- A conversation longer than the byte bound shows its first part with `complete: false`; byte-offset cursors would
  reach the rest, and are not in this decision.
- A vendor that changes its log format loses titles and messages silently; a line that does not parse is skipped,
  never an error.

## Remaining

- Importing an outside conversation into a MassOrca session (0054, not in Phase 4).
- Readers for other agent kinds, through the same contract.
- Byte-offset cursors for conversations larger than the read bound.

## Amendment 2026-12-06: import into a MassOrca workspace (decision 0246)

`history-import/1` (`history.import` and `massorca history import`) lifts the read-only-only restriction for Claude Code and Codex conversations by copying their bounded turns into MassOrca's chat journal and creating an exited `agent_sessions` row with `imported_from` and `agent_ref` (decision 0246), and extends discovery and reference import (`run_type = 'terminal'`, `imported_messages = 0`) to Antigravity's `{home}/.gemini/antigravity-cli/history.jsonl`. Vendor logs remain strictly read-only and are never modified or deleted, including by `agent forget`; `HostAdmin` and `HOST_WIDE` run-guard enforcement apply identically to `history/1`.
