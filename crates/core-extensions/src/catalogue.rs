//! The built-in catalogue, embedded in the binary: the first-party agent packages under `packages/agents/` and the tool
//! packages under `packages/tools/`. Installing
//! one copies it from here and downloads nothing.

use std::collections::BTreeMap;

/// One catalogue package: its id and every file, keyed by package path.
#[derive(Debug, Clone, Copy)]
pub struct CatalogueEntry {
    pub id: &'static str,
    pub files: &'static [(&'static str, &'static [u8])],
}

impl CatalogueEntry {
    /// The package's files, as the install flow reads them.
    pub fn files(&self) -> BTreeMap<String, Vec<u8>> {
        self.files
            .iter()
            .map(|(path, bytes)| ((*path).to_owned(), bytes.to_vec()))
            .collect()
    }

    pub fn file(&self, path: &str) -> Option<&'static [u8]> {
        self.files
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| *bytes)
    }
}

/// An agent package: its manifest, its agent kind, and its listing logo. The logo is the desktop's agent mark, embedded
/// from the same UI asset under the package path the manifest names, so the two never drift apart.
macro_rules! agent_package {
    ($id:literal, $kind:literal, $logo:literal, $mark:literal) => {
        CatalogueEntry {
            id: concat!("massorca.", $id),
            files: &[
                (
                    "extension.json",
                    include_bytes!(concat!(
                        "../../../packages/agents/massorca.",
                        $id,
                        "/extension.json"
                    )),
                ),
                (
                    concat!("agents/", $kind, ".json"),
                    include_bytes!(concat!(
                        "../../../packages/agents/massorca.",
                        $id,
                        "/agents/",
                        $kind,
                        ".json"
                    )),
                ),
                ($logo, include_bytes!($mark)),
            ],
        }
    };
}

/// A tool package: one manifest naming its host program (decision 0151). `icon` also embeds its official mark and the
/// note that records where the mark came from.
macro_rules! tool_package {
    ($id:literal) => {
        CatalogueEntry {
            id: concat!("massorca.", $id),
            files: &[(
                "extension.json",
                include_bytes!(concat!(
                    "../../../packages/tools/massorca.",
                    $id,
                    "/extension.json"
                )),
            )],
        }
    };
    ($id:literal, icon) => {
        CatalogueEntry {
            id: concat!("massorca.", $id),
            files: &[
                (
                    "extension.json",
                    include_bytes!(concat!(
                        "../../../packages/tools/massorca.",
                        $id,
                        "/extension.json"
                    )),
                ),
                (
                    "media/icon.svg",
                    include_bytes!(concat!(
                        "../../../packages/tools/massorca.",
                        $id,
                        "/media/icon.svg"
                    )),
                ),
                (
                    "media/ICON-SOURCE.md",
                    include_bytes!(concat!(
                        "../../../packages/tools/massorca.",
                        $id,
                        "/media/ICON-SOURCE.md"
                    )),
                ),
            ],
        }
    };
}

static ENTRIES: [CatalogueEntry; 7] = [
    agent_package!(
        "claude",
        "claude",
        "media/icon.svg",
        "../../ui/assets/agents/claude.svg"
    ),
    agent_package!(
        "codex",
        "codex",
        "media/icon.svg",
        "../../ui/assets/agents/codex.svg"
    ),
    agent_package!(
        "antigravity",
        "antigravity",
        "media/icon.png",
        "../../ui/assets/agents/antigravity.png"
    ),
    agent_package!(
        "gentle-shell",
        "gentle-shell",
        "media/icon.png",
        "../../ui/assets/agents/gentle-shell.png"
    ),
    tool_package!("git", icon),
    tool_package!("gh", icon),
    tool_package!("node", icon),
];

/// Every catalogue entry, in display order.
pub fn entries() -> &'static [CatalogueEntry] {
    &ENTRIES
}

/// The catalogue entry with this package id.
pub fn find(id: &str) -> Option<&'static CatalogueEntry> {
    ENTRIES.iter().find(|entry| entry.id == id)
}

/// Whether a lockfile entry is the built-in catalogue's own install: a catalogue source with the same id, and the
/// content hash the embedded package has now. Anything else under a first-party id is not the built-in.
pub(crate) fn is_builtin_install(entry: &crate::lockfile::LockEntry) -> bool {
    entry.source.kind == crate::lockfile::SourceKind::Catalogue
        && entry.source.reference == entry.id
        && find(&entry.id).is_some_and(|catalogue| {
            crate::source::canonical_sha256(&catalogue.files()).eq_ignore_ascii_case(&entry.sha256)
        })
}

/// A built-in catalogue install whose files predate the package this build embeds: same source and id, another hash.
/// [`crate::Extensions::refresh_builtins`] brings it up to date.
pub(crate) fn is_outdated_builtin_install(entry: &crate::lockfile::LockEntry) -> bool {
    entry.source.kind == crate::lockfile::SourceKind::Catalogue
        && entry.source.reference == entry.id
        && find(&entry.id).is_some()
        && !is_builtin_install(entry)
}

