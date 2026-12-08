# 0054: Prompt delivery and resume

Status: accepted, 2026-11-21.

## Context

The old app had six ways to give a terminal agent its first prompt, and for
later prompts pasted text into the agent's composer after waiting for a
"ready" signal, often a quiet-screen timer (`docs/inventory/agents.md`,
AG-05). A terminal keeps no transcript, so a delivery could only ever be
reported as `handed-to-terminal`. Resume rebuilt a vendor command from the
agent's own conversation id (AG-11).

## Decision

- **First prompt at launch**, by the kind's `prompt` mechanism: `argv` (the
  text is the last argument, after `--` when the declaration asks for it),
  `flag` (the declared flag, then the text) or `none` (the kind cannot take
  one; a prompt given to `agent.start` is then delivered as a later prompt
  once the agent reports `idle`). Text over 8 KiB or with a NUL is refused
  at launch (`agent.prompt_invalid`); long briefs go through a file the
  prompt names.
- **Later prompts: `agent.prompt`** types the text into the session's
  terminal: the text, then the kind's submit sequence (default `\r`), as
  one terminal input. Kinds that declare `paste: bracketed` get the text
  wrapped in bracketed-paste markers so multi-line text is not submitted
  line by line. Readiness is the agent's reported activity, never a screen
  timer: `agent.prompt` is accepted when activity is `idle` or `done`, or
  when the kind has no status mechanism. Otherwise it is refused with
  `agent.busy` (activity `working` or `waiting`), unless `force` is set. An
  exited run refuses with `agent.not_live`.
- **The receipt is honest**: `agent.prompt` returns `handed_to_terminal`
  with the byte count. It never claims the agent read or started the turn;
  the activity moves to `working` only when the agent's hook says so.
- **Resume: `agent.resume`** starts a new run of an exited session with the
  kind's resume arguments, `{ref}` replaced by the session's `agent_ref`.
  - Claude: MassOrca generates the ref at the first launch and passes
    `--session-id <ref>`, so every Claude session is resumable from the
    start.
  - Codex: the ref is learned from the turn-complete payload.
  - A kind without a resume form, or a session whose ref is unknown, is
    refused with `agent.resume_unavailable`.
  - Resume runs in the same workspace and keeps the one-writer rule (0051).
  The new run gets a new terminal and token; activity starts absent until
  the agent reports.
- **Sessions per workspace**: `agent.list --workspace` lists the sessions
  MassOrca started there, newest first, live and exited. Importing sessions
  started outside MassOrca (HIST-xx) is not in Phase 4.

## Alternatives

- **Wait for a quiet screen** before typing. Timing-dependent and wrong on
  a loaded machine; the activity report says exactly when the composer
  waits.
- **Queue prompts while the agent works.** Useful, but it needs a delivery
  journal to survive restarts; a later structured-chat adapter brings one.

## Consequences

- Prompt delivery to agents without hooks (Antigravity, Gentle Shell for
  now) relies on the person knowing the agent is ready.
- A prompt typed while an agent shows a permission question would answer
  the question; `force` exists for exactly that, deliberately.

## Amendment: startup-query mode (2026-11-24)

The first prompt can also reach the agent as its startup query, `prompt.mode: "startup-query"`
(inventory AG-05). The source is the Hermes startup query of pv96, commit `d3c6311a531`, read only:

- `src/shared/tui-agent-config.ts:285`: Hermes declares `promptInjectionMode: 'hermes-query'`.
- `src/shared/tui-agent-startup.ts:128-147`: the plan has `followupPrompt: null`, and the comment at 143
  says Hermes owns readiness and submission for `chat --query`. Orca never types the prompt.
- `src/shared/hermes-startup-query.ts:132-138`: the invocation is the kept arguments with `chat`, then
  `--query=<text>`, then `--tui`. The `chat` subcommand must come before the query flag.
- `src/shared/hermes-startup-query.ts:17`, `:161`, `:190`: pv96 carries the text in the environment variable
  `ORCA_HERMES_STARTUP_QUERY` and a `sh -c` wrapper that eval-expands it into that argument, because it types
  one shell line. The running Hermes receives the text as an argument either way.

Decision: a `startup-query` mode, named for the generic contract rather than pv96's agent-specific
`hermes-query`. The launch plan adds one argument, `<flag>=<text>`, after the kind's and the caller's
arguments, as `flag` mode does, but as one token, so text that starts with `-` cannot read as an option.
The `flag` is required and holds no `=`, and a `separator` is refused. The run holds no prompt and MassOrca
types nothing later, so no readiness signal is needed; the agent submits the query itself. The environment
variable and the shell wrapper are not adopted: the spawn takes argv directly, with no shell line to quote.
A kind that uses the mode declares its subcommand in `args` (for Hermes, `chat`, then `--tui`).

