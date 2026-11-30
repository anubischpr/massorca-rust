# 0188: Provider sign-in status

Status: accepted, 2026-11-30.

## Context

Settings shows a GitHub connection row with nothing behind it (SCM-01), and nothing on any host says whether its `gh`
or `glab` is installed and signed in (part of PLAT-08). Decision 0186 runs the user's own `gh` for reviews and refuses
with `hosted_review.not_authenticated` when it is not logged in, but nothing lets a client ask before it fails. This
decision adds a read-only status. Signing in stays with the user: MassOrca never runs a login and never reads a token.
The GitLab service connection of decision 0097 (`glab auth login --stdin`) is unchanged; this status only reads.

## Decision

One method on the new capability `hosted-review-status/1`, provider-neutral by name like the methods of 0186:

| Method | Params | Result | Permission |
| --- | --- | --- | --- |
| `hosted_review.provider_status` | optional `workspace` | `providers`: one row per provider | read |

A row carries `provider` (`github`, `gitlab`), `program` (`found`, `missing`, `unknown`), `version` (the number only,
such as `2.40.0`), `signed_in` (`yes`, `no`, `unknown`), `accounts` (each `host`, `account`, `signed_in`, `active`,
`scopes`), `diagnostic` (a short sentence for a person, such as ``not signed in: run `gh auth login` on this host``)
and `unparsed_lines` (how many status lines were not understood). Rows come GitHub first; with `workspace`, the provider
of that workspace's primary remote comes first. Every field but the row's own name is optional or has a default, so a
newer peer can add values; unknown enum values read as `unknown`.

### How it is read

- On the execution host, through the runner of 0186: `gh --version`, `gh auth status`, `glab --version` and
  `glab auth status`, argv only, stdin closed, a 20 second deadline per command, bounded output.
- The same environment scrubbing as 0186, extended for `glab`: `GITLAB_TOKEN`, `GITLAB_ACCESS_TOKEN`, `OAUTH_TOKEN`,
  `GITLAB_HOST`, `GL_HOST`, `GITLAB_API_HOST`, `GITLAB_URI` and `DEBUG` are removed too, and `NO_PROMPT=1` is set.
  `GLAB_CONFIG_DIR` and `GH_CONFIG_DIR` stay, because each tool needs them to find the user's login.
- `MASSORCA_GLAB` names the `glab` program only when it is an absolute path, like `MASSORCA_GH`.
- A program that cannot start because it is not there is `missing`; one that overruns its deadline is `unknown`.

### Token safety

- Never `--show-token` or `-t`, never `auth login`, `logout`, `refresh` or `token`, never a config or token file.
- The output is parsed line by line, from stdout and stderr together (some versions print status on stderr). Only
  these are kept: a host name and an account name, each limited to a plain character set; the active flag; and token
  scopes, each limited to a plain character set. Every other line that mentions a token, such as `Token: gho_****`, is
  dropped before anything else reads it. Unrecognised lines are counted, never copied.
- The diagnostic is written by MassOrca, never copied from the tool. Nothing is logged or stored apart from the short
  in-memory cache below.

### Caching

One answer per host (the service process) is kept for 60 seconds, so a settings screen asking on every paint spawns
nothing new. Nothing polls.

### CLI

`massorca review providers [-w <WORKSPACE>]`, one line per provider; `--json` prints the result; the global `--host`
asks another host. A host without `hosted-review-status/1` is refused on the client with `service.capability_missing`
before any request is sent.

## Consequences

- SCM-01's Settings row has a backing status; the row itself is a later desktop change.
- PLAT-08's gh and glab sign-in status is answered for every host, SSH hosts included, each with its own tools.
- The parser follows the human output of `gh` 2.x and `glab` 1.x, which changes between versions; a shape it does not
  know answers `unknown` with a line count, never a wrong `yes`.
- Tests run only against fake `gh` and `glab` programs (`[[bin]]` helpers behind `test-support`) in throwaway folders;
  the real tools, the network and the owner's login are never reached.
