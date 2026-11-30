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

- On the execution host, with the deadline and bounded output of the runner of 0186: `gh --version`,
  `gh auth status`, `glab --version` and `glab auth status`, argv only, stdin closed, a 10 second deadline per
  command. `gh` and `glab` run side by side.
- Always in the neutral temporary folder, never a workspace folder, so no repository configuration or local
  `.glab-cli` file can redirect the tools.
- From an empty environment. Only these are passed back when the host has them: `PATH`, `PATHEXT`, `HOME`,
  `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `XDG_CONFIG_HOME`, `GH_CONFIG_DIR`, `GLAB_CONFIG_DIR`, `SystemRoot`,
  `SYSTEMDRIVE`, `WINDIR`, `ComSpec`, `TEMP`, `TMP`, `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` (both cases),
  `SSL_CERT_FILE` and `SSL_CERT_DIR`. Then `NO_COLOR=1`, `GLAB_CHECK_UPDATE=false`, `GLAB_SEND_TELEMETRY=false`,
  `GH_PROMPT_DISABLED=1`, `NO_PROMPT=1` and `GH_NO_UPDATE_NOTIFIER=1` are set. So no token variable (`GH_TOKEN`,
  `GITLAB_TOKEN`, `CI_JOB_TOKEN`), CI auto-login (`GLAB_ENABLE_CI_AUTOLOGIN`), HTTP debug output or forced colour
  reaches them. The review commands of 0186 keep their own environment; their removal list gains the same names.
- `MASSORCA_GLAB` names the `glab` program only when it is an absolute path, like `MASSORCA_GH`.
- A program that is not there is `missing`; one that is there but cannot be started says so; one that overruns its
  deadline is `unknown` with "did not answer in time".
- With `workspace`, an unknown workspace is refused. A folder workspace, a missing directory or a remote git cannot
  read leaves the default order.

### Token safety

- Never `--show-token` or `-t`, never `auth login`, `logout`, `refresh` or `token`, never a config or token file.
- The output is parsed line by line, from stdout and stderr together (some versions print status on stderr). Only
  these are kept: a host name and an account name, each limited to a plain character set; the active flag; and token
  scopes, each limited to a plain character set. Every other line that mentions a token, such as `Token: gho_****`, is
  dropped before anything else reads it. Unrecognised lines are counted, never copied. Terminal sequences are removed
  first: colour (`ESC [`) and operating-system commands such as hyperlinks (`ESC ]` ending in `BEL` or `ESC \`).
- The diagnostic is written by MassOrca, never copied from the tool. Nothing is logged or stored apart from the short
  in-memory cache below.

### Caching

One answer per host (the service process) is kept for 60 seconds, so a settings screen asking on every paint spawns
nothing new. One refresh runs at a time; callers that arrive during it wait for its rows. Nothing polls.

### Permission

Read permission is deliberate: the status is what a paired device needs to show the connection row, and it holds no
secret. Accepted: the host names a tool reports are visible to every paired device with read permission, so the name
of a self-hosted GitLab (or GitHub Enterprise) host the user signed in to is visible to them.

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
