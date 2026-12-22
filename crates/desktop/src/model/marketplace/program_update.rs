//! Updating a host program MassOrca installed (decision 0151): when the Update action shows, and the dialog's words.
//! The update dialog reuses the install review: one sentence, the command and consent under Show details.

use massorca_protocol::methods::extensions::{ProgramUpdateReview, ProgramUpdateStatus};

use super::host_target::HostTarget;
use super::install_review::ReviewOutcome;
use super::types::{ItemKind, MarketplaceItem};

/// The host program or agent CLI of an item that Update acts on: offered when the service offers
/// `extensions-programs/1`, the item is an installed Tool or Agent on This computer, the package names an
/// update command for `os`, and either MassOrca installed the CLI, the CLI is detected on this computer, or
/// the program update checker reports `can_update`.
pub fn updatable_program(
    item: &MarketplaceItem,
    offered: bool,
    os: &str,
    status: Option<&ProgramUpdateStatus>,
) -> Option<String> {
    if !offered
        || !matches!(item.kind, ItemKind::Tool | ItemKind::Agent)
        || !item.state.is_installed()
        || item.host != HostTarget::Local.id()
    {
        return None;
    }
    let entry = item.extension.as_deref()?;
    entry
        .programs
        .iter()
        .chain(entry.agents.iter())
        .find(|program| {
            let has_os_update = program
                .cli
                .as_ref()
                .is_some_and(|cli| cli.update.iter().any(|step| step.os == os));
            let available_to_update = program.cli_installed_by_package
                || program.detected
                || status.is_some_and(|s| s.program == program.id && s.can_update);
            has_os_update && available_to_update
        })
        .map(|program| program.id.clone())
}

/// The dialog's words: one sentence, and the primary button Update. When the CLI was already installed outside
/// MassOrca, the sentence explicitly notes that and shows the vendor update command to approve.
pub fn program_update_outcome(name: &str, review: &ProgramUpdateReview) -> ReviewOutcome {
    let sentence = if review.installed_by_package {
        format!("MassOrca will install the latest {name} on this computer.")
    } else {
        format!(
            "{name} was already installed outside MassOrca. Approving will run: {}",
            review.command.join(" ")
        )
    };
    ReviewOutcome::Update {
        title: format!("Update {name}"),
        sentence,
    }
}

/// The lines under Show details: a pre-installed note when applicable, the command, its check, and the consent.
pub fn program_update_details(review: &ProgramUpdateReview) -> Vec<String> {
    let mut lines = Vec::new();
    if !review.installed_by_package {
        lines.push(format!(
            "{} was already installed outside MassOrca; approving runs its vendor update command on this computer.",
            review.program
        ));
    }
    lines.push(format!(
        "{}: this vendor command runs: {}. It installs the vendor's current release; the version is not pinned.",
        review.program,
        review.command.join(" ")
    ));
    if let Some(verify) = &review.verify {
        lines.push(format!("Verify after the update: {}", verify.join(" ")));
    }
    lines.push(format!("Consent fingerprint: {}", review.consent));
    lines
}

/// The rows of an item's More menu: Open always, Check for updates when installed and checkable,
/// Update when [`updatable_program`] allows it, Uninstall when installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemMenuId {
    Open,
    CheckUpdates,
    Update,
    Uninstall,
}

