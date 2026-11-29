# 0156: Importing the Electron app's agent accounts

Status: accepted, 2026-11-28.

## Context

The owner's agent accounts and subscriptions live in the older Electron
app (Orca). Row SET-08 asks that they carry over and that the old file
stays untouched. Decision 0056 imports credential files from a folder,
and 0059 keeps several accounts per kind in the account store. Neither
reads the Electron app's state.

The Electron app keeps its state in its user-data folder (for example
`C:/Users/me/AppData/Roaming/orca`):

- `orca-profile-index.json` names the active profile (`activeProfileId`)
  and lists the profiles;
- `profiles/<id>/profile-state.db` is the SQLite authority: table
  `profile_state_documents`, row `domain = 'settings'`, a JSON payload;
- `profiles/<id>/orca-data.json`, or `orca-data.json` in the folder itself
  for a build from before profiles, is the older JSON form, with the
  settings under `settings`;
- the settings hold `claudeManagedAccounts` (id, email, `authMethod`,
  organization, `managedAuthPath`, `managedAuthRuntime`) and
  `codexManagedAccounts` (id, email, workspace, `managedHomePath`,
  `managedHomeRuntime`), and the active account of each, per runtime;
- each Claude account's login is a `CLAUDE_CONFIG_DIR` at
  `claude-profiles/<id>/home` (`.credentials.json`, `.claude.json`); each
  Codex account's is a `CODEX_HOME` at `codex-accounts/<id>/home`
  (`auth.json`, `config.toml`). These are the files the claude and codex
  kinds already declare.

## Decision

- **Two methods and one command.** `agent.accounts.electron_preview`
  reads the profile and says, per account, its kind, label (the email),
  subscription (the Claude plan and organization, or the Codex
  workspace), whether it was the Electron app's active one, the files an
  import would copy, or why it cannot be imported. It writes nothing.
  `agent.accounts.electron_import` imports what the preview lists as
  importable. Both take `from` (the user-data folder, absolute) and an
  optional `profile`, and need the `workspace` permission, as
  `agent.accounts.import` does. The CLI is
  `massorca agent accounts import-electron --from <dir> [--profile <id>] [--apply]`;
  without `--apply` it only previews. The import is always an explicit
  action of the person.
- **The account store does the import.** Each importable account goes
  through `agent.accounts.import`'s own path (0059) with the account's
  login folder as its source and its email as its label. File rules,
  checks, refusals and the new account's state are that path's; this
  decision adds no other place that reads or writes credentials.
- **Active choice.** The Electron app's active account of a kind is
  imported first, and is made MassOrca's active account of that kind when
  the kind had none before the run. An existing active choice is never
  changed.
- **Read only, no locks.** Every file of the Electron folder is opened for
  reading only, without following a link, size-capped. The database is
  never opened in place: it and its `-wal` file are copied into an
  owner-only folder `<profile>/agents/electron-copies/<id>` (a protected
  owner-only DACL on Windows, checked before anything is written; `0700`
  elsewhere), never the shared temporary folder, and opened there. SQLite
  then never creates a lock, `-shm` or journal file next to the source,
  and settings still in the write-ahead log of a running app are seen.
  The copy is deleted when the read ends, one copy runs at a time, and
  each import first sweeps the copies an interrupted one left. Login files are judged from metadata in the preview; their
  only read is the account store's copy.
- **Paths stay inside the folder.** An account's login folder is the one
  its id names under the user-data folder, or the one its settings name
  when that resolves (links followed) inside the user-data folder and is
  not the folder itself. A folder outside it is refused, so a crafted
  profile cannot point the import at another login. The profile folder
  `profiles/<id>` must resolve inside the user-data folder too.
- **Local folders only.** On Windows a UNC path (`\\server\share`,
  `\\?\UNC\...`) or a device path (`\\.\...`) is refused from its text,
  before anything touches it, by the Electron import and by
  `agent.accounts.import` alike; among paths starting with `\\`, only a
  local verbatim path (`\\?\C:\...`) passes.
- **What is importable.** Accounts of a host runtime whose folder holds
  the kind's required file. An account kept in WSL, one whose required
  file is missing (on macOS Claude keeps its login in the Keychain), one
  whose kind is not installed, and one already imported are listed with
  the reason and skipped. An account counts as imported already only when
  an account of its kind has a recorded identity equal to its email,
  compared trimmed and case-insensitively; labels prove nothing, and an
  account without an email never counts as imported. An import whose
  login was already an account updates that account (0098), and the
  result names it (`updated`).
- **Encrypted secrets are not importable.** The Electron app encrypts
  other saved secrets (integration tokens and similar) with the operating
  system's key through Electron's safeStorage. They are not agent
  accounts and only the Electron app can decrypt them; MassOrca never
  tries. Agent logins are not among them: the vendor CLIs keep them as
  plain files. The preview lists this and the other state that is never
  imported (the system default logins, OpenCode and Devin data accounts,
  and every other setting).
- **Copies, not moves.** The text output says the person should stop
  using the old logins, since a refresh token works in one place only
  (0056).

## Alternatives

- **Open the database read-only in place.** SQLite still creates `-shm`
  and takes locks; `immutable=1` avoids both but misses what is still in
  the write-ahead log of a running app.
- **Decrypt safeStorage values.** It needs the Electron app's key from the
  operating system's store, which would make MassOrca a second reader of
  that key for values it has no use for.
- **Trust the paths in the settings.** A profile could name any folder on
  the host; deriving the folder from the account id and containing it in
  the user-data folder keeps the import to the owner's own profile.

## Consequences

- An independent security review should look at the containment check,
  the temporary copy and its deletion, and that no credential reaches a
  result, a log or argv.
- Remaining work: the login folder is resolved in the preview and read by
  the account store's import a moment later, so a link swapped into the
  Electron folder in between is not re-resolved. The account store's copy
  still refuses a final link and anything but a regular file.
- Tests build fixture Electron folders in throwaway directories and use
  the built-in kinds with an empty program search, so no vendor program
  runs. The service test runs in-process on a throwaway profile.
