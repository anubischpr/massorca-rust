//! Placing a skill for agent tools (SKL-02, as pv96 places it): one canonical copy at `.agents/skills/<name>`, then in each
//! chosen agent's folder an alias to that copy (a relative symlink on Unix, a junction on Windows), or a verified copy when
//! an alias is refused. Removal checks each placement by how it was made: an alias by its target, a copy by its digest. A
//! folder the user already has is never overwritten. The root is the home folder for a global placement, or a workspace's
//! root for a workspace placement (decision 0150); the same rules apply to both. Every write is journaled and runs under the
//! store's lock, and an interrupted one is recovered before any placement state is read (decision 0150, crash safety).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::placement_agents::PlacementAgent;
use super::placement_error::PlacementError;
use super::placement_journal::{Journal, Operation, Placing, Transaction, checkpoint};
use super::placement_link::{create_link, link_points_to, remove_link};
use super::placement_lock::{Caller, with_lock};
use super::placement_model::{
    AgentOutcome, LinkMode, ManagedAgent, ManagedSkill, Outcome, PlacementPreview, PlacementReport,
    PlacementScope, PlacementStore, Plan, PlannedAgent, SkipCause, Topology,
};
use super::placement_record::load;
use super::placement_tree::{
    identity_of, is_link, is_plain_folder, move_into_place, stage_copy, staging_name,
    sweep_staging, tree_digest,
};

/// What placing `source` in the global folders would do, and the refusals that would stop it. Writes nothing.
pub fn preview_placement(
    home: &Path,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
) -> Result<PlacementPreview, PlacementError> {
    preview_placement_in(home, &PlacementScope::Global, store, source, agents)
}

/// What placing `source` under `root` for `scope` would do. Recovers an interrupted write first; otherwise writes nothing.
pub fn preview_placement_in(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
) -> Result<PlacementPreview, PlacementError> {
    with_lock(store, Caller { root, scope }, false, || {
        let skills = load(store)?;
        let prepared = prepare(root, scope, &skills, source, agents)?;
        Ok(PlacementPreview {
            name: prepared.name,
            canonical: prepared.canonical,
            agents: prepared
                .slots
                .into_iter()
                .map(|slot| PlannedAgent {
                    agent: slot.agent,
                    path: slot.path,
                    plan: slot.plan,
                })
                .collect(),
        })
    })
}

/// Places `source` in the global folders, with links where the filesystem allows them, and copies elsewhere.
pub fn place_skill(
    home: &Path,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    place_skill_in(home, &PlacementScope::Global, store, source, agents)
}

/// Places `source` under `root` for `scope`, with links where the filesystem allows them, and copies elsewhere.
pub fn place_skill_in(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    place_skill_with_in(root, scope, store, source, agents, LinkMode::Prefer)
}

/// Places `source` in the global folders as the canonical copy and in each chosen agent's folder. A folder that cannot take
/// a link is copied and verified; one that cannot be placed is skipped and reported, and the canonical copy and the rest
/// stand.
pub fn place_skill_with(
    home: &Path,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
    links: LinkMode,
) -> Result<PlacementReport, PlacementError> {
    place_skill_with_in(home, &PlacementScope::Global, store, source, agents, links)
}

/// Places `source` under `root` for `scope`; see [`place_skill_with`].
pub fn place_skill_with_in(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
    links: LinkMode,
) -> Result<PlacementReport, PlacementError> {
    with_lock(store, Caller { root, scope }, true, || {
        place_locked(root, scope, store, source, agents, links)
    })
}

/// Places `source` under `root` for `scope`. The caller holds the store's lock, which recovery has run under.
pub(super) fn place_locked(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    source: &Path,
    agents: &[PlacementAgent],
    links: LinkMode,
) -> Result<PlacementReport, PlacementError> {
    let skills = load(store)?;
    let prepared = prepare(root, scope, &skills, source, agents)?;
    let journal = Journal::new(
        Operation::Place,
        root,
        scope,
        &prepared.name,
        &prepared.digest,
        Vec::new(),
    )
    .with_placing(placing_of(&prepared));
    let mut tx = Transaction::begin(store, journal)?;
    sweep_staging_of(root, &prepared.name);
    match place_steps(&mut tx, &prepared, source, links) {
        Ok(rows) => {
            let intended = record_after_placement(skills, scope, &prepared, &rows);
            tx.commit(&intended)?;
            Ok(PlacementReport {
                name: prepared.name,
                canonical: prepared.canonical,
                agents: rows,
            })
        }
        Err(error) => {
            // Why: when the undo fails too, the journal stays for recovery to finish.
            let _ = tx.abandon();
            Err(error)
        }
    }
}

