use crate::i18n;
use crate::{CoreError, Result};
use rusqlite::Connection;
use std::{path::Path, sync::Mutex, time::Duration};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_initial.sql"),
    include_str!("../migrations/002_search_queue.sql"),
    include_str!("../migrations/003_mail_sync.sql"),
    include_str!("../migrations/004_composition.sql"),
    include_str!("../migrations/005_folder_management.sql"),
    include_str!("../migrations/006_account_avatars.sql"),
    include_str!("../migrations/007_local_contacts.sql"),
    include_str!("../migrations/008_mail_identities.sql"),
    include_str!("../migrations/009_recipient_evidence.sql"),
    include_str!("../migrations/010_message_correspondence.sql"),
    include_str!("../migrations/011_compose_delivery_mode.sql"),
    include_str!("../migrations/012_contact_stars.sql"),
    include_str!("../migrations/013_draft_snapshots.sql"),
    include_str!("../migrations/014_draft_sync.sql"),
    include_str!("../migrations/015_draft_edit_sessions.sql"),
    include_str!("../migrations/016_saved_and_mail_contacts.sql"),
    include_str!("../migrations/017_email_todos.sql"),
    include_str!("../migrations/018_email_todo_details.sql"),
    include_str!("../migrations/019_email_ai_digests.sql"),
    include_str!("../migrations/020_email_ai_privacy.sql"),
    include_str!("../migrations/021_undo_send.sql"),
];

