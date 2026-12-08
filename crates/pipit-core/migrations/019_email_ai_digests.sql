ALTER TABLE messages ADD COLUMN ai_arrived_at INTEGER;

CREATE TABLE email_ai_digests (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    category TEXT NOT NULL CHECK(category IN ('important', 'personal', 'notification', 'newsletter', 'promotion', 'other')),
    title TEXT NOT NULL,
    details TEXT,
    deadline_date TEXT,
    deadline_at INTEGER,
    source_excerpted INTEGER NOT NULL DEFAULT 0,
    target_language TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK(deadline_date IS NULL OR deadline_at IS NULL)
);

CREATE TABLE email_ai_digest_jobs (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    scope_since INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending', 'skipped', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE email_ai_digest_queue_state (
    id INTEGER PRIMARY KEY CHECK(id=1),
    scope_since INTEGER NOT NULL
);

CREATE INDEX email_ai_digest_jobs_ready ON email_ai_digest_jobs(scope_since, next_retry_at, message_id)
    WHERE status='pending';
CREATE INDEX email_ai_summary_inbox_date ON messages(date DESC, account_id)
    WHERE is_deleted=0;
