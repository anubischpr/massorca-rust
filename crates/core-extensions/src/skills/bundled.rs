//! The skills MassOrca ships (SKL-04). A bundled skill is its checked-in part, embedded from `packages/skills/`; the text a host
//! places is that part with the command reference of this build at its marker (`COMMANDS_MARKER`). The skill is placed by the
//! placement path of a home skill (decision 0150): the source is a folder this host writes from that text, never a path a
//! caller names. The record keeps the placed digest, so a build with other commands sees the copies as outdated, and a refresh
//! brings them up to date.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::placement::{
    canonical_path, place_locked, place_within, remove_steps, sweep_staging_of,
};
use super::placement_agents::PlacementAgent;
use super::placement_error::PlacementError;
use super::placement_journal::{Journal, Operation, Transaction};
use super::placement_lock::{Caller, with_lock};
use super::placement_model::{LinkMode, PlacementReport, PlacementScope, PlacementStore};
use super::placement_record::load;
use super::placement_tree::{FolderDigest, is_plain_folder};

/// The line of a bundled skill's checked-in part where the command reference goes.
pub const COMMANDS_MARKER: &str = "<!-- massorca:commands -->";

/// The command reference this host renders its bundled skills with. The command of the build sets it when it starts the
/// service; the first value set stays.
static COMMAND_REFERENCE: OnceLock<String> = OnceLock::new();

/// Sets the command reference this host renders its bundled skills with.
pub fn set_command_reference(reference: &str) {
    let _ = COMMAND_REFERENCE.set(reference.to_owned());
}

/// The command reference this host renders with: empty until one is set.
fn command_reference() -> &'static str {
    COMMAND_REFERENCE.get().map_or("", String::as_str)
}

/// The checked-in part of a skill with `reference` in place of its marker line. A part without a marker is returned as it is.
pub fn render_skill(hand_written: &str, reference: &str) -> String {
    match hand_written.split_once(COMMANDS_MARKER) {
        Some((before, after)) => format!(
            "{before}{reference}{}",
            after.strip_prefix('\n').unwrap_or(after)
        ),
        None => hand_written.to_owned(),
    }
}

/// One skill this build ships: its folder name, its files by path below the folder, and its Marketplace icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledSkill {
    pub name: &'static str,
    files: &'static [(&'static str, &'static [u8])],
    /// Single-ink SVG (fills are `currentColor`); shown in the Marketplace, never placed with the skill.
    icon: Option<&'static str>,
}

static BUNDLED: [BundledSkill; 2] = [
    BundledSkill {
        name: "massorca",
        files: &[(
            "SKILL.md",
            include_bytes!("../../../../packages/skills/massorca/SKILL.md"),
        )],
        icon: Some(include_str!(
            "../../../../packages/skills/massorca/media/icon.svg"
        )),
    },
    BundledSkill {
        name: "teamwork",
        files: &[(
            "SKILL.md",
            include_bytes!("../../../../packages/skills/teamwork/SKILL.md"),
        )],
        icon: None,
    },
];

/// Every skill this build ships.
pub fn bundled_skills() -> &'static [BundledSkill] {
    &BUNDLED
}

/// The bundled skill with this name.
pub fn find_bundled(name: &str) -> Option<&'static BundledSkill> {
    BUNDLED.iter().find(|skill| skill.name == name)
}