/// Places `source` as one step of a journaled write whose removals are already made (a refresh). The caller commits the
/// record that comes back, or undoes the placement and commits `skills` when this fails.
pub(super) fn place_within(
    tx: &mut Transaction<'_>,
    root: &Path,
    scope: &PlacementScope,
    skills: &[ManagedSkill],
    source: &Path,
    agents: &[PlacementAgent],
) -> Result<(PlacementReport, Vec<ManagedSkill>), PlacementError> {
    let prepared = prepare(root, scope, skills, source, agents)?;
    tx.plan_placing(placing_of(&prepared))?;
    sweep_staging_of(root, &prepared.name);
    let rows = place_steps(tx, &prepared, source, LinkMode::Prefer)?;
    let intended = record_after_placement(skills.to_vec(), scope, &prepared, &rows);
    Ok((
        PlacementReport {
            name: prepared.name,
            canonical: prepared.canonical,
            agents: rows,
        },
        intended,
    ))
}

/// Makes the changes of a placement, each recorded as it completes, and returns what happened for each agent.
fn place_steps(
    tx: &mut Transaction<'_>,
    prepared: &Prepared,
    source: &Path,
    links: LinkMode,
) -> Result<Vec<AgentOutcome>, PlacementError> {
    if let Some(staging) = &prepared.canonical_staging {
        checkpoint("canonical");
        let staged = staged_beside(&prepared.canonical, staging);
        let identity = stage_copy(source, &staged)?;
        // Why: the identity is journaled before the move, so a crash after the move is undone by it, never left behind.
        tx.record_created(None, "canonical".to_owned(), identity)?;
        move_into_place(&staged, &prepared.canonical)?;
        checkpoint("moved:canonical");
        if tree_digest(&prepared.canonical).ok().as_deref() != Some(prepared.digest.as_str()) {
            // Why: the copy is ours and does not match the skill, so it is removed through a tombstone, never half-deleted.
            tx.discard_created(None, &prepared.canonical, identity)?;
            return Err(PlacementError::Io {
                message: "the copy does not match the skill",
                path: prepared.canonical.clone(),
                source: io::Error::from(io::ErrorKind::InvalidData),
            });
        }
    }
    let mut rows = Vec::with_capacity(prepared.slots.len());
    for slot in &prepared.slots {
        let outcome = match (&slot.plan, &slot.path, &slot.staging) {
            (Plan::Create, Some(path), Some(staging)) => {
                place_one(tx, prepared, slot.agent, path, staging, source, links)?
            }
            _ => settled(slot),
        };
        rows.push(AgentOutcome {
            agent: slot.agent,
            path: slot.path.clone(),
            outcome,
        });
    }
    Ok(rows)
}

/// The outcome of an agent that needs no change: it reads the canonical copy, or its folder is placed or skipped already.
/// A folder to create always carries its staging name (see `prepare`), so `Create` here means no folder of its own.
fn settled(slot: &Slot) -> Outcome {
    match &slot.plan {
        Plan::Canonical | Plan::Create => Outcome::Canonical,
        Plan::AlreadyPlaced(topology) => Outcome::AlreadyPlaced(*topology),
        Plan::Skipped(cause) => Outcome::Skipped(cause.clone()),
    }
}

/// The record once a placement has made its changes: the skill with the agents that now hold it, the other skills unchanged.
fn record_after_placement(
    mut skills: Vec<ManagedSkill>,
    scope: &PlacementScope,
    prepared: &Prepared,
    rows: &[AgentOutcome],
) -> Vec<ManagedSkill> {
    let previous = skills
        .iter()
        .position(|skill| skill.name == prepared.name && skill.scope == *scope)
        .map(|index| skills.remove(index))
        .map_or_else(Vec::new, |skill| skill.agents);
    let mut agents_now: Vec<ManagedAgent> = previous
        .into_iter()
        .filter(|kept| {
            rows.iter().any(|row| {
                row.agent == kept.agent && row.outcome == Outcome::Skipped(SkipCause::Modified)
            }) || !rows.iter().any(|row| row.agent == kept.agent)
        })
        .collect();
    for row in rows {
        if let Some(topology) = placed_topology(&row.outcome) {
            agents_now.push(ManagedAgent {
                agent: row.agent,
                path: row.path.clone(),
                topology,
            });
        }
    }
    skills.push(ManagedSkill {
        name: prepared.name.clone(),
        scope: scope.clone(),
        canonical: prepared.canonical.clone(),
        digest: prepared.digest.clone(),
        agents: agents_now,
    });
    skills
}

