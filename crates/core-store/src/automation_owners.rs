//! Automation owners (AUTO-08): the host each automation belongs to, this service's host id, and the SSH targets an
//! owner may name. Classification is one pass that writes only what changed, so running it again changes nothing.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::error::StoreError;
use crate::store::Store;

/// How an automation's owner is classified, as stored.
pub mod automation_owner_state {
    /// Its owner is known and current: it may run.
    pub const OWNED: &str = "owned";
    /// Its host is gone or changed: it never runs until adopted again.
    pub const ORPHAN: &str = "orphan";
    /// Its owner fields contradict each other: it never runs.
    pub const AMBIGUOUS: &str = "ambiguous";
}

/// Why an automation is not owned, as stored.
pub mod automation_owner_reason {
    /// The SSH target it names is not registered.
    pub const SSH_TARGET_REMOVED: &str = "ssh_target_removed";
    /// The SSH target was registered again under the same id after the owner was captured.
    pub const SSH_GENERATION_CHANGED: &str = "ssh_generation_changed";
    /// Its project lives on this host while its owner is an SSH target.
    pub const WORKSPACE_SPANS_HOSTS: &str = "workspace_spans_hosts";
    /// Its owner fields contradict each other.
    pub const OWNER_AMBIGUOUS: &str = "owner_ambiguous";
    /// Its owner is an SSH target, and this service cannot run anything there yet (AUTO-09).
    pub const SSH_RUNS_UNAVAILABLE: &str = "ssh_runs_unavailable";
}

const THIS_HOST: &str = "this_host";
const SSH: &str = "ssh";

/// The host selector of an owner. `generation` is the SSH target's registration it was captured at; `None` was captured
/// before generations and is stamped by the next classification while the target is registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerHost {
    ThisHost,
    Ssh {
        target: String,
        generation: Option<i64>,
    },
    /// Fields no selector explains, such as an SSH kind without a target or a kind another build wrote.
    Unrecognised {
        kind: String,
    },
}

/// One row of `automation_owners`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationOwnerRow {
    pub automation_id: String,
    pub host: OwnerHost,
    /// Raised each time the owner changes or is adopted again; clients echo it.
    pub revision: i64,
    /// One of [`automation_owner_state`].
    pub state: String,
    /// One of [`automation_owner_reason`], when not owned.
    pub reason: Option<String>,
}

/// One registered or removed SSH target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTargetRow {
    pub id: String,
    pub generation: i64,
    pub registered: bool,
}

struct StoredOwner {
    host_kind: String,
    ssh_target: Option<String>,
    ssh_generation: Option<i64>,
    revision: i64,
    state: String,
    reason: Option<String>,
}

fn host_of(kind: &str, target: Option<String>, generation: Option<i64>) -> OwnerHost {
    match (kind, target) {
        (THIS_HOST, None) => OwnerHost::ThisHost,
        (SSH, Some(target)) => OwnerHost::Ssh { target, generation },
        (kind, _) => OwnerHost::Unrecognised {
            kind: kind.to_owned(),
        },
    }
}

fn owner_from_row(row: &Row<'_>) -> rusqlite::Result<AutomationOwnerRow> {
    let kind: String = row.get("host_kind")?;
    Ok(AutomationOwnerRow {
        automation_id: row.get("automation_id")?,
        host: host_of(&kind, row.get("ssh_target")?, row.get("ssh_generation")?),
        revision: row.get("revision")?,
        state: row.get("state")?,
        reason: row.get("reason")?,
    })
}

const SELECT_OWNERS: &str = "SELECT automation_id, host_kind, ssh_target, ssh_generation, revision, state, reason FROM automation_owners";

/// The owner a new automation gets: this host, current.
pub(crate) fn insert_owned(connection: &Connection, automation_id: &str) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO automation_owners (automation_id, host_kind, revision, state) VALUES (?1, ?2, 1, ?3)",
        params![automation_id, THIS_HOST, automation_owner_state::OWNED],
    )?;
    Ok(())
}

