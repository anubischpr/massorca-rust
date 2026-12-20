# Composer

## Purpose

The box where the user writes to an agent or a team: text, attachments, mentions and commands, with the Model picker and the Send control. One component for sessions, the start page and Android chat.

Inventory IDs: D-AG-03 (Conversation composer), D-AG-01 (start page composer), M-CH-02 (Android composer and suggestions).


**One composer style (owner, 2026-11-12).** Every composer that needs placement (start page, empty app, Tasks) uses the Tasks layout: a placement bar attached to the top edge of the Composer (same `border.default`, top corners `radius.lg` plus 2, inset 12 px from the Composer sides, `surface.raised`) with borderless buttons for host, project and worktree; the Composer below with `radius.xl` corners; the "Chat | Terminal" switch sits in the Composer's bottom row next to the access chip, never in the placement bar. Session composers have no placement bar and keep the same Composer body.

## Anatomy

**Approved session body (owner, v47; agreements A29, A32, A33).** Every desktop composer uses the same body: placeholder "Ask anything, @ to mention, / for commands"; bottom row `+`, access chip ▾ (for example "Workspace write"), then a flexible gap, the Model picker chip with the agent icon, microphone and a round Send; 12 px corners and a light shadow. Never a "Message Claude" field or a rectangular Send.

- Container: `surface.raised`, no resting border (a transparent 1 px border reserves space so state borders never shift layout), `radius.2xl` (16 px), `shadow.e1`, padding `space.3`. Width follows the message column (maximum `layout.conversation.reading`), centred, with `space.4` gutters. It sits at the bottom of the Conversation, above the Status bar; QueuedMessage docks directly above it.
- Chip row (only when there is something): attachment chips, `size.control.compact` high, pill shape (`radius.full`), `surface.sunken` with `border.subtle`, icon 16 px, name in `label`, a remove x on hover and focus. Images show a 20 px thumbnail instead of the icon. Overflow beyond one line wraps; past two lines it collapses to "+N". Mention chips are not here: they sit inline in the text (A107).
- Text area: `chat` text, `text.primary`; placeholder "Ask anything, @ to mention, / for commands" in `text.tertiary`. Minimum height 2 lines (`size.composer.min-height`, 44 px), grows to 8 lines (`size.composer.max-height`, 176 px), then scrolls. The caret is `text.primary`; selection `selection.bg`.
- Bottom row (height `size.control.default`, gap `space.2`):
  - Left: attach icon button (plus, opens the `+` menu: "Attach files", "Add from clipboard", extension composer actions). Then the access chip: shield icon 16 px, the access mode name in `label` (for example "Workspace write", "Ask for approval", "Full access") and a chevron-down 12 px; it opens a Menu of the agent's access modes, each with its icon. A bypass mode (one that lifts the agent's permission prompts) shows a warning glyph in `status.warning.fg` in place of the shield while it is selected [P11], and an optional caption in `caption`, `text.secondary` follows the chip (for example "Next resume: Plan"). No modes means no chip. Access stays its own chip, not inside the Model picker (approved v47 desktop and v50 Android composers). In composers with placement (start page, empty start page, Tasks) the "Chat | Terminal" switch follows the access chip (SegmentedControl, sunken variant: no border, `surface.sunken` track, the active option in `fill.selected.raised`). Then up to 2 extension composer actions as icon buttons (contribution point 11).
  - Flexible gap.
  - Right: Model picker chip (agent icon, model, effort; see ModelPicker), a dictation icon button (mic, shown when voice is enabled), and the Send button. Tasks adds a "Start now" ghost chip (clock icon) before the Model picker chip.
  - All bottom-row chips and buttons (attach, access, Chat | Terminal, Start now, Model picker, mic) are borderless: no border and no fill at rest, `fill.hover.raised` and `text.primary` on hover, `fill.selected.raised` while their menu is open, the focus ring on keyboard focus. Chips use the pill shape (`radius.full`).
- Send button: `size.control.default` (28 px) circle (`radius.full`), arrow-up icon 16 px. Ready: `accent.default`, `text.on-accent`. Empty: `fill.disabled`, `text.disabled`. While the agent runs and the text area is empty it becomes Stop (square icon, `surface.raised` fill with `border.strong`, `text.primary`). With text while the agent runs it reads as Queue (arrow-up with a clock badge) and queues the message.

