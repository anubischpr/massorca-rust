//! Reinstalling a host program MassOrca installed (decision 0155): when Reinstall shows, and the dialog's words.
//! The reinstall dialog reuses the install review: one sentence, and the commands and consent under Show details.

use massorca_protocol::methods::extensions::ProgramReinstallReview;

use super::host_target::HostTarget;
use super::install_review::ReviewOutcome;
use super::types::MarketplaceItem;

/// The host program of an installed item that Reinstall acts on: offered only when the service offers
/// `extensions-reinstall/1`, the item is installed on This computer, MassOrca installed the program, and the
/// package names an install command for `os`. Anything else gets no Reinstall action.
pub fn reinstallable_program(item: &MarketplaceItem, offered: bool, os: &str) -> Option<String> {
    if !offered || !item.state.is_installed() || item.host != HostTarget::Local.id() {
        return None;
    }
    item.extension
        .as_deref()?
        .programs
        .iter()
        .find(|program| {
            program.cli_installed_by_package
                && program
                    .cli
                    .as_ref()
                    .is_some_and(|cli| cli.install.iter().any(|step| step.os == os))
        })
        .map(|program| program.id.clone())
}

/// The dialog's words: one sentence, and the primary button Reinstall.
pub fn program_reinstall_outcome(name: &str) -> ReviewOutcome {
    ReviewOutcome::Reinstall {
        title: format!("Reinstall {name}"),
        sentence: format!(
            "MassOrca will reinstall {name} on this computer with the vendor's own commands. Your data stays."
        ),
    }
}

/// The lines under Show details: the vendor commands the reinstall runs, its check, and the consent it sends.
pub fn program_reinstall_details(review: &ProgramReinstallReview) -> Vec<String> {
    let program = &review.program;
    let mut lines = if review.over_install {
        vec![format!(
            "{program}: the install command runs over the existing install, with no uninstall first: {}.",
            review.install.join(" ")
        )]
    } else {
        vec![
            format!(
                "{program}: the uninstall command runs first: {}.",
                review.uninstall.join(" ")
            ),
            format!(
                "{program}: then the install command runs: {}.",
                review.install.join(" ")
            ),
        ]
    };
    if let Some(verify) = &review.verify {
        lines.push(format!("Verify after the reinstall: {}", verify.join(" ")));
    }
    lines.push(format!("Consent fingerprint: {}", review.consent));
    lines
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::extensions::{AgentItem, CliSpec, CliStep, ExtensionState};

    use super::*;
    use crate::model::marketplace::extension_items::tests::{items, package};
    use crate::model::marketplace::types::ItemKind;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    /// Git as a tool package. MassOrca installed its program when `by_package`; Windows has install and uninstall commands.
    fn git(state: ExtensionState, by_package: bool) -> MarketplaceItem {
        let mut entry = package("massorca.git", "tools", state);
        entry.programs = vec![AgentItem {
            id: "git".to_owned(),
            detected: true,
            program_path: None,
            path_source: None,
            cli_installed_by_package: by_package,
            cli: Some(CliSpec {
                binary: "git".to_owned(),
                verify: None,
                source: "https://git-scm.com/downloads".to_owned(),
                source_checked: None,
                install: vec![CliStep {
                    os: "windows".to_owned(),
                    command: words(&["winget", "install", "--id", "Git.Git", "-e"]),
                }],
                update: Vec::new(),
                uninstall: vec![CliStep {
                    os: "windows".to_owned(),
                    command: words(&["winget", "uninstall", "--id", "Git.Git", "-e"]),
                }],
            }),
        }];
        items(&[entry], &[], &[]).remove(0)
    }

    /// What the service reports for Git on Windows: the uninstall, then the install, then the check.
    /// With `over_install` the review runs the install over the existing one, with no uninstall.
    fn review(over_install: bool) -> ProgramReinstallReview {
        ProgramReinstallReview {
            id: "massorca.git".to_owned(),
            program: "git".to_owned(),
            binary: "git".to_owned(),
            uninstall: if over_install {
                Vec::new()
            } else {
                words(&["winget", "uninstall", "--id", "Git.Git", "-e"])
            },
            install: words(&["winget", "install", "--id", "Git.Git", "-e"]),
            verify: Some(words(&["git", "--version"])),
            over_install,
            consent: "fingerprint-1".to_owned(),
        }
    }

    #[test]
    fn reinstall_shows_only_for_a_program_massorca_installed_when_offered() {
        let ours = git(ExtensionState::Enabled, true);
        assert_eq!(
            reinstallable_program(&ours, true, "windows").as_deref(),
            Some("git")
        );
        assert_eq!(
            reinstallable_program(&ours, false, "windows"),
            None,
            "not offered"
        );
        assert_eq!(
            reinstallable_program(&ours, true, "linux"),
            None,
            "no linux command"
        );
        let theirs = git(ExtensionState::Enabled, false);
        assert_eq!(
            reinstallable_program(&theirs, true, "windows"),
            None,
            "not MassOrca's"
        );
        let available = git(ExtensionState::Available, true);
        assert_eq!(
            reinstallable_program(&available, true, "windows"),
            None,
            "not installed"
        );
    }

    #[test]
    fn reinstall_also_covers_an_agent_whose_cli_massorca_installed() {
        let mut agent = git(ExtensionState::Enabled, true);
        agent.kind = ItemKind::Agent;
        assert_eq!(
            reinstallable_program(&agent, true, "windows").as_deref(),
            Some("git")
        );
    }

    #[test]
    fn the_reinstall_details_name_each_vendor_command_and_the_consent() {
        assert_eq!(
            program_reinstall_details(&review(false)),
            [
                "git: the uninstall command runs first: winget uninstall --id Git.Git -e.",
                "git: then the install command runs: winget install --id Git.Git -e.",
                "Verify after the reinstall: git --version",
                "Consent fingerprint: fingerprint-1",
            ]
        );
    }

    #[test]
    fn an_over_install_runs_only_the_install_over_the_existing_program() {
        assert_eq!(
            program_reinstall_details(&review(true)),
            [
                "git: the install command runs over the existing install, with no uninstall first: winget install --id Git.Git -e.",
                "Verify after the reinstall: git --version",
                "Consent fingerprint: fingerprint-1",
            ]
        );
    }

    #[test]
    fn the_reinstall_dialog_says_one_sentence_and_its_button_is_reinstall() {
        let outcome = program_reinstall_outcome("Git");
        assert_eq!(
            outcome,
            ReviewOutcome::Reinstall {
                title: "Reinstall Git".to_owned(),
                sentence: "MassOrca will reinstall Git on this computer with the vendor's own commands. Your data stays."
                    .to_owned(),
            }
        );
        assert_eq!(outcome.button(), "Reinstall");
    }
}