Not verified against a real Hermes binary. The fake agent accepts `--query=<text>` as its prompt, which
covers the argument shape and the launch path only. No built-in kind uses the mode yet.

## Amendment 2026-12-03: the conversation of an Antigravity terminal run

Antigravity reports no hook, so its terminal runs never named their conversation, and their sessions could not resume.
A kind may now declare `session_ref.history`: a JSON-lines file under the user's home, with the keys that hold a
record's folder, its time in milliseconds and its conversation id. When a terminal run of such a kind ends with no ref,
the service reads the file (read-only, bounded to its newest 4 MiB, never through a link) and stores the first record of
the run's folder from the session's creation to the run's end, through the set-once ref write that chat runs use
(decision 0173). The same read runs at a service start for each run the previous service never saw end (no exit
recorded): its window ends at that start, and it runs in `mark_stale_on_startup`, before an automatic resume reads the
sessions. Two different conversations for that folder name none when another session of the kind ran in the folder
during the same window, whether it is still running or ended inside the window. A read that does not reach back to the
creation names none; records after the window's end are not read; a malformed line and a conversation id that is not a
UUID are skipped. The Antigravity kind declares `{home}/.gemini/antigravity-cli/history.jsonl` with the keys
`workspace`, `timestamp` and `conversationId`, so its terminal runs record the conversation they made and resume with
`--conversation <id>`. An installed copy of the kind that predates this declaration gets it at the package refresh, which
runs after the start pass, so a run left live at that one start is not learned. Sessions that ended before this amendment
keep no ref (no backfill).

## Amendment 2026-12-03: automatic resume after a service restart

When a service starts, a session whose last run the previous service stopped (`service_stopped`) starts again once,
through the resume `agent resume` uses: the same session id and ref, the mode the run had (a bypass falls back to the
kind's default, as before), and the model and effort the session keeps (decision 0168). Nothing else starts by itself:
a session the user stopped, one that exited on its own, an archived or released one, and one whose resume is refused
stay exited with their reason, and a resume that fails is not tried again at that start. The automatic run gets no
vault variables, as an automation run does, because no caller is there to grant them; its notes say it was resumed
after the restart. A kind with a resume form but no `session_ref` cannot record the ref, so its sessions never resume;
the reason says so. Keeping a terminal run alive across a restart stays out of scope for the first version.

## Amendment 2026-12-06: vault secrets on automatic resume after a service restart

An automatic resume after a service restart now grants vault secrets (`SecretGrant::Provide`) when the session was
created by a host-admin caller, keeping decision 0071's creator grant rule across restarts. `agent_sessions` records
`starts_as_admin` when a session is created (terminal start, chat start, fork, and delegation: `1` only when the
creating call held `SecretGrant::Provide`, so runs started by a standard device, an automation, or an agent run keep
`0`). Existing rows migrate fail-closed with `DEFAULT 0` and backfill `starts_as_admin = 1` only where `holds_secrets = 1`.
On `resume_after_restart`, sessions with `starts_as_admin = 1` resume with `SecretGrant::Provide` (failing only those
affected sessions with `agent.secrets_unavailable` if the vault is locked), while sessions with `starts_as_admin = 0`
continue to resume with `SecretGrant::Withhold` and preserve sticky `holds_secrets`. Chat sessions continue to
auto-resume under the same creator grant rule.

## Amendment 2026-12-06: imported external sessions (decision 0246)

External Claude Code and Codex conversations imported via `history.import` (`history-import/1`, decision 0246) are
stored as exited `chat` sessions with their `agent_ref` and `imported_from` set, so `agent.resume` resumes them
through the same chat resume flow and `agent.forget` removes only MassOrca's session and journal.

## Amendment 2026-12-07: terminal-host reattach and `host_lost` fallback (decision 0242)

When running under the standalone per-profile `terminal-host` (`terminal-host/1`), agent PTY runs are hosted inside
`terminal-host` rather than in-process, so live terminal agent runs reattach across `service restart` and compatible
`self_update` without marking stale or respawning. If `terminal-host` is lost while the service is down (crash or
OS reboot), unreachable previously live runs record `host_lost` and fall back to `resume_after_restart` under the
same `starts_as_admin` vault grant rule.