## Variants and sizes

| Variant | Difference |
|---|---|
| Session | As above. |
| Start page and empty start page (D-AG-01) | Text area minimum 3 lines (`size.composer.start-min-height`, 66 px). A placement bar (host `monitor`, project with the project icon, worktree `git-branch`, each a borderless button with its icon on the left) is attached to the Composer's top edge: same `border.default`, no bottom border, top corners `radius.lg` plus 2 (10 px), inset `space.3` from the Composer sides, `surface.raised`. The "Chat \| Terminal" switch sits in the bottom row, never in the bar. |
| Tasks | Centred at 760 px under a centred "Workspaces / Bot Teams" switch (sunken SegmentedControl); the same placement bar (in Bot Teams: team and project); bottom row access chip, Chat \| Terminal, Start now, Model picker, Send. |
| Conference room | Same body. Placeholder "Tell the team what you need, @ to mention a bot". The selector in the Model picker's place shows the lead bot (team character and name, for example "Mara") instead of a model. A bot mention chip carries the bot's character at `size.avatar.sm`. |
| Android | A floating card pinned above the keyboard, 1 to 6 lines: +, Model picker chip with the agent icon, reasoning bars, access lock, microphone and Send, in the desktop order. Send 44 dp visual with 48 dp hit target. A one-line pill carousel of options or suggestions sits above it and scrolls sideways; it never repeats agent, model and effort. |

## States

| State | Visual | Tokens |
|---|---|---|
| default | Placeholder, Send disabled, no resting border | `surface.raised`, `text.tertiary` |
| hover | Border steps up | `border.strong` |
| pressed | Not applicable to the container; buttons use their own pressed fills | `fill.pressed.raised` |
| focus-visible | Container border becomes the focus ring (always shown when the text area has focus) | `border.focus`, 2 px |
| typing | Send ready; draft saved per session after 300 ms | `accent.default` |
| selected | Chips: selected chip (focused) shows the ring; text selection uses `selection.bg` | `border.focus`, `selection.bg` |
| disabled | The session is archived or the agent account needs sign-in (an unreachable host is the "disconnected host" state below): area fill and text, with the reason line "Sign in to Claude to continue" and its action | `fill.disabled`, `text.disabled` |
| loading | Starting a session (start page): Send shows a spinner and the area is read-only for the moment | `agent.running` |
| empty | As default | `text.tertiary` |
| error | A send failed: a line above the text "Message not sent: <reason>" with Retry, the draft stays. A long reason wraps to at most three lines, then ends in an ellipsis, with the full text in a tooltip on hover and in the row's accessible text, as in Banner (A117). Retry sits at the trailing edge of the first line; when the composer is too narrow for it there, it drops under the text, aligned with the start of the text, as Banner's actions do. | `status.danger.fg`, octagon-alert glyph |
| drop target | A file is dragged over: 1 px dashed `accent.fg` border, fill `accent.subtle.raised`, text "Drop to attach" | `accent.fg`, `accent.subtle.raised` |
| long content | Text area scrolls after 8 lines. A chip name truncates at 24 characters with an ellipsis, full name in the tooltip | `text.primary` |
| disconnected host | The Composer stays enabled, and the message stays in it: it is not queued (pending-owner-review item 25). A caption under the text area reads "VPS can't be reached. Your message stays in the composer." Send is disabled until the host is reachable | `agent.unreachable`, `text.tertiary` |

## Behaviour (handoff)

