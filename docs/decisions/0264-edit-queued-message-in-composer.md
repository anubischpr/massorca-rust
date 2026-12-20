# 0264: Editing a queued message brings it back to the composer

Status: accepted, 2026-12-20.

## Context

The owner reported: "When I edit a queued message the components overlap. To avoid that, editing a queued message
should bring it back down to the session chat composer, text and attachments."

The queue dock above the composer (X-CH-03, `QueuedMessages`) edited a message in place: an inline text area with
Cancel and Save. With a long text, that editor painted over the next queued row and its buttons. The cause was
layout. A row set an explicit minimum height, so the scrolling list (160 px at most) could shrink it below its
content, and the content overflowed onto the rows below. The inline editor could also change only the text, never the
files. The wire `QueuedPrompt` did not show a queued prompt's files at all (decision 0172 listed this under "Not yet").

## Decision

- D1 The wire shows the files. `QueuedPrompt.attachments` lists the names `agent.queue` stored, by their path from the
  workspace root. It is left out when empty, so older peers interoperate. Like the rest of `QueuedPrompt`, it comes
  under `agent-queue/1`, with no capability of its own. Decision 0172 is amended.
- D2 Opt-in dock mode. `QueuedMessages::edit_in_composer(true)` makes Edit emit `EditInComposer(id)` instead of
  opening the inline editor. It is off by default, so other docks and the gallery keep the inline editor.
- D3 The inline editor stays inside its row. Rows no longer shrink in the list (`flex_none`), and while an editor is
  open the list's height limit grows by the composer's largest height, so Save stays reachable.
- D4 Remove first, then load. On `EditInComposer`, the desktop asks `agent.queue.remove`. Only after the service
  answers that the prompt left the queue do its text and files go into the composer. This way a prompt that was
  delivered or started sending meanwhile is never also loaded for a second send. A refused removal leaves the composer
  untouched and shows "Could not edit the queued message: <reason>" above it.
- D5 What comes back:
  - The text is the queued `text`, which is what the person typed. The wire text with internal context stays on the
    service.
  - If the composer already holds a draft, the draft is kept and the queued text follows it after a blank line.
  - The files go back into the composer's pending attachments (the session bucket, or the side-question tab's bucket)
    as absolute paths under the workspace root, beside any files already picked.
  - A file that no longer exists is skipped and named above the composer. The text still comes back.
  - The composer takes the keyboard on its next frame (`Composer::request_focus`), since the answer arrives with no
    window at hand.
- D6 Where. The session composer's dock and the side-question tab's dock use the mode. From there the message is sent
  like any other: queued again or delivered, by the normal send path.

## Alternatives

- Keep editing in the dock and only fix the overlap. Rejected: the owner asked for the composer, and only the composer
  can edit the files.
- Load into the composer first and remove afterwards. Rejected: if the removal were refused because the prompt had
  just been delivered, the person would hold a copy of a message the agent already got.
- A new `agent.queue.take` method that removes and returns in one call. Not needed: `agent.queue.remove` already
  answers with the removed prompt, and that prompt now carries its files.

## Consequences

- An edited message goes to the back of the queue, or goes out at once, when it is sent again. It does not keep its
  old place.
- What the queue kept besides text and files does not come back: the quoted reply (`reply_to`) and browser element
  annotations, which `QueuedPrompt` does not show. They are lost when a message is edited this way.
- A file staged under `.massorca/attachments/` comes back under its staged name.
