# 0186: Hosted review provider

Status: accepted, 2026-11-28.

## Context

The desktop needs three things about a branch's pull or merge request (SCM-07 and SCM-09): its state, number, link and
failing-checks mark; whether one can be created now; and creating one. Decision 0010 deferred provider behaviour to a
later phase. This decision covers that phase for these three operations only. Forks, web links and the other provider
operations stay deferred.

## Decision

Three methods on the new capability `hosted-review/1`, provider-neutral by name:

| Method (`hosted_review.*`) | Orchestrator name | Params | Result |
| --- | --- | --- | --- |
| `for_branch` | `hostedReview.forBranch` | `workspace` | `outcome`: `review` (provider, review), `no_review` (provider), or `unsupported` (provider) |
| `create` | `hostedReview.create` | `workspace`, `base`, `title`, `body`, `draft` | `outcome`: `created` (review), or `refused` (reason, existing review when there is one) |
| `creation_eligibility` | `hostedReview.getCreationEligibility` | `workspace` | `can_create`, `blocked_reason`, `lookup`, `review`, `default_base`, `head`, `provider` |

The names follow the wire style of the other features (`git.branch_create`), so `hostedReview.*` becomes `hosted_review.*`.

A review carries `number`, `title`, `state` (`open`, `draft`, `merged`, `closed`), `url` and `checks` (`failing`,
`pending`, `passing`, `none`). The checks mark is one value over every check: a failure wins, then pending, then passing.

Provider behaviour follows pv96 at commit `d3c6311a531`: the blocked reasons and their order come from
`hosted-review-creation.ts`, the create refusal from `create-pr-error-classification.ts`, the lookup from
`pr-branch-lookup.ts`. `unsupported` is a normal result, never an error.

### Provider

A trait (`ReviewProvider` in `crates/core-hosted-review`) with `for_branch` and `create`. Eligibility is one set of
git-state rules shared by every provider, so it lives in the service, not in the trait. GitHub is the first
implementation and runs the user's `gh` through `massorca_process`, in the workspace directory, with argv only. GitLab
(`glab`) is a later row behind the same trait. The provider is chosen from the primary remote's identity: `github.com`
uses GitHub; every other host, GitLab included, answers `unsupported`.

GitHub Enterprise is not recognised in this build: decision 0114's classifier marks only `github.com` as GitHub, so an
Enterprise remote answers `unsupported`. Accepted for now; adding it needs the host, which the identity does not yet carry.

### Rate limits and caching

A branch lookup is one `gh pr list --head <branch> --state all --json ...` call, covering state, URL, title and checks.
Its answer is cached per (workspace directory, branch, head commit) for 45 seconds. `create` drops the workspace's
answers. Nothing polls: a caller asks again when it needs the answer.

### Security

- The service never reads `gh auth token`, never reads or logs a token, and never writes one into a file.
- `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, `GH_HOST`, `GH_REPO` and `GH_DEBUG`
  are removed from the child environment, so an inherited token or a redirecting variable is never handed to `gh`.
  `GH_CONFIG_DIR` is left alone, because `gh` needs it to find the user's login. Accepted: a host that logs in with an
  environment token must run `gh auth login` on that host instead.
- `gh` runs with `GH_PROMPT_DISABLED=1` and `GH_NO_UPDATE_NOTIFIER=1`.
- The repository is named to `gh` as `--repo=github.com/OWNER/REPO`, with the host explicit and the `=` form. The owner
  and the repo must each be one plain segment: characters `A-Z a-z 0-9 . _ -`, not starting with `-`, not `.` or `..`.
  A remote whose path has more segments (`https://github.com/a/b/c.git`) or any other character answers `unsupported`,
  so `gh` never reads a path segment as a host. `--head=` also uses the `=` form.
- The provider's answer is cached per (workspace directory, repository, branch, head commit); a changed remote does not
  read the old repository's answer.
- `MASSORCA_GH` is used only when it is an absolute path; a relative value falls back to `gh` on the PATH.
- Each reader thread's output is collected only until the command's deadline; a pipe still held open then (a grandchild
  keeping it) is abandoned and the call answers unavailable, so no call waits without bound.
- The fake `gh` used by the tests is a `[[bin]]` with `required-features = ["test-support"]`, so a normal build does not
  contain it.
- Arguments are an argv vector. The body goes through a file in a private folder (`0700` on Unix), removed afterwards.
- Titles and bodies never reach a log at info level. Error messages name a cause, never the provider's output.
- A missing `gh` answers `hosted_review.provider_cli_missing`; a `gh` that is not logged in answers
  `hosted_review.not_authenticated` (by exit code 4 or its login phrases, as pv96 does). Inside `creation_eligibility`
  the same two causes are blocked reasons, not errors.
- The service runs on the host it is on, so SSH hosts use their own `gh` and login.

### Method-name and capability mapping

Capability `hosted-review/1`. Codes: `hosted_review.provider_cli_missing`, `hosted_review.not_authenticated`,
`hosted_review.unavailable`, `hosted_review.create_failed`.

### gh version floor

Not verified. The commands use `gh pr list` and `gh pr create` with `--json`, `--head`, `--state`, `--limit`, `--repo`,
`--body-file`, `--draft` and the `statusCheckRollup` field. pv96 tests against `gh 2.98.0`. The floor must be checked
against older releases before the feature ships.

## Consequences

- Decision 0010's deferral of provider behaviour is superseded for the three operations above. Forks, web links and
  the other providers remain deferred.
- The CLI gains `massorca review show | create | can-create`, one per method.
- Tests run only against a fake `gh` (a `[[bin]]` test helper) in a throwaway folder; the real `gh` and the network are
  never reached.
