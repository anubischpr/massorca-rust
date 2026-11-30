# 0136: Workspace file read

Status: accepted, 2026-11-29.

## Context

REM-13 asks for remote file access: a file explorer and agents on a paired device
list and read the files of a workspace on the host. pv96 serves file operations
from its relay with any path the SSH user can reach: a whole read up to 10 MB of
text or 50 MB of binary, and range reads in 256 KiB windows. A paired device here
has full access (decision 0041), so a path rule is the only thing that keeps a
file method to the workspace. `git.file_content` (decision 0103) already reads a
working-tree file inside the work tree, with checks on the resolved path and on
the opened handle.

## Decision

Workspace files are read-only first, and every file method is held inside the
workspace root. This departs from pv96, which accepts any path the SSH user can
reach; the owner can reverse it (pending-owner-review item 14).

- Capability `files/1` offers `file.list` and `file.read`. Both work on git
  worktrees and folder workspaces, and both need the `read` permission, like
  `git.file_content`. A workspace being removed or whose folder is missing is
  refused as git refuses it.
- `file.list {workspace, path?, limit?}` returns the directory's `path` as the
  service spelled it (`""` for the root), its `entries` sorted by name, and
  `truncated` when more are past the limit. The limit is 1000 by default and at
  most 10000. Each entry has a `name`, `kind` (`file`, `dir`, `symlink` or
  `other`; a junction is a `symlink`), a file's `size`, and `modified_ms`. Links
  are described, not followed. Entries named `.git` are left out.
- `file.read {workspace, path, offset?, length?}` returns `path`, `size`,
  `offset`, `content_base64` (base64, as `git.file_content`), and `binary` when
  the returned bytes hold a NUL. A whole read is capped at 4 MiB, as in 0103: a
  larger file answers `too_large` with its size and no bytes. With `offset` or
  `length` it is a range read of at most 256 KiB, as pv96's window; a longer
  `length` is cut to it, and past the end there are no bytes.
- CLI: `massorca file ls [PATH] -w WORKSPACE` and `massorca file cat PATH -w
  WORKSPACE [--offset N --length N]`, with `--json` and `--host`. A client refuses
  with `service.capability_missing` before sending when the host does not offer
  `files/1`.

### Containment

The checks live in `massorca-core-files`, which `git.file_content` now uses too;
its codes and messages are unchanged.

1. The path is spelled the same way on every host. A backslash separates parts.
   Refused as `file.outside_workspace`: a rooted or absolute path, a drive
   (`C:x`, `C:\x`), UNC (`\\server\share`), verbatim (`\\?\`) or device (`\\.\`)
   spelling, a leading `~`, and a `..` part. On Windows also a part that Windows
   would trim to `..` or to nothing (trailing dots and spaces), a colon (a drive
   or an alternate data stream), and a reserved device name (`NUL`, `COM1.txt`).
   A NUL byte is `request.invalid_params`.
2. A part named `.git` in any case is `file.git_folder`, and so is `.git.` on
   Windows.
3. The path is resolved, links and junctions followed. The resolved location must
   be the root or below it, both canonical as the operating system spells them,
   compared part by part without case folding: a case mismatch can only refuse.
   A location below the root with a `.git` part, or inside a folder that is a git
   directory by git's own test (a `HEAD` file beside `objects` and `refs`, such
   as a `.bare` folder or a bare repository as the workspace), is
   `file.git_folder`.
4. The check runs again on what was opened. On Windows the handle's final path
   must pass it; on Unix the path is resolved again and must name the same
   device and inode. A directory is listed from the handle that passed, so a
   folder swapped for a link after the check cannot change what is read or
   listed. Directories and special files open as what they are: `file.not_a_file`
   for a read, `file.not_a_directory` for a listing. FIFOs open without waiting.
5. Nothing at the path is `file.not_found`; a read failure is `file.unreadable`.
   Messages name the requested path, never a host path.

Accepted limits: a hard link inside the root to an outside file reads that file,
since it is a name inside the root; making one needs rights on the target. The
git-directory test runs on the path before the open, so a swap there is caught
only by the location checks. On macOS HFS+, names that git treats as `.git`
through ignored characters are not matched by name.

### Not built

Writes, create, copy, rename, delete, search, watch and upload are not part of
this decision. They come in a later PR with their own decision.

## Consequences

A client can browse and read a workspace on any host, including over SSH,
without reaching the rest of the host's file system. Reading a file outside a
workspace, such as a log in the user's home, needs a workspace for its folder.