/// Removes the global MassOrca placements of `name` for `agents`; see [`unplace_skill_in`].
pub fn unplace_skill(
    home: &Path,
    store: &PlacementStore,
    name: &str,
    agents: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    unplace_skill_in(home, &PlacementScope::Global, store, name, agents)
}

/// Removes the MassOrca placements of `name` for `scope` under `root`, for `agents`; an empty list means every agent MassOrca
/// placed for. A link is removed as a link, never through to the canonical copy; a copy the user changed is kept and
/// reported. The canonical copy goes once no placement in the same scope depends on it.
pub fn unplace_skill_in(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    name: &str,
    agents: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    with_lock(store, Caller { root, scope }, true, || {
        unplace_locked(root, scope, store, name, agents)
    })
}

/// Removes the placements of `name` for `agents`, as [`unplace_skill_in`]. The caller holds the store's lock.
pub(super) fn unplace_locked(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    name: &str,
    agents: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    let skills = load(store)?;
    let skill = skills
        .iter()
        .find(|skill| skill.name == name && skill.scope == *scope)
        .ok_or_else(|| PlacementError::NotPlaced(name.to_owned()))?;
    let wanted: Vec<PlacementAgent> = if agents.is_empty() {
        skill.agents.iter().map(|row| row.agent).collect()
    } else {
        agents.to_vec()
    };
    let removing = wanted.iter().map(|agent| agent.id().to_owned()).collect();
    let journal = Journal::new(
        Operation::Unplace,
        root,
        scope,
        name,
        &skill.digest,
        removing,
    );
    let mut tx = Transaction::begin(store, journal)?;
    sweep_staging_of(root, name);
    // Why: a removal cannot be undone, so a failure here leaves the journal for recovery to finish.
    let (rows, intended) = remove_steps(&mut tx, root, scope, skills, name, &wanted)?;
    tx.commit(&intended)?;
    Ok(PlacementReport {
        name: name.to_owned(),
        canonical: canonical_path(root, name),
        agents: rows,
    })
}

/// Adds `add` agents to a placed skill and drops `drop` agents, in one scope under `root`. The canonical copy is what an
/// added folder is placed from, so no discovered skill is needed. Adding creates only the new agents' folders; dropping
/// removes only their copies, and the canonical copy stays while another agent still reaches it.
pub fn switch_agents_in(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    name: &str,
    add: &[PlacementAgent],
    drop: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    with_lock(store, Caller { root, scope }, true, || {
        switch_locked(root, scope, store, name, add, drop)
    })
}

fn switch_locked(
    root: &Path,
    scope: &PlacementScope,
    store: &PlacementStore,
    name: &str,
    add: &[PlacementAgent],
    drop: &[PlacementAgent],
) -> Result<PlacementReport, PlacementError> {
    let placed = load(store)?
        .iter()
        .any(|skill| skill.name == name && skill.scope == *scope);
    if !placed {
        return Err(PlacementError::NotPlaced(name.to_owned()));
    }
    let canonical = canonical_path(root, name);
    let mut rows = Vec::new();
    if !add.is_empty() {
        let added = place_locked(root, scope, store, &canonical, add, LinkMode::Prefer)?;
        rows.extend(added.agents);
    }
    if !drop.is_empty() {
        let dropped = unplace_locked(root, scope, store, name, drop)?;
        rows.extend(dropped.agents);
    }
    Ok(PlacementReport {
        name: name.to_owned(),
        canonical,
        agents: rows,
    })
}

