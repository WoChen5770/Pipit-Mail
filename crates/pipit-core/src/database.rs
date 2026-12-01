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
];

pub struct Database {
    connection: Mutex<Connection>,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
        )?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL DEFAULT (unixepoch()));")?;
        let version: usize = connection.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;
        if version > MIGRATIONS.len() {
            return Err(CoreError::Storage(
                "邮件数据库由较新的 Pipit Mail 创建，请升级应用".into(),
            ));
        }
        for (index, migration) in MIGRATIONS.iter().enumerate().skip(version) {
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
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CoreError::Internal("数据库连接锁不可用".into()))?;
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
}
