CREATE TABLE pending_folder_changes (
    account_id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    old_name TEXT NOT NULL,
    new_name TEXT,
    delimiter TEXT
);