impl BundledSkill {
    /// The skill's checked-in part, as this build embeds it: its front matter and text, with the marker where the command
    /// reference goes.
    pub fn hand_written(&self) -> &'static str {
        self.files
            .iter()
            .find(|(path, _)| *path == "SKILL.md")
            .and_then(|(_, bytes)| std::str::from_utf8(bytes).ok())
            .unwrap_or_default()
    }

    /// The skill's `SKILL.md` as this host renders it: the checked-in part with the command reference.
    pub fn text(&self) -> String {
        render_skill(self.hand_written(), command_reference())
    }

    /// The skill's Marketplace icon: SVG markup drawn in one ink, the text colour of the theme that shows it.
    pub fn icon(&self) -> Option<&'static str> {
        self.icon
    }

    /// The `description` of the skill's front matter.
    pub fn description(&self) -> &'static str {
        let mut lines = self.hand_written().lines();
        if lines.next() != Some("---") {
            return "";
        }
        lines
            .take_while(|line| *line != "---")
            .find_map(|line| line.strip_prefix("description: "))
            .unwrap_or_default()
    }

    /// The files as this host places them: `SKILL.md` rendered, every other file as embedded.
    fn placed_files(&self) -> Vec<(&'static str, Vec<u8>)> {
        let text = self.text();
        self.files
            .iter()
            .map(|(path, bytes)| {
                let contents = if *path == "SKILL.md" {
                    text.as_bytes().to_vec()
                } else {
                    bytes.to_vec()
                };
                (*path, contents)
            })
            .collect()
    }

    /// The digest of the skill folder as placed: the value the record keeps for it. Folders hash in the order the placed copy
    /// is digested, so this equals the digest of a folder written from the same files.
    pub fn digest(&self) -> String {
        let mut files: Vec<(PathBuf, Vec<u8>)> = self
            .placed_files()
            .into_iter()
            .map(|(path, bytes)| (PathBuf::from(path), bytes))
            .collect();
        files.sort_by(|left, right| left.0.cmp(&right.0));
        let dirs: BTreeSet<PathBuf> = files
            .iter()
            .flat_map(|(path, _)| path.ancestors().skip(1))
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .collect();
        let mut digest = FolderDigest::new();
        for dir in &dirs {
            digest.dir(dir);
        }
        for (path, bytes) in &files {
            digest.file(path, bytes);
        }
        digest.finish()
    }

    /// Writes the skill's files into `staging/<name>`, replacing what an earlier write left there, and returns that folder.
    /// The folder is only ever written from this host's rendered text and the embedded bytes.
    fn write_source(&self, staging: &Path) -> Result<PathBuf, PlacementError> {
        let folder = staging.join(self.name);
        if fs::symlink_metadata(&folder).is_ok() {
            if !is_plain_folder(&folder) {
                return Err(PlacementError::Unsupported {
                    path: folder,
                    reason: "it is not a plain folder",
                });
            }
            fs::remove_dir_all(&folder).map_err(|source| PlacementError::Io {
                message: "cannot clear the bundled skill",
                path: folder.clone(),
                source,
            })?;
        }
        for (path, bytes) in self.placed_files() {
            let target = folder.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|source| PlacementError::Io {
                    message: "cannot create the bundled skill",
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::write(&target, &bytes).map_err(|source| PlacementError::Io {
                message: "cannot write the bundled skill",
                path: target,
                source,
            })?;
        }
        Ok(folder)
    }
}

/// Where a bundled skill stands on this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundledState {
    /// MassOrca has not placed it.
    NotPlaced,
    /// The placed copies hold this build's text.
    Current,
    /// The placed copies hold another build's text; a refresh brings them up to date.
    Outdated,
}

/// A bundled skill's state, and the agents it is placed for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledStatus {
    pub skill: &'static BundledSkill,
    pub state: BundledState,
    pub agents: Vec<PlacementAgent>,
}

/// The state of one bundled skill, from the placement record. The caller holds the store's lock.
fn bundled_status_locked(
    store: &PlacementStore,
    skill: &'static BundledSkill,
) -> Result<BundledStatus, PlacementError> {
    let placed = load(store)?
        .into_iter()
        .find(|managed| managed.name == skill.name);
    let (state, agents) = match placed {
        None => (BundledState::NotPlaced, Vec::new()),
        Some(managed) => {
            let state = if managed.digest == skill.digest() {
                BundledState::Current
            } else {
                BundledState::Outdated
            };
            (state, managed.agents.iter().map(|row| row.agent).collect())
        }
    };
    Ok(BundledStatus {
        skill,
        state,
        agents,
    })
}

/// The state of one bundled skill, from the placement record. Recovers an interrupted write first.
pub fn bundled_status(
    home: &Path,
    store: &PlacementStore,
    skill: &'static BundledSkill,
) -> Result<BundledStatus, PlacementError> {
    let global = PlacementScope::Global;
    with_lock(
        store,
        Caller {
            root: home,
            scope: &global,
        },
        false,
        || bundled_status_locked(store, skill),
    )
}

