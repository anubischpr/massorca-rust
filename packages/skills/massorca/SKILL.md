---
name: massorca
description: Runs and controls MassOrca from its massorca command line: services, workspaces, projects, agents, skills, extensions and settings. Use it when a task needs one of those commands.
---

# massorca

Use this guide to run MassOrca from its `massorca` command line. The command reference at the end is rendered from the build that is installed, so every command and flag in it exists in that build. If a command or flag is refused, run `massorca --version` and tell the person that the installed build differs from this guide.

Run `massorca <command> --help` for the full help of one command. Commands that change data, such as removing a workspace or a skill, run only when the person asked for that change.

## Starting and delegating sessions

- Use `delegate` for a child linked to a session you run, and `start` for a top-level session. Kind ids come from `massorca agent kinds`, models from `massorca agent models <kind>`; choose effort by task.
- Models: `massorca agent models <kind> --json` lists a kind's models, including the ones its vendor CLI lists, with the efforts each takes. A model whose entry has no `efforts` field takes every level that `massorca agent kinds` shows. A model shown as `efforts: none` (`"efforts": []` in JSON) takes no effort, so do not pass `--effort` for it.
- Start a child for a task with `massorca agent delegate --from <session> --kind <id> --model <id> --effort <id> --prompt "<task>"`. Add `--fast` only when `massorca agent kinds --json` shows `fast.supported: true` and, for a model under `model.choices`, `fast: true`. `massorca agent models --json` does not show fast mode. The service refuses `--fast` otherwise. Set the child's mode with `--permission-mode <id>`, one the kind lists in `massorca agent kinds`. Pick model, effort and mode only through these options; never pass vendor arguments after `--`.
- Wait for chat child sessions (including Antigravity, Claude, Codex, and Gentle Shell) with `massorca agent status <session> --until done --timeout <secs>` or rely on MassOrca's automatic completion notice; never wait on a chat child with `--until exited`, because chat runs stay alive after their turn finishes. Without `--timeout` the wait has no time limit.

<!-- massorca:commands -->