/// The ids of the automations that may run.
pub(crate) fn owned_ids(connection: &Connection) -> Result<HashSet<String>, StoreError> {
    let mut statement =
        connection.prepare("SELECT automation_id FROM automation_owners WHERE state = ?1")?;
    let ids = statement
        .query_map([automation_owner_state::OWNED], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// What one owner should be: its stamped generation and revision, its state and its reason.
fn classify(
    stored: Option<&StoredOwner>,
    targets: &HashMap<String, SshTargetRow>,
    has_place: bool,
) -> StoredOwner {
    let Some(stored) = stored else {
        // Stored before owners: adopted as this host's.
        return StoredOwner {
            host_kind: THIS_HOST.to_owned(),
            ssh_target: None,
            ssh_generation: None,
            revision: 1,
            state: automation_owner_state::OWNED.to_owned(),
            reason: None,
        };
    };
    let mut next = StoredOwner {
        host_kind: stored.host_kind.clone(),
        ssh_target: stored.ssh_target.clone(),
        ssh_generation: stored.ssh_generation,
        revision: stored.revision,
        state: automation_owner_state::OWNED.to_owned(),
        reason: None,
    };
    let orphan = |mut owner: StoredOwner, state: &str, reason: &str| {
        owner.state = state.to_owned();
        owner.reason = Some(reason.to_owned());
        owner
    };
    match host_of(
        &stored.host_kind,
        stored.ssh_target.clone(),
        stored.ssh_generation,
    ) {
        OwnerHost::ThisHost => next,
        OwnerHost::Unrecognised { .. } => orphan(
            next,
            automation_owner_state::AMBIGUOUS,
            automation_owner_reason::OWNER_AMBIGUOUS,
        ),
        OwnerHost::Ssh { target, generation } => {
            let live = targets.get(&target).filter(|target| target.registered);
            let Some(live) = live else {
                return orphan(
                    next,
                    automation_owner_state::ORPHAN,
                    automation_owner_reason::SSH_TARGET_REMOVED,
                );
            };
            match generation {
                None => {
                    next.ssh_generation = Some(live.generation);
                    next.revision += 1;
                }
                Some(generation) if generation != live.generation => {
                    return orphan(
                        next,
                        automation_owner_state::ORPHAN,
                        automation_owner_reason::SSH_GENERATION_CHANGED,
                    );
                }
                Some(_) => {}
            }
            // Until AUTO-09 nothing runs on an SSH target, so no SSH owner is runnable here. Projects live on this host,
            // so one with a project or a destination would also run across two hosts.
            let reason = if has_place {
                automation_owner_reason::WORKSPACE_SPANS_HOSTS
            } else {
                automation_owner_reason::SSH_RUNS_UNAVAILABLE
            };
            orphan(next, automation_owner_state::ORPHAN, reason)
        }
    }
}

fn same(a: &StoredOwner, b: &StoredOwner) -> bool {
    a.host_kind == b.host_kind
        && a.ssh_target == b.ssh_target
        && a.ssh_generation == b.ssh_generation
        && a.revision == b.revision
        && a.state == b.state
        && a.reason == b.reason
}

/// Classifies every automation's owner, inserting the missing ones; returns how many rows it wrote.
pub(crate) fn classify_all(connection: &Connection) -> Result<usize, StoreError> {
    let targets: HashMap<String, SshTargetRow> = {
        let mut statement =
            connection.prepare("SELECT id, generation, registered FROM ssh_targets")?;
        statement
            .query_map([], |row| {
                Ok(SshTargetRow {
                    id: row.get(0)?,
                    generation: row.get(1)?,
                    registered: row.get::<_, i64>(2)? != 0,
                })
            })?
            .map(|target| target.map(|target| (target.id.clone(), target)))
            .collect::<rusqlite::Result<_>>()?
    };
    let mut statement = connection.prepare(
        "SELECT a.id, a.project_id IS NOT NULL OR a.destination_workspace_id IS NOT NULL, o.host_kind, o.ssh_target, \
         o.ssh_generation, o.revision, o.state, o.reason \
         FROM automations a LEFT JOIN automation_owners o ON o.automation_id = a.id",
    )?;
    let rows = statement
        .query_map([], |row| {
            let kind: Option<String> = row.get(2)?;
            let stored = match kind {
                Some(host_kind) => Some(StoredOwner {
                    host_kind,
                    ssh_target: row.get(3)?,
                    ssh_generation: row.get(4)?,
                    revision: row.get(5)?,
                    state: row.get(6)?,
                    reason: row.get(7)?,
                }),
                None => None,
            };
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, stored))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut written = 0;
    for (id, has_place, stored) in rows {
        let next = classify(stored.as_ref(), &targets, has_place);
        if stored.as_ref().is_some_and(|stored| same(stored, &next)) {
            continue;
        }
        connection.execute(
            "INSERT INTO automation_owners (automation_id, host_kind, ssh_target, ssh_generation, revision, state, reason) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (automation_id) DO UPDATE SET host_kind = ?2, \
             ssh_target = ?3, ssh_generation = ?4, revision = ?5, state = ?6, reason = ?7",
            params![
                id,
                next.host_kind,
                next.ssh_target,
                next.ssh_generation,
                next.revision,
                next.state,
                next.reason
            ],
        )?;
        written += 1;
    }
    Ok(written)
}

impl Store {
    /// This service's host id: created with the store, the same on every open.
    pub fn service_host_id(&self) -> Result<String, StoreError> {
        Ok(self
            .lock()
            .query_row("SELECT host_id FROM service_host WHERE id = 1", [], |row| {
                row.get(0)
            })?)
    }

    /// Removes an automation's owner row, as a store from before AUTO-08 had none. For tests only.
    #[cfg(feature = "test-support")]
    pub fn delete_automation_owner_row(&self, automation_id: &str) -> Result<bool, StoreError> {
        let removed = self.lock().execute(
            "DELETE FROM automation_owners WHERE automation_id = ?1",
            [automation_id],
        )?;
        Ok(removed > 0)
    }

    pub fn automation_owner(
        &self,
        automation_id: &str,
    ) -> Result<Option<AutomationOwnerRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_OWNERS} WHERE automation_id = ?1"),
            [automation_id],
            owner_from_row,
        )
    }

    /// Every automation's owner.
    pub fn automation_owners(&self) -> Result<Vec<AutomationOwnerRow>, StoreError> {
        self.query_all(SELECT_OWNERS, [], owner_from_row)
    }

    /// Classifies every automation's owner (the load pass): stamps the generation of live SSH targets on owners
    /// captured before generations, and marks each automation owned, orphan or ambiguous. Returns the rows written; a
    /// second pass writes none.
    pub fn classify_automation_owners(&self) -> Result<usize, StoreError> {
        let mut connection = self.lock();
        // Immediate: a read upgraded to a write skips the busy handler and fails at once when another writer holds it.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let written = classify_all(&transaction)?;
        transaction.commit()?;
        Ok(written)
    }

    /// Gives an automation a new owner host and classifies it. A different host raises the revision. Returns `false`
    /// when no such automation exists.
    pub fn set_automation_owner(
        &self,
        automation_id: &str,
        host: &OwnerHost,
    ) -> Result<bool, StoreError> {
        let (kind, target, generation) = match host {
            OwnerHost::ThisHost => (THIS_HOST.to_owned(), None, None),
            OwnerHost::Ssh { target, generation } => {
                (SSH.to_owned(), Some(target.clone()), *generation)
            }
            OwnerHost::Unrecognised { kind } => (kind.clone(), None, None),
        };
        let mut connection = self.lock();
        // Immediate: a read upgraded to a write skips the busy handler and fails at once when another writer holds it.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE automation_owners SET host_kind = ?2, ssh_target = ?3, ssh_generation = ?4, revision = revision + 1 \
             WHERE automation_id = ?1 AND (host_kind IS NOT ?2 OR ssh_target IS NOT ?3 OR ssh_generation IS NOT ?4)",
            params![automation_id, kind, target, generation],
        )?;
        let exists = changed > 0
            || transaction
                .query_row(
                    "SELECT 1 FROM automation_owners WHERE automation_id = ?1",
                    [automation_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
        classify_all(&transaction)?;
        transaction.commit()?;
        Ok(exists)
    }
}
