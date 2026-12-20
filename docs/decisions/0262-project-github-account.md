# 0262: A project's GitHub account

Status: accepted, 2026-12-15. Lane SW-04 of `docs/plans/2026-12-15-observaciones-ui-teamwork-swarm.md` (observation O10,
plan default D6).

## Context

The owner wants "Add a project" to offer GitHub: pick one of the host's signed-in `gh` accounts, pick one of its
repositories, clone it, and have the project keep using that account even when the host's active `gh` account is
another one. `project.clone` (0201) and the multi-account `marketplace.service.gh_accounts` already exist; what was
missing is listing an account's repositories, cloning as an account, and remembering a project's account (SCM-02).

`marketplace.service.gh_switch` changes the active `gh` account of the whole host. Using it per operation would race:
two projects with different accounts, or the user's own terminal, would see each other's switch.

A spike against the installed `gh` 2.87.3 on the Windows development host, with three `github.com` accounts signed in,
showed:

- `gh auth token --hostname github.com --user <login>` prints the token of a non-active account; the active account
  stays as it was.
- `GH_TOKEN=<token> gh api user` answers as that account.
- `git -c credential.helper= -c 'credential.https://github.com.helper=!set +x; f() { set +x; test "$1" = get && printf
  '\''%s\n'\'' '\''username=x-access-token'\'' "password=$VAR"; }; f'` makes git use the token in `$VAR` for
  `github.com` alone, while stripping `SHELLOPTS`, `BASH_ENV`, and `ENV` from the child environment and scrubbing the
  token from captured stdout/stderr before building any error. The empty `credential.helper` clears every helper git
  read before it, URL-scoped ones included (here the system `manager` and the global `gh auth git-credential`), so
  neither answers first nor is asked to store the token. Another host gets no credential. A bogus token fails with
  git's authentication error.
- `gh auth git-credential get` with a `username` other than the active account answers nothing, so remembering a
  username in the clone's configuration would not select the account.

## Decision

- D1 Per-project account, kept apart from `Project`. Migration 0254 adds `project_github_accounts (project_id → host,
  login, updated_at)`, one row per project at most, deleted with the project, in the manner of
  `agent_account_choices`. `Project` gets no field: it does not derive `Default` and is built literally in about forty
  places. The account is read and written with `project.github_account.get` (`read`) and `project.github_account.set`
  (`host-admin`, because it picks which host credential a project acts as, like `gh_switch`); passing `account` to
  `project.clone` requires `host-admin` for the same reason, while cloning without `account` keeps `workspace`. A set
  with no account clears it, and every `project.github_account.set` invalidates the hosted-review caches like
  `gh_switch`. Only plain names are checked on set; whether `gh` holds the sign-in is checked when it is used.
- D2 Per-invocation token. When an operation runs for a project with an account, the service asks
  `gh auth token --hostname H --user L` (status environment, neutral folder, ten-second limit) and passes the token to
  that one child process: to `gh` as `GH_TOKEN` (`GH_ENTERPRISE_TOKEN` with `GH_HOST` for another host), set after the
  usual removal of token variables; to `git` through the ephemeral helper above, reading
  `MASSORCA_GIT_ACCOUNT_TOKEN`. The token is never on a command line, in a file, in a log, in a reply or in a fixture;
  `GhAccountToken`'s `Debug` redacts it. The host's active account is never switched.
- D3 No silent fallback. A project whose account has no usable sign-in is refused with
  `hosted_review.not_authenticated` naming the account, never served as the host's active account. The background
  review refresh skips such a project.
- D4 Where it applies:
  - Wired now: `project.clone` with `account` (the account is then kept for the project), the hosted review calls
    `hosted_review.for_branch`, `.refresh_now`, `.creation_eligibility`, `.create` and the background refresh, and the
    workspace git network operations `git.fetch`, `git.pull`, `git.push`, and `Git::fetch_tracking_base` during
    `workspace.create --refresh-base` and `git.rebase_base --refresh` whenever the target remote's `https://` host
    matches the project's stored account (reusing the shared ephemeral credential runner in `crates/core-git/src/git.rs`
    and falling back to normal behaviour when there is no stored account or the remote is on another host). A signed-out
    stored account fails clearly with `hosted_review.not_authenticated` (or `BaseRefresh::Failed` during
    `workspace.create --refresh-base`) rather than silently using another credential.
  - Not wired (out of scope): interactive terminals and agent runs launched inside a workspace still inherit the host's
    ambient `gh`/`git` environment rather than the per-project account.
- D5 Repository list. `marketplace.service.gh_repos {host, login, query?, limit?, page?}` (`read`, capability
  `gh-repos/1`) runs `gh api "user/repos?per_page=N&page=P&sort=pushed&affiliation=owner,collaborator,organization_member"
  --hostname H` as the account. Only two numbers from the request reach the command line. Without `query` it is one
  page of at most 100, with `next_page` when the page was full; with `query`, pages of 100 are read until `limit`
  matches or five pages, matching `owner/name` or the description case-insensitively, and every match of the pages read
  is returned. Each repository carries names, flags, the description and its plain `https` and `ssh` URLs. An agent run
  may not call it or the set; both are host-wide in the run guard.
- D6 Capabilities. `project-github-account/1` covers `account` on `project.clone` and the two methods; `gh-repos/1`
  covers the list. A client refuses a clone with an account on a host without `project-github-account/1`, since an older
  host would ignore the field and clone as its active account.
- D7 CLI. `massorca project clone <URL> [DIR] --account host/login`, `massorca project github-account show|set|clear`,
  and `massorca project github-repos --account host/login [--query] [--limit] [--page]`. A bare login means
  `github.com`.

## Alternatives

- `gh auth switch` around each operation: host-global and racy, and it changes what the user's own terminals see.
- Writing the token into the clone's remote URL or `.git/config`: it would persist; 0201 refuses URLs with credentials
  for this reason.
- Remembering a `credential.username` per repository and relying on `gh auth git-credential`: `gh` answers only for the
  active account.
- A field on `Project`: about forty literal construction sites, and every client would carry it.

## Consequences

- Each operation of a project with an account starts one extra `gh auth token` process. The token is not cached.
- GitHub Enterprise hosts work through `GH_ENTERPRISE_TOKEN`/`GH_HOST` and the host-scoped helper, but only
  `github.com` was exercised in the spike.
- The helper is a `!` shell helper: git runs it with its own `sh` (Git for Windows ships one). It was exercised on
  Windows; Linux is unverified on this host.
- The desktop flow (SW-10) builds on these methods; interactive terminals and agent runs remain out of scope for
  per-project GitHub account injection.
