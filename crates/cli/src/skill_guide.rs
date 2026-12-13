//! The `massorca` skill (SKL-04): the guide an agent loads to run this build's command. Its checked-in part is hand-written
//! (`packages/skills/massorca/SKILL.md`); the command reference at its marker is rendered from the clap definitions the command
//! runs with, so every command and flag the reference names exists in this build.

use clap::{Arg, ArgAction, Command, CommandFactory};
use massorca_core_extensions::skills::{find_bundled, render_skill};

use crate::args::Cli;

/// The name the skill is placed under: its folder in each agent tool, and its `name` in the front matter.
pub const SKILL_NAME: &str = "massorca";

/// The skill text of this build: the checked-in part with this build's command reference at its marker. The host places the
/// same text, so `skills bundled show` prints what a placed copy holds.
pub fn massorca_skill_text() -> String {
    bundled_skill_text(SKILL_NAME).expect("MassOrca ships the massorca skill")
}

/// Renders any bundled skill `name` shipped by this build (`None` when not bundled).
pub fn bundled_skill_text(name: &str) -> Option<String> {
    let skill = find_bundled(name)?;
    Some(render_skill(skill.hand_written(), &skill_reference()))
}

/// The command reference of this build: its global options and every command, from the clap definitions it runs with.
pub fn skill_reference() -> String {
    let root = Cli::command();
    let mut lines = vec![
        format!(
            "Generated from the `massorca` command of MassOrca {}. Every command and flag below exists in that build.",
            env!("CARGO_PKG_VERSION")
        ),
        String::new(),
        "## Global options".to_owned(),
        String::new(),
    ];
    for arg in root.get_arguments().filter(|arg| arg.is_global_set()) {
        lines.push(format!("- `{}`: {}", argument_usage(arg), help_of(arg)));
    }
    lines.push(String::new());
    lines.push("## Commands".to_owned());
    lines.push(String::new());
    lines.push("Notation: `<NAME>` is required, `[NAME]` is optional, `[--flag]` is an optional switch, and `...` after an option means it repeats.".to_owned());
    for group in subcommands(&root) {
        lines.push(String::new());
        lines.push(format!("### {}", group.get_name()));
        lines.push(String::new());
        command_lines(group, "massorca", &mut lines);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The subcommands of a command, without clap's own `help`.
fn subcommands(command: &Command) -> impl Iterator<Item = &Command> {
    command
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
}

/// One bullet per leaf command, with the path of the groups above it.
fn command_lines(command: &Command, prefix: &str, lines: &mut Vec<String>) {
    let path = format!("{prefix} {}", command.get_name());
    if command.has_subcommands() {
        for sub in subcommands(command) {
            command_lines(sub, &path, lines);
        }
        return;
    }
    lines.push(command_line(command, &path));
}

/// A leaf command as one bullet: its usage, what it does, and the values its options take.
fn command_line(command: &Command, path: &str) -> String {
    let mut usage = path.to_owned();
    let mut takes = Vec::new();
    for arg in command
        .get_arguments()
        .filter(|arg| !arg.is_global_set() && !arg.is_hide_set())
    {
        usage.push(' ');
        usage.push_str(&argument_usage(arg));
        let values: Vec<String> = arg
            .get_possible_values()
            .iter()
            .filter(|value| !value.is_hide_set())
            .map(|value| value.get_name().to_owned())
            .collect();
        if arg.get_action().takes_values() && !values.is_empty() {
            takes.push(format!(
                "`--{}` takes {}.",
                arg.get_long().unwrap_or_default(),
                values.join(", ")
            ));
        }
    }
    let mut line = format!("- `{usage}`");
    let about = sentence(
        &command
            .get_about()
            .map(|about| about.to_string())
            .unwrap_or_default(),
    );
    if !about.is_empty() {
        line.push_str(&format!(": {about}"));
    }
    for note in takes {
        line.push(' ');
        line.push_str(&note);
    }
    line
}

/// How an argument appears in a usage line: `<NAME>`, `[NAME]`, `--flag <NAME>` or `[--flag]`, with `...` when it repeats.
fn argument_usage(arg: &Arg) -> String {
    if arg.is_positional() {
        let name = value_name(arg);
        return if arg.is_required_set() {
            format!("<{name}>")
        } else {
            format!("[{name}]")
        };
    }
    let takes_value = arg.get_action().takes_values();
    let flag = match arg.get_long() {
        Some(long) if takes_value => format!("--{long} <{}>", value_name(arg)),
        Some(long) => format!("--{long}"),
        None => format!("<{}>", value_name(arg)),
    };
    let optional = if arg.is_required_set() {
        flag
    } else {
        format!("[{flag}]")
    };
    if matches!(arg.get_action(), ArgAction::Append) {
        format!("{optional}...")
    } else {
        optional
    }
}

/// The help of an argument as one sentence.
fn help_of(arg: &Arg) -> String {
    sentence(
        &arg.get_help()
            .map(|help| help.to_string())
            .unwrap_or_default(),
    )
}

/// One line of help text, with its spaces collapsed and a full stop at its end.
fn sentence(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed.ends_with(['.', '?', '!']) {
        collapsed
    } else {
        format!("{collapsed}.")
    }
}

fn value_name(arg: &Arg) -> String {
    arg.get_value_names()
        .and_then(|names| names.first().map(|name| name.to_string()))
        .unwrap_or_else(|| arg.get_id().as_str().to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line of the checked-in skill where the command reference goes.
    const MARKER: &str = "<!-- massorca:commands -->";

    /// The checked-in skill is the hand-written part only: it marks where the command reference goes, once, and holds no
    /// command list, so a PR that adds a command leaves this file alone.
    #[test]
    fn the_checked_in_skill_marks_one_place_for_the_command_reference() {
        let checked_in = include_str!("../../../packages/skills/massorca/SKILL.md");
        let markers = checked_in.lines().filter(|line| *line == MARKER).count();
        assert_eq!(
            markers, 1,
            "the checked-in skill must mark the command reference exactly once"
        );
    }

    #[test]
    fn the_checked_in_skill_has_no_generated_command_list() {
        let checked_in = include_str!("../../../packages/skills/massorca/SKILL.md");
        assert!(
            !checked_in
                .lines()
                .any(|line| line.starts_with("- `massorca ")),
            "the checked-in skill holds a command list; the renderer adds it from the clap definitions"
        );
    }

    /// The rendered skill is the checked-in part with the command reference in place of its marker.
    #[test]
    fn the_rendered_skill_puts_the_command_reference_where_the_marker_is() {
        let checked_in = include_str!("../../../packages/skills/massorca/SKILL.md");
        let (before, after) = checked_in
            .split_once(MARKER)
            .expect("the checked-in skill marks where the command reference goes");
        let text = massorca_skill_text();
        assert!(
            text.starts_with(before),
            "the hand-written part before the marker comes first"
        );
        assert!(
            text.ends_with(after.strip_prefix('\n').unwrap_or(after)),
            "the hand-written part after the marker comes last"
        );
        assert!(
            text.contains("## Commands"),
            "the command reference is in the middle"
        );
        assert!(!text.contains(MARKER), "the rendered skill keeps no marker");
    }

    /// Every command this build defines has its full path in the rendered skill.
    #[test]
    fn the_rendered_skill_names_every_command_of_this_build() {
        let text = massorca_skill_text();
        let mut paths = Vec::new();
        leaf_paths(&Cli::command(), "massorca", &mut paths);
        assert!(paths.iter().any(|path| path == "massorca service run"));
        for path in paths {
            assert!(
                text.contains(&format!("`{path}")),
                "the rendered skill does not name {path}"
            );
        }
    }

    fn leaf_paths(command: &Command, prefix: &str, out: &mut Vec<String>) {
        for sub in subcommands(command) {
            let path = format!("{prefix} {}", sub.get_name());
            if sub.has_subcommands() {
                leaf_paths(sub, &path, out);
            } else {
                out.push(path);
            }
        }
    }

    #[test]
    fn bundled_skill_lookup_covers_massorca_and_teamwork() {
        assert!(bundled_skill_text("massorca").is_some());
        let teamwork = bundled_skill_text("teamwork").expect("teamwork bundled skill");
        assert!(teamwork.contains("name: teamwork"));
        assert!(teamwork.contains("Phase 1"));
        assert!(teamwork.contains("Phase 2"));
        assert!(bundled_skill_text("nonexistent").is_none());

        let teamwork_meta = find_bundled("teamwork").expect("teamwork metadata");
        assert!(!teamwork_meta.description().is_empty());
    }
}