pub struct Database {
    connection: Mutex<Connection>,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_migrations(path, MIGRATIONS)
    }

    #[cfg(test)]
    pub(crate) fn open_through(path: impl AsRef<Path>, version: usize) -> Result<Self> {
        Self::open_with_migrations(path, &MIGRATIONS[..version])
    }

    fn open_with_migrations(path: impl AsRef<Path>, migrations: &[&str]) -> Result<Self> {
        let mut connection = Connection::open(path)?;
        crate::contacts::register_functions(&connection)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-32000; PRAGMA mmap_size=268435456;",
        )?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL DEFAULT (unixepoch()));")?;
        let version: usize = connection.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;
        if version > migrations.len() {
            return Err(CoreError::Storage(
                i18n::pick("邮件数据库由较新的 Pipit Mail 创建，请升级应用", "This mail database was created by a newer version of Pipit Mail. Update the app.").into(),
            ));
        }
        for (index, migration) in migrations.iter().enumerate().skip(version) {
            let transaction = connection.transaction()?;
            transaction.execute_batch(migration)?;
            transaction.execute(
                "INSERT INTO schema_migrations(version) VALUES (?1)",
                [(index + 1) as i64],
            )?;
            transaction.commit()?;
        }
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    pub fn with_connection<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut connection = self.connection.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "数据库连接锁不可用",
                    "The database connection is temporarily unavailable",
                )
                .into(),
            )
        })?;
        f(&mut connection)
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.with_connection(|connection| {
            connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compose::Draft, signatures};
    use rusqlite::params;

    #[test]
    fn migrations_are_forward_only_and_idempotent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mail.db");
        let database = Database::open(&path).unwrap();
        database.with_connection(|connection| {
            let mode: String = connection.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
            assert_eq!(mode, "wal");
            let tables: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('accounts','folders','messages','message_folders','attachments','pending_ops','drafts','outbox','rules','signatures')", [], |row| row.get(0))?;
            assert_eq!(tables, 10);
            Ok(())
        }).unwrap();
        drop(database);
        let reopened = Database::open(&path).unwrap();
        reopened
            .with_connection(|connection| {
                let count: i64 =
                    connection.query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                        row.get(0)
                    })?;
                assert_eq!(count, MIGRATIONS.len() as i64);
                connection.execute("INSERT INTO schema_migrations(version) VALUES (999)", [])?;
                Ok(())
            })
            .unwrap();
        drop(reopened);
        assert!(matches!(Database::open(path), Err(CoreError::Storage(_))));
    }

    #[test]
    fn contact_upgrade_resumes_all_cached_envelopes_and_preserves_message_stars() {
        use crate::contacts::{self, correspondence, ContactSource};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-contacts.db");
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY);")
            .unwrap();
        for (index, migration) in MIGRATIONS.iter().take(15).enumerate() {
            legacy.execute_batch(migration).unwrap();
            legacy
                .execute("INSERT INTO schema_migrations VALUES (?1)", [index + 1])
                .unwrap();
        }
        legacy.execute_batch(
            "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
                                  imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
             VALUES ('a','Owner','owner@example.test','owner','generic','password',
                     'imap.example.test',993,'tls','smtp.example.test',465,'tls');
             INSERT INTO folders(id,account_id,name,role) VALUES ('inbox','a','INBOX','inbox');
             INSERT INTO contacts(id,email_key,email,display_name,is_starred) VALUES
                 ('previous','peer@example.test','peer@example.test','Legacy name',1),
                 ('orphan','missing@example.test','missing@example.test','Old manual',0);
             INSERT INTO contact_removals(email_key) VALUES ('hidden@example.test');
             INSERT INTO messages(id,account_id,sender_address,sender_name,date,is_starred) VALUES
                 ('old','a','peer@example.test','Very old name',1,1),
                 ('hidden','a','hidden@example.test','Hidden history',2,0),
                 ('latest','a','peer@example.test','Mail name',2500,0);
             INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid) VALUES
                 ('old','inbox',1,1),('hidden','inbox',1,2),('latest','inbox',1,3);
             INSERT INTO message_correspondence(message_id,sender_key,direction,contact_star_applied)
                VALUES ('old','peer@example.test','received',1);
             INSERT INTO pending_ops(id,account_id,message_id,kind,payload_json)
                VALUES ('existing-star','a','old','star','{}');",
        ).unwrap();
        drop(legacy);

        let db = Database::open(&path).unwrap();
        assert_eq!(
            correspondence::directory(&db, &Default::default())
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            contacts::get(&db, "peer@example.test").unwrap().source,
            ContactSource::Mail
        );
        assert!(correspondence::backfill(&db, 1).unwrap().has_more());
        drop(db);

        let db = Database::open(&path).unwrap();
        db.with_connection(|db| {
            let cursor = db.query_row(
                "SELECT last_rowid FROM correspondence_backfill",
                [],
                |row| row.get::<_, i64>(0),
            )?;
            assert_eq!(cursor, 1);
            db.execute_batch(
                "INSERT INTO messages(id,account_id,sender_address,sender_name,date) VALUES
                    ('first-sync','a','new@example.test','New sender',3000),
                    ('later','a','peer@example.test','',4000),
                    ('still-hidden','a','hidden@example.test','Still hidden',5000);
                 INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid) VALUES
                    ('first-sync','inbox',1,4),('later','inbox',1,5),('still-hidden','inbox',1,6);",
            )?;
            for id in ["first-sync", "later", "still-hidden"] {
                assert!(correspondence::record_with_contact_star(db, id)?.is_none());
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            contacts::get(&db, "new@example.test").unwrap().display_name,
            "New sender"
        );
        while correspondence::backfill(&db, 1).unwrap().has_more() {}
        let history = correspondence::history(&db, "peer@example.test").unwrap();
        assert!(!history.preparing);
        assert_eq!(history.contact.contact.display_name, "Mail name");
        assert_eq!(history.contact.created_at, 1);
        assert_eq!(history.contact.received_count, 3);
        assert!(!history.contact.is_starred);
        for email in ["hidden@example.test", "missing@example.test"] {
            assert!(contacts::find(&db, email).unwrap().is_none());
        }
        db.with_connection(|db| {
            let starred =
                db.query_row("SELECT id FROM messages WHERE is_starred=1", [], |row| {
                    row.get::<_, String>(0)
                })?;
            assert_eq!(starred, "old");
            let mut statement = db.prepare("SELECT id FROM pending_ops WHERE kind='star'")?;
            let ops = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(ops, ["existing-star"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn upgrading_keeps_previous_signatures_drafts_and_queued_messages() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("legacy.db");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL DEFAULT (unixepoch()));").unwrap();
        for (index, migration) in MIGRATIONS.iter().take(7).enumerate() {
            connection.execute_batch(migration).unwrap();
            connection
                .execute(
                    "INSERT INTO schema_migrations(version) VALUES (?1)",
                    [index + 1],
                )
                .unwrap();
        }
        let old_queue = serde_json::json!({
            "id": "queued", "account_id": "owner", "subject": "queued subject", "to": [],
            "cc": [], "bcc": [], "html": "<p>Body</p>", "asset_ids": [], "in_reply_to": null,
            "references": [], "signature_id": "new", "signature_html": "<p>Queued snapshot</p>",
            "kind": "new", "updated_at": 1
        })
        .to_string();
        connection
            .execute_batch(
                "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
                                  imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
             VALUES ('owner','Owner','owner@example.test','owner@example.test','generic','password',
                     'imap.example.test',993,'tls','smtp.example.test',465,'tls');
             INSERT INTO signatures VALUES ('new','owner','New','<p>New preset</p>',1,0);
             INSERT INTO signatures VALUES ('reply','owner','Reply','<p>Reply preset</p>',0,1);
             INSERT INTO drafts(id,account_id,signature_id,signature_html)
             VALUES ('old','owner','reply','<p>Saved snapshot</p>');
             INSERT INTO eml_blobs(path) VALUES ('existing.eml');
             INSERT INTO messages(id,account_id,date) VALUES ('old-message','owner',1);",
            )
            .unwrap();
        connection.execute(
            "INSERT INTO outbox(id,account_id,draft_json,eml_path,smtp_accepted) VALUES ('queued','owner',?1,?2,1)",
            params![old_queue, "existing.eml"],
        ).unwrap();
        drop(connection);

        let database = Database::open(&path).unwrap();
        assert_eq!(signatures::global(&database).unwrap(), "");
        let dedicated = signatures::list_dedicated(&database).unwrap();
        assert_eq!(dedicated.len(), 1);
        assert_eq!(dedicated[0].id, "new");
        database.with_connection(|db| {
            let draft: (String, String, String, Option<bool>) = db.query_row(
                "SELECT signature_id,signature_html,sender_json,signature_automatic FROM drafts WHERE id='old'",
                [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            assert_eq!(draft, ("reply".into(), "<p>Saved snapshot</p>".into(), "null".into(), None));
            let (queue, path, accepted): (String, String, bool) = db.query_row(
                "SELECT draft_json,eml_path,smtp_accepted FROM outbox WHERE id='queued'",
                [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(queue, old_queue);
            let queue: Draft = serde_json::from_str(&queue).unwrap();
            assert!(queue.sender.is_none() && queue.signature_automatic.is_none());
            assert_eq!(queue.signature_html, "<p>Queued snapshot</p>");
            assert_eq!(path, "existing.eml");
            assert!(accepted);
            let through: i64 = db.query_row("SELECT through_rowid FROM recipient_backfill", [], |row| row.get(0))?;
            assert_eq!(through, 1);
            Ok(())
        }).unwrap();

        database
            .with_connection(|db| {
                db.execute(
                    "UPDATE signatures SET html='<p>&nbsp;</p>' WHERE id='new'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            signatures::list_dedicated(&database).unwrap()[0].id,
            "reply"
        );
        let saved = signatures::save_dedicated(&database, "owner", "<p>Dedicated</p>".into())
            .unwrap()
            .unwrap();
        assert_eq!(saved.id, "reply");
        assert_eq!(
            signatures::list_dedicated(&database).unwrap()[0].html,
            "<p>Dedicated</p>"
        );
        assert!(
            signatures::save_dedicated(&database, "owner", "<p> &nbsp; </p>".into())
                .unwrap()
                .is_none()
        );
        assert!(signatures::list_dedicated(&database).unwrap().is_empty());
        database
            .with_connection(|db| {
                let signatures: i64 = db.query_row(
                    "SELECT COUNT(*) FROM signatures WHERE account_id='owner'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(signatures, 2);
                let snapshot: String = db.query_row(
                    "SELECT signature_html FROM drafts WHERE id='old'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(snapshot, "<p>Saved snapshot</p>");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn upgrading_binds_a_cached_legacy_draft_by_mailbox_epoch_and_uid() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("before-draft-snapshots.db");
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE schema_migrations (
            version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL DEFAULT (unixepoch())
        );",
            )
            .unwrap();
        for (index, migration) in MIGRATIONS.iter().take(12).enumerate() {
            legacy.execute_batch(migration).unwrap();
            legacy
                .execute(
                    "INSERT INTO schema_migrations(version) VALUES (?1)",
                    [index + 1],
                )
                .unwrap();
        }
        legacy.execute_batch("INSERT INTO accounts (id,display_name,email,username,provider,
            auth_type,imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
            VALUES ('owner','Owner','owner@example.test','owner','gmail','password',
            'imap.example.test',993,'tls','smtp.example.test',465,'tls');
            INSERT INTO folders(id,account_id,name,role) VALUES ('folder','owner','Drafts','drafts');
            INSERT INTO drafts(id,account_id,html,remote_folder_id,remote_uidvalidity,remote_uid,
                revision,synced_revision,send_separately)
            VALUES ('88888888-8888-4888-8888-888888888888','owner','<p>Saved</p>','folder',7,9,2,2,1);
            INSERT INTO messages(id,account_id,date,message_id_header,provider_message_id)
            VALUES ('mirror','owner',1,'88888888-8888-4888-8888-888888888888-2@draft.pipit.local','stable');
            INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid)
            VALUES ('mirror','folder',7,9);
            INSERT INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
            VALUES ('owner','folder',7,8);").unwrap();
        drop(legacy);

        let database = Database::open(path).unwrap();
        database
            .with_connection(|db| {
                let draft: (String, String, String, String, bool) = db.query_row(
                "SELECT remote_cache_id,remote_provider_id,recipient_input_json,html,send_separately
                    FROM drafts WHERE account_id='owner'", [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )?;
                assert_eq!(
                    draft,
                    (
                        "mirror".into(),
                        "stable".into(),
                        "{}".into(),
                        "<p>Saved</p>".into(),
                        true
                    )
                );
                let cleanup: i64 = db.query_row(
                    "SELECT uid FROM draft_cleanup WHERE folder_id='folder'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(cleanup, 8);
                Ok(())
            })
            .unwrap();
    }
}
