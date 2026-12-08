use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::error::StoreError;
use crate::store::Store;

/// The states an automation run is stored in (decision 0125). A run in `DISPATCHING` or `DISPATCHED` is in progress;
/// every other state is final.
pub mod run_state {
    pub const DISPATCHING: &str = "dispatching";
    pub const DISPATCHED: &str = "dispatched";
    pub const COMPLETED: &str = "completed";
    pub const SKIPPED_MISSED: &str = "skipped_missed";
    pub const SKIPPED_UNAVAILABLE: &str = "skipped_unavailable";
    pub const DISPATCH_FAILED: &str = "dispatch_failed";
}

/// One row of `automation_runs`: a run of an automation, or several missed occurrences folded into one row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationRunRow {
    pub id: String,
    pub automation_id: String,
    /// One more than the automation's highest number, given by the store on insert. Retention keeps the newest runs, so
    /// a number is never given twice.
    pub number: i64,
    /// `schedule` or `manual`.
    pub trigger: String,
    /// The occurrence the run stands for, or when a manual run was asked for; UTC epoch milliseconds.
    pub scheduled_for: i64,
    /// How many occurrences the row stands for: more than one when missed occurrences are folded together.
    pub occurrences: i64,
    /// One of [`run_state`].
    pub state: String,
    /// `success`, `failure`, `cancelled` or `interrupted`, once the agent reported Done.
    pub outcome: Option<String>,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    /// Why the run was skipped or failed.
    pub reason: Option<String>,
    /// The protocol code of `reason`.
    pub reason_code: Option<String>,
    /// The agent's last result text, capped by the caller.
    pub result: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    /// When the agent session started.
    pub started_at: Option<i64>,
    /// When the run reached its final state.
    pub ended_at: Option<i64>,
    pub created_at: i64,
    /// The previous session a reusing automation found gone, so this run started a fresh one (AUTO-06).
    pub fallback_from_session: Option<String>,
    /// For a run that reuses a session: when its prompt was recorded, before it was typed. Only a Done after this time
    /// completes the run, so a Done from an earlier turn never does (AUTO-06).
    pub reuse_baseline_ms: Option<i64>,
}

const SELECT_RUNS: &str = "SELECT id, automation_id, number, trigger, scheduled_for, occurrences, state, outcome, session_id, workspace_id, reason, reason_code, result, input_tokens, output_tokens, started_at, ended_at, created_at, fallback_from_session, reuse_baseline_ms FROM automation_runs";

/// The states a run is in progress in, as an SQL list.
const IN_PROGRESS: &str = "('dispatching','dispatched')";

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<AutomationRunRow> {
    Ok(AutomationRunRow {
        id: row.get("id")?,
        automation_id: row.get("automation_id")?,
        number: row.get("number")?,
        trigger: row.get("trigger")?,
        scheduled_for: row.get("scheduled_for")?,
        occurrences: row.get("occurrences")?,
        state: row.get("state")?,
        outcome: row.get("outcome")?,
        session_id: row.get("session_id")?,
        workspace_id: row.get("workspace_id")?,
        reason: row.get("reason")?,
        reason_code: row.get("reason_code")?,
        result: row.get("result")?,
        input_tokens: row.get("input_tokens")?,
        output_tokens: row.get("output_tokens")?,
        started_at: row.get("started_at")?,
        ended_at: row.get("ended_at")?,
        fallback_from_session: row.get("fallback_from_session")?,
        reuse_baseline_ms: row.get("reuse_baseline_ms")?,
        created_at: row.get("created_at")?,
    })
}

