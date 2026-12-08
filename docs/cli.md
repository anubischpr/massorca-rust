# The `massorca` command

`massorca` runs the MassOrca service of a profile and controls it. It also reads and
changes the service's settings. Every command talks to the service through the same
protocol as the desktop app, so what works here works for every client.

## Global options

These apply to every command and may come before or after the command name.

| Option | Environment variable | Meaning |
|---|---|---|
| `--profile <NAME>` | `MASSORCA_PROFILE` | Profile to use. Default `default`. Each profile has its own service and data. |
| `--home <DIR>` | `MASSORCA_HOME` | Directory that holds the profiles. Default: the platform data directory. |
| `--host <NAME>` | `MASSORCA_HOST` | Paired host to address instead of the local service (decision 0046). `local`, or no flag, is the local service. A host is never started. |
| `--json` | | Print one JSON document on stdout instead of text. |
| `--no-autostart` | `MASSORCA_NO_AUTOSTART` | Never start the service on its own. |

A profile name is 1 to 32 characters: a lowercase letter or digit first, then lowercase
letters, digits, `-` or `_`.

`MASSORCA_LOG` sets the service log filter in `tracing` directive syntax. The default is `info`.
Every log line is redacted before it is written: values under secret-looking keys (`password=`, `token=`,
`secret=`, `api_key`, `Authorization: Bearer ...` and similar), URL passwords, and tokens with a known secret
prefix (`sk-`, `ghp_`, a pairing offer) are written as `[redacted]`.

`--host` applies to every command that talks to a service. `service run`, `service status`,
`service stop`, `service restart`, `service unit`, `service log path`, `open`, `pair accept` and the `host` commands except
`host memory` and `host ports` work on this computer only: with `--host` they exit 2 with `cli.host_not_supported`.
`service unit` reads the `--home` flag but never `MASSORCA_HOME`, because its unit is for another
machine.

## Commands

