# 0263: Messages reach a working chat agent live when its kind takes them

Status: accepted, 2026-12-20.

## Context

The owner asked: "Additional messages should be sent in streaming for the agents that allow it, so the work in progress
of the agent is not interrupted."

Until now, a message the person sent while a chat agent was working went into the prompt queue (decision 0084). The
desktop composer switched to queueing mode, and the queue delivered the message only when the turn ended. The dock's
"Send now" asked first: "Send now? The agent will stop what it is doing and read this."

For a chat run the service already had a path that does not stop the agent. `agent.prompt` with `force` (and
`agent.queue.send_now`, which forces) goes through `send_chat_prompt`. That opens a held turn in the journal, so the
`user_message` shows at once, and writes the adapter's message to the CLI straight away (decision 0101, D7). So the
dock's question was wrong for chat runs. What the CLI does with a message written mid-turn depends on the dialect.
Each adapter was read to find out:

| Kind (adapter) | A message written mid-turn | Evidence |
|---|---|---|
| Claude (`claude-stream-json`) | Written at once as a stream-json `user` message. The CLI holds it for its next turn or folds it into the running one. Nothing is interrupted. | `chat/claude/mod.rs` `encode_prompt`; 0101 D7 and its notes on held prompts and the reference's `fold` capture |
| Codex (`codex-app-server`) | Written at once as `turn/start`, which the app-server steers into the running turn (pv96: since 0.148). The adapter holds it only while the thread opens or an interrupted turn ends. | `chat/codex/mod.rs` `encode_prompt` and `holds_prompts`; 0173 D7; `docs/inventory/agents.md` AG-16 "Steering while running: inject" |
| Gentle Shell / Pi (`gentle-shell-rpc`) | Written at once as a Pi RPC `prompt` with `streamingBehavior: "followUp"` while a turn is open. Pi keeps it for when the running work is done. Nothing is stopped. | `chat/gentle_shell/launch.rs` `prompt_command`, `mod.rs` `encode_prompt`; AG-16 "inject" for Pi |
| Antigravity (`antigravity-acp`) | Held by our adapter until the running `session/prompt` answers, then sent. ACP has no call that adds input to a running prompt, and none is described in the repository. | `chat/antigravity/mod.rs` `queue_or_send_prompt`; AG-16 "Steering while running: queue" |
| Terminal runs | Text typed into the TUI. What the TUI does with it is up to the vendor. | `sessions.rs` `type_prompt` |

## Decision

- D1 Adapter fact. `ChatAdapter::live_input()` defaults to `false`. It says whether a message written mid-turn goes to
  the CLI at once and leaves the running turn going. It is `true` for Claude, Codex, Gentle Shell and the test adapter
  (the fake agent reads each line as it comes), and explicitly `false` for Antigravity. A chat run reads the value when
  it starts (`ChatRun::live_input`).
- D2 Session view. `AgentSession.live_input` (`bool`, with a serde default, left out when false) is true for a running
  chat run whose adapter says so, unless the agent is waiting for the person (activity `waiting`). It is false for a
  terminal run, for an exited session and when talking to an older peer. The service offers capability
  `agent-live-input/1` alongside `agent-chat/1`. A service without it never sets the field.
- D3 Sending. No new method. While the session has `live_input` and its activity is `working`, a client sends with
  `agent.prompt` `force: true` instead of `agent.queue`. The params are the same as a normal send: attachments,
  `reply_to`, `wire_prompt`, annotations. The service is unchanged: the journal holds a turn for the message and the
  adapter writes it at once.
- D4 Desktop. The composer gets a `live_input` flag. While the agent works it keeps Send as Send, with its normal look,
  instead of Queue. A caption under the text says "The agent gets your message now and keeps working." If the service
  refuses the forced prompt with `agent.busy` (a queued prompt was being sent, or a merge holds the workspace), the
  same message is queued with `agent.queue` when the service keeps a queue. Other refusals keep the draft with the
  service's sentence, as before. The side-question composer does the same.
- D5 The dock's "Send now". The dock learns what Send now does (`SendNowPath`):
  - `Live`: a chat session with `live_input`. Sent without a question.
  - `AfterTurn`: another chat session. "Send now? The agent reads it when its current turn ends, before the rest of
    the queue."
  - `Typed`: a terminal session. "Send now? It is typed into the agent's terminal while the agent works."

  The old sentence is gone, because no path stops the agent.
- D6 No setting. The behaviour follows from what the kind can do.

## Alternatives

- A per-kind declaration in the kind's JSON (`chat.live_input`). Rejected: the fact belongs to the dialect the adapter
  speaks, not to the kind's data. A third-party kind naming an adapter gets it for free.
- A new `agent.steer` method. Rejected: `agent.prompt` with `force` already does what is needed, and a new method would
  duplicate its gates (prompt limit, attachments, run identity, merge hold).
- Refusing a forced chat prompt while a request waits (`waiting`). Not done here: `agent prompt --force` documents that
  it hands the message to the agent "while it works or waits", and changing that is a separate decision. The desktop
  only forces while the activity is `working`.
- Marking Antigravity live by sending `session/prompt` mid-prompt. Rejected: ACP serves one prompt at a time, and the
  repository has no evidence of a live-input call. Antigravity stays on the queue.

## Consequences

- With Claude, Codex or Gentle Shell, a message sent while the agent works shows in the transcript at once (its held
  `user_message`) and reaches the CLI straight away. The running turn is not interrupted. The next turn end closes the
  running turn and every held one, as 0101 D7 already says.
- Antigravity chats and terminal sessions behave as before: the message queues and is delivered when the turn ends.
- There is a small race. If the agent starts waiting for the person between the desktop's last session view and the
  send, the forced prompt is accepted and held by the CLI, as `agent prompt --force` is today. It is not lost and
  nothing is stopped.
- Messages already in the queue keep working. For a live-input session, "Send now" sends at once.

## What only a real run can confirm

- That Codex 0.172.0 steers a `turn/start` sent while a turn runs into that turn, rather than refusing it or queueing it
  as a turn of its own (0173 already lists this).
- That Pi (Gentle Shell) accepts `streamingBehavior: "followUp"` on `prompt` while streaming, and runs the message
  after the current work without aborting it.
- That Claude Code in the declared range folds a mid-turn message or runs it next (0101 already lists this).
