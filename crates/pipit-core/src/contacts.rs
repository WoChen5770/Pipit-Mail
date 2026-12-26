use crate::i18n;
use crate::{database::Database, mailbox::normalize_address, CoreError, Result};
use rusqlite::{functions::FunctionFlags, params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub mod correspondence;
#[cfg(test)]
mod tests;

const SELECT_SAVED: &str = "SELECT email_key AS id,email,display_name,'saved' FROM contacts";
pub(super) const CONTACT_SEARCH: &str = "(?1='' OR instr(name_key,?1)>0 OR instr(email_key,?1)>0)";
const EXCLUDE_SELECTED: &str = "email_key NOT IN (SELECT value FROM json_each(?2))";
const SUGGESTION_LIMIT: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ContactSource {
    #[default]
    Saved,
    Mail,
}

pub(crate) fn register_functions(db: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    db.create_scalar_function("contact_address_key", 1, flags, |ctx| {
        Ok(ctx
            .get::<Option<String>>(0)?
            .and_then(|value| normalize_address(&value).ok()))
    })?;
    db.create_scalar_function("contact_sender_name", 1, flags, |ctx| {
        Ok(observed_name(&ctx.get::<String>(0)?))
    })?;
    db.create_scalar_function("contact_name_key", 1, flags, |ctx| {
        Ok(ctx.get::<String>(0)?.to_lowercase())
    })
}

fn observed_name(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(200)
        .collect::<String>()
        .trim()
        .to_owned()
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub source: ContactSource,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SuggestionQuery {
    pub query: String,
    pub exclude: Vec<String>,
    pub include_mail: bool,
}

#[derive(Debug, Serialize)]
pub struct Suggestions {
    pub saved: Vec<Contact>,
    pub mail: Vec<Contact>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageContact {
    pub email: String,
    pub display_name: String,
    pub contact: Option<Contact>,
}

pub(crate) async fn run_in_background(sync: std::sync::Arc<crate::sync::MailSync>) {
    let mut next_update = Instant::now();
    loop {
        let notified = sync.compose_wake.notified();
        let database = sync.database.clone();
        let result =
            tokio::task::spawn_blocking(move || correspondence::backfill(&database, 100)).await;
        match result {
            Ok(Ok(progress)) => {
                for account in progress.starred_accounts() {
                    sync.changed(account);
                    sync.wake(Some(account)).await;
                }
                // Leave time for a query to finish between notifications during a large backfill.
                if progress.advanced() && (!progress.has_more() || Instant::now() >= next_update) {
                    sync.emit(crate::events::CoreEvent::ContactsChanged);
                    next_update = Instant::now() + Duration::from_millis(1500);
                }
                if progress.has_more() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                } else {
                    tokio::select! {
                        _ = notified => {}
                        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    }
                }
            }
            Ok(Err(error)) => {
                eprintln!("Could not index contact correspondence: {error}");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Err(error) => {
                eprintln!("Local contact worker failed: {error}");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    }
}

pub fn message_sender(database: &Database, message_id: &str) -> Result<Option<MessageContact>> {
    database.with_connection(|db| message_sender_in(db, message_id))
}

pub fn save_message_sender(
    database: &Database,
    message_id: &str,
    display_name: &str,
) -> Result<Contact> {
    let name = validate_name(display_name)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let sender = message_sender_in(&transaction, message_id)?.ok_or_else(|| {
            CoreError::InvalidInput(
                i18n::pick(
                    "当前邮件没有可添加的外部发件人",
                    "This message has no external sender to add",
                )
                .into(),
            )
        })?;
        let key = normalize_address(&sender.email)?;
        let contact = save_in(&transaction, &sender.email, &key, &name)?;
        transaction.commit()?;
        Ok(contact)
    })
}

fn message_sender_in(db: &Connection, id: &str) -> Result<Option<MessageContact>> {
    if !correspondence::incoming(db, id)? {
        return Ok(None);
    }
    let (email, name): (String, String) = db.query_row(
        "SELECT sender_address,sender_name FROM messages WHERE id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let key = normalize_address(&email)?;
    if correspondence::is_local_address(db, &key)? {
        return Ok(None);
    }
    Ok(Some(MessageContact {
        email: email.trim().to_owned(),
        display_name: observed_name(&name),
        contact: find_saved(db, &key)?,
    }))
}

pub(super) fn search_term(query: &str) -> Result<String> {
    let term = query.trim().to_lowercase();
    if term.len() > 1000 {
        return Err(CoreError::InvalidInput(
            i18n::pick("联系人搜索内容过长", "The contact search query is too long").into(),
        ));
    }
    Ok(term)
}

pub fn suggest(database: &Database, query: &SuggestionQuery) -> Result<Suggestions> {
    let term = search_term(&query.query)?;
    let excluded = query
        .exclude
        .iter()
        .filter_map(|value| normalize_address(value).ok())
        .collect::<Vec<_>>();
    let excluded = serde_json::json!(excluded).to_string();
    database.with_connection(|db| {
        let saved_limit = if query.include_mail {
            SUGGESTION_LIMIT / 2
        } else {
            SUGGESTION_LIMIT
        };
        let saved = db
            .prepare_cached(&format!(
                "{SELECT_SAVED} WHERE {CONTACT_SEARCH} AND {EXCLUDE_SELECTED}
             ORDER BY COALESCE(NULLIF(name_key,''),email_key),email_key LIMIT ?3"
            ))?
            .query_map(params![term, excluded, saved_limit], read_contact)?
            .collect::<rusqlite::Result<_>>()?;
        let mail = if query.include_mail {
            let sender_filter = if term.is_empty() {
                ""
            } else {
                correspondence::SEARCH_MAIL_SENDERS
            };
            let recognized = correspondence::recognized_ctes(sender_filter);
            db.prepare_cached(&format!(
                "WITH {recognized}
                 SELECT email_key, email, display_name, 'mail' FROM recognized
                 WHERE {CONTACT_SEARCH} AND {EXCLUDE_SELECTED}
                 ORDER BY COALESCE(NULLIF(name_key,''),email_key),email_key LIMIT ?3"
            ))?
            .query_map(params![term, excluded, SUGGESTION_LIMIT / 2], read_contact)?
            .collect::<rusqlite::Result<_>>()?
        } else {
            Vec::new()
        };
        Ok(Suggestions { saved, mail })
    })
}

pub fn find(database: &Database, email: &str) -> Result<Option<Contact>> {
    let key = normalize_address(email)?;
    database.with_connection(|db| resolve(db, &key))
}

pub fn get(database: &Database, id: &str) -> Result<Contact> {
    find(database, id)?.ok_or_else(|| {
        CoreError::NotFound(i18n::pick("联系人已不存在", "Contact no longer exists").into())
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

pub fn save_recognized(database: &Database, id: &str, display_name: &str) -> Result<Contact> {
    let key = normalize_address(id)?;
    let name = validate_name(display_name)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let recognized = require_recognized(&transaction, &key)?;
        let contact = save_in(&transaction, &recognized.email, &key, &name)?;
        transaction.commit()?;
        Ok(contact)
    })
}

pub fn rename(database: &Database, id: &str, display_name: &str) -> Result<Contact> {
    let name = validate_name(display_name)?;
    let key = normalize_address(id)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        if transaction.execute(
            "UPDATE contacts SET display_name=?2,name_key=?3,updated_at=unixepoch() WHERE email_key=?1",
            params![key, name, name.to_lowercase()],
        )? == 0
        {
            return Err(CoreError::NotFound(i18n::pick("联系人已不存在", "Contact no longer exists").into()));
        }
        let contact = find_saved(&transaction, &key)?.ok_or_else(|| CoreError::NotFound(i18n::pick("联系人已不存在", "Contact no longer exists").into()))?;
        transaction.commit()?;
        Ok(contact)
    })
}

pub fn cancel_save(database: &Database, id: &str) -> Result<()> {
    let key = normalize_address(id)?;
    database.with_connection(|db| {
        if db.execute("DELETE FROM contacts WHERE email_key=?1", [&key])? == 0 {
            return Err(CoreError::NotFound(
                i18n::pick("已保存的联系人已不存在", "Saved contact no longer exists").into(),
            ));
        }
        Ok(())
    })
}

pub fn hide(database: &Database, id: &str) -> Result<()> {
    let key = normalize_address(id)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        require_recognized(&transaction, &key)?;
        transaction.execute(
            "INSERT INTO contact_removals(email_key) VALUES (?1) ON CONFLICT(email_key) DO NOTHING",
            [&key],
        )?;
        transaction.commit()?;
        Ok(())
    })
}

fn require_recognized(db: &Connection, key: &str) -> Result<Contact> {
    find_recognized(db, key)?.ok_or_else(|| {
        CoreError::NotFound(
            i18n::pick(
                "从邮件识别的联系人已不存在",
                "This contact recognized from mail no longer exists",
            )
            .into(),
        )
    })
}

fn validate_name(value: &str) -> Result<String> {
    let name = value.trim();
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "联系人名称最多 200 字，且不能包含控制字符",
                "Use up to 200 characters and no control characters in the contact name",
            )
            .into(),
        ));
    }
    Ok(name.to_owned())
}

