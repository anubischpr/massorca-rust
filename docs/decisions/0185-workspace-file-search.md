# 0185: Workspace file search

Status: accepted, 2026-11-30.

## Context

The composer's mention menu (design A107, `docs/design/agreements.md` on branch
`docs/composer-mentions-a107`) shows a Files section: "At most 5 rows per
section with a query", each row a file-type icon and its folder path, and
"Files appears when the host gains a workspace file method, with no empty or
disabled section before that." `file.list` (decision 0136) lists one directory;
the menu needs the files of the whole workspace that match what the user types.

## Decision

- Capability `file-search/1` offers `file.search` in the files feature, beside
  `files/1`. A host without it is a host without the Files section: a client
  refuses with `service.capability_missing` before sending. `file.list` stays the
  only listing method and is unchanged. Like it, `file.search` needs the `read`
  permission and runs on the execution host of the workspace, git worktree or
  folder workspace, local or over `--host`.
- `file.search {workspace, query, limit?}` returns `matches`, each a workspace-
  relative `path` with `/` separators and a `kind` (the `file.list` kinds), and
  `truncated` when the limit or the walk's budget cut them. A name that is not
  valid UTF-8 is shown with replacement characters and flagged `path_lossy`.
- The query is matched without case, after trimming. A blank query is
  `request.invalid_params`. Files and folders both match. Ranking: a name equal
  to the query, then a name starting with it, then a name holding it, then a
  relative path holding it; ties by shorter path, then byte order.
- Bounds, in `file.list`'s style: the limit is 20 by default and at most 200; a
  larger one is clamped, as `file.list` clamps. The walk reads at most 20 000
  entries, folders 32 levels deep, and for 2 seconds; past any of these it stops
  and the answer is `truncated`. A folder is read only up to the entries left in
  the budget, so one huge folder costs no more than the cap. The time limit is
  checked between folders, so on a slow disk the same tree can answer with fewer
  matches; the entry and depth limits alone are deterministic.
- Skipped folders, neither searched nor returned: git directories (below), and
  `node_modules`, `target`, `dist`, `build`, `.venv`, `venv`, `__pycache__`,
  `.next` and `.cache` by name, without ASCII case. Other hidden entries are
  searched. No ignore file is read: no gitignore parser is a dependency, and a
  fixed list keeps the walk the same on every host.
- Errors are the typed `file.*` codes and messages of 0136, never a host path.
- CLI: `massorca file search QUERY -w WORKSPACE [--limit N]`, with `--json` and
  `--host`. Plain output is one path per line, a folder's with a trailing `/`,
  and a final note when the answer is truncated.

### Containment

The checks are 0136's, through `massorca-core-files` (0103 for the shared ones):

1. The root is opened as `file.list` opens a directory: `ContainedRoot` refusing
   git directories, `locate`, then `open_dir`, checked again on the opened
   handle. A failure there is the error of the request.
2. Each folder is listed from its own pinned handle. A subfolder is descended
   into only by spelling its workspace-relative path again and opening it with
   `ContainedRoot::open_dir_in_place`: `open_dir`'s checks before and after the
   open, and both the resolved location and the opened handle's must be the root
   joined with that path. A walk never joins names onto a host path it checked
   earlier. A folder that fails, such as one swapped for a link or junction out,
   or to another folder inside, or a git directory by git's own test (`.bare`),
   is skipped with its contents, and is not returned.
3. Entries are described through the pinned handle without following links. A
   link or junction is returned as `symlink` when its name matches and is never
   descended into, whether it points inside or out. On Windows any other reparse
   point listed as a folder, such as a cloud file placeholder, is matched as a
   folder and never descended into either.
4. An entry is kept only when its name spells back to itself under the portable
   spelling, so every returned path names that entry for `file.read`: a `.git`
   name in any case, a name with a backslash, or one Windows would trim or treat
   as a device is skipped. A folder whose name is not valid UTF-8 cannot be
   spelled back and is skipped.

## Consequences

The mention menu can offer a workspace's files on any host, including over SSH,
without reaching outside the workspace. A very large workspace answers
`truncated`, and the menu shows the best of what the walk saw. Ignore rules and
an index are not part of this decision.