/// A lockfile entry under a first-party id (publisher `massorca` or `massorca.*`) that the built-in catalogue does not
/// vouch for. It is never shown as a built-in, never runs its kinds, and never blocks a built-in install.
pub(crate) fn is_unvouched_first_party(entry: &crate::lockfile::LockEntry) -> bool {
    massorca_ext_package::ids::publisher_of(&entry.id)
        == Some(massorca_ext_package::manifest::agent::RESERVED_PUBLISHER)
        && !is_builtin_install(entry)
}

#[cfg(test)]
mod tests {
    use massorca_ext_package::manifest::{self, check_files_present, check_min_host, host_version};

    use super::*;
    use crate::item::MAX_ASSET_BYTES;
    use crate::logo_check::logo_problem;

    #[test]
    fn every_bundled_package_is_met_by_this_build() {
        for entry in entries() {
            let bytes = entry.file("extension.json").expect("manifest");
            check_min_host(bytes, &host_version()).expect(entry.id);
        }
    }

    #[test]
    fn every_catalogue_package_is_valid_and_complete() {
        for entry in entries() {
            let bytes = entry.file("extension.json").expect("manifest");
            let parsed = manifest::parse(bytes).expect("shape");
            assert_eq!(manifest::validate(&parsed), Vec::new(), "{}", entry.id);
            let loaded = manifest::load(bytes).expect("valid");
            assert_eq!(loaded.id, entry.id);
            check_files_present(&loaded, entry.files.iter().map(|(path, _)| *path))
                .expect("every referenced file is embedded");
            for adapter in &loaded.contributes.agent_adapters {
                assert!(adapter.cli.is_some(), "{} has a cli block", adapter.id);
            }
        }
    }

    #[test]
    fn agent_declarations_equal_the_core_agents_copies() {
        let core_agents: [(&str, &[u8]); 4] = [
            (
                "claude",
                include_bytes!("../../core-agents/kinds/claude.json"),
            ),
            (
                "codex",
                include_bytes!("../../core-agents/kinds/codex.json"),
            ),
            (
                "antigravity",
                include_bytes!("../../core-agents/kinds/antigravity.json"),
            ),
            (
                "gentle-shell",
                include_bytes!("../../core-agents/kinds/gentle-shell.json"),
            ),
        ];
        for (kind, expected) in core_agents {
            let entry = find(&format!("massorca.{kind}")).expect("catalogue entry");
            assert_eq!(
                entry.file(&format!("agents/{kind}.json")),
                Some(expected),
                "{kind}"
            );
        }
    }

    /// The Gentle Shell package installs and uninstalls with npm (decision 0155): its `self-uninstall` would delete its
    /// isolated home and launcher config, so removal leaves them in place.
    #[test]
    fn the_gentle_shell_package_uninstalls_with_npm_and_keeps_its_home() {
        use massorca_ext_package::manifest::agent::CliOs;

        let bytes = find("massorca.gentle-shell")
            .and_then(|entry| entry.file("extension.json"))
            .expect("the package is in the catalogue");
        let loaded = manifest::load(bytes).expect("valid");
        let cli = loaded.contributes.agent_adapters[0]
            .cli
            .as_ref()
            .expect("a cli block");
        for os in [CliOs::Windows, CliOs::Linux, CliOs::Macos] {
            let install = cli
                .install
                .iter()
                .find(|step| step.os == os)
                .expect("an install step");
            assert_eq!(install.command, ["npm", "install", "-g", "gentle-pi"]);
            let uninstall = cli
                .uninstall
                .iter()
                .find(|step| step.os == os)
                .expect("an uninstall step");
            assert_eq!(uninstall.command, ["npm", "uninstall", "-g", "gentle-pi"]);
        }
    }

    /// A piped download must fail the step when the download fails, not run what arrived.
    #[test]
    fn every_shell_script_step_fails_on_a_failed_pipe() {
        for entry in entries() {
            let bytes = entry.file("extension.json").expect("manifest");
            let loaded = manifest::load(bytes).expect("valid");
            for (_, cli) in loaded.program_clis() {
                for step in cli.install.iter().chain(&cli.update).chain(&cli.uninstall) {
                    if let [shell, flag, script] = step.command.as_slice()
                        && matches!(shell.as_str(), "bash" | "sh")
                        && flag == "-c"
                    {
                        assert!(
                            script.starts_with("set -o pipefail;"),
                            "{}: {script}",
                            entry.id
                        );
                    }
                }
            }
        }
    }

    /// A winget step names its package with `--id` and matches it exactly with `-e`, as the tools' steps do.
    #[test]
    fn every_winget_step_names_its_package_by_id_and_matches_exactly() {
        for entry in entries() {
            let bytes = entry.file("extension.json").expect("manifest");
            let loaded = manifest::load(bytes).expect("valid");
            for (_, cli) in loaded.program_clis() {
                for step in cli.install.iter().chain(&cli.update).chain(&cli.uninstall) {
                    if step
                        .command
                        .first()
                        .is_some_and(|program| program == "winget")
                    {
                        let by_id = step.command.iter().any(|part| part == "--id");
                        let exact = step.command.iter().any(|part| part == "-e");
                        assert!(by_id && exact, "{}: {:?}", entry.id, step.command);
                    }
                }
            }
        }
    }

