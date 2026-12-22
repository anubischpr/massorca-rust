//! Every CLI command except `service run` has a command descriptor in the server's core table,
//! except the commands that run on this computer alone.

use std::collections::BTreeSet;

use clap::CommandFactory;
use massorca_cli::agent_context::LOCAL_COMMANDS;
use massorca_cli::args::Cli;
use massorca_server::core_commands;

/// The dotted path of every leaf command (`service.info`); clap's generated `help` and hidden internal subcommands
/// are skipped.
fn command_paths(command: &clap::Command, prefix: &str, out: &mut Vec<String>) {
    for sub in command
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help" && !sub.is_hide_set())
    {
        let path = if prefix.is_empty() {
            sub.get_name().to_owned()
        } else {
            format!("{prefix}.{}", sub.get_name())
        };
        if sub.has_subcommands() {
            command_paths(sub, &path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn clap_definition_is_valid() {
    let command = Cli::command();
    command.clone().debug_assert();
    let hidden = command
        .find_subcommand("terminal-host")
        .expect("terminal-host subcommand");
    assert!(hidden.is_hide_set(), "terminal-host must stay hidden");
}

#[test]
fn every_cli_command_with_a_service_request_has_a_core_descriptor() {
    let mut paths = Vec::new();
    command_paths(&Cli::command(), "", &mut paths);
    assert!(
        paths.iter().any(|path| path == "service.run"),
        "the walk must see `service run`: {paths:?}"
    );
    for &client_only in LOCAL_COMMANDS {
        assert!(
            paths.iter().any(|path| path == client_only),
            "`{client_only}` is not a CLI command"
        );
    }

    let ids: BTreeSet<String> = core_commands()
        .into_iter()
        .map(|descriptor| descriptor.id)
        .collect();
    for &client_only in LOCAL_COMMANDS {
        assert!(
            !ids.contains(client_only),
            "`{client_only}` makes no service request and must not have a descriptor"
        );
    }
    let checked: BTreeSet<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|path| !LOCAL_COMMANDS.contains(path))
        .collect();

    assert_eq!(
        checked,
        BTreeSet::from([
            "agent-context",
            "agent.accounts.activate",
            "agent.accounts.add",
            "agent.accounts.candidates",
            "agent.accounts.check",
            "agent.accounts.import",
            "agent.accounts.import-electron",
            "agent.accounts.list",
            "agent.accounts.remove",
            "agent.accounts.sign-in",
            "agent.archive",
            "agent.attach",
            "agent.bring-back",
            "agent.delegate",
            "agent.credentials.import",
            "agent.credentials.remove",
            "agent.credentials.show",
            "agent.forget",
            "agent.fork",
            "agent.hide",
            "agent.hook",
            "agent.kinds",
            "agent.list",
            "agent.mode",
            "agent.models",
            "agent.prompt",
            "agent.rename",
            "agent.queue.add",
            "agent.queue.edit",
            "agent.queue.list",
            "agent.queue.remove",
            "agent.queue.resume",
            "agent.queue.send-now",
            "agent.release",
            "agent.resume",
            "agent.retain",
            "agent.seen",
            "agent.set-options",
            "agent.settings.clear",
            "agent.settings.set",
            "agent.settings.show",
            "agent.start",
            "agent.status",
            "agent.stop",
            "agent.title",
            "agent.tree",
            "automations.create",
            "automations.disable",
            "automations.edit",
            "automations.enable",
            "automations.list",
            "automations.remove",
            "automations.run",
            "automations.runs",
            "automations.show",
            "browser.eval",
            "browser.inspect",
            "browser.navigate",
            "browser.tabs",
            "calendar",
            "history.import",
            "history.list",
            "history.show",
            "settings.get",
            "settings.list",
            "settings.reset",
            "settings.set",
            "skills.agents",
            "skills.installed",
            "skills.roots",
            "skills.preview",
            "skills.place",
            "skills.unplace",
            "skills.managed",
            "skills.bundled.list",
            "skills.bundled.install",
            "skills.bundled.refresh",
            "skills.bundled.remove",
            "skills.delete",
            "skills.delete-preview",
            "skills.trash.list",
            "skills.trash.purge",
            "skills.trash.restore",
            "device.forget",
            "device.grant",
            "device.list",
            "device.revoke",
            "device.whoami",
            "extension.catalogue",
            "extension.check-updates",
            "extension.disable",
            "extension.doctor",
            "extension.enable",
            "extension.inspect",
            "extension.log",
            "extension.points",
            "extension.program-update",
            "extension.reinstall",
            "extension.install",
            "extension.list",
            "extension.remove",
            "extension.rollback",
            "extension.settings.get",
            "extension.settings.set",
            "extension.show",
            "extension.update",
            "file.cat",
            "file.ls",
            "file.recorded",
            "file.search",
            "git.abort",
            "git.commit",
            "git.commit-message",
            "git.branch-create",
            "git.branch-delete",
            "git.branch-rename",
            "git.branches",
            "git.diff",
            "git.fetch",
            "git.discard",
            "git.log",
            "git.patch",
            "git.pull",
            "git.rebase-base",
            "git.push",
            "git.remotes",
            "git.show-file",
            "git.stage",
            "git.status",
            "git.switch",
            "git.unstage",
            "git.watch",
            "host.forward",
            "host.memory",
            "host.ports",
            "host.self-test",
            "host.update",
            "marketplace.audit",
            "marketplace.services.connect",
            "marketplace.services.disconnect",
            "marketplace.services.list",
            "orchestration.artifact-list",
            "orchestration.artifact-read",
            "orchestration.artifact-write",
            "orchestration.ask",
            "orchestration.dispatch",
            "orchestration.dispatch-list",
            "orchestration.gate-create",
            "orchestration.gate-list",
            "orchestration.gate-resolve",
            "orchestration.message-ack",
            "orchestration.message-list",
            "orchestration.message-send",
            "orchestration.milestone-create",
            "orchestration.milestone-list",
            "orchestration.milestone-update",
            "orchestration.request-show",
            "orchestration.reset",
            "orchestration.rotate",
            "orchestration.run-create",
            "orchestration.run-current",
            "orchestration.run-list",
            "orchestration.run-phase",
            "orchestration.run-show",
            "orchestration.run-use",
            "orchestration.task-create",
            "orchestration.task-list",
            "orchestration.task-update",
            "orchestration.worker-done",
            "pair.cancel",
            "pair.offer",
            "project.add",
            "project.clone",
            "project.github-account.clear",
            "project.github-account.set",
            "project.github-account.show",
            "project.github-repos",
            "project.init-git",
            "project.inspect",
            "project.list",
            "project.rm",
            "project.set-base",
            "project.scripts",
            "project.show",
            "project.trust-scripts",
            "project.update",
            "review.budget",
            "review.can-create",
            "review.create",
            "review.providers",
            "review.refresh",
            "review.refresh-now",
            "review.show",
            "secret.decline",
            "secret.link",
            "secret.list",
            "secret.remove",
            "secret.request",
            "secret.requests",
            "secret.reset-key",
            "secret.set",
            "secret.status",
            "secret.unlink",
            "server.status",
            "service.info",
            "service.restart",
            "service.status",
            "service.stop",
            "service.tools",
            "swarm.add",
            "swarm.close",
            "swarm.init",
            "swarm.kill",
            "swarm.model",
            "swarm.post",
            "swarm.read",
            "swarm.status",
            "swarm.task.create",
            "swarm.task.list",
            "swarm.task.update",
            "swarm.thread.create",
            "swarm.thread.list",
            "swarm.thread.update",
            "swarm.wait",
            "usage",
            "workspace.archive",
            "workspace.check",
            "workspace.create",
            "workspace.current",
            "workspace.list",
            "workspace.parent.clear",
            "workspace.parent.set",
            "workspace.pin",
            "workspace.rename",
            "workspace.rm",
            "workspace.sessions",
            "workspace.show",
            "workspace.unarchive",
            "workspace.unpin",
            "workspace.update",
            "terminal.attach",
            "terminal.close",
            "terminal.create",
            "terminal.kill",
            "terminal.list",
            "terminal.ref.add",
            "terminal.ref.rm",
            "terminal.resize",
            "terminal.screen",
            "terminal.send",
            "terminal.show",
            "terminal.wait",
            "team.board",
            "team.bot.add",
            "team.bot.list",
            "team.bot.update",
            "team.bot.rm",
            "team.create",
            "team.delegate",
            "team.inbox",
            "team.list",
            "team.memory.add",
            "team.memory.list",
            "team.memory.rm",
            "team.message.reply",
            "team.message.send",
            "team.project.add",
            "team.project.archive",
            "team.project.link-team",
            "team.project.list",
            "team.project.rm",
            "team.project.show",
            "team.project.unlink-team",
            "team.project.update",
            "team.rm",
            "team.room.answer",
            "team.room.list",
            "team.room.mentions",
            "team.room.post",
            "team.room.resolve",
            "team.routine.add",
            "team.routine.list",
            "team.routine.pause",
            "team.routine.resume",
            "team.routine.rm",
            "team.routine.run",
            "team.routine.runs",
            "team.routine.update",
            "team.swarm.bring-back",
            "team.swarm.cancel",
            "team.swarm.config",
            "team.swarm.escalate",
            "team.swarm.mission",
            "team.swarm.missions",
            "team.swarm.role-update",
            "team.swarm.roles",
            "team.swarm.show",
            "team.swarm.workers",
            "team.update",
            "team.show",
            "teamwork.approve",
            "teamwork.board",
            "teamwork.cancel",
            "teamwork.config",
            "teamwork.gates",
            "teamwork.pause",
            "teamwork.resume",
            "teamwork.rotate",
            "teamwork.start",
            "teamwork.status",
            "task.create",
            "task.done",
            "task.start",
            "task.list",
            "task.reopen",
            "task.rm",
            "task.stop",
            "task.show",
            "task.update",
        ])
    );
    for path in &checked {
        assert!(
            ids.contains(*path),
            "`massorca {}` has no command descriptor id; core ids: {ids:?}",
            path.replace('.', " ")
        );
    }
}

#[test]
fn every_command_advertised_by_agent_context_parses_cleanly_against_clap() {
    use massorca_cli::agent_context::build;
    use massorca_protocol::methods::commands::{CommandEntry, CommandTable};

    let entries = core_commands()
        .into_iter()
        .map(|descriptor| CommandEntry {
            id: descriptor.id,
            title: descriptor.title,
            method: descriptor.method,
            capability: Some("test/1".to_owned()),
            permission: Some("read".to_owned()),
            args_schema: descriptor.args_schema,
        })
        .collect();
    let table = CommandTable { commands: entries };
    let root = Cli::command();
    let context = build(&table, &root);

    assert!(
        !context.commands.is_empty(),
        "agent_context must advertise CLI commands"
    );
    for advertised in &context.commands {
        assert!(
            !advertised.command.starts_with("agent chat"),
            "agent_context must never advertise nonexistent `massorca agent chat ...`: {}",
            advertised.command
        );
        let argv: Vec<&str> = std::iter::once("massorca")
            .chain(advertised.command.split_whitespace())
            .chain(std::iter::once("--help"))
            .collect();
        let err = root
            .clone()
            .try_get_matches_from(argv.clone())
            .expect_err("`--help` terminates clap parsing cleanly");
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::DisplayHelp,
            "advertised command `{}` ({argv:?}) failed to parse against Cli::command(): {err}",
            advertised.command
        );
    }
}
