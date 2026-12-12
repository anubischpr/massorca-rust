//! The per-launch instructions MassOrca gives an agent run (decisions 0161, 0192): `massorca` on the run's `PATH`, its
//! command list and skill, and the skill's section for a child session. The text reaches a run only through its kind's declared `instructions`
//! channel, on the run's own command line; nothing is written into the vendor's configuration. A channel that declares a
//! support probe is used only when the installed CLI passes it; otherwise the run starts without the text, and the
//! session records why.

use std::fs;
use std::path::Path;

use crate::extensions::{
    ExtensionInstruction, ExtensionOutputStyle, ExtensionSubagent, bound_text,
};
use crate::kind::KindDecl;
pub use crate::probe::PROBE_TIMEOUT;

/// Maximum bytes of extension instructions/output-style/subagent summary appended to launch instructions,
/// keeping the combined command line well under Windows `.cmd` shim limits.
pub const MAX_EXTENSION_INSTRUCTIONS_BYTES: usize = 2048;

/// The file in a session's run directory that holds why its current run got no instructions.
const WITHHELD_FILE: &str = "instructions-withheld";
/// The arguments of the help probe that a permission mode's launch value is chosen from (decision 0164).
const HELP_ARGS: [&str; 1] = ["--help"];

/// Whether `program`, the kind's resolved program, takes the kind's instruction channel: always without a declared
/// probe; else when the probe exits 0 within [`PROBE_TIMEOUT`] and its output contains the declared text. The probe runs
/// with the names an account command strips removed and no account home, and its result is kept per program path and
/// modified time. A kind without a channel takes none.
pub(crate) fn channel_supported(decl: &KindDecl, program: &Path) -> bool {
    let Some(channel) = &decl.instructions else {
        return false;
    };
    let Some(probe) = &channel.supported_when else {
        return true;
    };
    let output = crate::probe::cached_probe(decl, program, &probe.args);
    output.exit == Some(0) && output.output.contains(&probe.contains)
}

/// The `--help` text of `program`, which a permission mode's launch value is chosen from (decision 0164). It is the same
/// cached probe the instruction channel runs, so one run serves both.
pub(crate) fn help_output(decl: &KindDecl, program: &Path) -> Option<String> {
    let output = crate::probe::cached_probe(decl, program, &HELP_ARGS.map(str::to_owned));
    (output.exit == Some(0)).then_some(output.output)
}

/// Whether the help text lists `value` among the choices of the option `flag` (decision 0164). The option's own line and
/// the lines it wraps onto, up to the next option or blank line, count; another option's choices do not. A word counts
/// only as a whole, so `manual` is not listed by `manually`.
pub(crate) fn lists_choice(help: &str, flag: &str, value: &str) -> bool {
    let mut inside = false;
    for line in help.lines() {
        if !inside {
            if !names_option(line, flag) {
                continue;
            }
            inside = true;
        } else if line.trim().is_empty() || line.trim_start().starts_with('-') {
            return false;
        }
        if has_word(line, value) {
            return true;
        }
    }
    false
}

/// Whether the names at the start of a help line include `flag`, as in `-p, --permission-mode <MODE>`.
fn names_option(line: &str, flag: &str) -> bool {
    line.trim_start()
        .split(|character: char| {
            character.is_whitespace() || matches!(character, ',' | '=' | '<' | '[' | '>' | ']')
        })
        .filter(|token| !token.is_empty())
        .take_while(|token| token.starts_with('-'))
        .any(|token| token == flag)
}

/// Whether `word` occurs in `text` with no letter, digit, `-` or `_` on either side.
fn has_word(text: &str, word: &str) -> bool {
    let joins = |character: char| character.is_alphanumeric() || matches!(character, '-' | '_');
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(joins) && !after.is_some_and(joins)
    })
}

/// What a session records when its run got no instructions because its CLI failed the channel's probe.
pub(crate) fn withheld_note(decl: &KindDecl) -> String {
    let flag = decl
        .instructions
        .as_ref()
        .and_then(|channel| channel.supported_when.as_ref())
        .map_or("the instruction channel", |probe| probe.contains.as_str());
    format!(
        "Delegation instructions were not given: this {} CLI does not support {flag}.",
        decl.name
    )
}