/// Removes `name`'s placements for `wanted`, each recorded as it completes, and the canonical copy once nothing reaches it.
/// Returns what happened for each agent and the record that results.
pub(super) fn remove_steps(
    tx: &mut Transaction<'_>,
    root: &Path,
    scope: &PlacementScope,
    mut skills: Vec<ManagedSkill>,
    name: &str,
    wanted: &[PlacementAgent],
) -> Result<(Vec<AgentOutcome>, Vec<ManagedSkill>), PlacementError> {
    let index = skills
        .iter()
        .position(|skill| skill.name == name && skill.scope == *scope)
        .ok_or_else(|| PlacementError::NotPlaced(name.to_owned()))?;
    let mut skill = skills.remove(index);
    let canonical = canonical_path(root, name);
    let mut rows = Vec::new();
    let mut kept = Vec::new();
    for row in std::mem::take(&mut skill.agents) {
        if !wanted.contains(&row.agent) {
            kept.push(row);
            continue;
        }
        let expected = agent_folder(root, row.agent, name);
        // Why: the record never names what is deleted; only the folder this agent reads can go.
        let outcome = if row.path != expected {
            Outcome::Skipped(SkipCause::Modified)
        } else {
            match expected.as_deref() {
                // A canonical row is settled once the canonical copy's fate is known.
                None => Outcome::Removed,
                Some(path) => {
                    let step = format!("remove:{}", row.agent.id());
                    checkpoint(&step);
                    let removal = remove_placement(
                        tx,
                        Some(row.agent.id()),
                        path,
                        row.topology,
                        &skill.digest,
                        &canonical,
                    );
                    tx.complete(step)?;
                    removal_outcome(&removal)
                }
            }
        };
        if matches!(outcome, Outcome::Skipped(_)) {
            kept.push(row.clone());
        }
        rows.push(AgentOutcome {
            agent: row.agent,
            path: row.path,
            outcome,
        });
    }

    // Why: the canonical copy goes only when nothing still reaches it, so no alias is left dangling.
    let canonical_removal = if kept.is_empty() {
        checkpoint("remove:canonical");
        let removal = remove_copy(tx, None, &canonical, &skill.digest);
        tx.complete("remove:canonical".to_owned())?;
        Some(removal)
    } else {
        None
    };
    for row in &mut rows {
        if row.path.is_none() && row.outcome == Outcome::Removed {
            row.outcome = match &canonical_removal {
                None => Outcome::Canonical,
                Some(removal) => removal_outcome(removal),
            };
            if matches!(row.outcome, Outcome::Skipped(_)) {
                kept.push(ManagedAgent {
                    agent: row.agent,
                    path: None,
                    topology: Topology::Canonical,
                });
            }
        }
    }
    let canonical_gone = matches!(canonical_removal, Some(Removal::Gone | Removal::Removed));
    if !canonical_gone {
        skill.agents = kept;
        skills.push(skill);
    }
    Ok((rows, skills))
}

/// The skills MassOrca placed, as recorded, in every scope, for the folder `home`. Recovers an interrupted write first.
pub fn managed_placements(
    home: &Path,
    store: &PlacementStore,
) -> Result<Vec<ManagedSkill>, PlacementError> {
    let global = PlacementScope::Global;
    with_lock(
        store,
        Caller {
            root: home,
            scope: &global,
        },
        false,
        || load(store),
    )
}

/// Recovers an interrupted placement write for the folder `home`, if one was left (decision 0150). The service runs this at
/// start, so no placement state is read before it.
pub fn recover_placements(home: &Path, store: &PlacementStore) -> Result<(), PlacementError> {
    let global = PlacementScope::Global;
    with_lock(
        store,
        Caller {
            root: home,
            scope: &global,
        },
        false,
        || Ok(()),
    )
}

/// The checks and per-agent plan that placing `source` needs. Refusals come out here, before anything is written.
struct Prepared {
    name: String,
    digest: String,
    canonical: PathBuf,
    /// The staging name of the canonical copy, when placing creates it.
    canonical_staging: Option<String>,
    slots: Vec<Slot>,
}

struct Slot {
    agent: PlacementAgent,
    path: Option<PathBuf>,
    plan: Plan,
    /// The staging name of the copy this slot makes, when it makes one.
    staging: Option<String>,
}

/// What a placement creates, for the journal: the agent folders it makes and the canonical copy when it makes that.
fn placing_of(prepared: &Prepared) -> Placing {
    Placing::new(
        prepared
            .slots
            .iter()
            .filter(|slot| slot.staging.is_some())
            .map(|slot| slot.agent.id().to_owned())
            .collect(),
        prepared.canonical_staging.clone(),
        prepared
            .slots
            .iter()
            .filter_map(|slot| Some((slot.agent.id().to_owned(), slot.staging.clone()?)))
            .collect(),
    )
}

