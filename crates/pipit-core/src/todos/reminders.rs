use crate::{database::Database, Result};
use chrono::{DateTime, Local, NaiveDate};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

const SCHEDULED: &str =
    "completed_at IS NULL AND reminder_processed_at IS NULL AND reminder_at IS NOT NULL";

#[derive(Debug)]
pub struct ClaimedReminder {
    pub todo_id: String,
    pub title: String,
    pub version: i64,
}

#[derive(Debug)]
pub enum ReminderClaim {
    Idle,
    NeedsAuthorization,
    Missed,
    Ready(ClaimedReminder),
}

#[derive(Debug, Clone, Copy)]
pub enum DeliveryFailure {
    Denied,
    Failed,
}

pub fn next_reminder(database: &Database) -> Result<Option<i64>> {
    database.with_connection(|db| {
        Ok(db.query_row(
            &format!("SELECT min(reminder_at) FROM email_todos WHERE {SCHEDULED}"),
            [],
            |row| row.get(0),
        )?)
    })
}

pub fn claim_due(
    database: &Database,
    now: i64,
    catch_up_before: i64,
    authorization_checked: bool,
) -> Result<ReminderClaim> {
    let today = DateTime::from_timestamp(now, 0).map_or_else(
        || Local::now().date_naive(),
        |date| date.with_timezone(&Local).date_naive(),
    );
    claim_on(database, now, today, catch_up_before, authorization_checked)
}

pub(super) fn claim_on(
    database: &Database,
    now: i64,
    today: NaiveDate,
    catch_up_before: i64,
    authorization_checked: bool,
) -> Result<ReminderClaim> {
    let today = today.to_string();
    database.with_connection(|db| {
        // Make a claim durable before handing the reminder off to the OS.
        let synchronous: i64 = db.pragma_query_value(None, "synchronous", |row| row.get(0))?;
        db.pragma_update(None, "synchronous", "FULL")?;
        let result: Result<ReminderClaim> = (|| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let due = tx.query_row(
                &format!("SELECT id,title,reminder_version,reminder_at,
                    (coalesce(deadline_at<=?1,0) OR coalesce(deadline_date<?2,0))
                    FROM email_todos WHERE {SCHEDULED} AND reminder_at<=?1 ORDER BY reminder_at,rowid LIMIT 1"),
                params![now, today],
                |row| Ok((
                    ClaimedReminder { todo_id: row.get(0)?, title: row.get(1)?, version: row.get(2)? },
                    row.get::<_, i64>(3)?,
                    row.get::<_, bool>(4)?,
                )),
            ).optional()?;
            let Some((reminder, at, overdue)) = due else { return Ok(ReminderClaim::Idle) };
            let missed = at < catch_up_before && overdue;
            if !missed && !authorization_checked {
                return Ok(ReminderClaim::NeedsAuthorization);
            }
            tx.execute(
                "UPDATE email_todos SET reminder_processed_at=?2,reminder_status=?3 WHERE id=?1",
                params![reminder.todo_id, now, if missed { "missed" } else { "processed" }],
            )?;
            tx.commit()?;
            Ok(if missed { ReminderClaim::Missed } else { ReminderClaim::Ready(reminder) })
        })();
        let restored = db.pragma_update(None, "synchronous", synchronous);
        let claim = result?;
        restored?;
        Ok(claim)
    })
}

pub fn record_delivery_failure(
    database: &Database,
    reminder: &ClaimedReminder,
    failure: DeliveryFailure,
) -> Result<()> {
    database.with_connection(|db| {
        db.execute(
            "UPDATE email_todos SET reminder_status=?3
             WHERE id=?1 AND reminder_version=?2 AND reminder_status='processed'",
            params![
                reminder.todo_id,
                reminder.version,
                match failure {
                    DeliveryFailure::Denied => "denied",
                    DeliveryFailure::Failed => "failed",
                }
            ],
        )?;
        Ok(())
    })
}
