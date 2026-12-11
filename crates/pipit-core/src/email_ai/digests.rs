use super::{privacy, EmailSummary, TargetLanguage};
use crate::i18n;
use crate::{
    database::Database,
    mailbox::{EFFECTIVE_FOLDER, NOT_MIRRORED_DRAFT},
    CoreError, Result,
};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

pub(super) const SUMMARY_COLUMNS: &str =
    "d.category,d.title,d.details,d.deadline_date,d.deadline_at,d.source_excerpted";
pub(super) const TODO_FOR_MESSAGE: &str = "(SELECT t.id FROM email_todos t WHERE t.message_id=m.id
        ORDER BY t.completed_at IS NOT NULL,t.rowid LIMIT 1)";

pub(super) fn inbox_condition() -> String {
    format!(
        "m.is_deleted=0 AND a.enabled=1 AND {NOT_MIRRORED_DRAFT}
         AND EXISTS (SELECT 1 FROM folders f
             WHERE f.account_id=m.account_id AND f.role='inbox' AND f.selectable=1
             AND {EFFECTIVE_FOLDER})"
    )
}

pub(super) fn require_inbox(db: &Database, message_id: &str, after_rules: bool) -> Result<()> {
    let eligible = db.with_connection(|db| {
        Ok(db.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM messages m JOIN accounts a ON a.id=m.account_id
                      WHERE m.id=?1 AND (NOT ?2 OR m.is_arrival=0) AND {})",
                inbox_condition()
            ),
            params![message_id, after_rules],
            |row| row.get::<_, bool>(0),
        )?)
    })?;
    if !eligible {
        return Err(CoreError::NotFound(
            i18n::pick(
                "邮件已不在有效收件箱",
                "The message is no longer in an eligible Inbox",
            )
            .into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct StoredDigest {
    pub message_id: String,
    #[serde(flatten)]
    pub summary: EmailSummary,
    pub target_language: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub todo_id: Option<String>,
}

pub(super) fn read_summary(
    row: &Row<'_>,
    offset: usize,
    tokens: &privacy::TokenMap,
) -> rusqlite::Result<EmailSummary> {
    Ok(restore_summary(
        EmailSummary {
            category: row.get(offset)?,
            title: row.get(offset + 1)?,
            details: row.get(offset + 2)?,
            deadline_date: row.get(offset + 3)?,
            deadline_at: row.get(offset + 4)?,
            source_excerpted: row.get(offset + 5)?,
        },
        tokens,
    ))
}

pub(super) fn restore_summary(
    mut summary: EmailSummary,
    tokens: &privacy::TokenMap,
) -> EmailSummary {
    summary.title = privacy::restore(&summary.title, tokens);
    summary.details = summary.details.map(|text| privacy::restore(&text, tokens));
    summary
}

pub(super) fn get(db: &Database, message_id: &str) -> Result<Option<StoredDigest>> {
    db.with_connection(|db| {
        Ok(db.query_row(
            &format!(
                "SELECT d.message_id,{SUMMARY_COLUMNS},d.target_language,d.created_at,d.updated_at,{TODO_FOR_MESSAGE}
                 FROM email_ai_digests d JOIN messages m ON m.id=d.message_id
                 WHERE d.message_id=?1 AND m.is_deleted=0"
            ),
            [message_id],
            |row| {
                Ok(StoredDigest {
                    message_id: row.get(0)?,
                    summary: read_summary(row, 1, &privacy::load_message_tokens(db, message_id)?)?,
                    target_language: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                    todo_id: row.get(10)?,
                })
            },
        ).optional()?)
    })
}

#[cfg(test)]
pub(super) fn save(
    db: &Database,
    message_id: &str,
    digest: &EmailSummary,
    language: TargetLanguage,
) -> Result<()> {
    save_protected(db, message_id, digest, language, &privacy::TokenMap::new())
}

pub(super) fn save_protected(
    db: &Database,
    message_id: &str,
    digest: &EmailSummary,
    language: TargetLanguage,
    tokens: &privacy::TokenMap,
) -> Result<()> {
    db.with_connection(|db| {
        let tx = db.transaction()?;
        let affected = tx.execute(
            "INSERT INTO email_ai_digests
                 (message_id,category,title,details,deadline_date,deadline_at,source_excerpted,target_language)
             SELECT id,?2,?3,?4,?5,?6,?7,?8 FROM messages WHERE id=?1 AND is_deleted=0
             ON CONFLICT(message_id) DO UPDATE SET
                 category=excluded.category,title=excluded.title,details=excluded.details,
                 deadline_date=excluded.deadline_date,deadline_at=excluded.deadline_at,
                 source_excerpted=excluded.source_excerpted,target_language=excluded.target_language,
                 updated_at=unixepoch()",
            params![
                message_id, digest.category.as_str(), digest.title, digest.details,
                digest.deadline_date, digest.deadline_at, digest.source_excerpted, language.code(),
            ],
        )?;
        if affected == 0 {
            return Err(CoreError::NotFound(i18n::pick("原邮件已不存在", "The original message no longer exists").into()));
        }
        privacy::save_tokens(&tx, message_id, &[&digest.title, digest.details.as_deref().unwrap_or_default()], tokens)?;
        tx.execute("DELETE FROM email_ai_digest_jobs WHERE message_id=?1", [message_id])?;
        tx.commit()?;
        Ok(())
    })
}

pub(super) fn count(db: &Database) -> Result<u64> {
    db.with_connection(|db| {
        Ok(db.query_row(
            "SELECT COUNT(*) FROM email_ai_digests d JOIN messages m ON m.id=d.message_id
             WHERE m.is_deleted=0",
            [],
            |row| row.get(0),
        )?)
    })
}

pub(super) fn clear(db: &Database) -> Result<usize> {
    db.with_connection(|db| {
        let tx = db.transaction()?;
        let count = tx.execute("DELETE FROM email_ai_digests", [])?;
        tx.execute("DELETE FROM email_ai_privacy_token_refs", [])?;
        tx.execute("DELETE FROM email_ai_privacy_tokens", [])?;
        tx.commit()?;
        Ok(count)
    })
}

pub(super) fn restore_cache(db: &Database) -> Result<Vec<String>> {
    db.with_connection(|db| {
        let tx = db.transaction()?;
        let rows = {
            let mut statement =
                tx.prepare("SELECT message_id,title,details FROM email_ai_digests")?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let mut restored = Vec::new();
        for (id, title, details) in rows {
            let tokens = privacy::load_message_tokens(&tx, &id)?;
            let plain_title = privacy::restore(&title, &tokens);
            let plain_details = details.as_ref().map(|text| privacy::restore(text, &tokens));
            if plain_title != title || plain_details != details {
                tx.execute(
                    "UPDATE email_ai_digests SET title=?2,details=?3 WHERE message_id=?1",
                    params![id, plain_title, plain_details],
                )?;
                restored.push(id);
            }
        }
        tx.execute("DELETE FROM email_ai_privacy_token_refs", [])?;
        tx.execute("DELETE FROM email_ai_privacy_tokens", [])?;
        tx.commit()?;
        Ok(restored)
    })
}
