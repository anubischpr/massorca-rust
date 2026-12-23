//! Agent session rows (decision 0051): one row per session, with how its last run ended and its last activity.

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::agent_chat::SessionRunType;
use crate::error::StoreError;
use crate::store::Store;

/// Why a session's last run ended; the terminal vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunExitReason {
    Exited,
    Killed,
    ServiceStopped,
    HostLost,
}

impl RunExitReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exited => "exited",
            Self::Killed => "killed",
            Self::ServiceStopped => "service_stopped",
            Self::HostLost => "host_lost",
        }
    }
}

impl ToSql for RunExitReason {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for RunExitReason {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "exited" => Ok(Self::Exited),
            "killed" => Ok(Self::Killed),
            "service_stopped" => Ok(Self::ServiceStopped),
            "host_lost" => Ok(Self::HostLost),
            other => Err(FromSqlError::Other(
                format!("unknown run exit reason {other:?}").into(),
            )),
        }
    }
}

/// How a session's last run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunExit {
    pub code: Option<i64>,
    pub signal: Option<String>,
    pub reason: RunExitReason,
    pub at: i64,
}

/// The last activity a session reported (0052). The values are the wire's (`working`, `done`, `hook`...), checked by
/// the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredActivity {
    pub state: String,
    pub outcome: Option<String>,
    pub source: String,
    pub at: i64,
    /// When someone marked this activity as seen; only a `waiting` or `done` can be. Written by
    /// [`Store::mark_agent_session_seen`] alone, and cleared whenever the activity changes.
    pub seen_at: Option<i64>,
}

/// The permission mode of a session's current or last run (decision 0083).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunMode {
    /// The mode chosen for the run; `None` when the vendor's own default applies or the kind has no modes.
    pub permission_mode: Option<String>,
    /// `vendor_default` or `chosen`; `None` when the kind declares no modes.
    pub source: Option<String>,
    /// The mode was passed as launch arguments that nothing can override, to a mode its vendor never falls back from.
    pub confirmed: bool,
}

/// One row of `agent_sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionRow {
    pub id: String,
    pub kind: String,
    pub workspace_id: String,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub read_only: bool,
    pub agent_ref: Option<String>,
    pub terminal_id: Option<String>,
    pub request_id: Option<String>,
    pub created_at: i64,
    /// `None` while the last run has not been seen to end.
    pub exit: Option<RunExit>,
    pub activity: Option<StoredActivity>,
    pub result: Option<String>,
    pub brought_back_at: Option<i64>,
    /// The current or last run received vault secrets (decision 0071), or descends from one that did.
    pub holds_secrets: bool,
    /// The current or last run's permission mode (decision 0083).
    pub mode: RunMode,
    /// A mode `agent.set_mode` chose for the next resume, kept apart from the running one.
    pub pending_permission_mode: Option<String>,
    /// Whether the session is retained (`agent retain`, decision 0090): its exited terminal is not evicted.
    pub retained: bool,
    /// When the session was released (`agent release`): its terminal is freed and its archive is kept. `None` until then.
    pub released_at: Option<i64>,
    /// Whether the session is hidden from normal workspace session lists (ephemeral side questions).
    pub unlisted: bool,
    /// The parent session id when this session is an ephemeral side question.
    pub side_question_of: Option<String>,
}

/// What a session was started with, written once with its row (decision 0168).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOrigin {
    /// The model the start named.
    pub model: Option<String>,
    /// The reasoning effort the start named.
    pub effort: Option<String>,
    /// The session this one was forked from.
    pub forked_from: Option<String>,
}

/// The details a session view shows beside its row (decision 0168), read in one statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionDetails {
    pub origin: SessionOrigin,
    /// The branch of the session's workspace now.
    pub branch: Option<String>,
    /// The start of the newest user or assistant message of the session's chat journal, at most
    /// [`PREVIEW_SOURCE_CHARS`] characters. `None` for a session without a journal or without a message.
    pub last_message: Option<String>,
}

/// Most characters of a message [`Store::agent_session_details`] returns, and most of its chunks the statement reads: every
/// chunk holds at least one character, so the chunks read always cover the characters returned. The caller trims it
/// further.
pub const PREVIEW_SOURCE_CHARS: u32 = 400;

/// The archived tail of a released session's terminal output (decision 0090).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionArchive {
    /// The newest output kept, at most the caller's bound, cut on a character boundary.
    pub text: String,
    /// Whether older output was cut to keep the bound.
    pub truncated: bool,
    /// When the session was released.
    pub released_at: i64,
}

