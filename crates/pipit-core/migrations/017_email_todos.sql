CREATE TABLE email_todos (
    id TEXT PRIMARY KEY,
    message_id TEXT NOT NULL,
    source_subject TEXT NOT NULL,
    action_excerpt TEXT NOT NULL,
    action_fingerprint BLOB NOT NULL,
    title TEXT NOT NULL,
    deadline_date TEXT,
    deadline_at INTEGER,
    reminder_mode TEXT NOT NULL CHECK(reminder_mode IN ('off', 'relative', 'custom')),
    reminder_at INTEGER,
    reminder_version INTEGER NOT NULL DEFAULT 1,
    reminder_processed_at INTEGER,
    reminder_status TEXT CHECK(reminder_status IN ('processed', 'missed', 'denied', 'failed')),
    created_at INTEGER NOT NULL,
    completed_at INTEGER,
    UNIQUE(message_id, action_fingerprint),
    CHECK(deadline_date IS NULL OR deadline_at IS NULL),
    CHECK((reminder_mode = 'off') = (reminder_at IS NULL))
);

CREATE INDEX email_todos_due ON email_todos(reminder_at)
    WHERE reminder_at IS NOT NULL AND completed_at IS NULL AND reminder_processed_at IS NULL;