fn prepare(
    root: &Path,
    scope: &PlacementScope,
    skills: &[ManagedSkill],
    source: &Path,
    agents: &[PlacementAgent],
) -> Result<Prepared, PlacementError> {
    let mut wanted: Vec<PlacementAgent> = Vec::new();
    for agent in agents {
        if !wanted.contains(agent) {
            wanted.push(*agent);
        }
    }
    if wanted.is_empty() {
        return Err(PlacementError::NoAgents);
    }
    let name = source_name(source)?;
    let digest = tree_digest(source)?;
    let recorded = skills
        .iter()
        .find(|skill| skill.name == name && skill.scope == *scope);
    if recorded.is_some_and(|skill| skill.digest != digest) {
        return Err(PlacementError::ContentChanged(name));
    }

    let canonical = canonical_path(root, &name);
    let canonical_managed = if fs::symlink_metadata(&canonical).is_ok() {
        // A record whose digest equals `digest` (checked above) and a canonical copy that still matches it.
        let ours =
            recorded.is_some() && tree_digest(&canonical).ok().as_deref() == Some(digest.as_str());
        if !ours {
            return Err(PlacementError::NameTaken(name, canonical));
        }
        true
    } else {
        false
    };

    let slots = wanted
        .into_iter()
        .map(|agent| match agent_folder(root, agent, &name) {
            None => Slot {
                agent,
                path: None,
                plan: Plan::Canonical,
                staging: None,
            },
            Some(path) => {
                let plan = agent_plan(&path, agent, recorded, &digest, &canonical);
                let staging = (plan == Plan::Create).then(|| staging_name(&path));
                Slot {
                    agent,
                    path: Some(path),
                    plan,
                    staging,
                }
            }
        })
        .collect();
    Ok(Prepared {
        name,
        digest,
        canonical_staging: (!canonical_managed).then(|| staging_name(&canonical)),
        canonical,
        slots,
    })
}

/// What one agent's folder needs: nothing when it still holds the placement MassOrca made, a placement when it is
/// missing, and a skip when the user owns it or changed MassOrca's placement.
fn agent_plan(
    path: &Path,
    agent: PlacementAgent,
    recorded: Option<&ManagedSkill>,
    digest: &str,
    canonical: &Path,
) -> Plan {
    if fs::symlink_metadata(path).is_err() {
        return Plan::Create;
    }
    let row = recorded.and_then(|skill| {
        skill
            .agents
            .iter()
            .find(|row| row.agent == agent && row.path.as_deref() == Some(path))
    });
    let Some(row) = row else {
        return Plan::Skipped(SkipCause::Existing);
    };
    let intact = match row.topology {
        Topology::Alias => link_points_to(path, canonical),
        Topology::Copy | Topology::Canonical => tree_digest(path).ok().as_deref() == Some(digest),
    };
    if intact {
        Plan::AlreadyPlaced(row.topology)
    } else {
        Plan::Skipped(SkipCause::Modified)
    }
}

/// Places one missing folder: a link when links are preferred and the filesystem takes one, else a copy that must match the
/// source's digest before it counts. Each object is journaled with its identity before it is moved into place.
fn place_one(
    tx: &mut Transaction<'_>,
    prepared: &Prepared,
    agent: PlacementAgent,
    path: &Path,
    staging: &str,
    source: &Path,
    links: LinkMode,
) -> Result<Outcome, PlacementError> {
    let owner = agent.id();
    let step = format!("agent:{owner}");
    checkpoint(&step);
    let staged = staged_beside(path, staging);
    if links == LinkMode::Prefer {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if create_link(&prepared.canonical, &staged).is_ok() {
            tx.record_created(Some(owner), step.clone(), identity_of(&staged))?;
            if move_link_into_place(&staged, path).is_ok() {
                checkpoint(&format!("moved:{owner}"));
                return Ok(Outcome::Placed(Topology::Alias));
            }
        }
    }
    match stage_copy(source, &staged) {
        Ok(identity) => {
            tx.record_created(Some(owner), step.clone(), identity)?;
            if move_into_place(&staged, path).is_err() {
                return Ok(Outcome::Skipped(SkipCause::CopyFailed));
            }
            checkpoint(&format!("moved:{owner}"));
            if tree_digest(path).ok().as_deref() == Some(prepared.digest.as_str()) {
                return Ok(Outcome::Placed(Topology::Copy));
            }
            // Why: the copy is ours and does not match the skill, so it is removed through a tombstone.
            tx.discard_created(Some(owner), path, identity)?;
            Ok(Outcome::Skipped(SkipCause::CopyFailed))
        }
        Err(_) => {
            tx.complete(step)?;
            Ok(Outcome::Skipped(SkipCause::CopyFailed))
        }
    }
}