const SELECT_SESSIONS: &str = "SELECT id, kind, workspace_id, parent_id, title, read_only, agent_ref, terminal_id, request_id, created_at, exit_code, exit_signal, exit_reason, exited_at, activity, activity_outcome, activity_source, activity_at, activity_seen_at, result, brought_back_at, holds_secrets, permission_mode, mode_source, mode_confirmed, pending_permission_mode, retained, released_at, unlisted, side_question_of FROM agent_sessions";

fn session_from_row(row: &Row<'_>) -> rusqlite::Result<AgentSessionRow> {
    let exit = match row.get::<_, Option<RunExitReason>>("exit_reason")? {
        Some(reason) => Some(RunExit {
            code: row.get("exit_code")?,
            signal: row.get("exit_signal")?,
            reason,
            at: row.get::<_, Option<i64>>("exited_at")?.unwrap_or(0),
        }),
        None => None,
    };
    let activity = match row.get::<_, Option<String>>("activity")? {
        Some(state) => Some(StoredActivity {
            state,
            outcome: row.get("activity_outcome")?,
            source: row
                .get::<_, Option<String>>("activity_source")?
                .unwrap_or_default(),
            at: row.get::<_, Option<i64>>("activity_at")?.unwrap_or(0),
            seen_at: row.get("activity_seen_at")?,
        }),
        None => None,
    };
    Ok(AgentSessionRow {
        id: row.get("id")?,
        kind: row.get("kind")?,
        workspace_id: row.get("workspace_id")?,
        parent_id: row.get("parent_id")?,
        title: row.get("title")?,
        read_only: row.get("read_only")?,
        agent_ref: row.get("agent_ref")?,
        terminal_id: row.get("terminal_id")?,
        request_id: row.get("request_id")?,
        created_at: row.get("created_at")?,
        exit,
        activity,
        result: row.get("result")?,
        brought_back_at: row.get("brought_back_at")?,
        holds_secrets: row.get("holds_secrets")?,
        mode: RunMode {
            permission_mode: row.get("permission_mode")?,
            source: row.get("mode_source")?,
            confirmed: row.get("mode_confirmed")?,
        },
        pending_permission_mode: row.get("pending_permission_mode")?,
        retained: row.get("retained")?,
        released_at: row.get("released_at")?,
        unlisted: row.get("unlisted")?,
        side_question_of: row.get("side_question_of")?,
    })
}

impl Store {
    /// Inserts a session. Conflicts on id or request id are `StoreError::Conflict`; an unknown workspace or parent is
    /// `StoreError::Constraint`.
    pub fn insert_agent_session(&self, row: &AgentSessionRow) -> Result<(), StoreError> {
        Self::insert_agent_session_in(&self.lock(), row)
    }

    /// [`Store::insert_agent_session`] on `connection`, which may be a transaction's.
    pub(crate) fn insert_agent_session_in(
        connection: &rusqlite::Connection,
        row: &AgentSessionRow,
    ) -> Result<(), StoreError> {
        let exit = row.exit.as_ref();
        let activity = row.activity.as_ref();
        connection.execute(
            "INSERT INTO agent_sessions (id, kind, workspace_id, parent_id, title, read_only, agent_ref, terminal_id, request_id, created_at, exit_code, exit_signal, exit_reason, exited_at, activity, activity_outcome, activity_source, activity_at, activity_seen_at, result, brought_back_at, holds_secrets, permission_mode, mode_source, mode_confirmed, pending_permission_mode, retained, released_at, unlisted, side_question_of) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30)",
            params![
                row.id,
                row.kind,
                row.workspace_id,
                row.parent_id,
                row.title,
                row.read_only,
                row.agent_ref,
                row.terminal_id,
                row.request_id,
                row.created_at,
                exit.and_then(|exit| exit.code),
                exit.and_then(|exit| exit.signal.clone()),
                exit.map(|exit| exit.reason),
                exit.map(|exit| exit.at),
                activity.map(|activity| activity.state.clone()),
                activity.and_then(|activity| activity.outcome.clone()),
                activity.map(|activity| activity.source.clone()),
                activity.map(|activity| activity.at),
                activity.and_then(|activity| activity.seen_at),
                row.result,
                row.brought_back_at,
                row.holds_secrets,
                row.mode.permission_mode,
                row.mode.source,
                row.mode.confirmed,
                row.pending_permission_mode,
                row.retained,
                row.released_at,
                row.unlisted,
                row.side_question_of
            ],
        )?;
        Ok(())
    }

