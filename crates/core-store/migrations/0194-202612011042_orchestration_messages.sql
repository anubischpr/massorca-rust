-- Orchestration messages (CLI-13, decision 0194): messages between a Run's coordinator, its tasks and the agent sessions
-- that work for it. A message is never edited, only read. It goes with its Run, or with its task when a reset removes
-- that task; `in_reply_to` is cleared when the message it answers is removed.
CREATE TABLE orchestration_messages (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orchestration_runs(id) ON DELETE CASCADE,
    sender TEXT NOT NULL,
    to_kind TEXT NOT NULL CHECK(to_kind IN ('coordinator','task','session')),
    to_task_id TEXT REFERENCES orchestration_tasks(id) ON DELETE CASCADE,
    to_session TEXT,
    kind TEXT NOT NULL
        CHECK(kind IN ('status','dispatch','worker_done','merge_ready','escalation','handoff','decision_gate','question','heartbeat')),
    priority TEXT NOT NULL CHECK(priority IN ('normal','high','urgent')),
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    in_reply_to TEXT REFERENCES orchestration_messages(id) ON DELETE SET NULL,
    payload TEXT,
    created_at INTEGER NOT NULL,
    read_at INTEGER,
    CHECK((to_kind = 'task') = (to_task_id IS NOT NULL)),
    CHECK((to_kind = 'session') = (to_session IS NOT NULL))
);
CREATE INDEX orchestration_messages_by_recipient ON orchestration_messages (run_id, to_kind, to_task_id, to_session, read_at);
CREATE INDEX orchestration_messages_by_thread ON orchestration_messages (run_id, thread_id);
CREATE INDEX orchestration_messages_by_task ON orchestration_messages (to_task_id);
CREATE INDEX orchestration_messages_by_reply ON orchestration_messages (in_reply_to);
