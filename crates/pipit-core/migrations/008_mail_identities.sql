CREATE TABLE account_aliases (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    email TEXT NOT NULL,
    address_key TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    send_enabled INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, address_key)
);

CREATE TABLE global_signature (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    html TEXT NOT NULL
);

ALTER TABLE drafts ADD COLUMN sender_json TEXT NOT NULL DEFAULT 'null';
ALTER TABLE drafts ADD COLUMN signature_automatic INTEGER;