/// Inserts `row` with the next number of its automation, and writes that number back into `row`. A refusal that repeats
/// the newest run's refusal folds into that run instead (decision 0127); see [`fold_refusal`].
fn insert_run(connection: &Connection, row: &mut AutomationRunRow) -> Result<(), StoreError> {
    if fold_refusal(connection, row)? {
        return Ok(());
    }
    connection.execute(
        "INSERT INTO automation_runs (id, automation_id, number, trigger, scheduled_for, occurrences, state, outcome, session_id, workspace_id, reason, reason_code, result, input_tokens, output_tokens, started_at, ended_at, created_at, fallback_from_session, reuse_baseline_ms) \
         VALUES (?1, ?2, (SELECT COALESCE(MAX(number), 0) + 1 FROM automation_runs WHERE automation_id = ?2), ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            row.id,
            row.automation_id,
            row.trigger,
            row.scheduled_for,
            row.occurrences,
            row.state,
            row.outcome,
            row.session_id,
            row.workspace_id,
            row.reason,
            row.reason_code,
            row.result,
            row.input_tokens,
            row.output_tokens,
            row.started_at,
            row.ended_at,
            row.created_at,
            row.fallback_from_session,
            row.reuse_baseline_ms
        ],
    )?;
    row.number = connection.query_row(
        "SELECT number FROM automation_runs WHERE id = ?1",
        [&row.id],
        |found| found.get(0),
    )?;
    Ok(())
}

/// Folds `row`, an unavailable refusal, into the newest run of its automation when that run is the same refusal from the
/// same trigger: its count grows, and `row` takes its id and number. Numbers are never given twice, as no row is deleted. Returns whether
/// it folded.
fn fold_refusal(connection: &Connection, row: &mut AutomationRunRow) -> Result<bool, StoreError> {
    if row.state != run_state::SKIPPED_UNAVAILABLE || row.reason_code.is_none() {
        return Ok(false);
    }
    let newest: Option<(String, i64, String, Option<String>, i64)> = connection
        .query_row(
            "SELECT id, number, state, reason_code, occurrences FROM automation_runs WHERE automation_id = ?1 ORDER BY number DESC LIMIT 1",
            [&row.automation_id],
            |found| Ok((found.get(0)?, found.get(1)?, found.get(2)?, found.get(3)?, found.get(4)?)),
        )
        .optional()?;
    let Some((id, number, state, code, occurrences)) = newest else {
        return Ok(false);
    };
    if state != run_state::SKIPPED_UNAVAILABLE || code != row.reason_code {
        return Ok(false);
    }
    // Only the same trigger folds: a manual refusal and a scheduled one keep their own history rows.
    let newest_trigger: String = connection.query_row(
        "SELECT trigger FROM automation_runs WHERE id = ?1",
        [&id],
        |found| found.get(0),
    )?;
    if newest_trigger != row.trigger {
        return Ok(false);
    }
    let total = occurrences + row.occurrences;
    connection.execute(
        "UPDATE automation_runs SET occurrences = ?2, scheduled_for = ?3, ended_at = ?4 WHERE id = ?1",
        params![id, total, row.scheduled_for, row.ended_at],
    )?;
    row.id = id;
    row.number = number;
    row.occurrences = total;
    Ok(true)
}

fn set_last_run(
    connection: &Connection,
    automation_id: &str,
    last_run_at: Option<i64>,
) -> Result<(), StoreError> {
    if let Some(at) = last_run_at {
        connection.execute(
            "UPDATE automations SET last_run_at = ?2 WHERE id = ?1",
            params![automation_id, at],
        )?;
    }
    Ok(())
}

impl Store {
    /// Automations that are enabled, owned (AUTO-08: an orphan never runs) and whose next run is at or before `now`,
    /// earliest first.
    pub fn due_automations(&self, now: i64) -> Result<Vec<crate::AutomationRow>, StoreError> {
        let owned = crate::automation_owners::owned_ids(&self.lock())?;
        Ok(self
            .list_automations()?
            .into_iter()
            .filter(|row| {
                row.enabled
                    && row.next_run_at.is_some_and(|at| at <= now)
                    && owned.contains(&row.id)
            })
            .collect())
    }

    /// Claims one due occurrence: moves `next_run_at` from `expected_next` to `new_next`, sets `last_run_at` when given,
    /// and stores `runs` with their numbers, in one transaction. Returns `false`, and writes nothing, when `next_run_at`
    /// is no longer `expected_next` (another check claimed it) or the automation is no longer owned (AUTO-08).
    pub fn claim_automation_runs(
        &self,
        automation_id: &str,
        expected_next: i64,
        new_next: Option<i64>,
        last_run_at: Option<i64>,
        runs: &mut [AutomationRunRow],
    ) -> Result<bool, StoreError> {
        self.claim_runs(
            automation_id,
            expected_next,
            new_next,
            last_run_at,
            runs,
            None,
        )
    }