| Command | What it does |
|---|---|
| `service run [--log-stderr] [--listen <ADDR>]... [--allow-all-interfaces]` | Runs the service of the profile in this process until it is stopped. `--listen` adds a network listener (also `MASSORCA_LISTEN`, comma separated). `--log-stderr` also writes log lines to stderr. Prints a readiness record once it accepts connections (see below). |
| `service unit [--listen <ADDR>]... [--exe <PATH>]` | Prints the systemd user unit that runs `service run` on a Linux server (decision 0045). The unit's `MASSORCA_HOME` is the global `--home`. Defaults: `tailscale`, `%h/.massorca/bin/massorca`, `%h/.massorca/home`. |
| `service log path` | Prints the profile's logs folder, then the newest service and desktop log file names (`none` when there is none). `--json`: `{dir, service, desktop}`, each file name or `null`. Never starts the service. Logs are daily `service.<date>.log` and `desktop.<date>.log` files, seven kept each, never sent anywhere. |
| `service status` | Shows whether the service runs. Never starts it. |
| `service info` | Shows the service's identity (profile, pid, version, protocol, capabilities) and its host's git: `present <version>`, `missing`, `too_old <version> (requires 2.25.0)` or `unknown (<reason>)`. Starts the service when it is not running. A service older than the git field shows `not reported`; update that service. With `--json`, the same state is `git` (`state`, `version`, `required` or `reason`). |
| `service tools` | Shows the developer tools on the service's host, one line each: `git`, `gh`, `glab` and the shells (`pwsh`, `powershell` on Windows; `bash`, `zsh`, `sh` elsewhere). Each line is `<id>: <state> [version] [(path)]`, with state `present`, `missing`, `too_old`, `unknown` or `other`. A forge CLI's version is read with `--version`; a shell is found but never started, so its version is not read. WSL is never probed. Detection runs on the service's host, so `--host` lists that host's tools. The answer is kept for the service run; `--refresh` detects again. With `--json`, the list is `tools`, each with `id`, `kind` (`vcs`, `forge`, `shell`), `state`, `version` and `path` (`null` when not reported). |
| `service stop` | Stops the service. Succeeds when it is not running. |
| `service restart` | Stops the service, then starts it again. |
| `open` | Starts the MassOrca desktop app on the profile and returns at once, without waiting for its window. The app is `massorca-desktop` beside `massorca`, or the executable `MASSORCA_DESKTOP_EXECUTABLE` names. It gets the profile, and `--no-autostart` when the CLI has it. With `--json`, prints the app's `pid`, `executable` and `profile`. Refused with `--host`. |
| `cli install` | Puts `massorca` on your PATH for this user only: a link in `~/.local/bin` on Unix, or a command file in a folder added to your Windows user PATH. Running it again changes nothing. Refused with `--host`. See [The command on PATH](#the-command-on-path). |
| `cli uninstall` | Removes the link or command file that `cli install` made, and its PATH entry once its folder is empty. Leaves any file massorca did not make. Refused with `--host`. |
| `cli status` | Shows whether `massorca` is on your PATH and which binary it runs. Changes nothing. Refused with `--host`. |
| `config get <KEY> [--owner OWNER]` | Shows one setting and whether it still has its default value. |
| `config set <KEY> <VALUE> [--owner OWNER]` | Changes one setting. The value is parsed as JSON when it is valid JSON, otherwise taken as text. |
| `config list` | Lists every setting. |
| `project add <PATH> [--name NAME] [--folder \| --git] [--workspaces-root DIR] [--icon ICON]` | Registers a git repository (its toplevel) or a folder. Without `--folder` or `--git`, a directory inside a repository is a git project. When neither is given and the directory is not inside a repository, a warning on stderr says it was added as a plain folder (text mode only). `--icon ICON` sets the icon: `emoji:<emoji>`, `lucide:<name>` or `image:<PNG file>`, and the CLI sends the file as an upload. Without it, the icon is detected from the repository's files when there is one: the first PNG or WebP at a conventional location, else the icon an `index.html` or a JSX route root (`app/root.tsx`) declares, else the `icon` of `package.json` (a PNG or WebP path inside the repository, or a data URI). Every file read stays inside the repository (decisions 0091 and 0180). |
| `project clone <URL> [DIR] [--name NAME] [--workspaces-root DIR] [--icon ICON]` | Clones a repository into a new folder on the service's host, then registers it as a git project as `project add` does, and prints it. `URL` is an `https`, `http`, `ssh`, `git` or `file` URL, an scp-like `user@host:path`, or a local path; any other scheme, a leading `-`, a control character, a `<transport>::` helper or a password or token in the URL (use a credential helper) is refused with `request.invalid_params` before git runs. A bad or taken name is refused before the clone starts. `DIR` must be missing or an empty folder (`project.clone_target_exists` otherwise); it defaults to the URL's last path segment without `.git`, under the current directory, and on a remote host it must be given as an absolute path. Git never prompts: credentials come from the host's own git setup, or the clone fails with `git.auth_required`. Submodules are not cloned. The command waits for the clone, at most ten minutes; a failed clone removes the folder it created, and a clone stopped at the limit fails with `git.remote_unreachable`. Needs a service that offers `project-clone/1` (decision 0201). |
| `project list` | Lists every project, ordered by name, with its icon in an `ICON` column and the owner of its remote in an `OWNER` column (`-` when there is none). |
| `project show <PROJECT>` | Shows one project, with its workspaces root (`workspaces root:`; `workspaces_root` in JSON), its icon when it has one and its remote owner as `owner:` when it has one. The owner is the first path segment group of the primary network remote (`origin` when it is a network remote, else the first network remote, as `git remotes` marks it), such as `acme` for `git@github.com:acme/widgets.git` or `group/sub` for a nested GitLab group; it is absent for a folder project or when no remote is a network remote. It is read from git on every call, so a changed remote shows at once. `PROJECT` is its id, name or path. |
| `project update <PROJECT> (--icon ICON \| --clear-icon \| --refresh-icon)` | Sets the project's icon with `--icon`, which takes the forms of `project add --icon`, or removes it with `--clear-icon`, so the project shows the default icon. `--refresh-icon` detects the icon again: the repository's files first, then the GitHub owner's avatar when the setting `projects.fetch_owner_avatar` allows it (decision 0182). An icon the owner set is kept. Needs a service that offers `project-icon-refresh/1`. A Lucide icon takes a colour as `lucide:<name>:<colour>`, where `<colour>` is `usage-1` to `usage-6` or `neutral`; without one it is neutral. Prints the icon. |
| `project scripts <PROJECT> [--workspace WORKSPACE]` | Shows the scripts as `project trust-scripts` without `--hash` does, and changes nothing. |
| `project trust-scripts <PROJECT> [--workspace WORKSPACE] [--hash HASH]...` | Shows the `setup` and `archive` scripts of the project's `orca.yaml`, or of `WORKSPACE`'s copy (its `setup` only: removal reads `archive` from the project's), each with its SHA-256 and whether it is `trusted`, `not trusted` or `changed since it was trusted`, and the command that trusts it. `--hash` trusts the shown script with that hash; repeat it for both. A hash no shown script has exits 2 with `usage.unknown_script_hash`, and one that no longer matches the file is refused with `script.changed`. Trusting needs host-admin. A script runs only while its exact content is trusted (decision 0095). |
| `project inspect <PATH>` | Shows what `project add` without `--folder` or `--git` would register: a git repository at its toplevel, or a plain folder, and the id of a project already registered there. Registers nothing. |
| `project init-git <PROJECT>` | Turns a folder project into a git project: `git init` and an empty first commit (`Initial commit`) in its folder, with no file committed. The first commit uses your git identity, or a fixed `MassOrca` identity when none is configured. The project then gets the workspaces root a new repository of its name gets. Its folder workspaces stay as they are. Refused with `project.already_git` when the folder has a `.git` entry or is inside a repository, or the project is already git; with `git.failed` when git refuses the init or the commit, and then nothing is left behind. Prints the project (decision 0115). |
| `project rm <PROJECT>` | Unregisters a project that has no workspaces. Its files stay. |
| `workspace create <PROJECT> [NAME] [--in-place] [--branch B] [--base REF] [--existing-branch] [--refresh-base] [--path DIR] [--request-id ID] [--no-setup] [--unique] [--name-generated] [--agent KIND [--prompt TEXT] [--chat] [--account NAME] [--model NAME] [--mode MODE] [--effort LEVEL] [--fast]]` | Creates a worktree on a new branch in a git project, or registers a folder in a folder project. Alias `ws`. `--name-generated` marks `NAME` as derived rather than typed, so `workspace rename --from-generated` may replace it; it is ignored with `--branch` or `--existing-branch` and is meant for scripts and tests (capability `workspace-rename/1`). When the new worktree's `orca.yaml` has `scripts.setup`, it runs in a service terminal titled `Setup` and the output prints `setup running in terminal <ID>` and `watch it: massorca terminal attach <ID>`; `--json` carries it as `setup`. `--no-setup` skips it (decision 0086). A script whose content is not trusted does not run: the output prints `setup skipped: <reason>` and its hash, and `--json` carries `setup.outcome` `untrusted` (decision 0095). A taken name, branch (local or remote-tracking, any case) or folder is refused unless `--unique`, which uses the first free of `NAME`, `NAME-2` .. `NAME-100` (cut to stay within 64 characters) and prints the name used; it does not combine with `--branch`, `--existing-branch` or `--path` (capability `workspace-unique-name/1`). `--in-place` registers the project's own checkout as its workspace (decision 0112, capability `workspace-in-place/1`): no worktree or branch is made, `NAME` defaults to the project's name, the branch is read from the checkout on each call, no setup script runs, and a repeat call returns the same workspace. It does not combine with `--branch`, `--base`, `--existing-branch`, `--refresh-base`, `--path`, `--unique` or `--name-generated`. `--agent KIND` starts that agent kind in the new workspace in the same call, once it exists; `--prompt`, `--chat`, `--model`, `--mode`, `--effort` and `--fast` take what `agent start` takes, and `--account NAME` names the account the agent uses (an account of another kind is refused). All of them need `--agent`. The output prints `agent started: session <ID> (<KIND>)`, with `watch it: massorca terminal attach <ID>` for a terminal run, or `agent did not start (<CODE>): <MESSAGE>`; the workspace is kept either way. `--json` carries `startup_agent` (`outcome` `started` with its `session`, or `not_started` with `code` and `message`). A repeated `--request-id` returns the session its first call started. The exit code is 0 whenever the workspace is created (capability `workspace-startup-agent/1`, decision 0175). |
| `workspace list [--project PROJECT] [--archived] [--parent WORKSPACE]` | Lists every workspace that is not archived, or those of one project, with git's `locked` and `prunable` state. `--archived` lists the archived ones too, among the others (capability `workspace-archive/1`, decision 0187). `--parent` lists only the children of `WORKSPACE`, those whose parent it is, under the same archive rule (capability `workspace-lineage/1`, decision 0202). Each other linked worktree of a project that no workspace records, under its workspaces root or elsewhere, is listed as `unregistered` with the same state; nothing is removed for them. |
| `workspace archive <WORKSPACE>` | Hides a workspace from `workspace list` until `workspace list --archived` asks for it. Nothing else changes: its directory, branch, sessions and terminals stay, and `workspace show` still answers for it. Archiving an archived workspace again changes nothing. Prints the workspace; `--json` carries `archived` true. Refused with `workspace.not_found` for an unknown workspace (capability `workspace-archive/1`, decision 0187). |
| `workspace unarchive <WORKSPACE>` | Lists an archived workspace again. Prints the workspace, which then has no `archived` in `--json` (capability `workspace-archive/1`). |
| `workspace pin <WORKSPACE>` | Pins a workspace; `--json` carries `pinned` true. A pin is stored only: no listing is ordered by it. Prints the workspace (capability `workspace-pin/1`, decision 0187). |
| `workspace unpin <WORKSPACE>` | Unpins a workspace, which drops `pinned` from `--json`. Prints the workspace (capability `workspace-pin/1`). |
| `workspace parent set <WORKSPACE> <PARENT>` | Makes `PARENT` the parent of `WORKSPACE`, so `workspace list --parent PARENT` lists it and `workspace show` names it with its origin (`parent: ID (manual)`). Both are id, name or path. A workspace cannot be its own parent, and no link may close a loop of parents: those are refused with `workspace.parent_cycle`; an unknown workspace with `workspace.not_found`. A folder workspace can be a parent or a child. Setting the same parent again changes nothing. Prints the child, with `linked`; `--json` carries `parent` with `id` and `origin` (capability `workspace-lineage/1`, decision 0202). |
| `workspace parent clear <WORKSPACE>` | Clears the parent of `WORKSPACE`, which drops `parent` from `--json`. Prints the workspace, with `unlinked`. When a parent is removed, its children lose their link, and the service publishes `workspace.updated` for each of them; the link never names a workspace that is gone (decision 0202). |
| `workspace show <WORKSPACE>` | Shows one workspace. `WORKSPACE` is its id, name or path.
| `workspace current [--path DIR]` | Shows the workspace that contains the current directory, or `DIR`, the deepest workspace whose path is that directory or an ancestor of it (worktree or folder, from the service's records; a subdirectory counts). Outside every workspace it exits 1 with `workspace.not_found`. With `--host`, `--path` is required and sent as typed: the service's own absolute path. Prints the same fields as `workspace show`. |
| `workspace rm <WORKSPACE> [--force] [--discard-ignored] [--forget-orphan] [--with-children] [--allow-failed-archive]` | Removes a workspace. `--force` discards uncommitted and untracked changes; `--discard-ignored` deletes ignored files; `--forget-orphan` forgets a directory git does not recognise and keeps it; `--with-children` first removes the workspaces of delegated children; `--allow-failed-archive` removes the workspace even when its archive script fails. A worktree's trusted `archive` script runs first. |
| `workspace update <WORKSPACE> [--name NAME] [--comment TEXT] [--row-name ROW_NAME]` | Renames a workspace or sets its comment or manual one-line row name; `--comment ""` or `--row-name ""` (or whitespace) clears it. At least one of the three is required. `--row-name` rejects control characters including newlines and keeps the directory, branch and generated-name flag untouched (capability `workspace-row-name/1`, decision 0230). A rename changes only the name: the directory and the branch keep theirs. Prints the workspace (and `row name:` when set). |
| `workspace rename <WORKSPACE> <NEW_NAME> --from-generated [--expected-branch B]` | Renames a workspace whose name the service chose (a blank-name create, or one created with `--name-generated`, and never one on a named or existing branch; `workspace show` prints `name generated: yes`) and, for a worktree, its branch, under the branch prefix. A taken name, local or remote-tracking branch (any case, the workspace's own excluded) moves on to `NEW_NAME-2` .. `NEW_NAME-100`. The folder is never moved. Refused with `workspace.name_not_generated` for a typed name, `workspace.branch_changed` when the worktree is not on the recorded branch or on `--expected-branch`, `git.detached_head` on a detached HEAD, and `workspace.branch_published` when the branch has an upstream or a remote copy; these checks run even when the name does not change. `--from-generated` is required (capability `workspace-rename/1`, decision 0111). |
| `workspace check <WORKSPACE>` | Reports whether the workspace's folder exists and is readable and, for a worktree, whether git still lists it. Prints `NAME: ok` or the first failure, with the path. A failed check still exits 0; `--json` carries `ok` and `reason`. Changes nothing. |
| `workspace sessions <WORKSPACE> [--stop]` | Lists the workspace's agent sessions (as `agent list --workspace` does) and its terminals (as `terminal list --workspace`), each with its state; `--json` carries `sessions` and `terminals`. With `--stop`, ends every live agent run and every running terminal in the workspace and prints each id it stopped, or `nothing was running`; the workspace and its folder stay (capability `workspace-stop-runs/1`, `workspace.stop_runs`). |
| `git branches [-w WORKSPACE \| --project PROJECT]` | Lists the local branches, the current one first. Without either flag it reads the workspace of the current directory. `--project` lists the branches of the project's own checkout, with no workspace (capability `git-project-branches/1`); a folder project is refused with `git.not_a_repository`. |
| `git remotes [-w WORKSPACE \| --project PROJECT]` | Lists each network remote of a workspace's repository, or of a project's checkout: its name, owner and repository, host and provider (`github`, `gitlab`, `bitbucket`, `azure_devops`, `gitea` or `unknown`), with `primary` on `origin` or else the first one, and `fork of OWNER/REPO` when `origin` and `upstream` name the same repository under other owners. Local-path remotes are left out. `--json` also gives `web_url` when the host's layout is known. Provider actions such as pull requests and CI are not in this command yet (decisions 0010 and 0114). |
| `git rebase-base -w WORKSPACE [--refresh]` | Rebases the workspace's branch onto its base: the branch's recorded base, else the project's, else the repository default, as `workspace create` resolves them. `--refresh` fetches that base's remote-tracking branch first, and a failed fetch refuses the rebase. Prints `rebased; HEAD is ...`, `already up to date`, or the paths of a conflict. A conflict aborts the rebase, leaves the worktree as it was, and exits 1 with `git.conflicts`. Refused with `workspace.dirty` (local changes), `git.detached_head`, `workspace.busy` (a merge or rebase in progress, or a removal), `git.not_a_repository` (a folder), and `workspace.main_worktree` (the main checkout or an in-place workspace). Capability `git-rebase-base/1`, decision 0181. |
| `git patch <PATH> -w WORKSPACE [--staged \| --head \| --from REV [--to REV]] [--original-path PATH] [--max-bytes N]` | Shows one file's patch for the chosen comparison; by default the unstaged changes. For a submodule it shows the pointer instead of a text patch: the commits the parent records on each side as `Subproject commit OLD..NEW`, and whether the submodule's working tree is dirty when that is known (not for `--staged` or a range). |
| `git show-file <PATH> -w WORKSPACE [--index \| --rev REV] [--out FILE]` | Shows one file's bytes: the working tree file, or with `--index` its index entry, or with `--rev REV` the file at that revision. Prints its size and, for a previewable image, its type, such as `image/png`; a file over 4 MiB, or a side with no file, is said so. `--out FILE` writes the decoded bytes, and refuses with `git.no_bytes` when there are none (decision 0103). |
| `file ls [PATH] -w WORKSPACE [--limit N]` | Lists a directory of a git worktree or folder workspace, the root by default, sorted by name: kind, a file's size, and the name, a directory's with a trailing `/`. Entries named `.git` are left out and links are listed, not followed. At most 1000 entries by default (`--limit`, up to 10000); more are said so. Works with --host. Capability `files/1`, decision 0136. |
| `file cat <PATH> -w WORKSPACE [--offset N] [--length N]` | Prints a workspace file. A whole read stops at 4 MiB: a larger file prints its size and is not read. `--offset` and `--length` read a range of at most 256 KiB. Bytes with a NUL are binary and print a summary; `--json` carries the bytes as `content_base64` and the `binary` flag. A path that is absolute, a drive, UNC or `~` spelling, climbs with `..`, or resolves through a link or junction outside the workspace is refused with `file.outside_workspace`; a `.git` part or a git directory of any name with `file.git_folder`. A service without `files/1` is refused with `service.capability_missing` before anything is sent. Works with --host; decision 0136. |
| `file recorded --chat ID <PATH>` | Prints a file an agent wrote in a chat (REM-27). `PATH` is an absolute path that the chat's journal records as written: a completed call of `Write`, `Edit`, `MultiEdit` or `NotebookEdit` naming it, or a provider's diff of it. Reads, searches, shell commands and messages prove nothing, so any other path is refused with `file.not_recorded`; a relative, UNC or device path with `file.path_refused`. Only the final component is checked, so a link there, a directory or a FIFO is refused with `file.not_a_file`. A file over 4 MiB is refused, not truncated; binary bytes print a summary. Works with --host. A service without `files-recorded/1`, or one answering `method.not_found`, is refused before anything is sent with `host.too_old`: update the host. |
| `file search <QUERY> -w WORKSPACE [--limit N]` | Finds files and folders of a git worktree or folder workspace whose name or workspace-relative path holds QUERY, without case: one path per line, a folder's with a trailing `/`, best first (a name equal to the query, then starting with it, then holding it, then a path holding it). Skips git directories and `node_modules`, `target`, `dist`, `build`, `.venv`, `venv`, `__pycache__`, `.next` and `.cache`; links are matched, not followed. At most 20 matches by default (`--limit`, up to 200); a cut answer is said so. Works with --host. Capability `file-search/1`, decision 0185. |
| `file open <PATH> [-w WORKSPACE] [--preview] [--focus]` | Opens or updates a file tab in `WORKSPACE` (defaulting to the current directory's workspace on local runs) without focusing the view unless `--focus` is given. When `--preview` is passed on an `.html` or `.htm` file inside the workspace, also opens or updates a linked preview tab in `browser.list` and publishes `browser.tabs_changed` and `file.tabs_changed`. Refuses paths outside the workspace (`file.outside_workspace`) or inside `.git` (`file.git_folder`). Works with `--host`. Capability `file-tabs/1`, decision 0254. |
| `file diff <PATH> [-w WORKSPACE] [--staged \| --head \| --from REV [--to REV]] [--preview] [--focus]` | Opens or updates a diff tab for `PATH` in a git worktree workspace, for unstaged changes by default or the chosen comparison, optionally in `--preview` mode and focused with `--focus`. Folder workspaces are refused with `git.not_a_repository`. Works with `--host`. Capability `file-tabs/1`, decision 0254. |
| `file tabs [-w WORKSPACE]` | Lists open file and diff tabs for `WORKSPACE`, or across workspaces in scope when `-w` is omitted. Works with `--host`. Capability `file-tabs/1`, decision 0254. |
| `browser open [URL] [-w WORKSPACE] [--port PORT] [--preview] [--title TITLE] [--no-focus]` | Opens a browser tab in `WORKSPACE` (defaulting to the current directory's workspace on local runs) for `http://`, `https://`, or `about:blank` (default when neither URL nor `--port` is given), activating it unless `--no-focus` is passed. With `--preview`, maps a localhost URL or `--port` onto a stable `<label>.orca.localhost` preview URL for the worktree (`preview_host`, `target_url`). Unsafe schemes (`file://`, `javascript:`, `data:`) and non-localhost `--preview` URLs are refused with `request.invalid_params`. Publishes `browser.tabs_changed`. Works with `--host`. Capability `browser-tabs/1`, decision 0254. |
| `browser list [-w WORKSPACE]` | Lists open browser tabs for `WORKSPACE` (with `active_tab_id`), or across workspaces in scope when `-w` is omitted, without changing the active tab. Works with `--host`. Capability `browser-tabs/1`, decision 0254. |
| `browser switch <TAB> [-w WORKSPACE]` | Switches the active browser tab in its workspace to `TAB`, publishing `browser.tabs_changed`. Unknown tabs fail with `browser.tab_not_found`. Works with `--host`. Capability `browser-tabs/1`, decision 0254. |
| `browser close <TAB> [-w WORKSPACE]` | Closes browser tab `TAB` in its workspace, advancing the active tab to an adjacent remaining tab if needed, and publishing `browser.tabs_changed`. Works with `--host`. Capability `browser-tabs/1`, decision 0254. |
| `prototype list [-w WORKSPACE] [-p PROJECT] [--agent KIND] [--include-archived]` | Lists captured prototype request sets (`prototypes/<id>/` or `visuals/prototypes/<id>/` with `request.json` or `manifest.json`) across workspaces in scope, newest first, returning `active_count` and per-set direction/pin summaries. Works with `--host`. Capability `prototypes/1`, decision 0255. |
| `prototype show <ID> [-w WORKSPACE] [--include-html]` | Shows one captured prototype set by request id, listing its directions (`A`, `B`, latest `*-vN.html` version, name, tradeoff), captured files, and persisted annotation pins. `--include-html` carries bounded UTF-8 direction HTML in `--json`. Works with `--host`. Capability `prototypes/1`, decision 0255. |
| `prototype annotate <ID> [-w WORKSPACE] [--pin ID] [-d DIR] [--version N] [-s SELECTOR] [--kind KIND] [--label TEXT] [-n NOTE] [--edit KEY=VALUE]... [--replace-edits] [--viewport MODE] [--x N] [--y N] [--attachment PATH] [--delete]` | Saves, updates, or deletes a persistent element annotation pin in the set's `annotations.json` and publishes `prototypes.changed`. Creating a pin requires `-d` and `-s`; passing `--pin` or matching `(direction, version, selector)` updates in place; `--delete` removes by `--pin` or `(direction, selector)`. Works with `--host`. Capability `prototypes/1`, decision 0255. |
| `terminal create <WORKSPACE> [--shell PROGRAM [--arg ARG]...] [--cwd DIR] [--cols N --rows N] [--env KEY=VALUE]... [--title TITLE] [--with-secrets]` | Starts the default shell, or `--shell` program, in a workspace. Prints the terminal. `--with-secrets` injects the profile vault's global and project secrets for the workspace's project into the terminal environment (never Marketplace `service:<id>` tokens, decision 0097) and marks the terminal `holds_secrets: true` when secrets are injected (capability `terminal-secrets-env/1`, decision 0232); requires host-admin scope (standard devices and agent runs are refused with `permission.denied`). |
| `terminal list [--workspace WORKSPACE]` | Lists live and exited terminals, or those of one workspace plus any cross-workspace terminal references (`references` in `--json`, with `referenced_from`). |
| `terminal ref add <WORKSPACE> <TERMINAL>` | References an existing live or exited terminal from another workspace into `WORKSPACE` without moving or copying it (capability `terminal-reference/1`, decision 0231). Refuses a terminal of `WORKSPACE` itself with `request.invalid_params`; referencing a `holds_secrets` terminal requires host-admin scope. |
| `terminal ref rm <WORKSPACE> <TERMINAL>` | Removes the reference to `TERMINAL` from `WORKSPACE` without killing or closing the terminal or touching its source workspace (capability `terminal-reference/1`, decision 0231). |
| `terminal show <TERMINAL>` | Shows one terminal: id, state, shell, cwd, size and, once exited, how it ended. `path source` names where its PATH came from: `registry` (the machine and user PATH read when it started, see Terminals) or `inherited` (the service's own PATH). A terminal holding vault secrets prints `holds secrets: yes`, and an agent run's terminal shows `git credential guard: on`: git inside it never waits for a credential prompt. |
| `terminal send <TERMINAL> <TEXT>... [--no-enter]` | Types the words joined by spaces, then Enter unless `--no-enter`. |
| `terminal screen <TERMINAL> [--scrollback]` | Prints the visible screen as text. `--scrollback` prints the history above it first. |
| `terminal attach <TERMINAL>` | Interactive: shows the terminal and types into it. `Ctrl+]` detaches. |
| `terminal resize <TERMINAL> --cols N --rows N` | Sets the terminal's size. |
| `terminal kill <TERMINAL> [--force]` | Ends the terminal's processes. The terminal stays listed as exited until closed. |
| `terminal close <TERMINAL>` | Ends the terminal's processes if needed and forgets the terminal. |
| `terminal wait <TERMINAL> [--for exit] [--timeout SECS]` | Waits until the terminal's process exits, up to `SECS` (default 300), then prints its exit code. Exits 0 once it has exited, whatever the code. Exits 1 with `terminal.wait_timeout` or `terminal.gone` (the terminal was closed while waiting), and 4 with `terminal.unverifiable` when the service stops answering. `--for` takes only `exit`. |
| `pair offer [--ttl <SECS>] [--standard] [--address <HOST[:PORT]>]... [--no-qr]` | Makes a pairing offer for a new device of the service. It is valid 10 minutes by default (1 to 3600 seconds) and works once. Prints the offer alone on the first line. The new device gets full access, every scope: a paired device is its owner. Advanced: `--standard` makes a reduced device, with `read` and `workspace` only. `--admin` is still accepted and changes nothing. `--address` (repeatable or comma-separated, at most 8) lists exactly these addresses in the offer instead of the bound listeners, for a device behind NAT, in a container or an emulator; see Hosts and pairing. Text output ends with the offer as a QR code for a phone to scan (light modules drawn as blocks, for a dark terminal); `--no-qr` leaves it out. A service that predates it is refused with `service.capability_missing`; an address no device can dial with `pairing.invalid_address`. |
| `pair cancel <OFFER-ID>\|--all` | Retires a pending offer before it expires, so a code that leaked no longer pairs. `pair offer` prints the offer id after the offer (`offer_id` in `--json`); `--all` retires every pending offer and reports how many. An offer that is used, expired or unknown is `pairing.offer_not_found`. A service that predates it is refused with `service.capability_missing`. |
| `pair accept <OFFER\|-> [--name <HOST>] [--device-name <NAME>]` | Pairs this computer with the server of an offer and stores it as a host. `-` reads the offer from stdin, which keeps it out of shell history. The host name defaults to the server's name in the offer; the device name to this computer's host name. |
| `device list` | Lists the paired devices with their scopes, pairing and last-seen times, and state. Needs `device-admin`. |
| `device revoke <DEVICE>` | Revokes a device by id, or by name when that is unique. Its connections close at once and it is refused afterwards. |
| `device grant <DEVICE>` | Gives a paired device full access, every scope, from its next connection, so a reduced device does not have to pair again. Needs host-admin. A revoked device is refused with `device.revoked`. |
| `device forget <DEVICE>` | Removes a revoked device from `device list`. Takes the id, or a name that exactly one revoked device has. Needs host-admin. An active device is refused with `device.not_revoked`. A forgotten device stays refused: its key is no longer known. |
| `device whoami` | Shows the principal this command runs as, its scopes and its device. |
| `server status` | Shows the listeners, the server pin, the active devices and the pending offers. Without `--host`, also this computer's Tailscale state. |
| `host list` | Lists the hosts this client paired with. Makes no connection. |
| `host show <NAME>` | Shows one host: addresses, pin, device, scopes and pairing time. |
| `host remove <NAME> [--keep-device] [--uninstall --ssh <TARGET>]` | Forgets a host. Unless `--keep-device`, revokes this device on the server when the host answers. `--uninstall` also stops and removes the service over SSH; if that fails the host is kept, so the command can be run again. |
| `host status [<NAME>]` | Connects to one host, or to every host, within 10 seconds and reports `connected`, `unreachable`, `refused`, `identity_mismatch` or `error`. A single named host that does not answer exits 4. |
| `host status --watch [<NAME>]` | Keeps a connection open to one host, or to every host, and prints a line each time its state changes, until interrupted: `connecting`, `connected` (with the server version), `unreachable` (with why, the next attempt and its delay), `refused`, `identity_mismatch` or `error`. A lost host is retried with the network backoff, 250 ms doubling to 30 s; unreachable says nothing about the work on it. A refusal, a changed server key or any other failure a retry would not fix is reported once and not retried; once every watched host has ended so, the watch exits with that failure and its exit code (the first host by name when there are several), while any host that can still change keeps it running. With `--json`, each line is one `{"ok":true,"result":{...}}` document with `name`, `state`, `server_version`, `detail`, `attempt` and `retry_in_ms` as they apply. Without hosts it prints `no hosts` and ends. |
| `host discover` | Lists the online Tailscale peers and whether each answers on port 7347. Without a tailnet it says why and lists nothing. |
| `host self-test [<NAME>]` | Runs the checks of one paired host in order and prints one line per check: `record` (the stored record and pin), `address` (the addresses resolve), `port` (a TCP connection is accepted), `identity` (the secure connection's server key matches the pin paired with; a different key shows both keys and is not retried), `protocol` (the handshake agrees on a protocol), `paired` (the server still lists this device), `service` (`service.info`: version and uptime) and `latency` (the round trip of that call). A check is `pass`, `fail` with why and the fix, or `skipped` and names the failed check it waited for; the first failure skips the rest. Exits 0 only when every check passes, otherwise 1 with `host.self_test_failed`. With `--json` the one document holds every check: on success under `result`, on failure under `error.data` (`name`, `passed` and `checks[]` with `name`, `state`, `detail` and `fix`). Without `NAME` it checks this computer's own service instead: `endpoint`, `connect` (a local connection that never starts the service), `protocol`, `service`, `latency`, and `network` only when the service listens on the network. When a check fails on a host that `host add-ssh` installed, a `logs:` line prints the `ssh` command that reads its service log (`journalctl --user -u massorca.service -n 100 --no-pager`, through the same target and `--ssh-arg` values). The command prints the line only; it never runs SSH. |
| `host memory` | Shows the memory of the service and of each live terminal's processes (agent runs included), read on the host that runs them: the total, the service, then one row per terminal with its workspace, agent session, process count and memory. Working set on Windows, resident set on Linux and macOS (decision 0081). Sizes use binary units: `N KB` under 1 MiB, `x.y MB` under 1 GiB, `x.yz GB` above. A size that rounds up to the next unit is shown in it (`1.0 MB`, not `1024 KB`). Processes that could not be read are counted, not added. A terminal counts its session on Linux and its parent tree on macOS, so a process that started its own session (Linux) or was reparented away (macOS) is not counted (decision 0081, D6). A terminal whose processes cannot be listed or read shows `-` and `unverifiable` instead of a size and is not in the total. A terminal with some processes read and some not shows its size with `(partial)`: that size covers only the processes read, the total counts it so, and a line says how many terminals are partial. Works with `--host`. A service that cannot be reached or is lost mid-call (`service.unavailable`, `service.disconnected`, `host.unreachable`, `client.io`) prints `unverifiable` (`memory.unverifiable`) and exits 4, never a size; other failures, such as `host.identity_mismatch` or a refused handshake, keep their own code. |
| `host ports` | Shows the TCP ports that the processes of each live terminal listen on, read on the host that runs them (decision 0081): one row per listening socket with its port, bind address, process (name and pid), workspace, agent session, URL and whether a forward carries it (decision 0131). The URL is the last `http(s)` URL with that port the terminal printed (a `localhost` one before a network one), else `http://` and the address; `--json` says which with `url_printed`, and `forwarded` is true while a `host forward` targets the port. A terminal whose ports cannot be listed or read shows `unverifiable` and lists no port; a terminal with some processes unread is `partial`, and a line counts such terminals, since its list may miss ports. A host whose socket table cannot be read exits 4 with `ports.unverifiable`, never an empty list. Works with `--host`. A service that cannot be reached or is lost mid-call prints `unverifiable` (`ports.unverifiable`) and exits 4; other failures keep their own code. macOS reads no socket table yet, so `host ports` is unverifiable there. Port 22 is never listed. At most 50 listening sockets are listed (an IPv4 and an IPv6 bind of one port count as two): when more listen, the text says the list is truncated and `--json` carries `truncated: true` (decision 0134). |
| `host forward <NAME> <PORT> [--local <PORT>] [--bind <ADDRESS>]` | Listens on `127.0.0.1:<PORT>` (or `--local`; `0` picks a free port) and carries each connection to loopback port `PORT` on host NAME (`127.0.0.1`, then `::1`) over the paired connection (decision 0131). The first line names the forward, the local address and the URL to open: the dev server's printed URL on the local port, or `http://`. Runs until Ctrl+C, or until the forward is stopped on the host (`stopped`, exit 0); a lost connection exits 4 with `host.unreachable`. `--json` prints one document when it starts and one when it stops. A `--bind` address other than loopback (an IPv4-mapped loopback address counts as loopback) lets other machines in, and prints a warning that the listener has no authentication. Needs `host-admin` on the host, which a paired device has unless it was paired with `--standard` (`permission.denied`). A port nothing listens on refuses each connection (`forward.connect_failed`); a local port in use is `forward.local_port_busy`. At most 64 connections at a time; a connection idle for 30 minutes is closed. A host whose service predates forwards is refused with `service.capability_missing` before anything is sent. NAME `local` is this computer's service; `--host` is refused (exit 2). |
| `host forward <NAME> --list` | Lists the forwards open on the host, from every device: id, port, local port, device, open and total connections, and bytes each way. Needs `read`. |
| `host forward <NAME> --stop <FORWARD>` | Stops a forward on the host and every connection it carries; its `host forward` command prints `stopped` and exits 0. Needs `host-admin`. |
| `host add-ssh <SSH-TARGET> --binary <PATH> [--name <HOST>] [--listen <ADDR>]... [--ssh-arg <ARG>]... [--device-name <NAME>] [--tunnel] [--interactive]` | Installs or upgrades massorca on a Linux x86_64 or aarch64 host over SSH, as a systemd user unit, then pairs with it. Progress goes to stderr. A host that already exists is upgraded and not paired again. Before anything is uploaded the host is probed with `uname -sm`: a macOS arm64 host has its Mach-O program checked and is then refused, since installing there is not available yet; a host that neither `uname -sm` nor a PowerShell probe names is refused with both replies. `--ssh-arg` takes one option per flag: `--ssh-arg -p --ssh-arg 2222`. `--tunnel` pairs through the same SSH target and options and saves them as the host's route (`host route`), for a host only SSH reaches. The install's ssh runs in batch mode and fails fast; a refused login has its own code (exit 4): `ssh.host_key_changed` (confirm the new key with the host's owner first; never accepted for you), `ssh.host_key_unknown`, `ssh.security_key_required` (a FIDO2 key needs a touch or PIN), `ssh.kerberos_failed` or `ssh.login_refused`, and the message says what to do. `--interactive` drops batch mode for the install steps and leaves ssh's stderr on the terminal, so ssh can ask there for a key touch, PIN, password or new host key; each step is one ssh run and may ask again. The prompts are answered through `massorca` itself as ssh's askpass program (decision 0139): a password, passphrase or PIN is read here without echo; a new host key is shown with its fingerprint and needs the word `yes`, and anything else, Enter included, refuses; any other yes-or-no question ssh asks (`SSH_ASKPASS_PROMPT=confirm`, or a type massorca does not know) also needs the word `yes`, and Enter, any other answer, a timeout after 300 seconds or an error answers no; a notice such as a security-key touch is shown at once and waits for nothing. Before anything is installed, the OpenSSH version is read: below 8.4, or unreadable, the command refuses with `ssh.askpass_unsupported` (exit 4), and the message says to upgrade OpenSSH or to run without `--interactive` with the key in ssh-agent. The route dial stays batch. Decisions 0137 and 0139. |
| `host saved-forward add <NAME> --local <PORT> --remote <PORT>` | Saves a forward from `127.0.0.1:<PORT>` on this computer to loopback port `--remote` on host NAME, in the host's folder (decision 0138). Both ports must be above 0: a saved forward keeps its local port. A host saves one forward per local port (`forward.exists`). Makes no connection. |
| `host saved-forward ls <NAME>` | Lists the forwards saved for host NAME, as `LOCAL` and `REMOTE`. Makes no connection. Removing the host removes them. |
| `host saved-forward rm <NAME> --local <PORT>` | Removes the forward saved on that local port (`forward.not_saved` when there is none). Makes no connection. A forward that `restore` already has open stays open until `restore` stops or the connection ends. |
| `host saved-forward restore <NAME>` | Opens the saved forwards of host NAME and keeps them open until Ctrl+C, reopening each one every time the host connects again (decision 0138). Each state change prints one line, or one `--json` document: `active`, `port_in_use` (another program holds the local port), `failed` with its code and message, `waiting` while the host is not connected, and `stopped` at the end. A forward that fails stays saved and is tried at the next connection. Needs `host-admin` on the host. A host without `port-forward/1` reports each forward as `failed` with `service.capability_missing`. A saved entry with a local port of 0, or one that repeats an earlier local port, is reported `failed` with `forward.invalid` and never opened. A saved file that cannot be read after the first read is reported once as `failed` with `forward.saved_unreadable`, and the restore keeps the list it had. Only runs while this command runs. |
| `usage [--kind <KIND>] [--account <ID>] [--refresh]` | Shows each agent account's usage and limits, read by the service on the host that runs the agents from the vendor's official usage endpoint when available or else the vendor CLI's own logs in the account's folder (decision 0154). Always on, with no setting (owner ruling of 2026-11-28); an older host whose usage switch is off answers `{"collection": "off", "accounts": []}` and the text says so. One row per Claude or Codex account: kind, label, state (`pending`, `ok`, `no data`, `signed out`, `waiting for the agent to refresh its sign-in`, `update the agent to read usage`, `the gateway refused the API key, so usage can't be read`, `error: ...`), the session and weekly windows as a percent, a token count or `limit reached`, with the reset time when known, and when the service last read it. The answer comes from the service's cache, which it refreshes about every minute and backs off on errors; `--refresh` reads the selected accounts again first, at most once every 5 seconds per account and not before a failed read's backoff runs out. A signed-out account is never read. An `--account` the host does not know is an error. Claude Code records no limit, so its windows show tokens unless a reply said the limit was reached. Gentle Shell reads as one `host` row from the Nan gateway with the agent's own API key (decision 0158): `no data` (not reported) when no usable key is found. That key is read on the host that runs the agent, from that host's `<agent home>/auth.json` (`PI_CODING_AGENT_DIR`, else `~/.gentle-shell/agent`) or else its `NAN_API_KEY`; a remote host's service may run without the `NAN_API_KEY` your own shell has. Works with `--host`, which reads the paired host's own accounts. To see why a window is missing, run the service with `MASSORCA_LOG=massorca_server::features::usage=debug`: each read logs the shape of the vendor's answer (window kinds and unused key names, never a value; decision 0154). |
| `usage codex-reset-credit [--account <ID>] (--confirm \| --dry-run)` | Spends one earned Codex rate-limit reset credit for `--account` (or the active Codex account when omitted) via `usage.codex_reset_credit` (`usage-codex-reset-credit/1`, decision 0253). Needs `host-admin` and is refused for agent runs. `--confirm` is required to spend; without `--confirm` (and without `--dry-run`), the command refuses with `usage.confirmation_required` (`nothing was spent`). `--dry-run` (alias `--preview`) resolves the Codex account and reports cached `reset_credits_available` without contacting the vendor. Refuses non-Codex accounts, signed-out accounts, and accounts with 0 cached credits without spending. Works with `--host`. |
| `history list [--agent <KIND>]` | Lists local Claude Code, Codex, and Antigravity conversations discovered read-only from the vendor logs on the service host, newest first (`history/1`, decision 0157). Needs `host-admin`. |
| `history show <ID> [--offset <N>] [--limit <N>]` | Shows one page of messages from a discovered conversation (`history/1`, decision 0157). Needs `host-admin`. |
| `history import <ID> --workspace <WORKSPACE> [--title <TITLE>]` | Imports a local Claude Code or Codex conversation into `WORKSPACE` as an exited chat session with bounded turns copied into MassOrca's chat journal, or imports an Antigravity `history.jsonl` conversation by `conversationId` reference as an exited terminal session (`history-import/1`, decision 0246). Idempotent per `(workspace_id, imported_from)`; vendor `.jsonl` logs are opened read-only and never modified or deleted (including on `agent forget`). Needs `host-admin`. |
| `host update <NAME> [--binary <PATH> --sha256 <HEX>] [--expect-version <V>] [--allow-downgrade] [--force] [--rollback] [--yes]` | Updates one paired host's service over its connection (decision 0132). Shows the host, its current version and the version to install, and asks for confirmation; without a terminal it needs `--yes`, or it fails with `update.confirmation_required` having sent nothing. Installs this `massorca` by default; another file needs the `--sha256` its release publishes, and `--expect-version` when it cannot run on this computer. An older version needs `--allow-downgrade`, the same one `--force`; the host checks both again, plus the sha256 and the binary's `--version`, keeps the replaced binary as `massorca.previous` and restarts through its systemd user unit. A host without that unit refuses with `update.unsupported`; one that predates the command with `service.capability_missing`. Waits up to 90 seconds for the new version to answer, else `update.not_confirmed` (exit 4). `--rollback` restores the kept binary after the same confirmation. Needs `host-admin`. |
| `host ssh-info [--json] [--version]` | Shows the `ssh` program that SSH routes and installs run, and its source: `MASSORCA_SSH` (`env` in JSON), the fixed OpenSSH location of this computer (`fixed_path`) or `PATH` (`path`). Prints `program:` and `source:` lines, or `not found` with how to fix it, then the options of the batch and the interactive mode (decision 0137); `--json` prints `found`, `program` and `source` (`null` when none is found), `batch_options` and `interactive_options`. Exits 0 either way. With source `env` the path is used as given and is not checked for existence: a missing one fails when ssh is run. A relative `MASSORCA_SSH` is refused with `usage.invalid_ssh_target` (exit 2); an empty one counts as unset. Spawns nothing unless `--version` is given, reads no ssh configuration and makes no connection. `--version` runs `ssh -V` and nothing else, and adds an `openssh` object: `banner`, `version` (`null` when unreadable) and `askpass_brokering`, which is `available` from OpenSSH 8.4, `too_old`, or `unknown` when the version cannot be read; `add-ssh --interactive` refuses unless it is `available` (decision 0139). `--host` is refused (exit 2, `cli.host_not_supported`). Decision 0135. |
| `host route <NAME> (--ssh <TARGET> [--ssh-arg <ARG>]... [--forward <HOST:PORT>] \| --direct)` | Sets how a paired host is dialed (decision 0133). With `--ssh`, every later connection to it (`--host`, `host status`, the desktop) runs `ssh -o BatchMode=yes -W <forward> <TARGET>` with the `--ssh-arg` values, such as `--ssh-arg -J --ssh-arg bastion`, and runs the usual secure connection over it: the server key pinned at pairing is still checked, so a different key is refused with `host.identity_mismatch`. `<forward>` is the host's first address unless `--forward` gives one. `--direct` forgets the route. Makes no connection; `host show` prints the route. A route that fails (ssh missing, a refused login, a jump host that fails) is `host.unreachable`, exit 4, and the message names the route and ends with what ssh printed. The ssh process lives as long as its connection. `MASSORCA_SSH` names another ssh program by absolute path; a relative one is refused. `-f`, alone or in a cluster such as `-fN`, and `-o ForkAfterAuthentication` are refused in `--ssh-arg`, since a backgrounded ssh would outlive its connection; `host add-ssh --tunnel` checks the same before it installs anything. What ssh printed is quoted as printable text only. |
| `agent kinds` | Lists the agent kinds: id, name, owner, package state (`installed`), whether a program resolves (`detected`: `yes`, `no` or `invalid`) and the resolved path. Then one `modes:` line per kind that declares permission modes: each mode's id and label, marked `default` (the vendor CLI's own default), `bypass` (lifts the vendor's prompts or sandbox), `live` (switches in a running session) and `may fall back` (the vendor may start in another mode without failing). Problems follow. Then one `models:` line and one `efforts:` line for each kind that declares model choices or effort levels, listing the ids with the default marked (decision 0096). |
| `agent models <KIND> [--account <ACCOUNT>] [--refresh]` | Lists the models the kind's picker offers for an account: each model's id, label, `default` mark, `efforts` (the levels it takes, or `none`) and whether it is `declared` or `listed`. The rows come in the picker's order: the newest model of each family the kind declares first, then the other declared models, then the models the account's vendor CLI lists (decision 0166, amendment). A declared model that the codex listing names shows the listing's label, and the levels the listing names that the declaration accepts for it. Without `--account`, the active account is listed, or the vendor's usual home when the kind has none. A failed listing prints `listing failed:` with its message and still lists the declared models. A listing is cached for 10 minutes; `--refresh` asks the vendor CLI again, except for `gentle-shell`, whose listing runs once per installed program version. Only `antigravity`, `claude`, `codex` and `gentle-shell` list models (decision 0166, amendment). The `gentle-shell` listing runs its program, which may provision the agent home, so only an `agent.models` call starts it, this command or the desktop's read on connect; a run that prints no model table is a failed listing, never an empty one. `--json` prints the `agent.models` result. |
| `agent start <KIND> [--workspace <WS>] [--prompt TEXT] [--read-only] [--title TITLE] [--mode MODE] [--model MODEL] [--effort EFFORT] [--fast] [--chat] [--env KEY=VALUE]... [-- ARGS...]` | Starts an agent in the workspace root, in a terminal of its own; without `--workspace`, in a folder of its own in the conversations folder (see the notes below). `--env KEY=VALUE` (repeatable) sets a variable in the run, over the kind's standing one of the same name (`agent settings`, decision 0174); arguments after `--` come after the kind's standing arguments. With `--chat` the run is a structured chat instead (`agent.chat.start`, see the notes below): no terminal, and no arguments after `--`. `--mode` names one of the kind's permission modes (`agent kinds`) and passes its flag; without it no mode flag is passed and the agent starts in its vendor's own default (`mode: the CLI's default`). An unknown mode fails with `agent.mode_unknown`. Prints the session, with `mode: MODE`, followed by `(requested)` when it is not confirmed: arguments after `--`, a mode that may fall back, or a typed switch. `--fast` asks for fast mode (decision 0165): the kind passes its fast settings, and the start is refused with `agent.option_unsupported` unless the kind declares fast mode and the model (the default one, without `--model`) takes it. The session then shows `fast: requested` until something confirms the vendor took it; nothing does yet. |
| `agent list [--workspace WS] [--archived]` | Lists agent sessions, newest first: execution, activity and title. Hidden (archived) sessions are listed only with `--archived`. |
| `agent status [SESSION] [--watch] [--until STATE] [--timeout SECS]` | Shows one session's execution and activity, or every session's. `--watch` prints every change; `--until` waits for `working`, `waiting`, `idle`, `done` or `exited`. |
| `agent stop <SESSION> [--force]` | Ends the session's run, and the runs of the sessions delegated from it. The sessions stay listed as exited (`killed`). |
| `agent prompt <SESSION> <TEXT> [--force] [--attach PATH]...` | Types TEXT into the session's terminal and submits it, once the agent is `idle` or `done`. Prints the bytes handed to the terminal. `--force` types it while the agent works or waits. For a chat session it sends TEXT as a message (receipt `sent_to_chat`); `--force` hands it to the agent while a turn runs, which runs it next. `--attach PATH` names a file of the session's workspace, by its path from the workspace root; repeat it for up to 10 files. A terminal run types a mention for each file (`@PATH` for Claude) and refuses an image. A chat run sends an image as an image block. A path that leaves the workspace, a missing file, or a link out of the workspace is refused with `agent.attachment_invalid` before anything is sent (decision 0172). |
| `agent queue add <SESSION> <TEXT>` | Queues TEXT behind the session's busy agent and prints the queued prompt (`waiting`, with its reason). A kind that reports no activity is refused with `agent.queue_unavailable`; past 100 queued prompts with `agent.queue_full`. |
| `agent queue list <SESSION>` | Lists the session's queued prompts, head first, with their states and reasons. |
| `agent queue edit <ID> <TEXT>` | Replaces the text of a waiting or failed queued prompt. A prompt being sent is refused with `agent.busy`. |
| `agent queue remove <ID>` | Removes a waiting or failed queued prompt. |
| `agent queue send-now <ID>` | Types the queued prompt at once, with force, ahead of the queue; it leaves the queue. Refused with `agent.busy` while the agent asks the person something. |
| `agent queue resume <SESSION>` | Lifts the session's queue pauses (after a stop or a service restart) and types the head once the agent is ready. Prints the queue. |
| `agent resume <SESSION> [--mode MODE]` | Starts a new run of an exited session with the kind's resume arguments, in a new terminal. The session keeps its id and agent ref. The run is in MODE; without it, in the mode `agent mode` set for this resume unless that is a bypass mode (a pending bypass is used only with `--mode`), else the last chosen mode unless it was a bypass mode, else the vendor's own default. |
| `agent set-options <SESSION> [--model MODEL] [--effort EFFORT] [--fast or --no-fast]` | Changes the session's model, effort or fast mode (decision 0171). A model, or the fast mode toggle (`/fast`), that the kind declares a live command for is typed into a live run and prints `switched in the running session`; the fast toggle is typed only when the run is not already in the state asked for. Every other change prints `applies at the next resume`, and the next `agent resume` launches with it (the kind's default otherwise, decision 0094). An option already at its value is left out, and when nothing changes the text says so. A refused value (`agent.option_unsupported`, `request.invalid_params`) changes nothing; the values are checked as `agent start` checks them. The chosen options are kept in memory with the service. `--json` prints the `agent.set_options` result, whose `applied` names each changed option's route: `live` or `next_resume`. |
| `agent fork <SESSION> [--prompt TEXT] [--mode MODE] [--title TITLE]` | Starts a new session from a copy of an exited session's conversation, with the kind's fork arguments, in the same workspace (decision 0168). The new session keeps the source's title unless `--title` is given, and the model and effort its kind still takes (a stored one it no longer takes is left out and noted), and shows `forked from: SESSION`. Fails with `agent.busy` while the source runs and `agent.fork_unavailable` when its kind declares no fork form or its agent ref is not known. |
| `agent mode <SESSION> <MODE> [--force]` | Switches the session's permission mode. A kind that reports no activity cannot say whether its agent is mid-prompt, so a live switch into it needs `--force`; without it the switch fails with `agent.mode_unavailable`. Where the kind declares a live switch and the run is live, types it into the run once the agent is ready and prints `switched to MODE in the running session`; no hook confirms it, so the mode shows as requested. Otherwise prints `MODE applies at the next resume`, shows it as `next resume mode: MODE`, and leaves the running mode as it is. Fails with `agent.mode_unknown` for a mode the kind does not list, `agent.mode_unavailable` for a mode a resume could not apply, and `agent.resume_unavailable` when the session can neither switch now nor resume. |
| `agent forget <SESSION> [--remove-workspace [--force] [--discard-ignored] [--allow-failed-archive]]` | Forgets a session whose run has ended, with its terminal, generated files and archived output. `--remove-workspace` also removes its workspace as `workspace rm` would (the worktree and the branch it created; a folder workspace keeps its files), only when no other session uses it (`agent.busy` names them) and no team, task or running terminal does (`workspace.busy`), checked before anything is deleted and again as the removal begins; `--force` discards uncommitted and untracked changes, which refuse with `workspace.dirty` otherwise; `--discard-ignored` deletes ignored files such as build output, which refuse with `workspace.ignored_files` otherwise; the worktree's trusted `archive` script runs before the removal, as with `workspace rm`, and a failure is reported as `workspace_error` (`workspace.archive_failed`) after the session is forgotten, with the workspace kept `ready`; `--allow-failed-archive` removes the workspace anyway. |
| `agent forget <SESSION> --preview` | Prints what forgetting the session with its workspace would meet: whether it can be forgotten, the workspace, whether it is removable and why not, its uncommitted changes, untracked and ignored files, and the other sessions, teams, tasks and running terminals that use it. Changes nothing. |
| `agent rename <SESSION> <TITLE>` | Sets a session's title, live or exited. The title is trimmed and must be 1 to 120 characters without control characters (`request.invalid_params` otherwise). |
| `agent hide <SESSION> [--off]` | Hides (archives) an exited session from `agent list`, keeping its record, terminal output and workspace; `--off` shows it again. Refused with `agent.busy` while the run is live. Shown as `archived`. |
| `agent release <SESSION>` | Archives the newest 256 KiB of an exited session's terminal output, frees its terminal and keeps the record, marked released. Refused with `agent.busy` while the run is live. Clears the retain. A run whose terminal was already evicted, or that ended before a service restart, has no output left and archives an empty text. |
| `agent retain <SESSION> [--off]` | Keeps the session's exited terminal from being evicted, durably; `--off` clears it. Listed as `retained`. |
| `agent archive <SESSION>` | Prints the archived output of a released session. Withheld for a run that holds vault secrets, unless the caller is host-admin. |
| `agent attach <SESSION>` | Interactive: `terminal attach` on the session's run. `Ctrl+]` detaches. |
| `agent hook <EVENT> [PAYLOAD]` | Called by an agent's hooks inside its run: reports the event to the service. Always exits 0. |
| `agent delegate [--from SESSION] --prompt TEXT [--kind K \| --auto] [--name N] [--title T] [--read-only] [--same-workspace] [--mode MODE] [--bring-back-policy ask\|auto\|full]` | Starts a child session of SESSION with TEXT as its first prompt, in a new workspace of its own unless `--read-only` or `--same-workspace`, or in the parent's folder when that is a plain folder workspace. While a writing child works in the parent's own workspace, the parent waits. When the child's turn or run ends, the parent's queue gets a one-line notice (or runs automatic bring-back under `auto`/`full`). The child's title is T, or the first line of TEXT (at most 80 characters). The child runs in MODE, or its vendor's own default: never in its parent's mode. Inside an agent run (where the run's token goes with the call) a bypass MODE is refused with `agent.mode_unavailable`: a person chooses one with `agent start`. `--auto` (capability `auto-route/1`) picks the child's kind from cached `usage/1` headroom (`5h`/`weekly`, else `30d`, `60%` stale/absent fallback, `>=90%` ineligible -> `agent.no_eligible_agent`). `--bring-back-policy` (capability `agent-bring-back-policy/1`) sets `ask` (default, or inherited from the parent's `--bring-back-policy`), `auto`, or `full`. Prints the child. |
| `agent tree <SESSION>` | Shows the session's delegation tree: its root, then the root's children. |
| `agent bring-back <CHILD> [--no-merge] [--no-prompt] [--dry-run]` | Merges a finished child's branch into its parent's worktree with a merge commit after a dry-run conflict pre-check, and tells the parent's run. `--dry-run` (alias `--check`) runs only the conflict pre-check without merging or marking the child brought back. |
| `agent credentials import <KIND> --from <DIR> [--replace]` | Copies the kind's declared login files from `DIR` into the profile's home for the kind. Prints file names and sizes only, and says to stop using the source login. |
| `agent credentials show <KIND>` | Shows whether the profile has a home for the kind, and which declared files are in it, with sizes. |
| `agent credentials remove <KIND>` | Deletes the profile's home for the kind; its runs use the agent's usual home again. |
| `agent settings show <KIND>` | Shows the kind's standing launch settings (decision 0174): its program, arguments and the names of its variables, never their values. |
| `agent settings set <KIND> [--program PATH or --no-program] [--arg ARG... or --no-args] [--env KEY=VALUE]... [--secret-env KEY] [--unset-env KEY]...` | Changes the kind's standing launch settings, which every terminal and chat run of the kind starts with, resumes included. `--program` replaces the kind's own program wherever the service runs it, and must resolve now (`agent.not_installed`, which never names it); a relative path is made absolute. Any `--arg` replaces the standing arguments, which come after the kind's own and before a start's. `--env` sets a variable; `--secret-env KEY` reads its value from stdin, or a prompt that does not echo, so it never sits in an argument. A start's own `--env` and arguments win. The settings are sealed in the profile's vault; a `MASSORCA_*` name or the kind's credential home variable is refused. Needs host-admin scope. Prints the settings as `show` does. |
| `agent settings clear <KIND>` | Removes the kind's standing launch settings; its runs start as the kind declares them again. |
| `extension list` | Lists installed extensions: id, version, state (`enabled` or `disabled`). `ext` is an alias of `extension`. |
| `extension catalogue` | Lists the built-in catalogue, with each entry's state (`available`, `enabled` or `disabled`). |
| `extension show <ID>` | Shows one extension, installed or from the catalogue: the item page data, its risk and, for agents, whether the CLI is detected and what the install ran. |
| `extension inspect <SOURCE>` | Shows the install review for `catalogue:<id>`, `dir:<path>` or `file:<path>` without changing anything, ending with its `consent` fingerprint. A `dir:` or `file:` source reads a host path, so a paired device needs host administration for it. |
| `extension install <SOURCE> [--sha256 HEX] [--yes \| --consent FINGERPRINT] [--yes-run-installer]` | Installs a package. Without `--yes` or `--consent` it prints the review and exits 1 with `extension.consent_required`. `--yes` accepts the review this run prints. `--consent` accepts exactly the review an earlier run printed, by its fingerprint, and fails with `extension.consent_mismatch` if the package or what it would run changed since. A package from a folder or archive that declares a vendor command is refused with `extension.vendor_command_refused`; only the built-in catalogue names one. A package whose agent CLI is missing also needs `--yes-run-installer`, which runs the vendor's official command shown in the review; the review says it installs the current release, unpinned. In an agent's run (`MASSORCA_AGENT_SESSION` or `MASSORCA_AGENT_TOKEN` set) `--yes-run-installer` is refused with `extension.needs_person`: a person runs the command. `file:` needs `--sha256`. Never prompts. |
| `extension update <ID> [--sha256 HEX] [--yes \| --consent FINGERPRINT]` | Brings an installed package up to date in place, from the source it was installed from. The source is read and reviewed again. Without `--yes` or `--consent` it prints the new review and exits 1 with `extension.consent_required`; `--consent` accepts exactly that review and fails with `extension.consent_mismatch` if the package changed since. A package whose files are unchanged is reported as already up to date and nothing is written. The enabled state, CLI registrations and install time are kept; no vendor command runs. `file:` needs `--sha256`. In an agent's run it is refused with `extension.needs_person`. An older service that does not know the method is reported as too old to update. Never prompts. |
| `extension enable <ID>` / `extension disable <ID>` | Registers or unregisters the package's contributions. Files and data stay. While an install or removal of the package runs, either is refused with `extension.busy`. |
| `extension points` | Lists what each owner registered across extension points (`tools`, `skills`, `views`, `themes`, `status_rules`, `mcp_servers`, `agent_hooks`, `instructions`, `output_styles`, `subagents`) and any enabled packages whose contributions failed to register. |
| `extension settings get <ID>` | Lists every setting declared by an installed extension, with its current value, type, and default status. |
| `extension settings set <ID> <KEY> <VALUE>` | Validates and saves a setting value for an installed extension (`VALUE` is parsed as JSON when valid, otherwise as a string). `secret_ref` settings only accept `null` or a Vault secret name, never plaintext secrets. |
| `extension remove <ID> [--delete-agent-homes] [--uninstall-cli] [--yes \| --uninstall-consent FINGERPRINT]` | Removes the package and its data (including stored per-package settings). `--delete-agent-homes` also deletes its agents' accounts: for each agent kind the package provided and no other installed package provides, every account, its files under the profile (leftovers of an interrupted import included), and the kind's old single credential home (decision 0098). Nothing is signed out at the vendor, so a login a MassOrca sign-in made stays valid there. A busy account, a built-in agent kind named by a package outside `massorca.*`, and the accounts of a package whose files cannot be read are left, and listed in the result's failures. `--uninstall-cli` runs the vendor's uninstall command, only for a CLI this package installed, and only after confirmation: without `--yes` or the fingerprint it changes nothing and prints the command and its fingerprint (`extension.consent_required`). In an agent's run it is refused with `extension.needs_person`. |
| `skills delete-preview <SKILL_ID>...` | Scans discovered `Home` and `Repo` skill roots on the host, checks eligibility (refusing `Bundled`, `Plugin`, symlinks/junctions, and out-of-root paths; capped at 512 skills), and prints a fail-closed `guard_token`. Needs host-admin; refused to agent runs. |
| `skills delete <SKILL_ID>... --guard <TOKEN> --yes` | Re-scans disk, verifies `<TOKEN>` against the live state, and moves eligible skill folders into `<profile>/skills/trash/<trash-id>/` under a crash-safe journal. Per-skill failures are isolated. Needs host-admin; refused to agent runs. |
| `skills trash list` | Lists deleted skills currently kept in `<profile>/skills/trash/`. Needs host-admin; refused to agent runs. |
| `skills trash restore <TRASH_ID>` | Restores a trashed skill folder back to its original root path, failing closed if the target already exists or crosses a symlink/junction. Needs host-admin; refused to agent runs. |
| `skills trash purge [<TRASH_ID>... \| --all]` | Manually and permanently removes entries from `<profile>/skills/trash/`. Never runs automatically. Needs host-admin; refused to agent runs. |
| `agent accounts list <KIND>` | Lists the kind's accounts: id, label, state, identity, whether active, and the projects that chose each. |
| `agent accounts add <KIND> [--label L] [--no-attach]` | Signs a new account in: runs the kind's login in a service-owned terminal, prints the account and the terminal, then attaches to it unless `--no-attach`. Refused with `--json` unless `--no-attach`. Built-in sign-in is declared for `claude` only (`claude auth login`); a kind without a sign-in is refused with `agent.credentials_unsupported`, which says to sign in from the vendor's CLI, then import the login. |
| `agent accounts sign-in <KIND> <ACCOUNT> [--no-attach]` | Signs an existing account in again: runs the kind's login in its own home, prints the account and the terminal, then attaches unless `--no-attach`. The account is kept whatever the login ends with (an expired one stays listed, as `expired`, and is not deleted or signed out). Refused with `--json` unless `--no-attach`. Refused with `agent.account_not_found` for an unknown account or one of another kind, and with `agent.busy` while the account is signing in or a live run uses it. |
| `agent accounts import <KIND> [--from <DIR>] [--label L]` | Copies the kind's declared login files into a new account, then checks it. Without `--from`, each file is copied from where the kind's CLI keeps it (decision 0097): the command prints `copying <file> from <path>` for each file it will copy, and `skipping <file>` for a missing optional one, then imports; when a required file is missing it copies nothing and fails with `agent.credentials_invalid`, naming each missing file and where it was looked for. With `--from`, every file comes from `DIR`. Either way a missing optional file is skipped and a missing required one gives `not_found`, with the reason naming the file. Prints `imported`, `failed` (with the reason) or `not_found`. When the login is already an account of the kind, that account gets the new credential files (its other files stay) and keeps its id, label, active mark and project choices, and the command prints `updated account <ID> with the imported files instead of adding one` (`--json`: `updated`) (decision 0098); while that account is busy the import fails instead. Names and sizes only. Without `--from` it needs a service that offers `agent-import-detect/1`. |
| `agent accounts candidates [<KIND>]` | Shows where an import without `--from` would copy from: per kind `ready` or `not ready` and its folder (the folder of the first required file), then each declared file with `required` or `optional`, `found` or `missing`, its path, and the override variable when one was used (`from CLAUDE_CONFIG_DIR`). Without a kind, every kind that declares login files. Reads metadata only, never a file's contents. `--json` prints the `agent.accounts.import_candidates` result. |
| `agent accounts activate <KIND> <ACCOUNT> [--project P]` | Makes the account the kind's active one, or the account project `P` uses for the kind. |
| `agent accounts remove <KIND> <ACCOUNT>` | Deletes the account after its sign-out, if the kind declares one. Refused while a live run uses it. |
| `agent accounts check <KIND> [<ACCOUNT>]` | Runs the kind's check on an account, or on the active one, and prints its state. |
| `agent title --kind <KIND> --prompt TEXT [--reply TEXT] [--model MODEL] [--account ACCOUNT]` | Names a chat from its first prompt and reply by one run of the kind's one-shot form, with the account's home: `--account`, else the kind's active account. Prints the slug alone (`--json`: `{ slug }`): at most four lowercase words joined by `-`, at most 48 characters of `a-z`, `0-9` and `-`, accents folded (`canción` is `cancion`). Refused with `agent.oneshot_unsupported` for a kind with no one-shot form, `agent.credentials_invalid` with no usable account, `agent.oneshot_timeout` after 30 seconds and `agent.oneshot_failed` when the run fails or names no usable title. Below host-admin only the kind's active account may be named (`permission.denied` otherwise). The title is English ASCII, whatever the chat's language. Needs a service that offers `agent-title/1` (decision 0167). |

`--owner` is `core` (the default) or `ext:<id>`. Example key: `workspaces.default_root`,
which must be an absolute path.

### Projects and workspaces

A relative path given to `project add`, `workspace create --path`, or `--workspaces-root`
is taken from the directory the command runs in. A selector that is a path (it contains a
separator, or starts with a dot, such as `.` or `../wt`) is made absolute the same way; ids and
names are sent as typed. Workspaces of a project go under its
workspaces root, which `workspaces.layout` decides at the time the project is added:
`in_project` (the default) gives a git project `<project>/.worktrees`, kept out of git by a
line in `.git/info/exclude`; `nested` gives a folder named after the project under
`workspaces.default_root`; `flat` gives `workspaces.default_root` itself. On Windows a worktree
path inside `.worktrees` longer than 260 characters is refused with `workspace.path_too_long`
(decision 0183).

`workspace rm` behaves as follows:

- A worktree is removed with its directory. Uncommitted or untracked changes refuse the removal
  with `workspace.dirty` and exit 1; `--force` discards them.
- Ignored files refuse the removal with `workspace.ignored_files`, even with `--force`. Git
  does not list them, and removing the worktree deletes them, so only `--discard-ignored`
  removes them.
- Its branch is deleted only when git proves the branch is merged. Otherwise the output
  says `kept branch <B>: not merged`.
- A folder workspace is forgotten and its directory stays (`kept directory <PATH>`).
- An in-place workspace (`workspace create --in-place`, decision 0112) is the project's own checkout:
  `workspace rm` only forgets it. Its directory and branch stay, no file is touched, and its
  archive script does not run.
- A directory that git does not recognise as its worktree refuses with `workspace.orphan`, even
  with `--force`. `--forget-orphan` forgets the row and keeps the directory; git keeps its record
  of the worktree until it prunes it.
- The main worktree of a repository is never removed, and a locked worktree is refused
  with `workspace.locked`.
- A workspace whose delegated children write in workspaces of their own, a child's child
  included, refuses with `workspace.has_children`; the message names them. Children are the
  workspaces of agents delegated from a session in it and, when it is the worktree made for one
  attempt of a team task, the worktrees made for the tasks delegated during that attempt, in any
  project; a read-only child or a shared folder is not one, and a folder a task last ran in has
  no team children. The workspace's own refusals above are checked first and come before it.
  `--with-children` removes them first, deepest first, each with the same checks and the other
  flags given, and prints a `removed workspace <NAME>` line for each child before the
  workspace's own. Every child is checked before the first is removed: a refused child, or any
  with uncommitted or untracked changes (all of them named), removes nothing and keeps the
  workspace (decision 0110).
- Before anything is stopped or removed, the project's `orca.yaml` `scripts.archive` runs in the
  worktree, in a service terminal titled `Archive`, for up to 120 seconds, and the output prints
  `archive script ran in terminal <ID>`. A non-zero exit or a timeout refuses the removal with
  `workspace.archive_failed`, and the workspace stays `ready`; `--allow-failed-archive` removes it
  anyway and prints `archive failed, removed anyway: <reason>`. An untrusted script does not run
  (`archive skipped: <reason>`) and the removal goes ahead. Folder workspaces have no archive
  script (decision 0095). Each child removed by `--with-children` gets the same archive run.
- Removing any workspace, worktree or folder, also deletes what the service kept of what ran
  in it: its sessions with their archived output, and its terminals with their scrollback,
  ended ones and those a retained session kept included. The archive script's terminal stays,
  so `archive script ran in terminal <ID>` can still be read. Files on disk are not touched.

Settings that affect workspace names are changed with `config set` (`config list` shows every setting).
`terminal.theme` (`system`, `dark` or `light`; `system` by default) chooses the terminal colour palette: `system` follows `appearance.theme`, and `dark` or `light` sets the palette whatever the app's theme is. Each terminal reads the palette as its output arrives, so a change also reaches running terminals.
`workspaces.rename_from_first_prompt` (`true` by default) renames a generated workspace after the first prompt the person
sends to its first session, from a title the kind's one-shot form writes, and its branch with it. Prompts typed by the
prompt queue count too. A rename by this setting makes the name the person's, so the workspace is renamed once, and
never a typed name (decision 0118). Set it to `false` to keep the generated names.

`projects.fetch_owner_avatar` (`true` by default) lets a git project whose primary remote is on github.com take its GitHub
owner's avatar as its icon, when the repository has no icon of its own (decision 0182). The avatar is fetched once, after
`project add` answers, with a five-second limit; no credential is sent, and a failed fetch leaves the project without an
icon. `project update <PROJECT> --refresh-icon` detects the icon again the same way, and fetches the avatar only while this
setting is on. Set it to `false` to fetch no avatar at all.

### Terminals

A terminal belongs to one workspace and runs in the service, so it keeps running after
the command that started it exits. `terminal list`, `show`, `send` and `screen` each
connect and disconnect on their own.

- `--cwd` is relative to the workspace root, or absolute. Unlike the paths above, a
  relative `--cwd` is not taken from the directory the command runs in.
- `--shell` names the program the terminal runs. Text typed into a shell is `terminal send`.
- `--with-secrets` on `terminal create` is opt-in: without it, a plain terminal receives no vault variables and `holds_secrets` stays false. With `--with-secrets`, a host-admin caller (not a `--standard` device or an agent run) injects global and project vault secrets for that workspace's project, refuses dangerous injection variable names, marks the terminal `holds_secrets: true` when secrets are injected (so `--standard` devices cannot attach, send input or resize it), and fails with the vault error when the vault is locked or unreadable (decision 0232). A service without `terminal-secrets-env/1` is refused before any request is sent (`service.capability_missing`).
- `terminal ref add <WORKSPACE> <TERMINAL>` and `terminal ref rm <WORKSPACE> <TERMINAL>` manage cross-workspace terminal references (capability `terminal-reference/1`, decision 0231). `terminal list --workspace <WORKSPACE>` shows the workspace's own terminals and any live or exited referenced terminals still present in the service (with `referenced_from` naming the source workspace id). Removing a reference never kills or closes the terminal or modifies its source workspace; removing the target workspace deletes its reference rows. Standard (`--standard`) paired devices cannot add or remove references to `holds_secrets` terminals and do not receive them in `terminal list`.
- On Windows a terminal's PATH is the machine and user `Path` read from the registry when the
  terminal starts, so a tool installed after the service started is found; entries only the
  service's own PATH lists come after them. Elsewhere the terminal keeps the service's PATH.
- A default Windows terminal runs `pwsh` 7 when it is on PATH, else Windows PowerShell 5.1. It
  starts without `-NoProfile`, so the user's PowerShell profile loads as in any console, and its
  errors are shown in the terminal.
- `terminal screen` waits up to 5 seconds for the terminal's screen. It replays the screen
  in a local emulator, so colours and cursor movement are not printed, only the text.
- `terminal attach` needs a terminal on stdin and stdout, else it exits 2 before starting
  anything. It puts the local terminal in raw mode, resizes the terminal to the local size,
  and restores the local terminal on every exit. It prints the terminal's exit and returns
  0 when the terminal ends. `--json` is refused, because the output is the terminal's.
- When the connection drops or the service stops, `terminal attach` keeps the session. It
  prints `[connection lost (...); unverifiable until it returns, ...]`, retries with the
  same backoff as the watches, and attaches again from the output already shown, so nothing
  is shown twice or skipped. If the service no longer holds that output, the screen is
  redrawn and it says so. Typing while out of contact is not sent, and it says so; `Ctrl+]`
  still detaches. A refusal, such as a revoked device, ends the attach with its reason.
- `terminal kill` and `terminal close` end the processes; stopping the service ends every
  terminal and nothing is restored on the next start.
- A program that asks for the foreground, background or cursor colour (OSC 10, 11 or 12)
  while no answering emulator is attached gets the service's answer in the xterm form
  (`rgb:RRRR/GGGG/BBBB`, with the query's terminator). The colours are the desktop's
  terminal defaults, light when `appearance.theme` is `light` and dark otherwise, `system`
  included. While an emulator is attached (`terminal attach`, the desktop), the service
  leaves colour queries to it and never waits for its reply.

### Agents

Agents run as programs in service-owned terminals (`docs/architecture/agents.md`).

- `agent kinds --json` gives each kind's `credentials.sign_in`: `accounts`, `own`, `host` or
  `accounts_planned`. It is absent when the kind has no value (decision 0056, amendment of
  2026-12-01).
- `agent kinds` lists the built-in kinds (owner `core`: `claude`, `codex`, `antigravity`,
  `gentle-shell`) and the profile's own declarations in `<profile>/agents/kinds/*.json`
  (owner `user`). The files are read again on every call. `INSTALLED` is the kind's package
  state (`enabled` for every kind until packages land); `DETECTED` is `yes` when one of its
  programs resolves: an absolute path that is a file, or a bare name on the service's `PATH`
  (on Windows also with the `PATHEXT` extensions). `PATH` shows the resolved program. A file
  that does not parse, breaks a rule, or reuses a built-in id is listed with its problems,
  never detected, and never started. `--json` prints the `agent.kinds` result, where
  `installed` is deprecated and equals `detected`.
- `agent start --chat` (decision 0101) starts the session as a structured chat: the service runs the kind's CLI with
  piped streams, keeps its transcript, and answers its permission requests through `agent.chat.approval.answer`.
  Only a kind with a `chat` block whose CLI version is in range can: `agent kinds --json` shows each kind's `chat`
  (`supported`, and otherwise `reason`: `not_detected`, `version_unknown` or `version_outside_range`, with the probed
  `version` and the supported `range`). The built-in `claude` kind supports Claude Code 2.1.258 through 2.x, and the
  built-in `codex` kind Codex 0.172.0 through 0.x (`codex app-server`, decision 0173; its `--model` and `--effort` apply,
  and a resume reopens the conversation the first run named). Any other kind, or a version outside the range, fails with `agent.chat_unsupported`, whose `data` is that `chat` block; start it
  without `--chat` instead. `agent resume` of a chat session resumes it as a chat, `agent stop`, `agent status` and the
  queue work as for a terminal session.
- `agent start` without `--workspace` starts a session with no project (decision 0094). It
  runs in its own folder, named after the session, inside the conversations folder
  (`conversations.folder`, default `~/MassOrca/Conversations`, made on first use). The session
  has no worktree and no branch, and `project list` does not show it. A start that fails
  leaves no folder or workspace behind. If the conversations folder is itself a project, the
  start fails with `config.invalid_value`. `--model` and `--effort` pass their values as the
  kind declares them, as a flag the value follows or as `args` with `{value}` (decision 0096). A
  kind that declares neither refuses the option with `agent.option_unsupported`. An `--effort`
  that the kind's levels do not list, or that the named model does not accept, fails with
  `request.invalid_params` naming the allowed ids. A resumed run gets the model and effort of the
  start again when the kind still takes them (decision 0168); one it no longer takes is left out, and the run's `notes` say
  so. The session shows the model and effort its latest run used, as `model:` and `effort:`, with `branch:` and a
  one-line `preview:` of its result.
- `agent launch KIND` combines workspace lookup or creation with launching an agent and prints a
  structured launch receipt (`placement`, `launch mode`, and `delivery`; `--json` returns the full
  `AgentLaunchReceipt`, capability `agent-launch/1`, decision 0250). Use `--workspace WORKSPACE`
  for an existing workspace, `--project PROJECT` (with optional `--name`, `--branch`, `--base`,
  `--existing-branch`, `--refresh-base`, `--path`, `--no-setup`, `--unique`, `--in-place`) to
  create one, `--project PROJECT --workspace WORKSPACE --create-if-missing` to reuse a matching
  workspace in that project or create it if absent, or neither to launch in a dedicated no-project
  conversation folder. Choose the execution surface with `--surface terminal|chat|auto` or `--chat`,
  adding `--fallback` when `--chat` should fall back to a terminal if structured chat is
  unsupported (`--surface auto` always allows fallback and records the reason in the receipt).
  `--mode` keeps selecting the agent's permission mode, `--bring-back-policy ask|auto|full` sets the default automatic bring-back policy inherited by delegated children (capability `agent-bring-back-policy/1`), and `--request-id ID` makes the launch
  idempotent (`replayed: true`, `delivery.status: unconfirmed` on replay when a prompt was given).
- `agent start` runs the kind's program directly in a new terminal of the workspace (no
  shell in between), with the first prompt as the kind declares. A worktree workspace holds one
  live session that is not `--read-only`; a second writing start there fails with
  `agent.workspace_busy`. A folder workspace takes several writing sessions (decision 0169), and each lists the
  others that are live in `shared_folder_with`. A kind that is not installed fails with `agent.not_installed`.
  Arguments after `--` go to the agent after its own. A kind whose `prompt.mode` is `none`
  receives `--prompt` at its first `idle` report, and a kind that reports no `idle` refuses
  such a prompt with `agent.prompt_invalid`; the held prompt is dropped if no `idle` comes
  within 120 s or the run ends first, and a drop is noted in the session's `notes`. A prompt longer than 4 KiB, or one with a line break for a
  kind that pastes bracketed, is typed at the first `idle` the same way when the kind reports one,
  instead of riding the command line (decision 0168); for a `.cmd` or `.bat` program the limit is 2 KiB, since `cmd.exe`
  holds 8,191 characters on a line, and a longer prompt the kind cannot type is refused with `agent.prompt_invalid`.
  The text of `--prompt` follows the same
  rules as `agent prompt`, control characters included. When a session starts without a MassOrca account home (Claude,
  Codex, or Antigravity), the service records the exact workspace folder as trusted in the vendor's own store
  (`~/.claude.json`, `~/.codex/config.toml`, or `~/.gemini/antigravity-cli/settings.json`), keeping one
  `<file>.massorca.bak` copy before the first write to an existing file; `agents.trust_vendor_homes` (`true` by
  default) and `--no-trust-vendor-home` disable it without blocking the start (decision 0248).
- `agent prompt SESSION TEXT` types TEXT into the session's terminal, then the kind's submit
  key (`\r` unless the kind declares another). A kind that declares bracketed paste gets the
  text between paste markers; a plain kind gets each line break as Enter. The text is at most
  8 KiB and holds no control character except tab, line feed and carriage return: NUL, the
  escape character, DEL and the C1 controls are refused with `agent.prompt_invalid`, in both
  paste modes (decision 0058). An exited run fails with `agent.not_live`.
  The agent must report `idle` or `done` first, or the call fails with `agent.busy`; a kind
  with no status mechanism is always ready. `--force` types the text anyway, for example to
  answer a question. After a prompt is accepted, the next one is refused with `agent.busy` until
  the agent reports something (or `--force`), so two prompts never land on the same idle; a kind
  with no status mechanism is not affected, since nothing reports back for it. The receipt counts
  the bytes handed to the terminal; it does not say the agent read them, and the activity turns
  `working` only when the agent's hooks report it.
- `agent resume SESSION` starts a new run of an exited session in a new terminal of its
  workspace, with the kind's resume arguments and the agent's own ref, so the agent continues
  its conversation. The session keeps its id and its agent ref; its activity is absent until
  the new run reports. The arguments and environment of the first start are not kept; its
  model and effort are, when the kind still takes them (decision 0168). A live
  run fails with `agent.busy`; a kind with no resume form, or a session whose agent ref is not
  known yet, or whose last run has no recorded end, fails with `agent.resume_unavailable`; a
  session whose agent saved no conversation for its ref fails with `agent.resume_not_found`
  before any run starts (decision 0160); another
  writing session in the same worktree
  fails with `agent.workspace_busy`; in a folder workspace it runs beside the others (decision 0169).
- `agent status` shows, for an exited session that cannot resume, a line
  `resume: unavailable: REASON (CODE)`, for example
  `resume: unavailable: the agent saved no conversation for this session (agent.resume_not_found)`.
  With `--json` every session carries `resume: { available, code?, reason? }`. A resumed run
  that fails because its agent found no conversation (Claude: "No conversation found with
  session ID") leaves the session exited with that state, and its exit as it was.
- `SESSION` is the session id or a unique prefix of at least 8 characters, resolved by the
  service; a prefix shared by several sessions fails with `selector.ambiguous`.
- Execution is `live`, `unverifiable` or `exited` with how the run ended; activity is what
  the agent reports (`working`, `waiting`, `idle`, or `done` with its outcome) and where it
  came from, for example `done (success) from hook`, or `no status` before any report. A run
  that ends while `working` or `waiting` shows `done (interrupted) from process`. Stopping or
  restarting the service ends every run, and the sessions are listed as `exited` with reason
  `service stopped`.
- `agent status SESSION --until STATE` waits on the service's status stream until the session
  reaches `STATE` (`exited` means its run has ended), then prints the session and exits 0.
  With `--timeout SECS` it gives up after that long and fails with `agent.status_timeout`.
  `agent status [SESSION] --watch` prints the sessions, then one line per change, until it
  is interrupted; with `--json` each item is its own `{"ok":true,"result":...}` line.
- `agent status --watch` and `git watch` outlive their connection (decision 0040). When the
  connection drops or the service stops, they print a `link` line, `unverifiable` with the
  attempt and the pause, and connect again with backoff: 250 ms doubling to 30 s, with jitter,
  reset after 60 s connected. A reconnect never starts the service. Once back they print
  `live`, and the stream starts afresh: a new snapshot of the sessions, or `watching` again.
  Nothing seen during the gap is reported as ended. A refusal ends the watch non-zero with
  its reason, for example a revoked device (`auth.device_revoked`).
- `agent hook EVENT [PAYLOAD]` reads the session and token from `MASSORCA_AGENT_SESSION` and
  `MASSORCA_AGENT_TOKEN`, which the service sets in every run, and the payload from the
  argument or else from stdin when stdin is not a terminal (at most 64 KiB). It never starts
  the service. It always exits 0 within 5 s and prints nothing on success; a problem, such
  as a refused report (`agent.hook_refused`), goes to stderr only, so a status problem never
  breaks the agent. Its command line never fails either: a missing event is reported on
  stderr, words after the payload are ignored, and values may start with `-`.
- Run identity (decision 0191, capability `agent-run-identity/1`). Inside an agent run, every
  command that connects to the local service sends the run's `MASSORCA_AGENT_SESSION` and
  `MASSORCA_AGENT_TOKEN` in the handshake, but only to the service that started the run: the
  run's terminal exported its `MASSORCA_HOME` and `MASSORCA_PROFILE`, and the command must
  address that home and profile without `--host`, as for `MASSORCA_TERMINAL_ID`. The
  connection then acts as the run: whatever it starts, prompts, stops, removes or opens a
  terminal in must lie in the run's scope, which is its project, or only its own workspace in
  a conversation or a team folder. Elsewhere it fails with `permission.run_scope`, whose
  message and `data` name the run's workspace and project, so the agent uses one of those or
  asks the owner. A run never changes the vault, devices, settings, extensions or accounts
  (`secret request` still works), never asks for a bypass mode, types only into agent runs'
  terminals, and sees only its own `secret requests`. Its `agent list`, `agent watch`, `workspace list` and `project list` show only what its scope permits: in a project, that project's sessions, workspaces and unregistered worktrees and the project itself; in a conversation or team folder, its own workspace's sessions and workspace, and no project. `agent tree` is refused for a run whose tree is rooted outside its scope, and omits the children outside it. Its `task list` and `team board` show only the tasks whose place is in its scope (where the task's session runs, else its team's folder or linked project), `team project list` only the team projects whose place is, `team list` only the teams with any place in its scope, `terminal list` only its scope's terminals, and `automation list` only its project's automations. A run that is itself a task's session also reads its own team's tasks, Board and team projects wherever they run (`task list`, `task show`, `team board`, `team project list` and `show`), never another team's. `team show`, the team's bots, memory, room and routines (`team bot list`, `team memory list`, `team room list`, `team routine list` and its runs, and the `team.room_mentions`, `team.room_resolve` and `team.delegation_list` methods), `automation show` and `automation runs` fail with `permission.run_scope` for a team or automation outside it. Its `agent start --env` sets only the
  variables the kind lists in `run_env` (none for the built-in kinds), and never a home,
  credential, vendor endpoint, config or `MASSORCA_*` variable, nor any variable an agent kind
  declares (`request.invalid_params`, naming the allowed names). A run never makes a team
  (`team create`), and changes a team's name, purpose or workspaces flag (`team update`) only
  when every place the team runs is in its scope. No two teams' names may differ only in case
  (`team.name_in_use`), for any caller. A run's `agent delegate` must carry
  the parent run's token (`agent.delegate_token_required` otherwise), and the sessions a run
  starts never receive vault variables. A command run
  after its run has ended fails the handshake with `auth.run_token_invalid`, whose message
  says to run it from the owner's own terminal. Commands outside a
  run, older CLIs, the desktop and paired devices act as before. This guards against an agent
  acting by mistake or on an instruction it read; a process that drops these variables acts
  as the owner, so it is not a boundary against a hostile process.
- `agent attach` needs a terminal like `terminal attach`. It refuses a run that has exited
  and names the terminal whose last screen `terminal screen` can print.
- `agent accounts` (decision 0059) keeps several credential homes per kind, one of them
  active. A run uses the project's choice, else the active account, else the agent's usual
  home. `agent credentials` (0056) still works and acts on the active account; it is
  deprecated in favour of `agent accounts`. The first account of a kind made from an
  existing 0056 home is named `default`, state `migrated`, and is moved, not copied.
  A kind has accounts only when its declaration sets `accounts.login`; the four built-in
  kinds do not, until their real login commands are verified.
- `agent delegate --prompt TEXT` starts a child session of the `--from` session (decision
  0055). Inside an agent run `--from` defaults to the run's own session, and the run's
  `MASSORCA_AGENT_TOKEN` always goes with the call, whatever session `--from` names; a token
  that is not the parent run's fails with `agent.hook_refused`, so a child cannot delegate as
  its parent. The kind is the parent's unless `--kind` names another or `--auto` picks one. With `--auto` (capability `auto-route/1`, decision 0247; cannot be combined with `--kind`), the service picks an eligible startable kind strictly from cached `usage/1` headroom (`max(5h, weekly)`, falling back to `30d` when neither exists; stale or absent readings score `60%` with `stale_fallback: true`; candidates at `>= 90%` are ineligible, failing with `agent.no_eligible_agent` when none remain), breaking ties by parent kind, then `agents.default_kind`, then alphabetical order, and records the routing decision on the child session and `routing` field. `team delegate [--bot NAME | --auto] --text TEXT [--team TEAM] [--reads]` also supports `--auto` opt-in to choose among startable teammate bots by quota headroom, breaking same-kind ties by competence word match then bot name. `--model`, `--effort` and `--fast` set the child's model, effort and fast mode, checked against that kind as `agent start` checks them before any child workspace exists, so a refused value creates no child; a client refuses them when the service does not offer `agent-delegate-options/1` (decision 0055, amended 2026-11-30). A writing
  child gets a new workspace in the parent's project, named `--name` or `<parent
  workspace>-<n>` with the first free `n`, on a branch of that name based on the parent
  workspace's branch; it starts from that branch's last commit, so uncommitted changes in the
  parent are not carried over, and the result's `note` says so. A writing child of a parent in
  a plain folder workspace runs in that folder, with no copy, and its `note` and
  `notes` say "This workspace has no Git, so the child works in this folder."; the
  folder takes several writers, so the child's writing start is not refused there (decisions 0161, 0169). A parent in a worktree with
  no branch fails with `agent.delegate_needs_git` unless `--read-only` is given. A `--read-only` child
  runs in the parent's workspace and does not hold its writing slot, but core does not yet keep it
  from writing (decision 0195, open gap). `--same-workspace` (not with
  `--name`) runs a writing child in the parent's own worktree, the person's manual pick; its `note`
  and `notes` say "The child works in its parent's worktree, and the parent waits until it
  finishes." (decision 0170). A run's `agent delegate` may not pass `--same-workspace` for a writing
  child of a worktree: it fails with `permission.run_scope`, and the message says to delegate without
  `--same-workspace`, or with `--read-only`, or to ask the owner (decision 0195). A plain folder is
  shared by every writing child with or without the flag, so it is not refused there. A second writing
  `--same-workspace` child, while another writing
  session of the tree (a sibling or a grandchild) works unfinished in that worktree, or an ancestor
  of the delegating session has a live run there, fails with `agent.workspace_busy` naming it in
  `data.session`; `agent resume` of such a child is refused the same way. While a writing child works unfinished in the
  parent's own workspace (that pick, or a plain folder), the parent waits: its queued prompts hold with reason `child_writing`, and
  `agent prompt` to it fails with `agent.busy` naming the child in `data.child`, unless `--force`.
  A child is finished from its first `done` report until its next prompt; a later `waiting` does
  not reopen it, and a kind that never reports `done` (Antigravity, Gentle Shell, a chat run)
  finishes only when its run ends. When a child becomes finished, or its run ends unfinished, the
  parent's queue gets a one-line notice:
  "MassOrca: child session ID finished: OUTCOME. Read its result with massorca agent status
  ID --json, or bring it back with massorca agent bring-back ID." OUTCOME is `done`, `failed`,
  `cancelled`, `interrupted`, `stopped` or `exited`; neither the child's title nor its result text is in it. A
  parent with no live run gets the notice paused (`paused_stopped`). A delegated session
  delegates only while its depth stays within `agents.delegation_depth` (default 1, so a child cannot
  delegate); past it the call fails with `agent.depth_exceeded`, which names the limit and the setting.
  Each session's `--json` record carries `delegation`: `writing_child` (`own_worktree`,
  `shared_folder` or `unavailable`), `read_only_child`, and a `reason` when no writing child is
  possible.
- Every agent run finds `massorca` first on its `PATH` (the folder of the service's own
  executable). A kind that declares an `instructions` channel (the built-in `claude` and
  `gentle-shell`, through `--append-system-prompt`; `codex`, through `-c developer_instructions="<TEXT>"`;
  `antigravity` has none) gets a
  short text, when the CLI's `--help` lists that flag, on its command line saying that
  `massorca` is on its `PATH`, that `massorca agent-context` lists every command, that the
  massorca skill says how to use them, and, when the person asks for a child session, to use
  `agent delegate` as the skill's section "Starting a child session" says, then `agent tree`,
  `agent status` (`--until done`, or `--until exited --timeout` for a kind that reports no
  done, such as Antigravity), `agent stop` and `agent bring-back`; and that its own subagents are not
  shown in the Sidebar. The text names no `agent delegate` option; only while
  `agents.delegation_depth` leaves room for a child (decision 0161). A CLI that does not list the
  flag starts without the text, and the session's `notes` say so.
- `agent tree SESSION` prints the root of the session's tree (the session, or its parent)
  and the root's children, oldest first, with their execution and activity. `--json` prints
  `{ root, children }` with each session's result text.
- `agent bring-back CHILD` needs a child whose run has exited, or whose last turn is `done`;
  otherwise it fails with `agent.busy`. Inside an agent run the run's token goes with the call
  and must be the child's parent's, so a child cannot bring itself back (`agent.hook_refused`). When the child has a workspace of its own, its branch
  is merged into the parent's worktree with `git merge --no-ff --no-edit`, unless
  `--no-merge`: the parent must not be `working` (`agent.parent_busy`), no other session may
  write in its workspace (`agent.workspace_busy`), and its worktree must be clean with no
  rebase or merge stopped in it (`agent.parent_dirty`). Before merging, a dry-run conflict pre-check runs (`git merge-tree`); if conflicts are predicted, the merge is not started and the call fails with `agent.merge_conflict` (`data.paths`) leaving the parent worktree clean. `--dry-run` (alias `--check`) runs only that conflict pre-check without merging, prompting, or marking the child brought back. While the merge runs, a start in that
  workspace and any prompt to its sessions, even with `--force`, fail with `agent.busy`. A merge that stops on conflicts is aborted, the parent is
  left as it was, and the call fails with `agent.merge_conflict`, the conflicting paths in
  the error's `data.paths`. Unless `--no-prompt`, a live parent run then gets one prompt, by
  the `agent prompt` rules without `--force`, naming the child, the merge commit and the
  child's result on one line. A prompt the parent cannot take does not fail the call: the
  result says `prompt delivered: no` with a note. The child is marked brought back; a second
  bring-back fails with `agent.already_brought_back`. The child's workspace is kept, and
  nothing is ever pushed. Under `--bring-back-policy ask` (default), finishing records `bring_back_state: ready` and notifies the parent. Under `auto`, clean completion automatically runs the conflict pre-check and merges when the parent is idle and clean (aborting cleanly with `conflict` or `blocked` and notifying the parent otherwise). Under `full`, clean completion waits if the parent is working, then automatically pre-checks and merges (aborting cleanly on conflict and notifying the parent to resolve).
- `agent credentials import KIND --from DIR` copies only the files the kind declares
  (`credentials.files`) into `<profile>/agents/homes/<KIND>/`; from then on every run of the
  kind in the profile gets the kind's home variable pointing there (decision 0056). Every
  declared file is required and must be a regular file of at most 1 MiB: a missing name, a
  link, a directory or a larger file fails the import with `agent.credentials_invalid`, lists
  each name with its reason (`--json`: `error.data.files`), and copies nothing. A relative
  `DIR` is taken from the current directory. An existing home is replaced only with
  `--replace` (`agent.credentials_exist` otherwise); a failed import leaves it as it was. A
  kind that declares no files is refused with `agent.credentials_unsupported`. The copy does
  not move the login: refresh tokens are single use, so stop using the source login after
  importing. File contents are never printed or logged.
- `agent credentials show KIND` and `remove KIND` never follow a link: a home that is a link
  is refused with `agent.credentials_invalid` and must be removed by hand.
- `agent credentials import KIND --replace` and `remove KIND` are refused with `agent.busy`
  while a run of the kind is live; stop it first. An old home left aside by a replace that
  could not finish (`homes/.KIND.old-...`) refuses the next import with
  `agent.credentials_invalid` naming it, so the only copy of a login is never deleted.

`service run` prints its readiness record once the service accepts connections, and only after its
network listeners have made their first bind attempt (bound, or waiting with the reason). It is never
printed earlier, and it is printed once per process. In text mode it is a few lines: `service ready for
profile <name> (pid <n>)`, `version <v>, protocol <p>`, `local endpoint: <path or pipe>`, the listener
table, `server pin`, `advertised endpoints`, `pending offers`, and `pairing: available` or
`pairing: unavailable: <reason>`, and `live terminals`. With no network listener it says so instead.

With `--json` it is one line on stdout, `{"ok":true,"result":{...}}`. `result` holds:

- `schema` (`orca_server_ready`) and `schema_version` (`1`);
- the start identity: `profile`, `pid`, `version`, `protocol`, `started_at_ms`, `capabilities`;
- `endpoint`, the local socket path or named pipe;
- `bound_endpoints` and `advertised_endpoints`, `host:port` lists: the bound listener addresses, and
  what a pairing offer lists when it names no address (the bound listeners and their MagicDNS names).
  Both are empty without a network listener;
- `pairing`: `available`, `reason` when not available, and `pending_offers`, each
  `{offer_id, expires_at_ms, scopes}`. Pending offers at readiness are normally none;
- `health`: `live_terminals`, the terminals alive in the service's in-process terminal host;
- `network`, with a network listener only: `listeners`, `server_pin` (a public key fingerprint) and
  `pending_offers` (a count).

A pairing secret is never printed. Three fields of the startup contract are not in the record, because
the service does not produce them: a runtime id, the managed-WSL reconciliation state, and terminal-daemon
health. A web client URL and a pairing QR or URL are not produced either: no offer exists at startup, and
an offer's secret is shown only when it is made. `server status` shows the same listeners and pin later.

The service log goes to the profile's log files only unless `--log-stderr` is given.

### Board task dispatch

`massorca task dispatch` dispatches a Board task to an existing live supervised agent terminal or spawns a new
supervised worker terminal (`task-dispatch/1`, decision 0252).

| Command | What it does |
|---|---|
| `task dispatch <TASK> [--terminal <TERMINAL> \| --session <SESSION>] [--agent <KIND>] [--model <MODEL>] [--effort <LEVEL>] [--mode <MODE>] [--preamble <TEXT>] [--force] [--dry-run] [--request-id <ID>]` | Dispatches Board task `TASK` to a supervised terminal. With `--terminal` (alias `--to`) or `--session`, delivers a single-line dispatch preamble (identifying the task, team, project, return path, and keep-open / redispatch guidance) to that live supervised agent session and links the task to it; busy or waiting sessions refuse with `agent.busy` unless `--force` is passed, and exited sessions or plain non-agent shells refuse with `agent.not_live`. Without `--terminal` or `--session`, spawns a new supervised worker terminal in the task's Board workspace (or git worktree) using the task's bot or `--agent` (`--model`, `--effort`, `--mode`, and `--preamble` apply to spawned workers). `--dry-run` (alias `--preview`) resolves the target and prints the rendered prompt without creating workspaces or sending input. `--request-id` makes retries idempotent (`replayed: true`). Shares the three-failure circuit breaker (`task.circuit_broken`) with `task start`; `task reopen` resets it. Inside an agent run, dispatches are scoped to the run's project/workspace and refused for owner shells or `holds_secrets` sessions. |

### Conference room mentions and routing

A team's Conference room reads typed mentions (AUTO-13): `@Name` names a bot of the team, `@team:Name` another
team, `@project:Name` a project of the team, and `@file:path` a file inside the folder of one of the team's projects
(the mentioned project's when the line names one). A posted line that names another team, and none of its own bots,
goes to that team's Todo; a project mention links the task to that project, and the project and file mentions are
added to the task's body or the reply's prompt. A typed mention that names nothing is refused with
`team.room_mention_unknown`; a file mention that leaves its project's folder (`..`, an absolute path or a link) with
`team.room_file_outside`. A plain `@word` that names no bot stays text. These need a host with `team-room/4`.

| Command | What it does |
|---|---|
| `team room mentions <TEAM> [<QUERY>] [--limit <N>]` | Lists what an `@` typed so far can name: the bots, the other teams, the projects and `@file:`. A query starting with `file:` lists the files and folders of one folder of the team's projects (`file:src/` lists `src`); folders end with `/`. 20 without `--limit`, 100 at most. |
| `team room resolve <TEAM> <TEXT>` | Shows what each mention of a line names, as a posted line reads it, and refuses an unknown one. |
| `team room post <TEAM> <TEXT> --route [--no-start]` | Lets one routing query place a person's line that names no bot or team. The query runs the agent `agents.default_kind` names (else `claude`), read-only and without vault variables, and answers `route=bot:<name>`, `route=team:<name>`, `route=conversation` or `route=unclear`. The line goes to that bot as a task (or a one-time routine), to that team's Todo, to a conversation answered by the lead (else the first bot), or gets a choice card. The line waits in the room until the query answers; `team room list` shows where it went. Refused with `--bot`, `--to`, `--ask` and `--reply-to`. |

### Automations

Scheduled automations (decision 0123) and their runs (decision 0125). The service runs each enabled automation's
agent in its project on its schedule, and keeps its run history.

| Command | What it does |
|---|---|
| `automations create <NAME> [--project <PROJECT>] --prompt <TEXT> [--agent <KIND>] [--cadence hourly\|daily\|weekdays\|weekly\|cron] [--time <HH:MM>] [--weekday <DAY>] [--cron <EXPRESSION>] [--zone <ZONE>] [--grace <MINUTES>] [--creation-key <KEY>] [--workspace <WORKSPACE> \| --new-worktree [--base-branch <BRANCH>]] [--extra-arg <ARG>]... [--reuse-session \| --fresh-session]` | Creates an automation in a project, enabled, with its next run from its schedule. `--project` takes an id, a name or a path. Its runs go to the destination: `--workspace` every run goes to that workspace (its id, name or path); `--new-worktree` each run gets a new worktree titled with the automation's name, from `--base-branch` when given. Without a destination flag the MassOrca workspace the current directory is in is used, and its project when `--project` is not given (decision 0127). A host without destinations refuses the flags. `--extra-arg` adds one argument to each fresh run's agent, repeated per argument; only `--model`, `--effort` and `--add-dir`, each with its value, are allowed, for the kinds claude, codex, codebuddy, cursor, grok and omp (decision 0127). `--effort` takes a level the kind declares for it (codex: `-c model_reasoning_effort=<level>`); a kind that declares none refuses it with `agent.option_unsupported`. `--add-dir` must name a folder inside the run's workspace or the project, once links are resolved; `..` and a folder outside are refused. `--reuse-session` submits later runs to the previous live session while it still runs the destination workspace and the agent kind; it needs `--workspace` and no `--extra-arg`. `--fresh-session` starts a new session for each run. Defaults: agent `claude`, daily at `09:00`. `--cadence hourly` runs every hour at the minute of `--time`; `weekly` needs `--weekday` (`mon` to `sun`); `cron` needs `--cron` with five fields, such as `0 9 * * 1-5`, and ignores `--time`. Without `--zone` the host's zone is used; the create is refused when the host's zone cannot be read. `--grace` is 0 to 10080 minutes, 720 when unset. A retry with the same `--creation-key` returns the automation the first create made. |
| `automations edit <AUTOMATION> [--name <NAME>] [--project <PROJECT>] [--prompt <TEXT>] [--agent <KIND>] [--cadence <CADENCE>] [--time <HH:MM>] [--weekday <DAY>] [--cron <EXPRESSION>] [--zone <ZONE>] [--grace <MINUTES>] [--workspace <WORKSPACE> \| --new-worktree [--base-branch <BRANCH>]] [--extra-arg <ARG>]... \| --no-extra-args] [--reuse-session \| --fresh-session] [--expect-owner <TOKEN>]` | Changes the options given and no others. `--expect-owner` takes the owner token `show` prints; the edit is refused with `automation.owner_changed` when the owner changed since. A schedule change recomputes the next run. `--zone ""` returns the automation to the host's zone. Changing `--project` needs the destination given again when the automation has one (decision 0127). `--extra-arg` replaces the arguments and `--no-extra-args` clears them; `--reuse-session` and `--fresh-session` switch reuse (decision 0127). |
| `automations show <AUTOMATION>` | Shows one automation, by id or by exact name, with its owner (this host or an SSH target, and its revision), its state when it is an orphan, and its owner token. |
| `automations list` | Lists the automations, in creation order. When some are orphans, it ends with their count and one line per orphan with its reason. |
| `automations remove <AUTOMATION> [--expect-owner <TOKEN>]` | Removes an automation. It cannot be restored. `--expect-owner` takes the owner token `show` prints; a changed owner is refused with `automation.owner_changed`. An orphan can be removed (AUTO-08). |
| `automations enable <AUTOMATION> [--expect-owner <TOKEN>]` | Enables an automation and schedules its next run from now. `--expect-owner` works as for `remove`. An orphan is never enabled: it is refused with the code `run` gives it, such as `automation.ssh_target_removed` (AUTO-08). |
| `automations disable <AUTOMATION> [--expect-owner <TOKEN>]` | Disables an automation; it has no next run until it is enabled. `--expect-owner` works as for `remove`. An orphan can be disabled (AUTO-08). |
| `automations run <AUTOMATION> --now [--expect-owner <TOKEN>]` | Runs the automation now and prints the run it recorded. The schedule does not move. `--now` is required. A run that cannot start, such as one whose automation has no project, is still recorded with the reason. `--expect-owner` takes the owner token `show` prints; a changed owner is refused with `automation.owner_changed`. An orphan is refused and nothing is recorded (AUTO-08). |
| `automations runs <AUTOMATION> [--limit <N>] [--before <NUMBER>]` | Lists the automation's runs, newest first by run number: 20 when `--limit` is unset, 100 at most. Each run shows its number, its state (starting, running, completed, missed, not started or failed), the time it stands for in UTC and why it did not run. `--before` lists the runs numbered below it; the last line names the next page's `--before`. |

An automation whose project was removed stays listed with no project and does not start. A name two automations
share is refused until the one meant is named by its id.

Each automation belongs to one host (AUTO-08): this host, or an SSH target with the generation it was registered at.
An orphan never runs: its SSH target is not registered (`automation.ssh_target_removed`), was registered again since
(`automation.fencing_required`), its owner is unclear (`automation.fencing_required`), or its owner is an SSH target,
where nothing runs yet (`automation.destination_invalid`). An orphan is never enabled, with the same codes; it can still
be edited, disabled and removed. `--expect-owner` needs a host that offers `automation-owners/1`, and on `enable`,
`disable` and `remove` one that offers `automation-owner-fence/1`.

A scheduled occurrence runs once when the service claims it within the automation's grace; a later one, and earlier
occurrences the service missed, are recorded as missed and never replayed. A run ends completed when its agent reports
done, with the agent's result, or failed when the agent exits without reporting done. The newest 100 finished runs of
each automation are kept. A host that does not offer `automation-runs/1` says it is too old.

### Calendar

The runs of routines and automations in a window of days, on the shared schedule (decision 0124). Read only.

| Command | What it does |
|---|---|
| `calendar [--from <DATE>] [--days <N>] [--kind routines\|automations] [--done]` | Lists the runs in a window that starts at `--from`, a UTC date (`YYYY-MM-DD`, today in UTC when unset), and lasts `--days` days (1 to 62, 7 when unset). `--kind routines` lists only Bot Teams routines and `automations` only Workspaces automations; both when unset. Each run shows its date and time on its routine's or automation's zone, or on the host's zone when it has none. Done routine runs and completed automation runs show only with `--done`. |

Upcoming runs start at the time of the call. A paused routine and a disabled automation have no upcoming runs.
A host that does not offer `calendar/1` says it is too
old for the calendar.

### Reviews

The pull or merge request of a workspace's branch, and creating one (decision 0186). The provider is the primary
remote's host: GitHub (`github.com`) through the host's `gh`, and every other host answers that it is unsupported yet.
The service runs on the host the workspace is on, so an SSH host uses its own `gh` and login.

| Command | What it does |
|---|---|
| `review show [-w <WORKSPACE>]` | Shows the review of the branch: number, title, state (`open`, `draft`, `merged`, `closed`), checks (`failing`, `pending`, `passing`, `none`) and link. Says when the branch has none. |
| `review can-create [-w <WORKSPACE>]` | Says whether a review can be created now, and what blocks it: detached HEAD, the base branch itself, local changes, no upstream, behind or ahead of the upstream, a base missing on the remote, an existing review, or the provider's tool missing or not logged in. |
| `review create [-w <WORKSPACE>] --base <BRANCH> --title <TITLE> [--body <TEXT> \| --body-file <FILE>] [--draft]` | Creates the review of the branch into `--base`. `--body-file -` reads the body from standard input. A refusal says why and shows the existing review when there is one. |
| `review providers [-w <WORKSPACE>]` | Shows, one line per provider, whether the host's `gh` and `glab` are installed (with their version) and signed in, the accounts and hosts they report, and what to do next, such as ``not signed in: run `gh auth login` on this host``. Read-only: it never signs in and never shows a token. With `-w`, that workspace's provider comes first. `--json` prints each provider's `program`, `version`, `signed_in`, `accounts` (with `scopes` when the tool prints them), `diagnostic` and `unparsed_lines`. Works with `--host`. A host too old for `hosted-review-status/1` is refused with `service.capability_missing`. |
| `review budget [--force]` | Shows the request budget of the host's `gh` identity, one line per bucket (`core 4999/5000  resets at unix time ...`, then `search` and `graphql`), whether branch lookups are paused after a rate-limit refusal and until when, and a diagnostic. The budget is kept for 30 seconds, a failed read too; `--force` reads it again. `--json` prints `state`, `buckets`, `read_at`, `paused_until` and `diagnostic`. Works with `--host`. A host too old for `hosted-review-pacing/1` is refused with `service.capability_missing`. |
| `review refresh [-w <WORKSPACE>] [--active]` | Queues a background refresh of the workspace's review. The host refreshes at most 20 in five minutes, at least 10 seconds apart, `--active` workspaces first, and keeps at most 64 waiting. Prints whether it was queued and how many wait; clients hear about a changed answer on the `hosted_review.changed` topic. Works with `--host`. |
| `review refresh-now [-w <WORKSPACE>]` | Asks the provider for the workspace's review now instead of the kept answer, at most three times in 30 seconds per host; past that it prints the kept answer. Prints like `review show`. Works with `--host`. A host too old for `hosted-review-refresh/1` is refused with `service.capability_missing`. |

The provider's tool is not given a token. `GH_TOKEN`, `GITHUB_TOKEN`, `GITLAB_TOKEN` and the other token variables are
removed from its environment, so a host that logs in with one of them must run `gh auth login` or `glab auth login`
on that host. `review providers` runs the tools in the temporary folder with only a short list of system, login-folder
and proxy variables, and at most once a minute per host (decision 0188); `MASSORCA_GLAB`
names the `glab` program when it is an absolute path, like `MASSORCA_GH`.

When GitHub refuses a lookup for its rate limit, the host pauses lookups until the core budget resets (or for a minute
when the budget does not say), and `review show` prints the last known review with a line saying why it was not asked
again (decision 0189).

### Orchestration

Runs and their tasks for coordinator agents (decision 0190). A Run is a lightweight container for coordinated work.
It is apart from the Bot Teams Board of `massorca task` (including `massorca task dispatch`, decision 0252). Inside a MassOrca terminal a command reads the terminal's id
from `MASSORCA_TERMINAL_ID`, which the service sets in every terminal it starts. The id goes only to that service: not
with `--host`, and not to another profile or home. Elsewhere, `--run` names the Run.

| Command | What it does |
|---|---|
| `orchestration run-create [--title <TEXT>] [--request-id <ID>]` | Creates a Run and binds the calling terminal to it. Outside a terminal the Run is created unbound. A terminal id the host does not know is refused with `orchestration.terminal_unknown`. |
| `orchestration run-use <RUN> [--request-id <ID>]` | Binds the calling terminal to an existing Run and replaces its earlier binding. Needs a terminal. |
| `orchestration run-current` | Shows the Run the calling terminal is bound to. Outside a terminal, or when the terminal is unbound, it is refused with `orchestration.not_bound`. |
| `orchestration run-list` | Lists the Runs, oldest first. |
| `orchestration run-show <RUN>` | Shows a Run, its tasks and the terminals bound to it. |
| `orchestration task-create <TITLE> [--body <TEXT>] [--run <RUN>] [--request-id <ID>]` | Creates a `pending` task in the bound Run, or in the Run `--run` names. |
| `orchestration task-list [--status <STATUS>] [--run <RUN>]` | Lists a Run's tasks, oldest first. |
| `orchestration task-update <TASK> --status <STATUS> [--request-id <ID>]` | Sets a task's status: `pending`, `ready`, `dispatched`, `completed`, `failed` or `blocked`. Any other word is a usage error (exit 2). |
| `orchestration request-show <ID>` | Shows whether the mutation with this request id took effect: `applied`, with its method, Run and record, or `unknown`. An unknown id never took effect, so a retry with the same id is safe. |
| `orchestration reset --scope all\|tasks\|messages [--request-id <ID>]` | Clears one scope. `all` clears every Run with its tasks and bindings. `tasks` clears every task and keeps the Runs. No reset forgets a request id. `messages` clears nothing until orchestration messages exist (CLI-13). |
| `orchestration coordinator-start`, `coordinator-stop` | Retired. Each prints that the orchestration skill is now the massorca skill's section "Starting a child session", names `run-create`, `task-create` and `task-update`, and does nothing. |

Every mutation carries a request id: `--request-id`, or one the CLI generates. A retry with the same id takes effect
once. It answers with the record as it is now and `repeated: true`, or with `record_gone: true` when a reset removed the
record since. When a mutation fails, the error names
`massorca orchestration request-show <ID>` in its message and in `data.recovery`, so a lost response can be resolved. An id
used by another mutation, or with other parameters, is refused with `orchestration.request_reused`. A request id is
at most 128 characters and a title 512. A host that does not offer `orchestration/1` is refused with
`orchestration.migration_required` before any request is sent.

### Marketplace

`massorca marketplace audit` lists every catalogue entry and every installed package on the host (`--host` picks it).
Each row names whether its item page opens and, when it does not, the code and why. It also says which of the nine page
parts apply and why the others are left out, whether the row is `native` or `external`, the agent CLIs and host programs
it needs that MassOrca did not install, and where its state is recorded. It reads only. `--strict` exits 1 after the
rows when any page does not open. The rows come from `marketplace.catalog.audit` (`marketplace-audit/1`).

### Hosts and pairing

A server is `massorca service run --listen <ADDR>` on another machine. `--listen` takes
`tailscale[:PORT]` (this node's Tailscale address, the default port 7347), `localhost:PORT` or
`IP:PORT`. An address on every interface (`0.0.0.0`, `::`) needs `--allow-all-interfaces`.

The server's owner makes an offer, and the other computer accepts it:

```sh
# on the server
massorca pair offer
# on the other computer, reading the offer from stdin
massorca pair accept - --name vps
```

The offer lists the addresses the service is bound to. When the other device reaches this computer at a
different address (a NAT, a container, or an Android emulator, which reaches its computer at `10.0.2.2`), give it
with `--address`: `massorca pair offer --address 10.0.2.2`. It takes a host name, `host:port`, an IPv4 or IPv6
literal (`[fd7a::1]:7347`) or a `wss://` or `https://` URL; a value without a port takes the listener's port.
Wildcard addresses (`0.0.0.0`, `::`), port 0, paths, queries and user names are refused.

An offer is a credential until it is used or expires. If one leaks, retire it with
`massorca pair cancel <OFFER-ID>`, or every pending one with `massorca pair cancel --all`.

The accepted host is stored in this profile. `--host vps` then addresses it, and `host list`,
`host status` and `host remove` manage it. A host that does not answer is reported as
`unreachable`; nothing is inferred about the work on it (decision 0044). `host self-test <NAME>` runs
each check of that host in turn and names the step that fails, with its fix.

A host that only a bastion or a ProxyCommand reaches is dialed through SSH once it has a route:

```sh
massorca host route vps --ssh deploy@vps.example.ts.net --ssh-arg -J --ssh-arg bastion
massorca --host vps workspace list     # runs through ssh -W, still checks the pinned key
massorca host route vps --direct       # back to the network listener
```

## Output

Text mode writes results to stdout. Errors go to stderr as one line:

```text
error: <message> (<code>)
```

With `--json`, stdout holds exactly one document.

A success:

```json
{"ok": true, "result": {"running": false, "info": null}}
```

A failure, also on stdout, with the same exit code as text mode:

```json
{"ok": false, "error": {"code": "config.invalid_value", "message": "...", "data": null}}
```

A command line mistake with `--json` prints `usage.invalid_arguments` in this envelope.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success. |
| 1 | The service answered with an error, or local data could not be used. The code is printed. `open` exits 1 with `desktop.not_found` when no desktop app is found. |
| 2 | The command line is invalid, including an invalid profile name or log filter, an invalid `--listen` (`usage.invalid_listen`), `--host` on a command that works on this computer only (`cli.host_not_supported`), or `terminal attach` without a terminal on stdin and stdout. |
| 3 | `service run`: another service already owns this profile. |
| 4 | The service is not running and could not be reached or started. For a host: `host.unreachable`, `host.identity_mismatch`, or a refusal such as `auth.device_revoked`. `host memory` reports a lost service (`service.unavailable`, `service.disconnected`, `host.unreachable`) as `memory.unverifiable` (`host ports`: `ports.unverifiable`), with the original code in `data.cause`; identity mismatches and refusals keep their code. |

## The command on PATH

`massorca cli install` puts `massorca` on your PATH for this user only (decision 0088). It needs no administrator
rights, edits no system setting and never edits a shell profile.

- Unix (macOS, Linux): a link at `~/.local/bin/massorca` to the binary that ran the install. If `~/.local/bin` is not
  on your `PATH`, `cli status` says so; add it to your shell profile yourself.
- Windows: a command file `massorca.cmd` in `%LOCALAPPDATA%\Programs\MassOrca\bin`, which runs the binary with every
  argument. That folder is appended to your user `Path` (`HKCU\Environment`), and running programs are told about the
  change. Open a new terminal to use it.

Install is idempotent and points an existing command at the running binary. It refuses to overwrite a file it did not
make (`cli.command_conflict`, exit 1). If Windows does not let massorca read the user PATH, install stops before it
changes anything (`cli.user_path_unreadable`). Uninstall removes only the link or command file that massorca made, and
removes the folder's PATH entry only when nothing else is in that folder.

`cli status` reports one `state`; its JSON result carries the same fields as the text:

| `state` | Meaning |
|---|---|
| `installed` | The command runs this binary and its folder is on PATH. |
| `not_on_path` | The command runs this binary, but its folder is not on PATH. |
| `different_binary` | The command runs another binary. `cli install` points it at this one. |
| `stale` | The command runs a binary that is no longer there, such as one an update moved. The desktop's service start points it at the binary that started (decision 0113); `cli install` does it at once. |
| `not_installed` | No command is installed. |
| `conflict` | A file massorca did not make is at the command path. |

The result also has `command`, `target`, `points_to`, `bin_dir`, `bin_dir_on_path` (`null` when the Windows user PATH
could not be read) and `changed`. The command runs the binary that ran `cli install`. When an update moves that binary,
the command is `stale` until the desktop starts its service: the desktop runs its bundled `massorca` with a hidden
`--repair-command` flag, which points a stale command at that binary and changes nothing else (decision 0113). A binary
that an update leaves at its old path still runs, so the command keeps it, and `different_binary` shows that until
`cli install` runs.

## Logs and files

Each profile lives in `<home>/profiles/<name>/`. The service writes daily log files to
`logs/` as `service.<date>.log`, keeping the last seven days.

## Desktop app

`massorca open` starts this app on the profile of the command, passing `--profile` and `--home`, and
returns at once. The app has no single-instance hand-off yet, so an `open` while it runs starts a second
window. Its stderr is not shown, so a start that fails after launch is silent.

`massorca-desktop` opens the MassOrca window on a profile's service, or on sample data with
`--sample`. It takes `--profile`, `--home` and `--no-autostart` as the CLI does, and two flags of its
own:

| Option | Meaning |
|---|---|
| `--sample` | Open on sample data and never touch a service. |
| `--page <NAME>` | Open one page or dialog once the data it shows has arrived. An unknown name exits with status 2 before the window opens, and the error lists the valid names. |

The page names are `workspace`, `settings-general`, `settings-hosts`, `settings-vault`, `pairing`,
`board`, `add-host`, `add-secret`, `replace-secret`, `remove-secret`, `new-team`, `add-bot`, `session`, `delegate` and `bring-back`.

A page waits while the service is still answering. When the service has answered without the data
a page or dialog needs, it opens its parent page instead, and stderr says why. `replace-secret` and
`remove-secret` need an owned secret (parent: Settings, Vault). `board` and `add-bot` need a team, and
`new-team` and `add-bot` need Bot Teams (parent: the Bot Teams home). `session` opens the newest agent
session, or the first workspace's start page when there is none. `delegate` opens the delegate form under
the newest agent session, and `bring-back` opens the confirm for the first child session not yet brought
back. Each falls back to its parent when the service has no such session; `delegate` also needs a service.

`MASSORCA_DESKTOP_BACKGROUND=1` opens the window hidden and unfocused, so a page can be checked
without showing it:

```sh
MASSORCA_DESKTOP_BACKGROUND=1 massorca-desktop --sample --page settings-vault
```

In PowerShell, set the variable first: `$env:MASSORCA_DESKTOP_BACKGROUND = "1"`, then run
`massorca-desktop --profile dev --page board`.

## Not yet available

Extension commands arrive in later milestones. Deferred from ADR 0008 (branch prefixes,
generated names, terminal and agent guards on removal, squash-merge detection) are
not available yet.