    /// Inserts a session with what it was started with (decision 0168), and the id of its chat run when it is one
    /// (decision 0101), in one transaction. Leaves `starts_as_admin` at its fail-closed default (`false`).
    pub fn insert_agent_session_with_origin(
        &self,
        row: &AgentSessionRow,
        origin: &SessionOrigin,
        chat_run: Option<&str>,
    ) -> Result<(), StoreError> {
        self.insert_agent_session_started(row, origin, chat_run, false)
    }

    /// Inserts a session with what it was started with (decision 0168), the id of its chat run when it is one
    /// (decision 0101), and whether its creator held host-admin scope (`starts_as_admin`, decision 0054), in one
    /// transaction.
    pub fn insert_agent_session_started(
        &self,
        row: &AgentSessionRow,
        origin: &SessionOrigin,
        chat_run: Option<&str>,
        starts_as_admin: bool,
    ) -> Result<(), StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        Self::insert_agent_session_in(&transaction, row)?;
        transaction.execute(
            "UPDATE agent_sessions SET model = ?2, effort = ?3, forked_from = ?4, starts_as_admin = ?5 WHERE id = ?1",
            params![
                row.id,
                origin.model,
                origin.effort,
                origin.forked_from,
                starts_as_admin
            ],
        )?;
        if let Some(run_id) = chat_run {
            transaction.execute(
                "UPDATE agent_sessions SET run_type = 'chat', run_id = ?2 WHERE id = ?1",
                params![row.id, run_id],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Whether `id` was created by a host-admin caller (decision 0054); `None` when there is no such session.
    pub fn agent_session_starts_as_admin(&self, id: &str) -> Result<Option<bool>, StoreError> {
        self.query_optional(
            "SELECT starts_as_admin FROM agent_sessions WHERE id = ?1",
            [id],
            |row| Ok(row.get::<_, i64>(0)? != 0),
        )
    }

    /// Inserts an imported external conversation into `row.workspace_id` with its source history id
    /// (`imported_from`, decision 0246) and run type (`chat` for copied transcripts, `terminal` for reference imports).
    /// Conflicts on `(workspace_id, imported_from)` return `StoreError::Conflict`.
    pub fn insert_imported_agent_session(
        &self,
        row: &AgentSessionRow,
        imported_from: &str,
        run_type: SessionRunType,
        starts_as_admin: bool,
    ) -> Result<(), StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        Self::insert_agent_session_in(&transaction, row)?;
        transaction.execute(
            "UPDATE agent_sessions SET run_type = ?2, imported_from = ?3, starts_as_admin = ?4 WHERE id = ?1",
            params![row.id, run_type.as_str(), imported_from, starts_as_admin],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The session already imported from `imported_from` into `workspace_id` (decision 0246), if any.
    pub fn find_imported_agent_session(
        &self,
        workspace_id: &str,
        imported_from: &str,
    ) -> Result<Option<AgentSessionRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_SESSIONS} WHERE workspace_id = ?1 AND imported_from = ?2"),
            params![workspace_id, imported_from],
            session_from_row,
        )
    }

    /// The source history id `id` was imported from (decision 0246), or `None` when it was not imported.
    pub fn agent_session_imported_from(&self, id: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .query_optional(
                "SELECT imported_from FROM agent_sessions WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )?
            .flatten())
    }

