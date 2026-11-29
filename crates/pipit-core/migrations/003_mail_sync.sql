ALTER TABLE folders ADD COLUMN display_name TEXT NOT NULL DEFAULT '';
ALTER TABLE folders ADD COLUMN selectable INTEGER NOT NULL DEFAULT 1;
ALTER TABLE messages ADD COLUMN move_from TEXT REFERENCES folders(id) ON DELETE SET NULL;
ALTER TABLE messages ADD COLUMN move_to TEXT REFERENCES folders(id) ON DELETE SET NULL;
ALTER TABLE messages ADD COLUMN is_arrival INTEGER NOT NULL DEFAULT 0;

CREATE INDEX messages_date ON messages(date DESC, id);
CREATE INDEX messages_uncached ON messages(account_id, date DESC) WHERE eml_path IS NULL;
CREATE INDEX folders_account_role ON folders(account_id, role);
CREATE INDEX pending_ops_message ON pending_ops(message_id, kind);
