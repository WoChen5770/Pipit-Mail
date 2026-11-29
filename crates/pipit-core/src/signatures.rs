use crate::{database::Database, CoreError, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Signature {
    pub id: String,
    pub account_id: String,
    pub name: String,
    pub html: String,
    pub is_default_new: bool,
    pub is_default_reply: bool,
}

pub fn list(database: &Database, account_id: Option<&str>) -> Result<Vec<Signature>> {
    database.with_connection(|db| {
        let mut statement = db.prepare(
            "SELECT id,account_id,name,html,is_default_new,is_default_reply
            FROM signatures WHERE (?1 IS NULL OR account_id=?1) ORDER BY name COLLATE NOCASE,id",
        )?;
        let rows = statement.query_map([account_id], |row| {
            Ok(Signature {
                id: row.get(0)?,
                account_id: row.get(1)?,
                name: row.get(2)?,
                html: row.get(3)?,
                is_default_new: row.get(4)?,
                is_default_reply: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub fn save(database: &Database, mut signature: Signature) -> Result<Signature> {
    signature.name = signature.name.trim().into();
    if signature.name.is_empty()
        || signature.name.chars().count() > 100
        || signature.html.len() > 100_000
    {
        return Err(CoreError::InvalidInput(
            "请填写签名名称，正文最多 100 KB".into(),
        ));
    }
    if signature.id.is_empty() {
        signature.id = Uuid::new_v4().to_string();
    }
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        if signature.is_default_new {
            transaction.execute("UPDATE signatures SET is_default_new=0 WHERE account_id=?1", [&signature.account_id])?;
        }
        if signature.is_default_reply {
            transaction.execute("UPDATE signatures SET is_default_reply=0 WHERE account_id=?1", [&signature.account_id])?;
        }
        let changed = transaction.execute(
            "INSERT INTO signatures(id,account_id,name,html,is_default_new,is_default_reply)
            VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET name=excluded.name,html=excluded.html,
            is_default_new=excluded.is_default_new,is_default_reply=excluded.is_default_reply
            WHERE signatures.account_id=excluded.account_id",
            params![signature.id,signature.account_id,signature.name,signature.html,signature.is_default_new,signature.is_default_reply],
        )?;
        if changed != 1 {
            return Err(CoreError::InvalidInput("签名属于其他账户".into()));
        }
        transaction.commit()?;
        Ok(())
    })?;
    Ok(signature)
}

pub fn delete(database: &Database, id: &str) -> Result<()> {
    database.with_connection(|db| {
        db.execute("DELETE FROM signatures WHERE id=?1", [id])?;
        Ok(())
    })
}
