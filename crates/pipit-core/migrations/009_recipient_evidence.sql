CREATE TABLE message_recipients (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    address_key TEXT NOT NULL,
    visible INTEGER NOT NULL,
    delivery INTEGER NOT NULL,
    PRIMARY KEY (message_id, address_key)
) WITHOUT ROWID;

CREATE INDEX message_recipients_by_address ON message_recipients(address_key, message_id);

CREATE TABLE recipient_backfill (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    last_rowid INTEGER NOT NULL DEFAULT 0,
    through_rowid INTEGER NOT NULL
);

INSERT INTO recipient_backfill (id, through_rowid)
SELECT 1, MAX(rowid) FROM messages HAVING MAX(rowid) IS NOT NULL;
