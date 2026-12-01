# 0200: Paced background refresh of branch reviews

Status: accepted, 2026-12-01.

## Context

Decision 0189 pauses branch review lookups after a rate-limit refusal and keeps the last known answer, but every
lookup is still asked for by a client, and the 45-second answer cache of 0186 is the only spacing between them. SCM-08
asks for review status that "refreshes in the background within a budget", with visible worktrees first. This
decision is the second part of SCM-08.

## Decision

A new capability, `hosted-review-refresh/1`, with two methods and one topic:

| Method | Params | Result | Permission |
| --- | --- | --- | --- |
| `hosted_review.enqueue_refresh` | `workspace`, optional `active` (default `false`) | `queued`, `waiting` | read |
| `hosted_review.refresh_now` | `workspace` | the same answer as `hosted_review.for_branch` | read |

- **Queue.** The host keeps one queue of workspaces waiting for a background refresh, in memory. An `active`
  workspace (one a person is looking at) waits ahead of the inactive ones; a workspace already waiting keeps its place
  and moves up when it turns active. At most 64 wait: a newcomer drops the oldest inactive one, and is refused
  (`queued: false`) only when all 64 are active.
- **Background pacing.** A host task takes at most one workspace every 10 seconds, and at most 20 in any five minutes.
  It asks the provider again instead of the kept answer, still under the 0189 pause, so a paused host spends nothing
  and answers with the last known state. A failed refresh is dropped; the workspace is refreshed again when a client
  queues it again.
- **Asked for now.** `hosted_review.refresh_now` asks the provider again at most three times in any 30 seconds per
  host; past that it gives the kept answer, as `hosted_review.for_branch` would.
- **Topic.** `hosted_review.changed` (the id is the workspace id) goes out when a background or asked-for refresh gives
  an answer different from the last one announced for that workspace. Clients read the answer with
  `hosted_review.for_branch`, which now holds it.
- **Agent runs.** Both methods name their `workspace`, so the run guard of decision 0191 scopes them like the other
  review reads.

Older clients never call the new methods and ignore the unknown topic; older hosts are refused on the client with
`service.capability_missing`. `massorca review refresh [-w] [--active]` and `massorca review refresh-now [-w]` are the
command-line entry points.

## Consequences

- A client can keep every workspace's review current by queuing them, and the host spends at most 20 lookups in five
  minutes on it, plus at most three asked-for ones in 30 seconds.
- The queue lives in the service process; a restart forgets it, and clients queue again.
- The search budget for counts, the GitLab budget, and separate quota scopes for GitHub Enterprise hosts and WSL
  runtimes remain later work.
