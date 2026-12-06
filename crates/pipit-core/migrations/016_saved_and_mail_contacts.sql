DELETE FROM contacts;
DROP TABLE contact_correspondence;
DROP TABLE contact_history;

INSERT INTO correspondence_backfill (id,through_rowid)
SELECT 1,MAX(rowid) FROM messages HAVING MAX(rowid) IS NOT NULL
ON CONFLICT(id) DO UPDATE SET last_rowid=0,through_rowid=excluded.through_rowid;
