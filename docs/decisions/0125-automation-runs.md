# 0125: Automation runs (AUTO-03, AUTO-04, AUTO-06, AUTO-07, first version)

Status: accepted, 2026-11-26. Automations run on their schedule on the host that keeps them, can be run now, and keep a
run history with each run's outcome and result.

## Context

Decision 0123 stored automation definitions and left their runs to AUTO-03. The inventory (docs/inventory/automations.md)
asks for a schedule engine with missed runs and retention (AUTO-03), run now and run history (AUTO-04), the agent launch
(AUTO-06) and run completion with output and usage (AUTO-07). Decision 0082 gives one engine for routines and
automations; its claim, zone and occurrence rules are reused unchanged, and the Bot Teams routine timer is the model for
the timer, the claim and the sweep at start.

## Decision

- D1 Owner. The service that keeps an automation runs it. In this product the core always runs as a service, so
  schedules keep running while no window is open; the desktop-only rule "no window, no run" does not carry over. A
  remote client never runs a host's automation itself: it asks that host with `automation.run_now`.
- D2 Store. Migration step `automation_runs`, appended after `automations`. One row per run: its automation (`ON DELETE
  CASCADE`, so removing an automation removes its history), a number, the trigger (`schedule` or `manual`), the
  occurrence it stands for, how many occurrences it folds, its state, the agent's outcome, its session and workspace, a
  reason with its code, the result text, token counts, and its start, end and creation times. The state CHECK lists
  every AUTO-04 status, including the ones this version never writes (`pending`, `skipped_precheck`,
  `skipped_needs_interactive_auth`), so later versions need no table rebuild.
- D3 Numbers. A run's number is one more than its automation's highest, given in the insert. Retention keeps the newest
  runs, so the highest number is never pruned and a number is never given twice.
- D4 Timer. A check every 60 seconds and one at start (AUTO-03). Only enabled automations whose stored next run has
  passed are read. A claim is the compare-and-swap of decision 0082 on `next_run_at`; it stores the claim's runs and
  `last_run_at` in the same transaction, so two overlapping checks never start one occurrence twice. Each automation is
  claimed and started before the next one is claimed. A schedule that no longer compiles is skipped with a warning and
  tried again at the next check, so a repaired one resumes; nothing is recorded for it. The service starts the timer and
  the run listener beside the routine timer, and stops them on the same signal.
- D4a Edits. An edit, enable or disable writes the definition without `next_run_at` or `last_run_at`, which only a claim
  moves. When the schedule changes (or the automation is enabled or disabled), the next run is moved by a
  compare-and-swap on the stored next run, read again on each miss, so a claim made between the edit's read and its
  write is never undone and its occurrence never runs twice.
- D5 Missed runs. The latest due occurrence runs once when it is no later than its grace (720 minutes when unset) plus
  two checks of slack, as pv96 allows; otherwise it is recorded `skipped_missed` with `automation.run_missed`. Earlier
  occurrences a claim skips are folded into one `skipped_missed` row with their count. Nothing missed is replayed.
- D6 No project. An automation without a project (its project was removed) records `skipped_unavailable` with
  `automation.no_project` and starts nothing, whether scheduled or run now. A manual run records the same row and
  returns it, so the person sees why.
- D7 Run now. `automation.run_now` (permission `workspace`) starts a run at once and does not move the schedule. It
  returns the run as recorded: `dispatched` with its session, `dispatch_failed` with the reason, or
  `skipped_unavailable`. `automation.runs` (permission `read`) lists one automation's runs newest first by number, 20 a
  page by default and 100 at most, with `before` and `next_before` as the cursor.
- D8 Launch (AUTO-06). A run starts the automation's agent through `agents.start`, the start tasks use, with the
  automation's prompt and name as its title, and a request id per run (`automation.run:<run id>`) so a retry finds its
  session. Where it runs: a git project gets one worktree kept for the automation (named as a task's worktree is, from
  the automation's name and six characters of the random end of its id; made on its first run, request id
  `automation.worktree:<id>`), so runs never write in the person's own checkout and worktrees do not pile up; a folder
  project runs in its folder's workspace, made when it has none and shared by several writers. A second run while the
  first still writes in the same worktree is refused by the one-writer rule and recorded `dispatch_failed`.
- D9 Rights. A run gets no vault secrets and starts in its agent's default permission mode. An automation records no
  creator, so no run may claim host-admin rights; giving secrets to runs waits for a definition that records an admin
  creator, as routines do (decision 0071).
