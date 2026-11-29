//! SSH targets an automation owner may name (AUTO-08): their registration generation, and re-adoption when a removed
//! target is registered again under the same id. Registering one from a client belongs to AUTO-09.

use rusqlite::{TransactionBehavior, params};

use crate::automation_owners::{SshTargetRow, classify_all};
use crate::error::StoreError;
use crate::store::Store;

const SSH: &str = "ssh";

impl Store {
    pub fn ssh_target(&self, id: &str) -> Result<Option<SshTargetRow>, StoreError> {
        self.query_optional(
            "SELECT id, generation, registered FROM ssh_targets WHERE id = ?1",
            [id],
            |row| {
                Ok(SshTargetRow {
                    id: row.get(0)?,
                    generation: row.get(1)?,
                    registered: row.get::<_, i64>(2)? != 0,
                })
            },
        )
    }

    /// Registers an SSH target and returns its generation. A removed target registered again under the same id gets
    /// the next generation, and the automations captured at an older one are re-adopted: their generation is rewritten
    /// and their revision raised. A target that is already registered keeps its generation and adopts nothing, so an
    /// owner captured at a stale generation stays an orphan.
    pub fn register_ssh_target(&self, id: &str, now: i64) -> Result<i64, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let moved = transaction.execute(
            "INSERT INTO ssh_targets (id, generation, registered, updated_at) VALUES (?1, 1, 1, ?2) \
             ON CONFLICT (id) DO UPDATE SET generation = generation + 1, registered = 1, updated_at = ?2 \
             WHERE registered = 0",
            params![id, now],
        )?;
        let generation: i64 = transaction.query_row(
            "SELECT generation FROM ssh_targets WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        // Only a register that moved the generation (a new or a removed target) re-adopts.
        if moved > 0 {
            transaction.execute(
                "UPDATE automation_owners SET ssh_generation = ?2, revision = revision + 1 \
                 WHERE host_kind = ?3 AND ssh_target = ?1 AND ssh_generation < ?2",
                params![id, generation, SSH],
            )?;
        }
        classify_all(&transaction)?;
        transaction.commit()?;
        Ok(generation)
    }

    /// Marks an SSH target removed, which makes its automations orphans. Returns `false` when it was not registered.
    pub fn remove_ssh_target(&self, id: &str, now: i64) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE ssh_targets SET registered = 0, updated_at = ?2 WHERE id = ?1 AND registered = 1",
            params![id, now],
        )?;
        classify_all(&transaction)?;
        transaction.commit()?;
        Ok(changed > 0)
    }
}