fn read_contact(row: &Row<'_>) -> rusqlite::Result<Contact> {
    Ok(Contact {
        id: row.get(0)?,
        email: row.get::<_, String>(1)?.trim().to_owned(),
        display_name: row.get(2)?,
        source: match row.get_ref(3)?.as_str()? {
            "saved" => ContactSource::Saved,
            _ => ContactSource::Mail,
        },
    })
}

fn find_saved(db: &Connection, key: &str) -> Result<Option<Contact>> {
    Ok(db
        .query_row(
            &format!("{SELECT_SAVED} WHERE email_key=?1"),
            [key],
            read_contact,
        )
        .optional()?)
}

fn find_recognized(db: &Connection, key: &str) -> Result<Option<Contact>> {
    let recognized = correspondence::recognized_ctes("AND d.sender_key=?1");
    Ok(db
        .prepare_cached(&format!(
            "WITH {recognized} SELECT email_key,email,display_name,'mail' FROM recognized"
        ))?
        .query_row([key], read_contact)
        .optional()?)
}

pub(super) fn resolve(db: &Connection, key: &str) -> Result<Option<Contact>> {
    if let Some(saved) = find_saved(db, key)? {
        return Ok(Some(saved));
    }
    find_recognized(db, key)
}

fn save_in(db: &Connection, email: &str, key: &str, name: &str) -> Result<Contact> {
    db.execute("DELETE FROM contact_removals WHERE email_key=?1", [key])?;
    db.execute(
        "INSERT INTO contacts(id,email_key,email,display_name,name_key) VALUES (?1,?1,?2,?3,?4)
        ON CONFLICT(email_key) DO NOTHING",
        params![key, email, name, name.to_lowercase()],
    )?;
    find_saved(db, key)?.ok_or_else(|| {
        CoreError::Internal(i18n::pick("联系人保存失败", "Could not save the contact").into())
    })
}