- **Send keys.** Enter sends (or queues while the agent is busy; while the host cannot be reached, Send is disabled and the message stays in the composer, never queued); Shift+Enter inserts a new line. `Mod+Enter` also sends. A setting "Enter inserts a new line" swaps them so that only `Mod+Enter` sends. While an IME composition is active, Enter never sends.
- **Stop.** The Stop button stops the run. With the text area empty and an agent running, Escape shows a hint "Press Escape again to stop" for 3 seconds; a second press stops. This avoids accidental interrupts.
- **No key hint row (A108, owner 2026-11-29).** No composer shows a row of key hints under it: not the start page, not a session. Nothing replaces it inside the composer; the placeholder already names `@` and `/`. The keys are listed in the Keyboard shortcuts popover, opened from the status bar or with `Mod+/` (ShortcutList.md).
- **Mentions and commands.** `@` opens the mention menu (X-CH-09, A107): agents, files and sessions (Conference room: bots, teams and files); a pick becomes an inline chip with its icon. See "Mention menu and mention chips". `/` at the start of a line opens the command menu. Menus are Popovers anchored to the caret; Up and Down choose, Enter accepts, Escape closes.
- **History.** Up in an empty Composer restores the last sent message; Down moves forward.
- **Attachments.** Paste (images and files), drag and drop, the `+` menu. Files over the size limit are refused with an inline line, not a toast. Dropped files from a remote host path are referenced, not uploaded, when the session runs on that host.
- **Model picker.** `Mod+Shift+M` opens it (rebindable). Tab order is: placement bar buttons (when present), text area, attach, access chip, Chat | Terminal (when present), extension actions, Start now (Tasks), Model picker chip, dictation, Send.
- **Focus.** Opening a session focuses the text area. Sending keeps focus there. A closed popover returns focus to its trigger.
- **Draft.** The draft is saved per session and restored on return, including chips. Switching sessions never loses it.
- **Resizing.** The Composer follows the column. Under 480 px extension action buttons collapse into the `+` menu.
- **Motion.** Height changes while typing are instant. The drop target border appears over `duration.fast`. Reduced motion: no change.
- **Accessibility.** The text area is a multi-line text box named "Message to Claude" (agent name) with the placeholder as description. Send is named "Send message", "Queue message" or "Stop", and states its disabled state. Chips are a list named "Attachments". Announcements: "Message queued", "Attached 2 files". Errors are polite status lines, tied to the area with `aria-describedby`.
- **Extension limits** (contribution point 11). An extension may add up to 2 composer actions (icon, tooltip label up to 32 characters, optional popover up to 320 px wide) that change attachments or draft text through a visible step. It cannot send a message, change the draft silently, or move or hide Send or the Model picker.

## Mention menu and mention chips (X-CH-09, A107)

Typing `@` opens a menu of things the message can point at. A pick becomes a chip inside the text, with its own icon. Artboard: `artboards/sh-composer-mentions.dc.html`.

**Trigger.** `@` at the start of the text or after a space or a line break opens the menu; an `@` inside a word (an email address) does not. The text typed after `@` filters the menu; there is no separate search field. The menu is a Popover anchored to the `@`, above the line when there is room (the Composer sits at the bottom of the window), else below, aligned to the `@`'s left edge and kept inside the window.

**Panel.** `surface.overlay`, `border.default`, `radius.2xl` (16 px), `shadow.e2`, width `layout.picker.width` (320 px), padding `space.1`, overflow clipped to the panel bounds. The list scrolls after 10 rows; section headers scroll with their rows.

**Sections, in this order.** Only sections with rows show.

| Composer | Sections |
|---|---|
| Session, start page, empty start page, Tasks (Workspaces) | Agents, Files, Sessions |
| Conference room, Tasks (Bot Teams) | Bots, Teams, Files |

- Agents: the agent kinds that can run on the composer's host with a usable sign-in, in the Model picker's order. All of them with an empty query.
- What ships first: Agents and Sessions (and Bots and Teams in the Conference room) come from lists the host already has; Sessions are filtered on the client, because the session list has no search. Files appears only when the host gains a workspace file list or search method; until then the section is absent, never an empty or disabled section.
- Files: files of the composer's workspace (session) or of the project and worktree chosen in the placement bar (start page). With an empty query: files open in the Work panel, then recently changed files; at most 5. While the file list loads, two Skeleton rows.
- Sessions: sessions of the same project, newest activity first, without the current session; at most 5.
- Bots and Teams: as before (Conference room spec). Each shows at most 5.
- With a query, each section shows its best 5 matches. Typing more narrows the list; there is no "show all" row.
- Apps and projects are not listed. Apps are not a MassOrca v1 concept (they came from an unmerged pv96 branch). The project comes from the placement bar, and a session belongs to one project, so a project mention would repeat or contradict it.

**Section header.** Overline in `caption` (uppercase, letter spacing as Picker group headers) `text.tertiary`, height 24 px, padding `space.2` horizontal: "AGENTS", "FILES", "SESSIONS", "BOTS", "TEAMS". A `space.1` gap above every header but the first.

