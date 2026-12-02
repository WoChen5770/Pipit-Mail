use crate::{database::Database, mailbox::normalize_address, CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod correspondence;
mod evidence;
#[cfg(test)]
mod tests;
pub(crate) use evidence::{reconcile_in, record_message, record_outgoing};

const SELECT_CONTACT: &str = "SELECT id,email,display_name FROM contacts";
const SEARCH: &str = "(?1='' OR instr(name_key,?1)>0 OR instr(email_key,?1)>0)
    AND email_key NOT IN (SELECT value FROM json_each(?4))";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub email: String,
    pub display_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ContactQuery {
    pub query: String,
    pub offset: usize,
    pub limit: usize,
    pub exclude: Vec<String>,
}

impl Default for ContactQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            offset: 0,
            limit: 100,
            exclude: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ContactPage {
    pub contacts: Vec<Contact>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageContact {
    pub email: String,
    pub display_name: String,
    pub contact: Option<Contact>,
}

#[derive(Debug)]
pub struct HistoryProgress {
    pub processed: usize,
    pub contacts_added: usize,
    pub complete: bool,
}

pub fn reconcile(database: &Database, limit: usize) -> Result<usize> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let created = reconcile_in(&transaction, limit)?;
        transaction.commit()?;
        Ok(created)
    })
}

pub fn process_history(database: &Database, limit: usize) -> Result<HistoryProgress> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let progress = evidence::history_batch(&transaction, limit.clamp(1, 100))?;
        transaction.commit()?;
        Ok(progress)
    })
}

pub(crate) async fn run_in_background(sync: std::sync::Arc<crate::sync::MailSync>) {
    loop {
        let database = sync.database.clone();
        let result = tokio::task::spawn_blocking(move || {
            (
                process_history(&database, 100),
                correspondence::backfill(&database, 100),
            )
        })
        .await;
        let delay = match result {
            Ok((history, correspondence)) => {
                let had_error = history.is_err() || correspondence.is_err();
                let (contacts_added, history_pending) = match history {
                    Ok(progress) => (progress.contacts_added > 0, !progress.complete),
                    Err(error) => {
                        eprintln!("Could not update local contacts: {error}");
                        (false, false)
                    }
                };
                let (correspondence_ready, correspondence_pending) = match correspondence {
                    Ok(progress) => {
                        for account in progress.starred_accounts() {
                            sync.changed(account);
                            sync.wake(Some(account)).await;
                        }
                        (progress.completed(), progress.has_more())
                    }
                    Err(error) => {
                        eprintln!("Could not index contact correspondence: {error}");
                        (false, false)
                    }
                };
                if contacts_added || correspondence_ready {
                    sync.emit(crate::events::CoreEvent::ContactsChanged);
                }
                if contacts_added || history_pending || correspondence_pending {
                    50
                } else if had_error {
                    30_000
                } else {
                    2000
                }
            }
            Err(error) => {
                eprintln!("Local contact worker failed: {error}");
                30_000
            }
        };
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
}

pub fn message_sender(database: &Database, message_id: &str) -> Result<Option<MessageContact>> {
    database.with_connection(|db| evidence::message_sender(db, message_id))
}

pub fn save_message_sender(
    database: &Database,
    message_id: &str,
    display_name: &str,
) -> Result<Contact> {
    let name = validate_name(display_name)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let sender = evidence::message_sender(&transaction, message_id)?
            .ok_or_else(|| CoreError::InvalidInput("当前邮件没有可添加的外部发件人".into()))?;
        let key = normalize_address(&sender.email)?;
        let contact = save_in(&transaction, &sender.email, &key, &name)?;
        transaction.commit()?;
        Ok(contact)
    })
}