- D10 Completion (AUTO-07). A listener follows the agents domain, reads every session at start and after a lag, and
  ends the dispatched run of a session: `completed` with the agent's outcome and result when it reports Done from a run
  the host can see; `dispatch_failed` with `automation.run_exited` when the agent exits without Done; `dispatch_failed`
  with `automation.run_stranded` when the agents domain forgets the session. An unverifiable session leaves the run
  `dispatched`: loss of contact is never evidence that the agent ended. A Done that landed before the run named its
  session is settled right after the start. The listener reads every session at start and after a lag, and then fails
  with `automation.run_stranded` every dispatched run whose session the store no longer has, since its Forgotten event
  was missed; a run whose session exists stays, whatever that session shows. At the next start, a run still
  `dispatching` whose agent session exists (found by its request id) is attached to it and settled from it: the
  service stopped after the agent started and before the start was saved. Any other run still `dispatching` is failed
  with `automation.run_interrupted`. A `dispatched` run is kept and settled from its session.
- D11 Output. A run keeps the agent's last result text, which the agents domain caps at 16 KiB; the host keeps at most
  16,384 characters, dropping older text from the front. The full terminal snapshot of pv96 is not kept in this
  version.
- D12 Usage. Agent sessions report no token usage yet, so every run shows usage `unavailable` with the reason "the agent
  session reports no token usage". The token columns are stored for when they do.
- D13 Retention. The newest 100 final runs per automation are kept (pv96's number); runs in progress are never
  evicted. Pruning happens after each claim, each manual run and each run that ends.
- D14 Events. Topic `automation.changed`, whose id is the automation, fires when a run is recorded, starts or ends, so
  clients read the history and the last and next runs again. A worktree or folder workspace made for a run is
  announced with `workspace.created`.
- D15 Protocol. Capability `automation-runs/1`, beside `automations/1`. New fields are optional and new enums decode an
  unknown value as `Unknown`, so older and newer peers keep working. An older host answers the new methods as unknown;
  the CLI says the host is too old.
- D16 Next run. Now that runs advance it, an automation shows its stored next run instead of one computed at read time.
- D17 Calendar. With `include_done`, the Calendar shows an automation's completed runs from its kept history, placed
  at the occurrence they stand for; failed, missed and skipped runs are not shown as done (decision 0124, D3 amended).

## CLI

- D18 `massorca automations run <AUTOMATION> --now` runs it now and prints the run; `--now` is required, as for
  routines. `massorca automations runs <AUTOMATION> [--limit <N>] [--before <NUMBER>]` lists its runs. Both take
  `--json`.

## Desktop

- D19 The Automations page (artboard `ws-automations.dc.html`, D-AG-14) gives each automation Run now and Runs. Runs
  opens its run table: started, status, duration and the result or reason. The table is read when it opens, after a
  run now, and when `automation.changed` arrives, which also reads the list again for its last and next runs.

## Not in this version

- Extra agent arguments and session reuse (AUTO-06): the owner direction asks for plain launch first. They need new
  definition fields and destinations (AUTO-02).
- The precheck (AUTO-05), host ownership and fencing (AUTO-08), remote and SSH scheduling (AUTO-09), run terminal
  retention (AUTO-10). Destinations, per-run worktrees and folding repeated `skipped_unavailable` rows (AUTO-02) are
  decision 0127.
- Token usage (no session reports it) and the plain-text output snapshot beyond the result text.

## Amendment: host ownership, fencing and orphans (AUTO-08, 2026-11-29)

The Teams decision block is full, so AUTO-08 is recorded here. It refines D1: the service that keeps an automation
still runs it, and each automation now also names the one host it runs on.

- A1 Owner. An owner is the authority, the keeping service's host id (a random id the store creates once and keeps
  across opens), plus a host selector: this host, or an SSH target by its stable id with the registration generation
  the owner was captured at. A revision rises each time the owner changes or is adopted again. The desktop has no
  authority of its own, since the core always runs as a service (D1); a paired client sees the service's host id. A
  copied profile keeps the store, so it keeps the same authority as the profile it was copied from.
- A2 Store. One file step, `0120-202611291200_automation_owners`: `service_host` (the host id), `ssh_targets` (id,
  generation, registered) and `automation_owners` (one row per automation, removed with it, with the host selector,
  the revision, the state `owned`, `orphan` or `ambiguous`, and the reason). `host_kind` has no CHECK, so a kind another
  build wrote reads as ambiguous instead of failing the open. A new automation is owned by this host at revision 1.
- A3 Load pass. Each store open classifies every owner in one immediate transaction (it waits for another writer
  instead of failing a lock upgrade) and writes only what changed, so a second pass writes nothing. A pass that still
  fails is logged as a warning and does not fail the open: an automation without an owner row is never due. A row without an owner (stored before AUTO-08) is adopted as this host's. An SSH owner captured
  before generations gets the live target's generation stamped and its revision raised. Then: target not registered is
  an orphan `ssh_target_removed`; another generation is an orphan `ssh_generation_changed`; an SSH owner whose project or
  destination workspace lives on this host is an orphan `workspace_spans_hosts`; any other SSH owner, such as one whose
  project was removed, is an orphan `ssh_runs_unavailable`, since nothing runs on an SSH target until AUTO-09. So no SSH
  owner is runnable here yet. Fields that contradict each other
  (an SSH kind without a target, this host with a target, an unknown kind) are `ambiguous`. A registry change and an
  edit run the same pass.
