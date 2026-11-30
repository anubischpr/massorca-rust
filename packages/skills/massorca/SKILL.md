---
name: massorca
description: Runs and controls MassOrca from its massorca command line: services, workspaces, projects, agents, skills, extensions and settings. Use it when a task needs one of those commands.
---

# massorca

Use this guide to run MassOrca from its `massorca` command line. The command reference at the end is rendered from the build that is installed, so every command and flag in it exists in that build. If a command or flag is refused, run `massorca --version` and tell the person that the installed build differs from this guide.

Run `massorca <command> --help` for the full help of one command. Commands that change data, such as removing a workspace or a skill, run only when the person asked for that change.

## Starting and delegating sessions

- Use `delegate` for a child linked to a session you run, and `start` for a top-level session. Kind ids come from `massorca agent kinds`, models from `massorca agent models <kind>`; choose effort by task.
- Models: `massorca agent models <kind> --json` lists a kind's models, including the ones its vendor CLI lists, with the efforts each takes. A model with no efforts of its own takes the kind's levels, which `massorca agent kinds` shows.
- Start a child for a task with `massorca agent delegate --from <session> --kind <id> --model <id> --effort <id> --prompt "<task>"`, adding `--fast` only for a model that offers fast mode.
- Antigravity never reports done, so its children are awaited with `massorca agent status <session> --until exited`.

<!-- massorca:commands -->