**Row.** One line, height `size.control.default` (28 px), padding `space.2` horizontal, `radius.xl` (12 px, nested inside `space.1` padding), gap `space.2`: icon 16 px (`size.icon.sm`), the name in `body-sm` `text.primary`, then the secondary text in `caption` `text.tertiary` after a `space.2` gap, truncated with an ellipsis. Matched characters use `match.bg`.

| Section | Icon | Name | Secondary text |
|---|---|---|---|
| Agents | the shared AgentIcon in its own colours, never tinted (A102) | the agent name, "Claude" | the active account's label, "work"; nothing when there is one account |
| Files | the file-type icon (FileTree, A46 to A48) | the file name, "Composer.md" | the folder path from the workspace root, "docs/design/components", truncated in the middle |
| Sessions | `message-square` in `text.secondary` | the session title | the agent name and last activity, "Codex, 2 h ago" |
| Bots | the bot's team character at `size.avatar.sm` | the bot name | the team name |
| Teams | the team character at `size.avatar.sm` | the team name | "4 bots" |

**Active row.** The first row is active when the menu opens and after each keystroke. The active row uses `fill.selected.overlay`; hover uses `fill.hover.overlay`. Up and Down move across sections and skip headers; they stop at the first and last rows. Enter or Tab accepts the active row. A click accepts a row. Escape closes the menu and leaves `@` and the query as plain text. Moving the caret out of the query, or deleting the `@`, closes it.

**No match.** One row, not selectable: "No agents, files or sessions match "xyz"" in `body-sm` `text.secondary` (Conference room: "No bots, teams or files match "xyz""). The menu stays open while the user keeps typing; a space typed after no match closes it and leaves the text as typed.

**Accepting.** The `@` and the query are replaced by a chip, followed by one space, and the caret goes after the space.

**Mention chip, inline.** A chip sits in the text flow, on the line where it was typed; it is not moved to the chip row above the field (that row is for attachments).

