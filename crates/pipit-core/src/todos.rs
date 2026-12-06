mod reminders;
mod time;

pub use reminders::{
    claim_due, next_reminder, record_delivery_failure, ClaimedReminder, DeliveryFailure,
    ReminderClaim,
};

use crate::{database::Database, mailbox::EFFECTIVE_FOLDER, CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
pub use time::{ReminderMode, TodoFields, SIX_HOURS};
use uuid::Uuid;

const COLUMNS: &str = "id,message_id,source_subject,action_excerpt,title,deadline_date,deadline_at,
    reminder_mode,reminder_at,reminder_status,created_at,completed_at";

#[derive(Debug, Serialize)]
pub struct Todo {
    pub id: String,
    pub message_id: String,
    pub source_subject: String,
    pub action_excerpt: String,
    pub title: String,
    pub deadline_date: Option<String>,
    pub deadline_at: Option<i64>,
    pub reminder_mode: String,
    pub reminder_at: Option<i64>,
    pub reminder_status: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct TodoSelection {
    pub action_excerpt: String,
    #[serde(flatten)]
    pub fields: TodoFields,
}

#[derive(Debug, Serialize)]
pub struct TodoSource {
    pub message_id: String,
    pub folder_id: String,
}

pub fn normalize_excerpt(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fingerprint(value: &str) -> [u8; 32] {
    Sha256::digest(normalize_excerpt(value).to_lowercase().as_bytes()).into()
}

fn todo_row(row: &Row<'_>) -> rusqlite::Result<Todo> {
    Ok(Todo {
        id: row.get(0)?,
        message_id: row.get(1)?,
        source_subject: row.get(2)?,
        action_excerpt: row.get(3)?,
        title: row.get(4)?,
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
    .ok_or_else(|| CoreError::NotFound("待办已不存在".into()))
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

pub fn existing(database: &Database, message_id: &str, excerpts: &[&str]) -> Result<Vec<bool>> {
    database.with_connection(|db| {
        let mut query = db.prepare("SELECT EXISTS(SELECT 1 FROM email_todos WHERE message_id=?1 AND action_fingerprint=?2)")?;
        excerpts.iter().map(|excerpt| {
            Ok(query.query_row(params![message_id, &fingerprint(excerpt)[..]], |row| row.get(0))?)
        }).collect()
    })
}

pub fn save_batch(
    database: &Database,
    message_id: &str,
    selection: &[TodoSelection],
    now: i64,
) -> Result<()> {
    database.with_connection(|db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let subject: Option<String> = tx.query_row(
            "SELECT subject FROM messages WHERE id=?1 AND is_deleted=0",
            [message_id], |row| row.get(0),
        ).optional()?;
        for item in selection {
            let excerpt = normalize_excerpt(&item.action_excerpt);
            if excerpt.is_empty() || excerpt.len() > 65_536 {
                return Err(CoreError::InvalidInput("行动原文无效".into()));
            }
            let key = fingerprint(&excerpt);
            let added: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM email_todos WHERE message_id=?1 AND action_fingerprint=?2)",
                params![message_id, &key[..]], |row| row.get(0),
            )?;
            if added {
                continue;
            }
            let subject = subject.as_ref().ok_or_else(|| CoreError::NotFound("原邮件已不可用".into()))?;
            let fields = &item.fields;
            time::validate(fields)?;
            let reminder = time::schedule(fields, None, now)?;
            tx.execute(
                "INSERT INTO email_todos (id,message_id,source_subject,action_excerpt,action_fingerprint,title,
                    deadline_date,deadline_at,reminder_mode,reminder_at,created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![Uuid::new_v4().to_string(), message_id, subject, excerpt, &key[..], fields.title.trim(),
                    fields.deadline_date, fields.deadline_at, reminder.mode.as_str(), reminder.at, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
}

pub fn edit(database: &Database, id: &str, fields: &TodoFields, now: i64) -> Result<()> {
    time::validate(fields)?;
    database.with_connection(|db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old = find(&tx, id)?;
        let reminder = time::schedule(fields, Some(&old), now)?;
        tx.execute(
            "UPDATE email_todos SET title=?2,deadline_date=?3,deadline_at=?4,reminder_mode=?5,reminder_at=?6,
                reminder_version=reminder_version+?7,
                reminder_processed_at=CASE WHEN ?7 THEN NULL ELSE reminder_processed_at END,
                reminder_status=CASE WHEN ?7 THEN NULL ELSE reminder_status END WHERE id=?1",
            params![id, fields.title.trim(), fields.deadline_date, fields.deadline_at, reminder.mode.as_str(), reminder.at, reminder.replaced],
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
        return Err(CoreError::NotFound("待办已不存在".into()));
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