/// The name a folder or link is staged under beside `path`, before it is moved into place.
fn staged_beside(path: &Path, staging: &str) -> PathBuf {
    path.parent().unwrap_or(Path::new(".")).join(staging)
}

/// Renames a staged link into place. A target that exists is never replaced; a failed move removes the staged link.
fn move_link_into_place(staged: &Path, path: &Path) -> io::Result<()> {
    let moved = if fs::symlink_metadata(path).is_ok() {
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    } else {
        fs::rename(staged, path)
    };
    if moved.is_err() {
        let _ = remove_link(staged);
    }
    moved
}

fn placed_topology(outcome: &Outcome) -> Option<Topology> {
    match outcome {
        Outcome::Canonical => Some(Topology::Canonical),
        Outcome::Placed(topology) | Outcome::AlreadyPlaced(topology) => Some(*topology),
        Outcome::Removed | Outcome::Skipped(_) => None,
    }
}

/// What a removal of one folder or the canonical copy did.
pub(super) enum Removal {
    Gone,
    Removed,
    Modified,
    Failed,
}

fn removal_outcome(removal: &Removal) -> Outcome {
    match removal {
        Removal::Gone | Removal::Removed => Outcome::Removed,
        Removal::Modified => Outcome::Skipped(SkipCause::Modified),
        Removal::Failed => Outcome::Skipped(SkipCause::CopyFailed),
    }
}

/// Removes one placement by how it was made: an alias only while it still points at the canonical copy, and it is removed
/// as a link; a copy only while its digest still matches, and through a tombstone. `path` is the agent's own folder, never
/// one the record names.
pub(super) fn remove_placement(
    tx: &mut Transaction<'_>,
    owner: Option<&str>,
    path: &Path,
    topology: Topology,
    digest: &str,
    canonical: &Path,
) -> Removal {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Removal::Gone;
    };
    match topology {
        Topology::Alias => {
            if is_link(&meta) && link_points_to(path, canonical) {
                match remove_link(path) {
                    Ok(()) => Removal::Removed,
                    Err(_) => Removal::Failed,
                }
            } else {
                Removal::Modified
            }
        }
        Topology::Copy | Topology::Canonical => remove_copy(tx, owner, path, digest),
    }
}

/// Removes a copy when it is still a plain folder with the recorded digest, moving it aside through a tombstone first.
pub(super) fn remove_copy(
    tx: &mut Transaction<'_>,
    owner: Option<&str>,
    path: &Path,
    digest: &str,
) -> Removal {
    if fs::symlink_metadata(path).is_err() {
        return Removal::Gone;
    }
    if !is_plain_folder(path) || tree_digest(path).ok().as_deref() != Some(digest) {
        return Removal::Modified;
    }
    match tx.retire(owner, path, identity_of(path)) {
        Ok(()) => Removal::Removed,
        Err(_) => Removal::Failed,
    }
}

fn source_name(source: &Path) -> Result<String, PlacementError> {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    if valid_name(&name) {
        Ok(name)
    } else {
        Err(PlacementError::InvalidName(name))
    }
}

/// One to 64 lowercase ASCII letters, digits or hyphens, starting with a letter or digit.
pub(super) fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= 64
        && bytes
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// The canonical copy of the skill `name` under `root`.
pub(super) fn canonical_path(root: &Path, name: &str) -> PathBuf {
    root.join(".agents").join("skills").join(name)
}

/// The folder an agent reads the skill `name` from under `root`, or `None` when it reads the canonical root instead.
pub(super) fn agent_folder(root: &Path, agent: PlacementAgent, name: &str) -> Option<PathBuf> {
    agent.home_folder().map(|segments| {
        segments
            .iter()
            .fold(root.to_path_buf(), |dir, part| dir.join(part))
            .join(name)
    })
}

/// Removes the staging folders a crash left for the skill `name` under `root`, once they are stale (decision 0150).
pub(super) fn sweep_staging_of(root: &Path, name: &str) {
    for folder in skill_folders(root) {
        sweep_staging(&folder, name);
    }
}

/// The folders a placement of any skill can write into under `root`: the canonical root and each agent's own folder.
fn skill_folders(root: &Path) -> Vec<PathBuf> {
    let mut folders = vec![root.join(".agents").join("skills")];
    for agent in PlacementAgent::ALL {
        if let Some(segments) = agent.home_folder() {
            folders.push(
                segments
                    .iter()
                    .fold(root.to_path_buf(), |dir, part| dir.join(part)),
            );
        }
    }
    folders
}
