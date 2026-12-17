use crate::i18n;
use crate::{database::Database, setup::normalize_email, CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AccountAlias {
    pub id: String,
    pub account_id: String,
    pub email: String,
    pub display_name: String,
    pub send_enabled: bool,
}

pub(crate) fn address_key(address: &str) -> Option<String> {
    normalize_email(address)
        .ok()
        .map(|(email, _)| email.to_lowercase())
}

pub fn list(database: &Database) -> Result<Vec<AccountAlias>> {
    database.with_connection(|db| {
        let mut statement = db.prepare(
            "SELECT id, account_id, email, display_name, send_enabled
             FROM account_aliases ORDER BY account_id, address_key",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AccountAlias {
                id: row.get(0)?,
                account_id: row.get(1)?,
                email: row.get(2)?,
                display_name: row.get(3)?,
                send_enabled: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub fn save(database: &Database, mut alias: AccountAlias) -> Result<AccountAlias> {
    alias.email = normalize_email(&alias.email)?.0;
    alias.display_name = alias.display_name.trim().to_owned();
    if alias.display_name.chars().any(char::is_control) || alias.display_name.chars().count() > 100
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "请填写不超过 100 字的发件人显示名",
                "Enter a sender display name of up to 100 characters",
            )
            .into(),
        ));
    }
    let key = alias.email.to_lowercase();
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let primary: String = transaction
            .query_row("SELECT email FROM accounts WHERE id=?1", [&alias.account_id], |row| row.get(0))
            .optional()?
            .ok_or_else(|| CoreError::NotFound(i18n::pick("邮箱账户已不存在", "Mail account no longer exists").into()))?;
        if address_key(&primary).as_deref() == Some(key.as_str())
            || transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM account_aliases WHERE account_id=?1 AND address_key=?2 AND id<>?3)",
                params![alias.account_id, key, alias.id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Err(CoreError::InvalidInput(i18n::pick("这个地址已在该账户中使用", "This address is already in use on this account").into()));
        }
        let previous_key: Option<String> = transaction
            .query_row(
                "SELECT address_key FROM account_aliases WHERE id=?1 AND account_id=?2",
                params![alias.id, alias.account_id],
                |row| row.get(0),
            )
            .optional()?;
        if alias.id.is_empty() {
            alias.id = Uuid::new_v4().to_string();
            transaction.execute(
                "INSERT INTO account_aliases (id,account_id,email,address_key,display_name,send_enabled)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![alias.id, alias.account_id, alias.email, key, alias.display_name, alias.send_enabled],
            )?;
        } else if transaction.execute(
            "UPDATE account_aliases SET email=?3,address_key=?4,display_name=?5,send_enabled=?6
             WHERE id=?1 AND account_id=?2",
            params![alias.id, alias.account_id, alias.email, key, alias.display_name, alias.send_enabled],
        )? == 0 {
            return Err(CoreError::NotFound(i18n::pick("此邮箱别名已不存在", "This email alias no longer exists").into()));
        }
        if previous_key.as_deref() != Some(key.as_str()) {
            crate::contacts::correspondence::schedule_backfill(&transaction)?;
        }
        transaction.commit()?;
        Ok(())
    })?;
    Ok(alias)
}

pub fn delete(database: &Database, account_id: &str, id: &str) -> Result<()> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        if transaction.execute(
            "DELETE FROM account_aliases WHERE id=?1 AND account_id=?2",
            [id, account_id],
        )? > 0
        {
            crate::contacts::correspondence::schedule_backfill(&transaction)?;
        }
        transaction.commit()?;
        Ok(())
    })
}

pub(crate) fn can_send(
    db: &Connection,
    account_id: &str,
    alias_id: &str,
    email: &str,
) -> Result<bool> {
    let Some(key) = address_key(email) else {
        return Ok(false);
    };
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM account_aliases
         WHERE id=?1 AND account_id=?2 AND address_key=?3 AND send_enabled=1)",
        [alias_id, account_id, key.as_str()],
        |row| row.get(0),
    )?)
}