pub fn search(database: &Database, query: &ContactQuery) -> Result<ContactPage> {
    let term = query.query.trim().to_lowercase();
    if term.len() > 1000 {
        return Err(CoreError::InvalidInput("联系人搜索内容过长".into()));
    }
    let offset = i64::try_from(query.offset)
        .map_err(|_| CoreError::InvalidInput("联系人分页位置无效".into()))?;
    let excluded: Vec<_> = query
        .exclude
        .iter()
        .filter_map(|value| normalize_address(value).ok())
        .collect();
    let excluded = serde_json::to_string(&excluded)
        .map_err(|_| CoreError::Internal("联系人查询失败".into()))?;
    database.with_connection(|db| {
        let total = db.query_row(
            &format!("SELECT COUNT(*) FROM contacts WHERE {SEARCH}"),
            params![term, query.limit.clamp(1, 100) as i64, offset, excluded],
            |row| row.get(0),
        )?;
        let mut statement = db.prepare(&format!(
            "{SELECT_CONTACT} WHERE {SEARCH}
            ORDER BY CASE WHEN name_key='' THEN email_key ELSE name_key END,id
            LIMIT ?2 OFFSET ?3"
        ))?;
        let contacts = statement
            .query_map(
                params![term, query.limit.clamp(1, 100) as i64, offset, excluded],
                read_contact,
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ContactPage { contacts, total })
    })
}

pub fn find(database: &Database, email: &str) -> Result<Option<Contact>> {
    let key = normalize_address(email)?;
    database.with_connection(|db| find_key(db, &key))
}

pub fn get(database: &Database, id: &str) -> Result<Contact> {
    database.with_connection(|db| {
        db.query_row(&format!("{SELECT_CONTACT} WHERE id=?1"), [id], read_contact)
            .optional()?
            .ok_or_else(|| CoreError::NotFound("联系人已不存在".into()))
    })
}

pub fn save(database: &Database, email: &str, display_name: &str) -> Result<Contact> {
    let key = normalize_address(email)?;
    let name = validate_name(display_name)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let contact = save_in(&transaction, email.trim(), &key, &name)?;
        transaction.commit()?;
        Ok(contact)
    })
}

pub fn rename(database: &Database, id: &str, display_name: &str) -> Result<Contact> {
    let name = validate_name(display_name)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        if transaction.execute(
            "UPDATE contacts SET display_name=?2,name_key=?3,updated_at=unixepoch() WHERE id=?1",
            params![id, name, name.to_lowercase()],
        )? == 0
        {
            return Err(CoreError::NotFound("联系人已不存在".into()));
        }
        let contact =
            transaction.query_row(&format!("{SELECT_CONTACT} WHERE id=?1"), [id], read_contact)?;
        transaction.commit()?;
        Ok(contact)
    })
}

pub fn remove(database: &Database, id: &str) -> Result<()> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let key: String = transaction
            .query_row("SELECT email_key FROM contacts WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .ok_or_else(|| CoreError::NotFound("联系人已不存在".into()))?;
        transaction.execute(
            "INSERT INTO contact_removals(email_key) VALUES (?1)
            ON CONFLICT(email_key) DO UPDATE SET removed_at=unixepoch()",
            [&key],
        )?;
        transaction.execute("DELETE FROM contacts WHERE id=?1", [id])?;
        transaction.commit()?;
        Ok(())
    })
}

fn validate_name(value: &str) -> Result<String> {
    let name = value.trim();
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            "联系人名称最多 200 字，且不能包含控制字符".into(),
        ));
    }
    Ok(name.to_owned())
}

fn read_contact(row: &Row<'_>) -> rusqlite::Result<Contact> {
    Ok(Contact {
        id: row.get(0)?,
        email: row.get(1)?,
        display_name: row.get(2)?,
    })
}

fn find_key(db: &Connection, key: &str) -> Result<Option<Contact>> {
    Ok(db
        .query_row(
            &format!("{SELECT_CONTACT} WHERE email_key=?1"),
            [key],
            read_contact,
        )
        .optional()?)
}

fn save_in(db: &Connection, email: &str, key: &str, name: &str) -> Result<Contact> {
    db.execute("DELETE FROM contact_removals WHERE email_key=?1", [key])?;
    db.execute(
        "INSERT INTO contacts(id,email_key,email,display_name,name_key) VALUES (?1,?2,?3,?4,?5)
        ON CONFLICT(email_key) DO NOTHING",
        params![
            Uuid::new_v4().to_string(),
            key,
            email,
            name,
            name.to_lowercase()
        ],
    )?;
    find_key(db, key)?.ok_or_else(|| CoreError::Internal("联系人保存失败".into()))
}
