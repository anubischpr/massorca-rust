# 0192: Agent instructions for every kind that takes them

Status: accepted, 2026-11-30. Amends decision 0161 (the instruction text and the kinds that get it) and decision 0150 (the
agents a skill is placed for).

## Context

- Decision 0161 gives MassOrca's per-launch instructions only to `claude`, and the text spelled out `agent delegate`'s
  options. An agent of another kind did not learn that `massorca` is on its `PATH`, and the delegation wording now
  lives in the bundled massorca skill's section "Starting a child session".
- pv96 gave Gentle Shell its instructions through `--append-system-prompt` (docs/inventory/agents.md, AG-19).
- Antigravity has skill roots in discovery (`.gemini/antigravity-cli/skills` and others) but no placement id, so a skill
  could not be placed for it.

## Decision

- The instruction text says that `massorca` is on the run's `PATH`, that `massorca agent-context` lists every command,
  and that the massorca skill says how to use them. For a child session it says to use `massorca agent delegate` as
  the skill's section "Starting a child session" says, and names none of `agent delegate`'s options. It still names
  `agent tree`, `agent status` (`--until done`, or `--until exited --timeout SECS` for a kind that reports no done,
  such as Antigravity), `agent stop` and `agent bring-back`, and still allows the agent's own subagents.
- The built-in `gentle-shell`, and its packaged declaration, declare the same channel as `claude`:
  `["--append-system-prompt", "{text}"]` behind the probe `--help` containing `--append-system-prompt`. On a resume the
  flag comes before the `--` that the kind's resume arguments start with. A CLI that fails the probe starts without
  the text, and the session's `notes` say so, as for `claude`.
- `codex` and `antigravity` still get no text. Codex takes instructions only as an app-server parameter, and
  Antigravity only from an `AGENTS.md` file passed with `--add-dir`; the channel carries launch arguments only, and no
  terminal flag of either is known.
- Placement id `antigravity` (wire value `antigravity`) places a skill in `~/.gemini/antigravity-cli/skills`, the root
  of the Antigravity CLI that the kind runs. An older peer decodes the value as `Unknown` and refuses it. Gentle Shell
  gets no placement id: no skill root of it is confirmed.

## Consequences

- A Gentle Shell run learns about `massorca` and child sessions; Codex and Antigravity runs do not, until a terminal
  channel for them is known.
- Follow-up: the bundled massorca skill is not yet placed at session start. That belongs in the service's agent-start
  handler, on the session's host, under the placement lock.
- Follow-up: the command schema's list of placement agents (`skills.bundled.install` and `skills.place` arguments) does
  not yet name `antigravity`.

## Amendment: codex takes the channel (2026-12-06)

`codex` declares the channel as launch arguments, `-c developer_instructions="{text}"`, with the probe `--help` containing
`--config`, so a Codex terminal run gets the text on its command line. A Codex chat gets it too: the chat adapter turns the
launch plan's `-c` arguments into `app-server` config overrides, except the keys the thread carries. The text stays one line
without `"` or `\`, so the quoted TOML string holds it as is. A caller's own `-c model_reasoning_effort=...` stays beside it.

This supersedes the Decision bullet and the Consequence above for `codex`. `antigravity` still gets no text, and it waits for
the owner's live check of `agy --add-dir`; this amendment declares no channel for it.