    /// Sets the model and effort a session records (decision 0168), so they name what its latest run used: a resume or a
    /// fork that leaves out one the kind no longer takes stores the rest.
    pub fn set_agent_session_options(
        &self,
        id: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "UPDATE agent_sessions SET model = ?2, effort = ?3 WHERE id = ?1",
            params![id, model, effort],
        )?;
        Ok(())
    }

    /// What a session was started with (decision 0168); `None` when there is no such session.
    pub fn agent_session_origin(&self, id: &str) -> Result<Option<SessionOrigin>, StoreError> {
        self.query_optional(
            "SELECT model, effort, forked_from FROM agent_sessions WHERE id = ?1",
            [id],
            |row| {
                Ok(SessionOrigin {
                    model: row.get(0)?,
                    effort: row.get(1)?,
                    forked_from: row.get(2)?,
                })
            },
        )
    }

    /// A session's origin, its workspace's branch and the start of its newest chat message (decision 0168), in one
    /// statement that reads no file; `None` when there is no such session. The statement reads at most
    /// [`PREVIEW_SOURCE_CHARS`] chunks of that message, which holds the characters it returns.
    pub fn agent_session_details(&self, id: &str) -> Result<Option<SessionDetails>, StoreError> {
        self.query_optional(
            "SELECT session.model, session.effort, session.forked_from, workspace.branch, (SELECT substr(substr(item.text, 1, ?2) || COALESCE((SELECT group_concat(head.text, '' ORDER BY head.start_byte) FROM (SELECT chunk.text, chunk.start_byte FROM agent_chat_text_chunks AS chunk WHERE chunk.session_id = item.session_id AND chunk.item_id = item.id ORDER BY chunk.start_byte LIMIT ?2) AS head), ''), 1, ?2) FROM agent_chat_items AS item WHERE item.session_id = session.id AND item.type IN ('user_message', 'assistant_message') AND item.text_len > 0 ORDER BY item.position DESC LIMIT 1) FROM agent_sessions AS session LEFT JOIN workspaces AS workspace ON workspace.id = session.workspace_id WHERE session.id = ?1",
            params![id, PREVIEW_SOURCE_CHARS],
            |row| {
                Ok(SessionDetails {
                    origin: SessionOrigin {
                        model: row.get(0)?,
                        effort: row.get(1)?,
                        forked_from: row.get(2)?,
                    },
                    branch: row.get(3)?,
                    last_message: row.get(4)?,
                })
            },
        )
    }

    pub(crate) fn agent_session_id_for_terminal_in(
        connection: &Connection,
        terminal_id: &str,
    ) -> Result<Option<String>, StoreError> {
        Ok(connection
            .query_row(
                "SELECT id FROM agent_sessions WHERE terminal_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1",
                [terminal_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn get_agent_session(&self, id: &str) -> Result<Option<AgentSessionRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_SESSIONS} WHERE id = ?1"),
            [id],
            session_from_row,
        )
    }

    pub fn find_agent_session_by_request_id(
        &self,
        request_id: &str,
    ) -> Result<Option<AgentSessionRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_SESSIONS} WHERE request_id = ?1"),
            [request_id],
            session_from_row,
        )
    }

    /// Sessions whose id starts with `prefix`, at most `limit` of them.
    pub fn find_agent_sessions_by_prefix(
        &self,
        prefix: &str,
        limit: u32,
    ) -> Result<Vec<AgentSessionRow>, StoreError> {
        // `substr` instead of LIKE, so `%` and `_` in the prefix match only themselves.
        self.query_all(
            &format!("{SELECT_SESSIONS} WHERE substr(id, 1, length(?1)) = ?1 ORDER BY id LIMIT ?2"),
            params![prefix, limit],
            session_from_row,
        )
    }

    /// Sessions newest first, optionally only those of one workspace.
    pub fn list_agent_sessions(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<AgentSessionRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_SESSIONS} WHERE (?1 IS NULL OR workspace_id = ?1) ORDER BY created_at DESC, id DESC"
            ),
            [workspace_id],
            session_from_row,
        )
    }

    /// The sessions delegated from `parent_id` (0055), oldest first.
    pub fn list_agent_children(&self, parent_id: &str) -> Result<Vec<AgentSessionRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_SESSIONS} WHERE parent_id = ?1 ORDER BY created_at, id"),
            [parent_id],
            session_from_row,
        )
    }

    /// Marks a child as brought back (0055) at `at`, unless it already is. Returns whether the row changed, so of two
    /// bring-backs only one is recorded.
    pub fn set_agent_session_brought_back(&self, id: &str, at: i64) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET brought_back_at = ?2 WHERE id = ?1 AND brought_back_at IS NULL",
            params![id, at],
        )?;
        Ok(changed > 0)
    }

    /// Records how a run ended, unless an end is already recorded, and only while the row still names `terminal_id`, the
    /// terminal the run ran in (decision 0058): a resumed session has a new terminal, and an earlier run's end must not
    /// land on it. Returns whether the row changed.
    pub fn set_agent_session_exit(
        &self,
        id: &str,
        terminal_id: &str,
        exit: &RunExit,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET exit_code = ?3, exit_signal = ?4, exit_reason = ?5, exited_at = ?6 WHERE id = ?1 AND terminal_id = ?2 AND exit_reason IS NULL",
            params![id, terminal_id, exit.code, exit.signal, exit.reason, exit.at],
        )?;
        Ok(changed > 0)
    }

    /// Starts a new run of an exited session (0054): the row names the new run's terminal, and its exit and activity are
    /// cleared, so the activity starts absent until the agent reports. The result and the agent ref stay. One statement,
    /// so a reader never sees the exit cleared with the old terminal. `holds_secrets` can only set the mark, never clear it
    /// (decision 0071). The new run's permission mode replaces the stored one, and `pending` is the mode still waiting for a
    /// later resume, if any (decision 0083). Returns whether an exited row changed.
    pub fn restart_agent_session(
        &self,
        id: &str,
        terminal_id: &str,
        holds_secrets: bool,
        mode: &RunMode,
        pending: Option<&str>,
    ) -> Result<bool, StoreError> {
        self.restart_run(id, Some(terminal_id), None, holds_secrets, mode, pending)
    }

    /// [`Store::restart_agent_session`] for a chat run (decision 0101, D9): the row names the new chat run `run_id` and
    /// no terminal.
    pub fn restart_chat_agent_session(
        &self,
        id: &str,
        run_id: &str,
        holds_secrets: bool,
        mode: &RunMode,
        pending: Option<&str>,
    ) -> Result<bool, StoreError> {
        self.restart_run(id, None, Some(run_id), holds_secrets, mode, pending)
    }

    /// Starts a new run of an exited session, in a terminal (`terminal_id`) or as a chat (`run_id`).
    fn restart_run(
        &self,
        id: &str,
        terminal_id: Option<&str>,
        run_id: Option<&str>,
        holds_secrets: bool,
        mode: &RunMode,
        pending: Option<&str>,
    ) -> Result<bool, StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let changed = transaction.execute(
            "UPDATE agent_sessions SET terminal_id = ?2, run_id = COALESCE(?8, run_id), holds_secrets = (holds_secrets OR ?3), permission_mode = ?4, mode_source = ?5, mode_confirmed = ?6, pending_permission_mode = ?7, exit_code = NULL, exit_signal = NULL, exit_reason = NULL, exited_at = NULL, activity = NULL, activity_outcome = NULL, activity_source = NULL, activity_at = NULL, activity_seen_at = NULL, released_at = NULL WHERE id = ?1 AND exit_reason IS NOT NULL",
            params![
                id,
                terminal_id,
                holds_secrets,
                mode.permission_mode,
                mode.source,
                mode.confirmed,
                pending,
                run_id
            ],
        )?;
        // A new run replaces the archive of the one before it (decision 0090).
        if changed > 0 {
            transaction.execute(
                "DELETE FROM agent_session_archives WHERE session_id = ?1",
                [id],
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Releases an exited session (decision 0090): writes its archived output, marks the row released at `at` and clears
    /// its retain, in one transaction. Returns whether the row changed; a live or already released session does not change.
    pub fn release_agent_session(
        &self,
        id: &str,
        text: &str,
        truncated: bool,
        at: i64,
    ) -> Result<bool, StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let changed = transaction.execute(
            "UPDATE agent_sessions SET released_at = ?2, retained = 0 WHERE id = ?1 AND exit_reason IS NOT NULL AND released_at IS NULL",
            params![id, at],
        )?;
        if changed > 0 {
            transaction.execute(
                "INSERT OR REPLACE INTO agent_session_archives (session_id, text, truncated, released_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, text, truncated, at],
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// The archived output of a released session, if it has one.
    pub fn get_agent_session_archive(
        &self,
        id: &str,
    ) -> Result<Option<AgentSessionArchive>, StoreError> {
        self.query_optional(
            "SELECT text, truncated, released_at FROM agent_session_archives WHERE session_id = ?1",
            [id],
            |row| {
                Ok(AgentSessionArchive {
                    text: row.get("text")?,
                    truncated: row.get("truncated")?,
                    released_at: row.get("released_at")?,
                })
            },
        )
    }

    /// Sets or clears a session's retain (decision 0090). Returns whether a row matched.
    pub fn set_agent_session_retained(&self, id: &str, retained: bool) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET retained = ?2 WHERE id = ?1",
            params![id, retained],
        )?;
        Ok(changed > 0)
    }

    /// The ids of the teams and of the tasks whose `workspace_id` is `workspace` (decision 0163). Neither column has a
    /// foreign key, so a workspace removal would leave them pointing at nothing.
    pub fn teams_and_tasks_of_workspace(
        &self,
        workspace: &str,
    ) -> Result<(Vec<String>, Vec<String>), StoreError> {
        let teams = self.query_all(
            "SELECT id FROM teams WHERE workspace_id = ?1 ORDER BY id",
            [workspace],
            |row| row.get::<_, String>(0),
        )?;
        let tasks = self.query_all(
            "SELECT id FROM tasks WHERE workspace_id = ?1 ORDER BY id",
            [workspace],
            |row| row.get::<_, String>(0),
        )?;
        Ok((teams, tasks))
    }

    /// Sets a session's title (decision 0163). Returns whether a row matched.
    pub fn set_agent_session_title(&self, id: &str, title: &str) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET title = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(changed > 0)
    }

    /// Archives a session at `at`, or clears its archive with `None` (decision 0163). Returns whether a row matched.
    pub fn set_agent_session_archived(
        &self,
        id: &str,
        at: Option<i64>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET archived_at = ?2 WHERE id = ?1",
            params![id, at],
        )?;
        Ok(changed > 0)
    }

    /// When a session was archived; `None` when it is not archived or does not exist.
    pub fn agent_session_archived_at(&self, id: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .query_optional(
                "SELECT archived_at FROM agent_sessions WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<i64>>("archived_at"),
            )?
            .flatten())
    }

    /// The ids of every archived session.
    pub fn archived_agent_session_ids(
        &self,
    ) -> Result<std::collections::HashSet<String>, StoreError> {
        Ok(self
            .query_all(
                "SELECT id FROM agent_sessions WHERE archived_at IS NOT NULL",
                [],
                |row| row.get::<_, String>(0),
            )?
            .into_iter()
            .collect())
    }

    /// Writes a session's activity and result (0052), replacing both, and sets its agent ref from `agent_ref_if_unset`
    /// only when the row has none. One statement, so a reader never sees half a change. A different activity clears the
    /// seen mark; the argument's `seen_at` is not written. Returns whether a row matched.
    pub fn set_agent_session_status(
        &self,
        id: &str,
        activity: Option<&StoredActivity>,
        result: Option<&str>,
        agent_ref_if_unset: Option<&str>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET activity_seen_at = CASE WHEN activity IS ?2 AND activity_outcome IS ?3 AND activity_source IS ?4 AND activity_at IS ?5 THEN activity_seen_at END, activity = ?2, activity_outcome = ?3, activity_source = ?4, activity_at = ?5, result = ?6, agent_ref = COALESCE(agent_ref, ?7) WHERE id = ?1",
            params![
                id,
                activity.map(|activity| activity.state.clone()),
                activity.and_then(|activity| activity.outcome.clone()),
                activity.map(|activity| activity.source.clone()),
                activity.map(|activity| activity.at),
                result,
                agent_ref_if_unset
            ],
        )?;
        Ok(changed > 0)
    }

    /// Sets a session's agent ref when it has none, leaving every other field alone (decision 0173: the conversation id a
    /// chat run names). Returns whether it was set.
    pub fn set_agent_session_ref_if_unset(
        &self,
        id: &str,
        agent_ref: &str,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET agent_ref = ?2 WHERE id = ?1 AND agent_ref IS NULL",
            params![id, agent_ref],
        )?;
        Ok(changed > 0)
    }

    /// Marks a session's current `waiting` or `done` as seen at `at` (inventory STAT-19). With `saw`, only the activity
    /// recorded at that time is marked, so a late mark never lands on a newer one. An activity already seen keeps its first
    /// mark. Returns whether the mark was written.
    pub fn mark_agent_session_seen(
        &self,
        id: &str,
        saw: Option<i64>,
        at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET activity_seen_at = ?2 WHERE id = ?1 AND activity IN ('waiting','done') AND activity_seen_at IS NULL AND (?3 IS NULL OR activity_at = ?3)",
            params![id, at, saw],
        )?;
        Ok(changed > 0)
    }

    /// Records the mode the current run was switched to (decision 0083), which also ends a wait for the next resume.
    /// Returns whether a row matched.
    pub fn set_agent_session_mode(&self, id: &str, mode: &RunMode) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET permission_mode = ?2, mode_source = ?3, mode_confirmed = ?4, pending_permission_mode = NULL WHERE id = ?1",
            params![id, mode.permission_mode, mode.source, mode.confirmed],
        )?;
        Ok(changed > 0)
    }

    /// Records the mode the next resume launches in, or clears it, leaving the running mode alone (decision 0083).
    /// Returns whether a row matched.
    pub fn set_agent_session_pending_mode(
        &self,
        id: &str,
        pending: Option<&str>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET pending_permission_mode = ?2 WHERE id = ?1",
            params![id, pending],
        )?;
        Ok(changed > 0)
    }

    /// Marks every session whose run was not seen to end as ended by the service stopping (0051). Returns how many.
    pub fn mark_agent_runs_service_stopped(&self, at: i64) -> Result<u64, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET exit_code = NULL, exit_signal = NULL, exit_reason = 'service_stopped', exited_at = ?1 WHERE exit_reason IS NULL",
            [at],
        )?;
        Ok(u64::try_from(changed).unwrap_or(u64::MAX))
    }

    /// Marks one live session as ended by the service stopping (0051). Returns whether it changed.
    pub fn mark_agent_run_service_stopped(&self, id: &str, at: i64) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE agent_sessions SET exit_code = NULL, exit_signal = NULL, exit_reason = 'service_stopped', exited_at = ?2 WHERE id = ?1 AND exit_reason IS NULL",
            params![id, at],
        )?;
        Ok(changed > 0)
    }

    /// Returns whether a row was removed. Children keep their rows with no parent.
    pub fn delete_agent_session(&self, id: &str) -> Result<bool, StoreError> {
        let removed = self
            .lock()
            .execute("DELETE FROM agent_sessions WHERE id = ?1", [id])?;
        Ok(removed > 0)
    }

    /// Recursively collects `root_id` and every descendant session by `parent_id` in post-order
    /// (leaves first, `root_id` last). Returns an empty vector if `root_id` does not exist.
    pub fn list_agent_subtree_post_order(
        &self,
        root_id: &str,
    ) -> Result<Vec<AgentSessionRow>, StoreError> {
        let Some(root) = self.get_agent_session(root_id)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let mut visited = std::collections::HashSet::new();
        self.collect_subtree_post_order(root, &mut visited, &mut out)?;
        Ok(out)
    }

    fn collect_subtree_post_order(
        &self,
        row: AgentSessionRow,
        visited: &mut std::collections::HashSet<String>,
        out: &mut Vec<AgentSessionRow>,
    ) -> Result<(), StoreError> {
        if !visited.insert(row.id.clone()) {
            return Ok(());
        }
        for child in self.list_agent_children(&row.id)? {
            self.collect_subtree_post_order(child, visited, out)?;
        }
        out.push(row);
        Ok(())
    }

    /// Moves exited sessions (`exit_reason IS NOT NULL`) from `from_workspace_id` to
    /// `to_workspace_id` so deleting `from_workspace_id` does not cascade-delete their rows
    /// or null `orchestration_dispatches.session_id`. Live sessions (`exit_reason IS NULL`)
    /// are left untouched. Returns how many rows were updated.
    pub fn reparent_exited_sessions_workspace(
        &self,
        from_workspace_id: &str,
        to_workspace_id: &str,
    ) -> Result<usize, StoreError> {
        if from_workspace_id == to_workspace_id {
            return Ok(0);
        }
        let updated = self.lock().execute(
            "UPDATE agent_sessions SET workspace_id = ?2 WHERE workspace_id = ?1 AND exit_reason IS NOT NULL",
            params![from_workspace_id, to_workspace_id],
        )?;
        Ok(updated)
    }

    /// Deletes every session row in `ids` in the given order inside one transaction. Returns how
    /// many rows were removed.
    pub fn delete_agent_sessions(&self, ids: &[String]) -> Result<usize, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let mut removed = 0;
        for id in ids {
            removed += transaction.execute("DELETE FROM agent_sessions WHERE id = ?1", [id])?;
        }
        transaction.commit()?;
        Ok(removed)
    }

    /// Whether `session_id` belongs to a Teamwork `orchestration_dispatches` row.
    ///
    /// Returns `Ok(false)` when `orchestration_dispatches` does not yet exist (pre-migration `0253` schemas).
    pub fn is_orchestration_dispatch_session(&self, session_id: &str) -> Result<bool, StoreError> {
        let connection = self.lock();
        let has_table: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'orchestration_dispatches')",
            [],
            |row| row.get(0),
        )?;
        if !has_table {
            return Ok(false);
        }
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM orchestration_dispatches WHERE session_id = ?1)",
            [session_id],
            |row| row.get(0),
        )?;
        Ok(exists)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ProjectKind, ProjectRow, WorkspaceKind, WorkspaceRow, WorkspaceState, new_id, now_ms,
    };

    #[test]
    fn subtree_post_order_and_cascade_delete_remove_leaves_before_parent() {
        let store = Store::open_in_memory().unwrap();
        let project = ProjectRow {
            id: new_id(),
            kind: ProjectKind::Folder,
            path: "/repos/app".to_owned(),
            path_key: "/repos/app".to_owned(),
            name: "app".to_owned(),
            workspaces_root: "/repos/app-ws".to_owned(),
            added_at: now_ms(),
            base_ref: None,
            icon: None,
        };
        store.insert_project(&project).unwrap();
        let ws = WorkspaceRow {
            in_place: false,
            id: new_id(),
            project_id: project.id,
            kind: WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: "/repos/app".to_owned(),
            path_key: "/repos/app".to_owned(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: now_ms(),
            comment: None,
            name_generated: false,
        };
        store.insert_workspace(&ws).unwrap();

        let make = |id: &str, parent_id: Option<&str>, created_at: i64| AgentSessionRow {
            id: id.to_owned(),
            kind: "fake".to_owned(),
            workspace_id: ws.id.clone(),
            parent_id: parent_id.map(str::to_owned),
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at,
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        for row in [
            make("p", None, 1),
            make("c1", Some("p"), 2),
            make("c2", Some("p"), 3),
            make("g1", Some("c1"), 4),
        ] {
            store.insert_agent_session(&row).unwrap();
        }

        let order: Vec<String> = store
            .list_agent_subtree_post_order("p")
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(order, vec!["g1", "c1", "c2", "p"]);
        assert!(
            store
                .list_agent_subtree_post_order("missing")
                .unwrap()
                .is_empty()
        );

        let removed = store.delete_agent_sessions(&order).unwrap();
        assert_eq!(removed, 4);
        assert!(store.list_agent_sessions(None).unwrap().is_empty());
    }

    #[test]
    fn is_orchestration_dispatch_session_handles_missing_and_present_table() {
        // 1. Pre-0253 databases without `orchestration_dispatches` return Ok(false) cleanly.
        let pre_0253 = Store::open_in_memory().unwrap();
        pre_0253
            .lock()
            .execute_batch(
                "DROP TABLE orchestration_messages;
                 DROP TABLE orchestration_artifacts;
                 DROP TABLE orchestration_dispatches;",
            )
            .unwrap();
        assert!(
            !pre_0253
                .is_orchestration_dispatch_session("sess-1")
                .unwrap()
        );

        // 2. Post-0253 databases with `orchestration_dispatches` return Ok(true) only for matching `session_id`.
        let store = Store::open_in_memory().unwrap();
        let project = ProjectRow {
            id: new_id(),
            kind: ProjectKind::Folder,
            path: "/repos/app".to_owned(),
            path_key: "/repos/app".to_owned(),
            name: "app".to_owned(),
            workspaces_root: "/repos/app-ws".to_owned(),
            added_at: now_ms(),
            base_ref: None,
            icon: None,
        };
        store.insert_project(&project).unwrap();
        let ws = WorkspaceRow {
            in_place: false,
            id: new_id(),
            project_id: project.id,
            kind: WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: "/repos/app".to_owned(),
            path_key: "/repos/app".to_owned(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: now_ms(),
            comment: None,
            name_generated: false,
        };
        store.insert_workspace(&ws).unwrap();
        store
            .insert_agent_session(&AgentSessionRow {
                id: "sess-1".to_owned(),
                kind: "fake".to_owned(),
                workspace_id: ws.id,
                parent_id: None,
                title: None,
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: now_ms(),
                exit: None,
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .unwrap();

        let now = now_ms();
        store
            .lock()
            .execute(
                "INSERT INTO orchestration_runs (id, title, created_at) VALUES ('run-1', 'run', ?1)",
                [now],
            )
            .unwrap();
        store
            .lock()
            .execute(
                "INSERT INTO orchestration_dispatches (id, run_id, role, session_id, kind, started_at)
                 VALUES ('disp-1', 'run-1', 'worker', 'sess-1', 'fake', ?1)",
                [now],
            )
            .unwrap();

        assert!(store.is_orchestration_dispatch_session("sess-1").unwrap());
        assert!(
            !store
                .is_orchestration_dispatch_session("sess-other")
                .unwrap()
        );
    }
}