- Size: height `size.tag.height` (20 px), centred in the `chat` line (22 px); `radius.full`; fill `surface.sunken`, `border.subtle` 1 px; padding `space.1` before the icon, `space.2` after the name; gap `space.1`.
- Content: the item's icon at 16 px, as in its menu row (an agent shows its own AgentIcon in its own colours), then the name in `label` `text.primary`. The name truncates at 24 characters with an ellipsis; the tooltip has the full name and the secondary text ("docs/design/components/Composer.md", "Session: Fix the build, Codex").
- No remove button inside the chip, so the text never reflows on hover.
- Keyboard: the chip is one unit. Backspace right after a chip deletes the whole chip in one press; Delete right before it does the same. Left and Right move over it in one step. A selection that touches a chip includes all of it. Undo restores it. Copy puts the plain text in the clipboard ("@Claude", "@docs/design/components/Composer.md", "@Fix the build").
- Focus: the caret never enters a chip. A click on a chip places the caret after it.
- States: hover shows the tooltip after `duration.tooltip-delay`; the chip has no hover fill. A chip that no longer resolves (its file was deleted, or the start page's placement moved to another project) keeps its place with `alert-triangle` 16 px in `status.warning.fg` instead of its icon and the tooltip "Not in this project"; it is sent as plain text. A disabled Composer draws chips in `text.disabled`.
- Same chip in every composer: the start page and the session composer share the body, so the chip looks and behaves the same in both. In the start page, sessions and files come from the placement bar's project and worktree.

**Accessibility.** The menu is a listbox named "Mention" with one group per section, named by its header; the text area points to it with `aria-activedescendant` while it is open. A chip is read as its name and kind: "Claude, agent", "Composer.md, file", "Fix the build, session". Accepting announces "Mentioned Claude".

**What a mention sends (owner, 2026-11-29).** The mention travels inside the message, and the agent that receives the message acts on it; the app starts nothing on send. The goal is to drive other agents from one agent without leaving the chat and without "+ Create".
- Agent chip: shows the agent's own icon and name and carries the agent kind id (`antigravity`). It is sent as `@` plus the kind id, "@antigravity", which names one agent kind with no ambiguity. The receiving agent starts the child session with that agent and chooses the effort that fits the task. Tooltip: "Antigravity, agent (antigravity)". No copy says or implies that the app will launch, start or create anything.
- Session chip: a reference the receiving agent can act on (read it, continue from it). It carries the session id and is sent as "@" plus the session title, with the id beside it in the reference the core attaches. Tooltip: "Fix the build, session. Codex, 2 h ago".
- File chip: becomes an attachment, which the agent kind's template writes as `@path`. Tooltip: its path.
- The owner's example reads as written: "use @antigravity in a child session to explore the file list" asks the receiving agent to start that child.
- Trace, existing surfaces only: when the receiving agent starts a child, it shows where every child already shows. That is the Delegation tree card in the transcript (DelegationTree.md: the child's row with its agent icon, status and the task it was given) and the Child sessions card in the Session summary. No new surface, no extra row for the mention itself.

## GPUI notes

- GPUI has no ready multi-line text editor with IME, selection, undo and mentions. Plan a shared text input element used by the Composer, text fields and the terminal composer; spike IME on all three OSes first (Windows TSF, macOS NSTextInputClient, Linux IBus and Fcitx).
- Chips are inline elements inside the text flow when they come from `@`, and block elements in the chip row when they are attachments. Keep the mention chip as an atomic inline run (delete removes it as one). Draw it as an inline box in the text layout with its own icon image; the buffer holds one placeholder character per chip with the item's id, so caret moves, selection and undo treat it as one character.
- The container's focus ring is the border colour swap, not an extra outline, so the layout does not shift.
- Drop targets: handle file drop events on the container and draw the dashed border as a quad pattern, not a CSS style.

## React Native notes (Android)

- A TextInput with `multiline`, `maxHeight` 6 lines, inside a container that respects the IME inset (`KeyboardAvoidingView` or edge-to-edge insets). Send is 44 dp with a 48 dp hit target; the attach and model chips are 44 dp with 48 dp hit targets and 8 dp spacing.
- Attach opens a bottom sheet (files, camera, gallery). The Model picker is a sheet.
- Suggestions: a horizontal chip row above the field when the draft is empty; each chip is a 44 dp target.
- TalkBack: the field announces its hint; Send announces its disabled state; queued messages are announced.

## Desktop vs Android differences

| Aspect | Desktop | Android |
|---|---|---|
| Send key | Enter, Shift+Enter, `Mod+Enter` | Send button; the keyboard's action key inserts a new line |
| Attach | Menu, paste, drag and drop | Sheet, paste |
| Mentions and commands | `@` and `/` menus (Popover); inline mention chips (A107) | `@` and `/` menus as an anchored list above the keyboard, same sections, 48 dp rows; the same inline chips |
| Suggestions | None | Chip row above the field |
| Model picker | Popover chip | Sheet chip |
| Dictation | Overlay (`Mod+E`) | Keyboard dictation plus the mic button |

## Copy

- Placeholder: "Ask anything, @ to mention, / for commands" (A107 shortens A33's "@ to mention files", since `@` now reaches agents and sessions too). Conference room: "Tell the team what you need, @ to mention a bot".
- Send labels: "Send message", "Queue message", "Stop".
- Mention menu: section headers "AGENTS", "FILES", "SESSIONS", "BOTS", "TEAMS"; no match "No agents, files or sessions match "xyz""; chip tooltip "Not in this project"; announcement "Mentioned Claude".
- Hints and errors: "Press Escape again to stop", "Drop to attach", "Message not sent: <reason>", "VPS can't be reached. Your message stays in the composer.", "Sign in to Claude to continue".

## Token gaps and open points

Token gaps: none. The text area limits are `size.composer.min-height` and `size.composer.max-height`; the Send button diameter is `size.control.default`.

Open points:
- Mentions (A107): the exact wire form of the agent and session references (how the kind id and session id travel beside the readable `@` text) is the core's; the chip and its tooltips do not change with it.
- Escape twice to stop is a proposal; the owner has not set an interrupt key.
- Large pastes (over 2,000 characters) could become an attachment chip; not designed.
- Resolved (consistency pass, 2026-11-13): access is its own chip in the bottom row (A33), not only inside the Model picker; the "Chat | Terminal" switch survives in the bottom row of composers with placement (A30, A32).