pub fn item_menu(item: &MarketplaceItem, updatable: bool, checkable: bool) -> Vec<ItemMenuId> {
    let mut rows = vec![ItemMenuId::Open];
    if item.state.is_installed() && checkable {
        rows.push(ItemMenuId::CheckUpdates);
    }
    if updatable {
        rows.push(ItemMenuId::Update);
    }
    if item.state.is_installed() {
        rows.push(ItemMenuId::Uninstall);
    }
    rows
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::extensions::{
        AgentItem, CliSpec, CliStep, ExtensionState, ProgramUpdateCheckState, ProgramUpdateStatus,
    };

    use super::*;
    use crate::model::marketplace::extension_items::tests::{items, package};

    fn git(state: ExtensionState, by_package: bool, detected: bool) -> MarketplaceItem {
        let mut entry = package("massorca.git", "tools", state);
        entry.programs = vec![AgentItem {
            id: "git".to_owned(),
            detected,
            program_path: None,
            path_source: None,
            cli_installed_by_package: by_package,
            cli: Some(CliSpec {
                binary: "git".to_owned(),
                verify: None,
                source: "https://git-scm.com/downloads".to_owned(),
                source_checked: None,
                install: Vec::new(),
                update: vec![CliStep {
                    os: "windows".to_owned(),
                    command: vec!["winget".to_owned(), "upgrade".to_owned()],
                }],
                uninstall: Vec::new(),
            }),
        }];
        items(&[entry], &[], &[]).remove(0)
    }

    fn codex(state: ExtensionState, by_package: bool, detected: bool) -> MarketplaceItem {
        let mut entry = package("massorca.codex", "agents", state);
        entry.agents = vec![AgentItem {
            id: "codex".to_owned(),
            detected,
            program_path: None,
            path_source: None,
            cli_installed_by_package: by_package,
            cli: Some(CliSpec {
                binary: "codex".to_owned(),
                verify: None,
                source: "https://openai.com/codex".to_owned(),
                source_checked: None,
                install: Vec::new(),
                update: vec![CliStep {
                    os: "windows".to_owned(),
                    command: vec![
                        "npm".to_owned(),
                        "install".to_owned(),
                        "-g".to_owned(),
                        "@openai/codex@latest".to_owned(),
                    ],
                }],
                uninstall: Vec::new(),
            }),
        }];
        items(&[entry], &[], &[]).remove(0)
    }

    #[test]
    fn update_supports_tools_agents_and_detected_preinstalled_clis() {
        let ours = git(ExtensionState::Enabled, true, true);
        assert_eq!(
            updatable_program(&ours, true, "windows", None).as_deref(),
            Some("git")
        );
        assert_eq!(
            updatable_program(&ours, false, "windows", None),
            None,
            "not offered"
        );
        assert_eq!(
            updatable_program(&ours, true, "linux", None),
            None,
            "no command"
        );
        let preinstalled_detected = git(ExtensionState::Enabled, false, true);
        assert_eq!(
            updatable_program(&preinstalled_detected, true, "windows", None).as_deref(),
            Some("git"),
            "pre-installed detected CLI can be updated"
        );
        let preinstalled_undetected = git(ExtensionState::Enabled, false, false);
        assert_eq!(
            updatable_program(&preinstalled_undetected, true, "windows", None),
            None
        );
        let can_update_status = ProgramUpdateStatus {
            id: "massorca.git".to_owned(),
            program: "git".to_owned(),
            binary: "git".to_owned(),
            installed_version: Some("2.49.0".to_owned()),
            latest_version: Some("2.56.1".to_owned()),
            status: ProgramUpdateCheckState::UpdateAvailable,
            installed_by_package: false,
            can_update: true,
            source: Some("winget".to_owned()),
            error: None,
        };
        assert_eq!(
            updatable_program(
                &preinstalled_undetected,
                true,
                "windows",
                Some(&can_update_status)
            )
            .as_deref(),
            Some("git"),
            "program_updates can_update enables update"
        );
        let agent = codex(ExtensionState::Enabled, false, true);
        assert_eq!(
            updatable_program(&agent, true, "windows", None).as_deref(),
            Some("codex"),
            "agents are updatable too"
        );
        let available = git(ExtensionState::Available, true, true);
        assert_eq!(updatable_program(&available, true, "windows", None), None);
    }

    #[test]
    fn the_more_menu_lists_only_actions_that_work() {
        let ours = git(ExtensionState::Enabled, true, true);
        assert_eq!(
            item_menu(&ours, true, true),
            [
                ItemMenuId::Open,
                ItemMenuId::CheckUpdates,
                ItemMenuId::Update,
                ItemMenuId::Uninstall
            ]
        );
        assert_eq!(
            item_menu(&ours, false, false),
            [ItemMenuId::Open, ItemMenuId::Uninstall]
        );
        let available = git(ExtensionState::Available, true, true);
        assert_eq!(item_menu(&available, false, true), [ItemMenuId::Open]);
    }

    #[test]
    fn the_update_dialog_says_one_sentence_and_surfaces_preinstalled_note() {
        let review = ProgramUpdateReview {
            id: "massorca.git".to_owned(),
            program: "git".to_owned(),
            binary: "git".to_owned(),
            command: vec!["winget".to_owned(), "upgrade".to_owned()],
            verify: Some(vec!["git".to_owned(), "--version".to_owned()]),
            consent: "fp".to_owned(),
            installed_by_package: true,
        };
        let outcome = program_update_outcome("Git", &review);
        assert_eq!(outcome.button(), "Update");
        assert_eq!(outcome.title(), "Update Git");
        let details = program_update_details(&review);
        assert!(details[0].contains("winget upgrade"), "{details:?}");
        assert!(details.contains(&"Consent fingerprint: fp".to_owned()));
        assert!(details.contains(&"Verify after the update: git --version".to_owned()));

        let preinstalled = ProgramUpdateReview {
            installed_by_package: false,
            ..review
        };
        let preinstalled_outcome = program_update_outcome("Git", &preinstalled);
        match preinstalled_outcome {
            ReviewOutcome::Update { sentence, .. } => {
                assert!(sentence.contains("outside MassOrca"), "{sentence}");
                assert!(sentence.contains("winget upgrade"), "{sentence}");
            }
            other => panic!("expected Update outcome, got {other:?}"),
        }
        let preinstalled_details = program_update_details(&preinstalled);
        assert!(
            preinstalled_details[0].contains("outside MassOrca"),
            "{preinstalled_details:?}"
        );
    }
}