- A4 Re-adoption. Registering a removed SSH target again under the same id moves it to the next generation and rewrites
  the generation of the owners captured at an older one, raising their revision. Runs belong to their automation, so
  they move with it. A target registered again while live keeps its generation and adopts nothing. So an orphan
  `ssh_generation_changed` arises only from a stale owner, one written with a generation the target no longer has; a
  register never clears it.
- A5 Never run blindly. The timer only reads owned automations, and its claim writes only while the automation is still
  owned. `automation.run_now` refuses an orphan before anything is recorded: `automation.ssh_target_removed`,
  `automation.fencing_required` (generation changed or ambiguous) or `automation.destination_invalid` (spans two hosts,
  or SSH runs unavailable). Its run record is written only while the automation is owned at the revision the fence saw.
  An orphan may still be edited, enabled, disabled or removed.
- A6 Fencing. `automation.update` and `automation.run_now` take an optional `expected_owner`. One that is not the owner
  now is refused with `automation.owner_changed`, or `automation.ssh_target_removed` when it names a target that is not
  registered; the refusal's data is the owner now. A request without it, from an older client, is checked against the
  owner now: the owner is captured at the protocol boundary. `run_now`'s params stay a selector for older clients. An
  edit writes only while the owner is at the revision its fence saw, so an owner changed between the check and the
  write is refused with the same conflict codes.
- A7 Protocol. Capability `automation-owners/1`. `Automation.owner` (owner, state, reason code and sentence) and
  `AutomationList.orphan_count` are optional with serde defaults. A host kind or state this build does not know decodes
  as `Unknown`; a service also sends host `Unknown` for an ambiguous owner. The orphan reason codes are
  `automation.ssh_target_removed`, `automation.ssh_generation_changed`, `automation.workspace_spans_hosts`,
  `automation.ssh_runs_unavailable` and `automation.owner_ambiguous`.
- A8 CLI. `automations show` prints the owner, its state when not owned, and an owner token
  (`<host-id>/this_host/<revision>`, `<host-id>/ssh/<target>/<generation>/<revision>` or `<host-id>/unknown/<revision>`,
  with `%` and `/` inside the host id and target written `%25` and `%2F`). `automations list` ends with
  the orphan count and each orphan's reason when there are orphans. `run` and `edit` take `--expect-owner <TOKEN>`.
- A9 Enable, disable and remove. `automation.enable`, `automation.disable` and `automation.rm` take the same optional
  `expected_owner`, refused as in A6 with `automation.owner_changed` or `automation.ssh_target_removed`; their params
  (`AutomationFencedRef`) decode an older client's plain selector, which is checked against the owner now. The check is
  part of the write: a disable writes, and a remove deletes, only while the owner is at the revision its fence saw, and an
  enable only while it is also owned. An orphan is never enabled, so it never shows enabled without being able to run: it
  is refused with the code `run_now` gives it (A5). Disabling or removing an orphan stays allowed, so a person can clean
  up. The CLI's `enable`, `disable` and `remove` take `--expect-owner <TOKEN>`. Capability `automation-owner-fence/1`:
  a host with only `automation-owners/1` ignores the field, so the CLI refuses `--expect-owner` on these three against
  a host that does not offer it, and sends the plain selector without a token. An automation without an owner row can
  still be disabled or removed by a request that echoes no owner, as before AUTO-08, since it never runs; one that echoes
  an owner is refused with `automation.fencing_required`, and an enable is always refused.
- A10 Fenced start. A recorded run starts its agent only while the automation is still owned at the revision it was
  recorded at: `run_now`'s fence revision, or the revision the timer's claim now also requires. The dispatch checks it
  before a workspace is made, and the run's intent (the session it reuses or starts after, and its workspace) is
  recorded only while the owner is at that revision and owned: the check is part of that write. A run that fails the
  check starts and prompts nothing and is failed with `automation.owner_changed`, or the code its orphan reason maps to
  (A5). A workspace placed for it, made or found, stays recorded on the failed run, and one it made is announced as
  after a start: removing work is riskier than showing it. A gap remains between that write and the agent's start or
  prompt, since starting an agent is not part of a store write. The dispatch lock only serializes dispatches: SSH target
  registry changes and owner writes do not take it.

Not in this amendment:

- Registering, listing and removing SSH targets from a client, SSH automation scheduling, and projects that live on an
  SSH target (AUTO-09). Until then nothing but the store writes an SSH owner, and no SSH owner runs here.
- A pairing revision on the authority: pairing is recorded per device by the client, and the service cannot see it.
- Persisted host filters: no client stores one yet. The owner keeps the stable target id apart from its generation,
  so a filter can name the id alone.
- An adopt command for an ambiguous or changed-generation owner, the desktop
  orphan bucket, and hiding orphans from the calendar.