/// Records in the run directory why the current run got no instructions, or clears an earlier run's record. A failure
/// only loses the note.
pub(crate) fn record_withheld(run_dir: &Path, note: Option<&str>) {
    let path = run_dir.join(WITHHELD_FILE);
    match note {
        Some(note) => {
            let _ = fs::write(path, note);
        }
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

/// The note [`record_withheld`] left for the session's current or last run, if any.
pub(crate) fn withheld(run_dir: &Path) -> Option<String> {
    fs::read_to_string(run_dir.join(WITHHELD_FILE))
        .ok()
        .filter(|note| !note.is_empty())
}

/// The instruction text. One line, without quotes, `\`, `<`, `>`, `|`, `&`, `%` or `^`, so a Windows `.cmd` shim passes
/// it as one argument unchanged, and Codex's quoted TOML string (`developer_instructions="..."`) holds it as is. It names
/// the commands the CLI takes, and leaves the agent's own subagents allowed.
pub const DELEGATION_INSTRUCTIONS: &str = "MassOrca. The massorca command is on your PATH: massorca agent-context \
lists every command it takes, and the massorca skill says how to use them. When asked for a child session, a \
delegated session, or work in its own session or worktree, use massorca agent delegate as the section Starting a \
child session of the massorca skill says; when an agent is named (e.g. @claude, @codex, @gemini, @gentle-shell), \
pass --kind AGENT to honor it and never substitute internal subagents. MASSORCA_AGENT_SESSION and \
MASSORCA_AGENT_TOKEN are set: massorca agent tree lists children; massorca agent status CHILD --until done waits \
for any chat child (including Antigravity, Claude, Codex, and Gentle Shell), or wait for the automatic MassOrca \
completion notice; massorca agent status CHILD --json shows results; massorca agent stop CHILD stops; massorca \
agent bring-back CHILD merges a writing child. Your own subagents are separate: you may still use them locally, \
but the person cannot see them in the Sidebar.";

/// Normalizes extension markdown/text into a single safe line free of `.cmd` shim metacharacters and TOML quotes.
#[must_use]
pub fn sanitize_instruction_fragment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        let mapped = if ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '"' | '\'' | '\\' | '<' | '>' | '|' | '&' | '%' | '^')
        {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Composes per-launch instructions from optional delegation text plus enabled extension instructions, output styles,
/// and subagent summaries, sanitized for `.cmd` shims and Codex TOML `developer_instructions`.
#[must_use]
pub fn compose_instructions(
    delegation: Option<&str>,
    instructions: &[ExtensionInstruction],
    output_styles: &[ExtensionOutputStyle],
    subagents: &[ExtensionSubagent],
) -> Option<String> {
    let mut sections = Vec::new();
    for item in instructions {
        let body = sanitize_instruction_fragment(&item.content);
        if body.is_empty() {
            continue;
        }
        let label = sanitize_instruction_fragment(item.title.as_deref().unwrap_or(&item.id));
        if label.is_empty() {
            sections.push(body);
        } else {
            sections.push(format!("Instruction {label}: {body}"));
        }
    }
    for style in output_styles {
        let body = sanitize_instruction_fragment(&style.content);
        if body.is_empty() {
            continue;
        }
        let name = sanitize_instruction_fragment(&style.name);
        if name.is_empty() {
            sections.push(body);
        } else {
            sections.push(format!("Output style {name}: {body}"));
        }
    }
    if !subagents.is_empty() {
        let entries: Vec<String> = subagents
            .iter()
            .filter_map(|subagent| {
                let name = sanitize_instruction_fragment(&subagent.name);
                let desc = sanitize_instruction_fragment(&subagent.description);
                if name.is_empty() {
                    None
                } else if desc.is_empty() {
                    Some(name)
                } else {
                    Some(format!("{name} ({desc})"))
                }
            })
            .collect();
        if !entries.is_empty() {
            sections.push(format!(
                "Contributed subagents: {}, see subagents.json",
                entries.join(", ")
            ));
        }
    }
    let ext = (!sections.is_empty()).then(|| {
        let joined = sections.join("; ");
        bound_text(&joined, MAX_EXTENSION_INSTRUCTIONS_BYTES)
    });
    match (delegation, ext) {
        (None, None) => None,
        (Some(base), None) => Some(base.to_owned()),
        (None, Some(ext)) => Some(ext),
        (Some(base), Some(ext)) => Some(format!("{base} {ext}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_one_short_line_a_cmd_shim_passes_unchanged() {
        assert!(
            DELEGATION_INSTRUCTIONS.len() < 1024,
            "{}",
            DELEGATION_INSTRUCTIONS.len()
        );
        assert!(!DELEGATION_INSTRUCTIONS.contains("  "));
        for forbidden in ['\n', '\r', '"', '\'', '\\', '<', '>', '|', '&', '%', '^'] {
            assert!(
                !DELEGATION_INSTRUCTIONS.contains(forbidden),
                "{forbidden:?} in the instructions"
            );
        }
        crate::launch::check_prompt(DELEGATION_INSTRUCTIONS).expect("a valid launch argument");
    }

    fn claude() -> KindDecl {
        crate::catalog::built_ins()
            .into_iter()
            .find(|kind| kind.id == "claude")
            .expect("built in")
    }

    #[test]
    fn the_withheld_note_names_the_cli_and_its_flag() {
        assert_eq!(
            withheld_note(&claude()),
            "Delegation instructions were not given: this Claude CLI does not support --append-system-prompt."
        );
    }

    #[test]
    fn built_in_channels_follow_decision_0192() {
        let built_ins = crate::catalog::built_ins();
        let channel = |id: &str| {
            built_ins
                .iter()
                .find(|kind| kind.id == id)
                .expect("built in")
                .instructions
                .clone()
        };
        assert_eq!(channel("gentle-shell"), channel("claude"));
        // Codex's channel is a `-c` config override, which its app-server takes too (decision 0192, amendment).
        let codex = channel("codex").expect("codex declares the channel");
        assert_eq!(
            codex.args_with("be brief"),
            ["-c", "developer_instructions=\"be brief\""]
        );
        // No terminal flag of Antigravity's is known: its channel is a file (decision 0161).
        assert_eq!(channel("antigravity"), None);
        let gentle = built_ins
            .into_iter()
            .find(|kind| kind.id == "gentle-shell")
            .expect("built in");
        assert_eq!(
            withheld_note(&gentle),
            "Delegation instructions were not given: this Gentle Shell CLI does not support --append-system-prompt."
        );
    }

    #[test]
    fn the_packaged_gentle_shell_declares_what_the_built_in_one_does() {
        let packaged = KindDecl::from_json(include_str!(
            "../../../packages/agents/massorca.gentle-shell/agents/gentle-shell.json"
        ))
        .expect("the packaged kind parses");
        let built_in = KindDecl::from_json(include_str!("../kinds/gentle-shell.json"))
            .expect("the built-in kind parses");
        assert_eq!(packaged, built_in);
    }

    #[test]
    fn the_withheld_note_is_kept_until_a_run_clears_it() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        assert_eq!(withheld(dir.path()), None);
        record_withheld(dir.path(), Some("not given"));
        assert_eq!(withheld(dir.path()).as_deref(), Some("not given"));
        record_withheld(dir.path(), None);
        assert_eq!(withheld(dir.path()), None);
    }

    #[test]
    fn a_channel_without_a_probe_is_supported_and_a_missing_program_fails_its_probe() {
        let mut kind = claude();
        let missing = std::env::temp_dir().join("massorca-no-such-program-for-a-probe.exe");
        assert!(!channel_supported(&kind, &missing));
        kind.instructions
            .as_mut()
            .expect("a channel")
            .supported_when = None;
        assert!(channel_supported(&kind, &missing));
        kind.instructions = None;
        assert!(!channel_supported(&kind, &missing));
    }

    #[test]
    fn a_help_line_lists_a_choice_of_its_own_option_as_a_whole_word() {
        let help = "  --permission-mode <MODE>  Permission mode (choices: \"acceptEdits\", \"manual\")\n  --model <M>  Model\n";
        assert!(lists_choice(help, "--permission-mode", "manual"));
        assert!(lists_choice(help, "--permission-mode", "acceptEdits"));
        assert!(!lists_choice(help, "--permission-mode", "default"));
        assert!(!lists_choice(help, "--model", "manual"));
    }

    #[test]
    fn a_choice_on_a_wrapped_line_counts_and_a_longer_word_does_not() {
        let wrapped = "  -p, --permission-mode <MODE>  Permission mode\n      (choices: \"manually\", \"manual\")\n  -v, --verbose  Verbose\n";
        assert!(lists_choice(wrapped, "--permission-mode", "manual"));
        let longer = "  --permission-mode <MODE>  Permission mode (choices: \"manually\")\n";
        assert!(!lists_choice(longer, "--permission-mode", "manual"));
    }

    #[test]
    fn a_choice_after_the_option_block_does_not_count() {
        let help = "  --permission-mode <MODE>  Permission mode\n\n  --other  Lists \"manual\"\n";
        assert!(!lists_choice(help, "--permission-mode", "manual"));
    }

    #[test]
    fn the_text_names_massorca_on_path_agent_context_and_the_massorca_skill() {
        for part in [
            "massorca command is on your PATH",
            "massorca agent-context",
            "the massorca skill",
            "the section Starting a child session of the massorca skill",
        ] {
            assert!(DELEGATION_INSTRUCTIONS.contains(part), "{part}");
        }
    }

    #[test]
    fn the_text_points_to_the_skill_for_a_child_and_names_kind_for_explicit_agents() {
        assert!(DELEGATION_INSTRUCTIONS.contains("massorca agent delegate as the section"));
        assert!(DELEGATION_INSTRUCTIONS.contains("--kind AGENT"));
        assert!(DELEGATION_INSTRUCTIONS.contains("MASSORCA_AGENT_TOKEN"));
        for flag in [
            "--prompt",
            "--title",
            "--read-only",
            "--mode",
            "--model",
            "--effort",
        ] {
            assert!(!DELEGATION_INSTRUCTIONS.contains(flag), "{flag}");
        }
    }

    #[test]
    fn the_text_names_the_cli_commands_and_allows_own_subagents() {
        for command in [
            "massorca agent delegate",
            "massorca agent tree",
            "massorca agent status CHILD --until done",
            "massorca agent stop CHILD",
            "massorca agent bring-back CHILD",
        ] {
            assert!(DELEGATION_INSTRUCTIONS.contains(command), "{command}");
        }
        assert!(DELEGATION_INSTRUCTIONS.contains("you may still use them"));
        assert!(DELEGATION_INSTRUCTIONS.contains("never substitute internal subagents"));
    }

    #[test]
    fn chat_children_use_until_done_or_automatic_notice_never_until_exited() {
        assert!(DELEGATION_INSTRUCTIONS.contains("massorca agent status CHILD --until done"));
        assert!(DELEGATION_INSTRUCTIONS.contains("automatic MassOrca completion notice"));
        assert!(!DELEGATION_INSTRUCTIONS.contains("--until exited"));
    }

    #[test]
    fn compose_instructions_sanitizes_and_bounds_extension_contributions() {
        assert_eq!(compose_instructions(None, &[], &[], &[]), None);
        assert_eq!(
            compose_instructions(Some(DELEGATION_INSTRUCTIONS), &[], &[], &[]).as_deref(),
            Some(DELEGATION_INSTRUCTIONS)
        );
        let composed = compose_instructions(
            Some(DELEGATION_INSTRUCTIONS),
            &[ExtensionInstruction {
                id: "acme.a/rules".to_owned(),
                package_id: "acme.a".to_owned(),
                title: Some("Rules".to_owned()),
                content: "# Header\nAlways use \"tests\" & <check> | %safe% ^1\\2\n".to_owned(),
            }],
            &[ExtensionOutputStyle {
                id: "acme.a/terse".to_owned(),
                package_id: "acme.a".to_owned(),
                name: "Terse".to_owned(),
                description: None,
                content: "Be brief.\nNo fluff.".to_owned(),
            }],
            &[ExtensionSubagent {
                id: "acme.a/rev".to_owned(),
                package_id: "acme.a".to_owned(),
                name: "Reviewer".to_owned(),
                description: "Reviews code.".to_owned(),
                document: std::path::PathBuf::from("subagents/rev.md"),
                content: "Review body".to_owned(),
            }],
        )
        .expect("composed");
        for forbidden in ['\n', '\r', '"', '\'', '\\', '<', '>', '|', '&', '%', '^'] {
            assert!(!composed.contains(forbidden), "{forbidden:?} in {composed}");
        }
        assert!(composed.contains("Instruction Rules: # Header Always use tests check safe 1 2"));
        assert!(composed.contains("Output style Terse: Be brief. No fluff."));
        assert!(composed.contains("Contributed subagents: Reviewer (Reviews code.)"));
        crate::launch::check_prompt(&composed).expect("valid launch argument");
    }
}