/// The state of every bundled skill, in registry order. Recovers an interrupted write first.
pub fn bundled_statuses(
    home: &Path,
    store: &PlacementStore,
) -> Result<Vec<BundledStatus>, PlacementError> {
    let global = PlacementScope::Global;
    with_lock(
        store,
        Caller {
            root: home,
            scope: &global,
        },
        false,
        || {
            bundled_skills()
                .iter()
                .map(|skill| bundled_status_locked(store, skill))
                .collect()
        },
    )
}

/// The folder a bundled skill is written to before it is placed: beside the placement record in the profile.
pub fn bundled_staging(store: &PlacementStore) -> PathBuf {
    store
        .path()
        .parent()
        .unwrap_or(Path::new("."))
        .join("bundled")
}

/// The refusal for a host whose command reference was never set: a skill placed without it would name no command.
fn require_command_reference(staging: &Path) -> Result<(), PlacementError> {
    if command_reference().is_empty() {
        return Err(PlacementError::Unsupported {
            path: staging.to_path_buf(),
            reason: "this build has not set its command reference, so the bundled skill would name no command",
        });
    }
    Ok(())
}

/// Places a bundled skill for `agents`, from a folder written under `staging`.
pub fn install_bundled(
    home: &Path,
    store: &PlacementStore,
    staging: &Path,
    skill: &BundledSkill,
    agents: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    require_command_reference(staging)?;
    let global = PlacementScope::Global;
    with_lock(
        store,
        Caller {
            root: home,
            scope: &global,
        },
        true,
        || {
            let source = skill.write_source(staging)?;
            place_locked(
                home,
                &PlacementScope::Global,
                store,
                &source,
                agents,
                LinkMode::Prefer,
            )
        },
    )
}

/// Brings a placed bundled skill to this build's text. An outdated skill is removed and placed again for the agents it had;
/// when a copy the person changed keeps it, that removal is returned and nothing new is placed. A current skill is placed
/// again for its agents, which refills a folder that went missing and changes nothing else.
pub fn refresh_bundled(
    home: &Path,
    store: &PlacementStore,
    staging: &Path,
    skill: &'static BundledSkill,
) -> Result<PlacementReport, PlacementError> {
    let global = PlacementScope::Global;
    with_lock(
        store,
        Caller {
            root: home,
            scope: &global,
        },
        true,
        || refresh_locked(home, store, staging, skill),
    )
}

/// `refresh_bundled` under the store's lock. Its removal and its placement are one journaled write: an interrupted one is
/// finished by recovery, since the removed copies cannot be restored.
pub(super) fn refresh_locked(
    home: &Path,
    store: &PlacementStore,
    staging: &Path,
    skill: &'static BundledSkill,
) -> Result<PlacementReport, PlacementError> {
    require_command_reference(staging)?;
    let status = bundled_status_locked(store, skill)?;
    if status.state == BundledState::NotPlaced {
        return Err(PlacementError::NotPlaced(skill.name.to_owned()));
    }
    if status.agents.is_empty() {
        return Err(PlacementError::NoAgents);
    }
    let source = skill.write_source(staging)?;
    let scope = PlacementScope::Global;
    let removing = status
        .agents
        .iter()
        .map(|agent| agent.id().to_owned())
        .collect();
    let journal = Journal::new(
        Operation::Refresh,
        home,
        &scope,
        skill.name,
        &skill.digest(),
        removing,
    );
    let mut tx = Transaction::begin(store, journal)?;
    let mut skills = load(store)?;
    if status.state == BundledState::Outdated {
        sweep_staging_of(home, skill.name);
        let (rows, after) =
            remove_steps(&mut tx, home, &scope, skills, skill.name, &status.agents)?;
        if after
            .iter()
            .any(|managed| managed.name == skill.name && managed.scope == scope)
        {
            // Why: a copy the person changed keeps the old text, so nothing new is placed and the removal stands.
            tx.commit(&after)?;
            return Ok(PlacementReport {
                name: skill.name.to_owned(),
                canonical: canonical_path(home, skill.name),
                agents: rows,
            });
        }
        skills = after;
    }
    match place_within(&mut tx, home, &scope, &skills, &source, &status.agents) {
        Ok((report, intended)) => {
            tx.commit(&intended)?;
            Ok(report)
        }
        Err(error) => {
            // Why: the removal stands, since its copies are gone; only the new copies made so far are undone.
            tx.undo_placing()?;
            tx.commit(&skills)?;
            Err(error)
        }
    }
}
