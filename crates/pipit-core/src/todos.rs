use crate::i18n;
mod reminders;
mod time;

pub use reminders::{
    claim_due, next_reminder, record_delivery_failure, ClaimedReminder, DeliveryFailure,
    ReminderClaim,
};

use crate::{database::Database, mailbox::EFFECTIVE_FOLDER, CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::Serialize;
pub use time::{ReminderMode, TodoFields, SIX_HOURS};
use uuid::Uuid;

const COLUMNS: &str = "id,message_id,source_subject,action_excerpt,title,deadline_date,deadline_at,
    reminder_mode,reminder_at,reminder_status,created_at,completed_at,details";

#[derive(Debug, Serialize)]
pub struct Todo {
    pub id: String,
    pub message_id: String,
    pub source_subject: String,
    pub action_excerpt: String,
    pub title: String,
    pub details: Option<String>,
    pub deadline_date: Option<String>,
    pub deadline_at: Option<i64>,
    pub reminder_mode: String,
    pub reminder_at: Option<i64>,
    pub reminder_status: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct TodoSource {
    pub message_id: String,
    pub folder_id: String,
}

fn todo_row(row: &Row<'_>) -> rusqlite::Result<Todo> {
    Ok(Todo {
        id: row.get(0)?,
        message_id: row.get(1)?,
        source_subject: row.get(2)?,
        action_excerpt: row.get(3)?,
        title: row.get(4)?,
        details: row.get(12)?,
        deadline_date: row.get(5)?,
        deadline_at: row.get(6)?,
        reminder_mode: row.get(7)?,
        reminder_at: row.get(8)?,
        reminder_status: row.get(9)?,
        created_at: row.get(10)?,
        completed_at: row.get(11)?,
    })
}

fn find(db: &Connection, id: &str) -> Result<Todo> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM email_todos WHERE id=?1"),
        [id],
        todo_row,
    )
    .optional()?
    .ok_or_else(|| CoreError::NotFound(i18n::pick("待办已不存在", "Todo no longer exists").into()))
}

pub fn list(database: &Database) -> Result<Vec<Todo>> {
    database.with_connection(|db| {
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM email_todos ORDER BY rowid DESC"
        ))?;
        let rows = query.query_map([], todo_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub fn count_pending(database: &Database) -> Result<i64> {
    database.with_connection(|db| {
        Ok(db.query_row(
            "SELECT count(*) FROM email_todos WHERE completed_at IS NULL",
            [],
            |row| row.get(0),
        )?)
    })
}

pub fn save_for_message(
    database: &Database,
    message_id: &str,
    fields: &TodoFields,
    now: i64,
) -> Result<String> {
    database.with_connection(|db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Keep legacy records and prefer a pending task when a message already has several.
        let existing: Option<String> = tx.query_row(
            "SELECT id FROM email_todos WHERE message_id=?1
             ORDER BY completed_at IS NOT NULL, rowid LIMIT 1",
            [message_id], |row| row.get(0),
        ).optional()?;
        if let Some(id) = existing {
            tx.commit()?;
            return Ok(id);
        }
        let subject: String = tx.query_row(
            "SELECT subject FROM messages WHERE id=?1 AND is_deleted=0",
            [message_id], |row| row.get(0),
        ).optional()?.ok_or_else(|| CoreError::NotFound(i18n::pick("原邮件已不可用", "The original message is no longer available").into()))?;
        time::validate(fields)?;
        let reminder = time::schedule(fields, None, now)?;
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO email_todos (id,message_id,source_subject,action_excerpt,action_fingerprint,title,
                deadline_date,deadline_at,reminder_mode,reminder_at,created_at,details)
             VALUES (?1,?2,?3,'',X'',?4,?5,?6,?7,?8,?9,?10)",
            params![id, message_id, subject, fields.title.trim(), fields.deadline_date, fields.deadline_at,
                reminder.mode.as_str(), reminder.at, now, fields.normalized_details()],
        )?;
        tx.commit()?;
        Ok(id)
    })
}

pub fn edit(database: &Database, id: &str, fields: &TodoFields, now: i64) -> Result<()> {
    time::validate(fields)?;
    database.with_connection(|db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old = find(&tx, id)?;
        let reminder = time::schedule(fields, Some(&old), now)?;
        tx.execute(
            "UPDATE email_todos SET title=?2,deadline_date=?3,deadline_at=?4,reminder_mode=?5,reminder_at=?6,details=?8,
                reminder_version=reminder_version+?7,
                reminder_processed_at=CASE WHEN ?7 THEN NULL ELSE reminder_processed_at END,
                reminder_status=CASE WHEN ?7 THEN NULL ELSE reminder_status END WHERE id=?1",
            params![id, fields.title.trim(), fields.deadline_date, fields.deadline_at, reminder.mode.as_str(),
                reminder.at, reminder.replaced, fields.normalized_details()],
        )?;
        tx.commit()?;
        Ok(())
    })
}

pub fn set_completed(database: &Database, id: &str, completed: bool, now: i64) -> Result<()> {
    database.with_connection(|db| {
        let changed = db.execute(
            "UPDATE email_todos SET
                reminder_processed_at=CASE WHEN NOT ?2 AND completed_at IS NOT NULL
                    AND reminder_at<=?3 AND reminder_processed_at IS NULL THEN ?3 ELSE reminder_processed_at END,
                reminder_status=CASE WHEN NOT ?2 AND completed_at IS NOT NULL
                    AND reminder_at<=?3 AND reminder_processed_at IS NULL THEN 'missed' ELSE reminder_status END,
                completed_at=CASE WHEN ?2 THEN COALESCE(completed_at, ?3) ELSE NULL END WHERE id=?1",
            params![id, completed, now],
        )?;
        require_todo(changed)
    })
}

pub fn delete(database: &Database, id: &str) -> Result<()> {
    database.with_connection(|db| {
        require_todo(db.execute("DELETE FROM email_todos WHERE id=?1", [id])?)
    })
}

fn require_todo(changed: usize) -> Result<()> {
    if changed == 0 {
        return Err(CoreError::NotFound(
            i18n::pick("待办已不存在", "Todo no longer exists").into(),
        ));
    }
    Ok(())
}

pub fn source(database: &Database, id: &str) -> Result<Option<TodoSource>> {
    database.with_connection(|db| {
        Ok(db.query_row(
            &format!("SELECT m.id, f.id FROM email_todos t
             JOIN messages m ON m.id=t.message_id AND m.is_deleted=0
             JOIN folders f ON f.account_id=m.account_id AND f.selectable=1 AND {EFFECTIVE_FOLDER}
             WHERE t.id=?1
             ORDER BY (f.id IS m.move_to) DESC,
                CASE f.role WHEN 'inbox' THEN 0 WHEN 'archive' THEN 1 WHEN 'trash' THEN 3 ELSE 2 END, f.id
             LIMIT 1"),
            [id], |row| Ok(TodoSource { message_id: row.get(0)?, folder_id: row.get(1)? }),
        ).optional()?)
    })
}

#[cfg(test)]
mod tests;