    /// Like `claim_automation_runs`, only while the owner is also at `revision` (AUTO-08), so the revision a run is
    /// recorded at is the one its start checks again.
    pub fn claim_automation_runs_at_revision(
        &self,
        automation_id: &str,
        expected_next: i64,
        new_next: Option<i64>,
        last_run_at: Option<i64>,
        runs: &mut [AutomationRunRow],
        revision: i64,
    ) -> Result<bool, StoreError> {
        self.claim_runs(
            automation_id,
            expected_next,
            new_next,
            last_run_at,
            runs,
            Some(revision),
        )
    }

    fn claim_runs(
        &self,
        automation_id: &str,
        expected_next: i64,
        new_next: Option<i64>,
        last_run_at: Option<i64>,
        runs: &mut [AutomationRunRow],
        revision: Option<i64>,
    ) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE automations SET next_run_at = ?1 WHERE id = ?2 AND next_run_at = ?3 \
             AND EXISTS (SELECT 1 FROM automation_owners WHERE automation_id = ?2 AND state = 'owned' \
             AND (?4 IS NULL OR revision = ?4))",
            params![new_next, automation_id, expected_next, revision],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        set_last_run(&transaction, automation_id, last_run_at)?;
        for run in runs.iter_mut() {
            insert_run(&transaction, run)?;
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Like `insert_automation_run`, only while the automation is owned, and at `revision` when given (AUTO-08). The
    /// check and the insert hold the write lock together, so an owner changed meanwhile records nothing. Returns whether
    /// the run was stored.
    pub fn insert_automation_run_if_owned(
        &self,
        row: &mut AutomationRunRow,
        last_run_at: Option<i64>,
        revision: Option<i64>,
    ) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owned: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM automation_owners WHERE automation_id = ?1 AND state = 'owned' AND (?2 IS NULL OR revision = ?2))",
            params![row.automation_id, revision],
            |found| found.get(0),
        )?;
        if !owned {
            return Ok(false);
        }
        insert_run(&transaction, row)?;
        set_last_run(&transaction, &row.automation_id, last_run_at)?;
        transaction.commit()?;
        Ok(true)
    }

    /// Stores a run outside the schedule, such as a manual one, and sets `last_run_at` when given. The schedule does
    /// not move.
    pub fn insert_automation_run(
        &self,
        row: &mut AutomationRunRow,
        last_run_at: Option<i64>,
    ) -> Result<(), StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        insert_run(&transaction, row)?;
        set_last_run(&transaction, &row.automation_id, last_run_at)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn get_automation_run(&self, id: &str) -> Result<Option<AutomationRunRow>, StoreError> {
        self.query_optional(&format!("{SELECT_RUNS} WHERE id = ?1"), [id], run_from_row)
    }

    /// A dispatching run's agent started: it is dispatched with its session and workspace. Returns whether it moved.
    pub fn mark_automation_run_dispatched(
        &self,
        id: &str,
        session_id: &str,
        workspace_id: &str,
        started_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE automation_runs SET state = 'dispatched', session_id = ?2, workspace_id = ?3, started_at = ?4 WHERE id = ?1 AND state = 'dispatching'",
            params![id, session_id, workspace_id, started_at],
        )?;
        Ok(changed > 0)
    }

    /// Records what a dispatching run is about to do, before its agent is asked for anything (AUTO-06): the session it
    /// reuses with the time its prompt is recorded, or the session a fresh run starts after. A stop in between is settled
    /// at the next start. A reused session that another run holds in progress is refused, and nothing is written. Returns
    /// whether the run was still dispatching and took the claim.
    pub fn claim_automation_run(
        &self,
        id: &str,
        session_id: Option<&str>,
        workspace_id: &str,
        reuse_baseline_ms: Option<i64>,
        fallback_from: Option<&str>,
    ) -> Result<bool, StoreError> {
        self.claim_run(
            id,
            session_id,
            workspace_id,
            reuse_baseline_ms,
            fallback_from,
            None,
        )
    }

    /// Like `claim_automation_run`, only while the run's automation is owned at `revision` (AUTO-08): the owner check is
    /// part of the claim, so an owner changed meanwhile records no intent. Returns `false` otherwise.
    pub fn claim_automation_run_at_revision(
        &self,
        id: &str,
        session_id: Option<&str>,
        workspace_id: &str,
        reuse_baseline_ms: Option<i64>,
        fallback_from: Option<&str>,
        revision: i64,
    ) -> Result<bool, StoreError> {
        self.claim_run(
            id,
            session_id,
            workspace_id,
            reuse_baseline_ms,
            fallback_from,
            Some(revision),
        )
    }

    fn claim_run(
        &self,
        id: &str,
        session_id: Option<&str>,
        workspace_id: &str,
        reuse_baseline_ms: Option<i64>,
        fallback_from: Option<&str>,
        revision: Option<i64>,
    ) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        // Immediate: it reads before it writes, and a read upgraded to a write fails at once when another writer holds it.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(revision) = revision {
            let owned: bool = transaction.query_row(
                "SELECT EXISTS (SELECT 1 FROM automation_owners WHERE state = 'owned' AND revision = ?2 \
                 AND automation_id = (SELECT automation_id FROM automation_runs WHERE id = ?1))",
                params![id, revision],
                |row| row.get(0),
            )?;
            if !owned {
                return Ok(false);
            }
        }
        // A session serves one run in progress at a time: another run that holds it refuses this claim, atomically.
        if let Some(session) = session_id {
            let held: bool = transaction.query_row(
                "SELECT EXISTS (SELECT 1 FROM automation_runs WHERE session_id = ?1 AND state IN ('dispatching','dispatched') AND id <> ?2)",
                params![session, id],
                |row| row.get(0),
            )?;
            if held {
                return Ok(false);
            }
        }
        let changed = transaction.execute(
            "UPDATE automation_runs SET session_id = ?2, workspace_id = ?3, reuse_baseline_ms = ?4, fallback_from_session = ?5 WHERE id = ?1 AND state = 'dispatching'",
            params![id, session_id, workspace_id, reuse_baseline_ms, fallback_from],
        )?;
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Returns the dispatched run of `session_id` that a Done at `done_at` would complete (AUTO-06), or `None`.
    /// When several runs qualify, returns the newest.
    pub fn find_completable_automation_run(
        &self,
        session_id: &str,
        done_at: i64,
    ) -> Result<Option<AutomationRunRow>, StoreError> {
        self.query_optional(
            &format!(
                "{SELECT_RUNS} WHERE session_id = ?1 AND state = 'dispatched' AND (reuse_baseline_ms IS NULL OR reuse_baseline_ms < ?2) ORDER BY created_at DESC, id DESC LIMIT 1"
            ),
            params![session_id, done_at],
            run_from_row,
        )
    }

    /// Ends the dispatched run of `session_id` as completed, with its outcome, result and optional token counts, when
    /// its Done at `done_at` is later than its baseline: a reused run completes only on a Done after its prompt was
    /// recorded (AUTO-06, AUTO-07). Returns the ended run, or `None`. When several runs qualify, the newest ends.
    #[allow(clippy::too_many_arguments)]
    pub fn complete_automation_run_by_session(
        &self,
        session_id: &str,
        outcome: &str,
        result: Option<&str>,
        input_tokens: Option<i64>,
        output_tokens: Option<i64>,
        done_at: i64,
        ended_at: i64,
    ) -> Result<Option<AutomationRunRow>, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let id: Option<String> = transaction
            .query_row(
                "SELECT id FROM automation_runs WHERE session_id = ?1 AND state = 'dispatched' AND (reuse_baseline_ms IS NULL OR reuse_baseline_ms < ?2) ORDER BY created_at DESC, id DESC LIMIT 1",
                params![session_id, done_at],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        transaction.execute(
            "UPDATE automation_runs SET state = ?2, outcome = ?3, result = ?4, input_tokens = ?5, output_tokens = ?6, reason_code = NULL, reason = NULL, ended_at = ?7 WHERE id = ?1",
            params![
                id,
                run_state::COMPLETED,
                outcome,
                result,
                input_tokens,
                output_tokens,
                ended_at
            ],
        )?;
        let ended =
            transaction.query_row(&format!("{SELECT_RUNS} WHERE id = ?1"), [&id], run_from_row)?;
        transaction.commit()?;
        Ok(Some(ended))
    }

    /// A run in progress failed with `code` and `message`. A run already final keeps its state. Returns whether it
    /// moved.
    pub fn fail_automation_run(
        &self,
        id: &str,
        code: &str,
        message: &str,
        ended_at: i64,
    ) -> Result<bool, StoreError> {
        self.fail_automation_run_in(id, code, message, None, ended_at)
    }

    /// Like `fail_automation_run`, and records `workspace_id` on the run when given: the place its agent was to work in,
    /// made or found before the run failed, so it stays visible.
    pub fn fail_automation_run_in(
        &self,
        id: &str,
        code: &str,
        message: &str,
        workspace_id: Option<&str>,
        ended_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            &format!(
                "UPDATE automation_runs SET state = 'dispatch_failed', reason_code = ?2, reason = ?3, ended_at = ?4, workspace_id = COALESCE(?5, workspace_id) WHERE id = ?1 AND state IN {IN_PROGRESS}"
            ),
            params![id, code, message, ended_at, workspace_id],
        )?;
        Ok(changed > 0)
    }

    /// Ends the dispatched run of `session_id` in `state`, with its outcome, result and reason. Returns the ended run,
    /// or `None` when no dispatched run names the session, so a run ends once. When several name it, the newest ends.
    pub fn end_automation_run_by_session(
        &self,
        session_id: &str,
        state: &str,
        outcome: Option<&str>,
        result: Option<&str>,
        reason: Option<(&str, &str)>,
        ended_at: i64,
    ) -> Result<Option<AutomationRunRow>, StoreError> {
        let (code, message) = reason.unzip();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let id: Option<String> = transaction
            .query_row(
                "SELECT id FROM automation_runs WHERE session_id = ?1 AND state = 'dispatched' ORDER BY created_at DESC, id DESC LIMIT 1",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        transaction.execute(
            "UPDATE automation_runs SET state = ?2, outcome = ?3, result = ?4, reason_code = ?5, reason = ?6, ended_at = ?7 WHERE id = ?1",
            params![id, state, outcome, result, code, message, ended_at],
        )?;
        let ended =
            transaction.query_row(&format!("{SELECT_RUNS} WHERE id = ?1"), [&id], run_from_row)?;
        transaction.commit()?;
        Ok(Some(ended))
    }

    /// The agent session of the automation's newest run that has one, which later runs reuse (AUTO-06).
    pub fn latest_automation_session(
        &self,
        automation_id: &str,
    ) -> Result<Option<String>, StoreError> {
        self.query_optional(
            "SELECT session_id FROM automation_runs WHERE automation_id = ?1 AND session_id IS NOT NULL ORDER BY number DESC LIMIT 1",
            [automation_id],
            |row| row.get(0),
        )
    }

    /// The runs of one automation, newest first: at most `limit`, numbered below `before` when it is given.
    pub fn list_automation_runs(
        &self,
        automation_id: &str,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<AutomationRunRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_RUNS} WHERE automation_id = ?1 AND number < ?2 ORDER BY number DESC LIMIT {limit}"
            ),
            params![automation_id, before.unwrap_or(i64::MAX)],
            run_from_row,
        )
    }

    /// Deletes the final runs of one automation beyond the newest `keep`; runs in progress are never deleted. Returns
    /// how many it deleted.
    pub fn prune_automation_runs(
        &self,
        automation_id: &str,
        keep: usize,
    ) -> Result<usize, StoreError> {
        let removed = self.lock().execute(
            &format!(
                "DELETE FROM automation_runs WHERE automation_id = ?1 AND state NOT IN {IN_PROGRESS} AND id NOT IN \
                 (SELECT id FROM automation_runs WHERE automation_id = ?1 AND state NOT IN {IN_PROGRESS} ORDER BY number DESC LIMIT {keep})"
            ),
            [automation_id],
        )?;
        Ok(removed)
    }

    /// The dispatching runs created before `created_before` that recorded a reused session and when its prompt was
    /// recorded, as `(run, session, recorded at)`: a stop came after the record. Each is attached when the agent reported
    /// activity since, and otherwise settled as interrupted (AUTO-06).
    pub fn reuse_intents_dispatching(
        &self,
        created_before: i64,
    ) -> Result<Vec<(String, String, i64)>, StoreError> {
        self.query_all(
            "SELECT id, session_id, reuse_baseline_ms FROM automation_runs WHERE state = 'dispatching' AND created_at < ?1 AND session_id IS NOT NULL AND reuse_baseline_ms IS NOT NULL ORDER BY created_at, id",
            [created_before],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
    }

    /// Fails every run created before `created_before` that is still dispatching: the service stopped before its agent
    /// started or before the start was recorded. Dispatched runs are kept; their sessions settle them. Returns how many
    /// it settled.
    pub fn settle_dispatching_automation_runs(
        &self,
        created_before: i64,
        code: &str,
        message: &str,
        ended_at: i64,
    ) -> Result<usize, StoreError> {
        let settled = self.lock().execute(
            "UPDATE automation_runs SET state = 'dispatch_failed', reason_code = ?2, reason = ?3, ended_at = ?4 WHERE state = 'dispatching' AND created_at < ?1",
            params![created_before, code, message, ended_at],
        )?;
        Ok(settled)
    }

    /// Fails every dispatched run whose agent session the store no longer has, with `code` and `message`: its session
    /// was forgotten while nothing listened. A run whose session exists keeps its state, whatever that session shows.
    /// Returns the automations whose runs it failed.
    pub fn fail_automation_runs_without_session(
        &self,
        code: &str,
        message: &str,
        ended_at: i64,
    ) -> Result<Vec<String>, StoreError> {
        const LOST: &str = "state = 'dispatched' AND (session_id IS NULL OR session_id NOT IN (SELECT id FROM agent_sessions))";
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let automations = {
            let mut statement = transaction.prepare(&format!(
                "SELECT DISTINCT automation_id FROM automation_runs WHERE {LOST}"
            ))?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()?
        };
        transaction.execute(
            &format!(
                "UPDATE automation_runs SET state = 'dispatch_failed', reason_code = ?1, reason = ?2, ended_at = ?3 WHERE {LOST}"
            ),
            params![code, message, ended_at],
        )?;
        transaction.commit()?;
        Ok(automations)
    }

    /// Marks dispatched every run created before `created_before` that is still dispatching but whose agent session
    /// exists, found by its request id `<request_prefix><run id>`: the service stopped after the agent started and
    /// before the start was saved. Returns the sessions it attached.
    pub fn reattach_dispatching_automation_runs(
        &self,
        created_before: i64,
        request_prefix: &str,
    ) -> Result<Vec<String>, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let found = {
            let mut statement = transaction.prepare(
                "SELECT r.id, s.id, s.workspace_id, s.created_at FROM automation_runs r JOIN agent_sessions s ON s.request_id = ?2 || r.id WHERE r.state = 'dispatching' AND r.created_at < ?1",
            )?;
            let rows = statement.query_map(params![created_before, request_prefix], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (run, session, workspace, started_at) in &found {
            transaction.execute(
                "UPDATE automation_runs SET state = 'dispatched', session_id = ?2, workspace_id = ?3, started_at = ?4 WHERE id = ?1",
                params![run, session, workspace, started_at],
            )?;
        }
        transaction.commit()?;
        Ok(found
            .into_iter()
            .map(|(_, session, _, _)| session)
            .collect())
    }
}
