# 0201: Clone a project

Status: accepted, 2026-12-01.

## Context

CLI-10 asks to "make a project available on a host folder or by clone". `project.add` registers a folder that already
exists on the host; a repository that is only on a remote had to be cloned by hand first, in a terminal on that host.
This decision covers the clone. A project on a remote-host folder is separate work.

A clone runs git against a URL the caller typed, so the URL decides which program git starts. Git reads a leading `-` as
an option (`--upload-pack=<command>`), and a `<transport>::<address>` URL starts the remote helper `git-remote-<transport>`;
the `ext::` helper runs any command, and `fd::` reads from open file descriptors.

## Decision

- D1 Method and surface. `project.clone` takes `{ url, path, name?, workspaces_root?, icon? }` and returns the `Project`
  that `project.add` returns. `path` is the folder to clone into and must be absolute. It is offered under capability
  `project-clone/1`, needs `workspace` permission, and publishes `project.added`. An agent run cannot call it: it is
  host-wide, next to `project.add`. CLI: `massorca project clone <URL> [DIR] [--name] [--workspaces-root] [--icon]`. `DIR`
  defaults to the URL's last path segment without `.git`, under the current directory, as `git clone` names it. The client
  refuses the call to a host without the capability before sending it.
- D2 URL check, before any process runs, refused with `request.invalid_params`: empty, spaces around it, a leading `-`, a
  control character (newline included), `::` anywhere, or a `scheme://` other than `https`, `http`, `ssh`, `git` or
  `file`. Scp-like `user@host:path` and local paths are accepted: a caller with `workspace` permission can already add any
  local folder. An IPv6 host written as a literal with `::` is refused too; a host name works.
- D3 Destination. A missing folder is created by git. An existing empty folder is used. Anything else, a folder with
  entries or a file, is refused with the new code `project.clone_target_exists`, and nothing is touched.
- D4 Command. `git -c protocol.ext.allow=never clone --no-recurse-submodules -- <url> <path>`, on the network runner of
  decision 0013: no prompt (`GIT_TERMINAL_PROMPT=0`, empty askpass), credentials redacted from errors, and SSH in batch
  mode unless the user set `GIT_SSH_COMMAND`, `GIT_SSH` or a global `core.sshCommand`. The runner refuses a caller without
  `workspace` permission. Submodules are not cloned; the user can update them in a terminal.
- D5 Limit and clean-up. The clone runs for at most ten minutes. When it is stopped at the limit, the folder is removed
  only if this call created it, by its exact path; nothing else is deleted. On any other failure git removes the folder it
  made itself. Failures map as fetch and push do: an unanswered remote is `git.remote_unreachable`, a missing repository
  `git.remote_not_found`, missing credentials `git.auth_required`.
- D6 Registration. After the clone, the folder is added as a git project exactly as `project.add` adds it, with its
  default name, workspaces root, icon detection and avatar fill. A name already taken is refused with `project.exists`
  before the clone starts. A registration refused after the clone keeps the clone and says where it is, so the user can
  add it with `project add` once the cause is fixed.

## Consequences

- The request waits for the clone to finish or reach its limit. There is no progress report and no cancel yet: the
  service has no job pattern for long requests, so both are later work.
- A clone of a private repository needs credentials the host's git already has (a credential helper or an SSH key);
  otherwise it fails at once with `git.auth_required` instead of waiting for a prompt.
- A repository with submodules is cloned without them.