    /// A Unix uninstall that uses the home folder writes `${HOME:?}`, so an unset or empty home stops it.
    #[test]
    fn a_unix_uninstall_that_uses_home_stops_when_home_is_unset() {
        for entry in entries() {
            let bytes = entry.file("extension.json").expect("manifest");
            let loaded = manifest::load(bytes).expect("valid");
            for (_, cli) in loaded.program_clis() {
                for step in &cli.uninstall {
                    if let [shell, flag, script] = step.command.as_slice()
                        && matches!(shell.as_str(), "bash" | "sh")
                        && flag == "-c"
                        && script.contains("$HOME")
                    {
                        assert!(
                            !script.replace("${HOME:?}", "").contains("$HOME"),
                            "{}: {script}",
                            entry.id
                        );
                    }
                }
            }
        }
    }

    fn declared_logo(entry: &CatalogueEntry) -> Option<String> {
        let bytes = entry.file("extension.json").expect("manifest");
        manifest::load(bytes)
            .expect("valid")
            .listing
            .and_then(|listing| listing.logo)
    }

    #[test]
    fn every_catalogue_package_declares_an_embedded_static_logo() {
        for entry in entries() {
            let path = declared_logo(entry)
                .unwrap_or_else(|| panic!("{} declares no listing.logo", entry.id));
            let bytes = entry
                .file(&path)
                .unwrap_or_else(|| panic!("{} does not embed {path}", entry.id));
            assert!(!bytes.is_empty(), "{} embeds an empty {path}", entry.id);
            assert!(
                u64::try_from(bytes.len()).is_ok_and(|size| size <= MAX_ASSET_BYTES),
                "{} embeds {path} above MAX_ASSET_BYTES",
                entry.id
            );
            assert_eq!(logo_problem(&path, bytes), None, "{} logo {path}", entry.id);
        }
    }

    #[test]
    fn every_catalogue_package_declares_verify_update_steps_and_update_source() {
        use massorca_ext_package::manifest::agent::{CliOs, UpdateSource, is_vendor_program};

        for entry in entries() {
            let bytes = entry.file("extension.json").expect("manifest");
            let loaded = manifest::load(bytes).expect("valid");
            for (program, cli) in loaded.program_clis() {
                assert_eq!(
                    cli.verify.as_deref(),
                    Some(&[cli.binary.clone(), "--version".to_owned()][..]),
                    "{}:{program} must verify with --version",
                    entry.id
                );
                assert!(
                    !cli.update.is_empty(),
                    "{}:{program} must declare update steps",
                    entry.id
                );
                for step in &cli.update {
                    assert!(
                        is_vendor_program(&step.command),
                        "{}:{program} update command must be allowlisted: {:?}",
                        entry.id,
                        step.command
                    );
                }
            }
        }

        let cli_of = |id: &str, program: &str| {
            let bytes = find(id)
                .and_then(|entry| entry.file("extension.json"))
                .expect("catalogue entry");
            manifest::load(bytes)
                .expect("valid")
                .cli_of(program)
                .expect("cli")
                .clone()
        };

        assert_eq!(
            cli_of("massorca.claude", "claude").update_source,
            Some(UpdateSource::Npm {
                package: "@anthropic-ai/claude-code".to_owned()
            })
        );
        assert_eq!(
            cli_of("massorca.codex", "codex").update_source,
            Some(UpdateSource::Npm {
                package: "@openai/codex".to_owned()
            })
        );
        assert_eq!(
            cli_of("massorca.gentle-shell", "gentle-shell").update_source,
            Some(UpdateSource::Npm {
                package: "gentle-pi".to_owned()
            })
        );
        assert_eq!(
            cli_of("massorca.git", "git").update_source,
            Some(UpdateSource::GithubRelease {
                repo: "git-for-windows/git".to_owned(),
                tag_prefix: Some("v".to_owned())
            })
        );
        assert_eq!(
            cli_of("massorca.gh", "gh").update_source,
            Some(UpdateSource::GithubRelease {
                repo: "cli/cli".to_owned(),
                tag_prefix: Some("v".to_owned())
            })
        );
        assert_eq!(
            cli_of("massorca.node", "node").update_source,
            Some(UpdateSource::NodeLts)
        );
        let agy = cli_of("massorca.antigravity", "antigravity");
        for os in [CliOs::Windows, CliOs::Linux, CliOs::Macos] {
            let step = agy
                .update
                .iter()
                .find(|step| step.os == os)
                .expect("agy update step");
            assert_eq!(step.command, ["agy", "update"]);
        }
    }

    #[test]
    fn find_knows_only_catalogue_ids() {
        assert!(find("massorca.claude").is_some());
        assert!(find("acme.kit").is_none());
    }
}
